//! Evi's layer inside Phoenix's own DirectComposition tree.
//!
//! Phoenix (GPUI) composes each window as: DirectComposition target -> one root visual whose content
//! is its swap chain. A window can only have one target, so Evi can't make its own; instead Evi
//! watches Phoenix create its composition devices (import hooks on DCompositionCreateDevice*), its
//! targets (CreateTargetForHwnd) and its root (SetRoot), and adds a child visual of its own to that
//! root. Children draw above their parent's content, so Evi's layer sits right on top of Phoenix's
//! frame, in the same window, without a window or a browser of its own. Evi draws into that layer's
//! swap chain from its own thread (render.rs); presenting it never needs Phoenix to commit.
//!
//! Locks, always taken in this order: LAYERS, then CONTENT, then STATE.
//! - LAYERS: the layers themselves. The render thread holds it while it draws one.
//! - CONTENT: held from deciding what a layer shows until its visual has it, so the last to decide is
//!   the last to set it.
//! - STATE: everything Phoenix's thread asks or tells, a few words copied in or out. Only `state` takes
//!   it, and nothing is called under it: no other lock, no COM but AddRef, no other module.
//!
//! Evi's own SetContent and Commit come back through the hooks here, which take STATE (and a Commit
//! CONTENT), so STATE is never held for either, nor CONTENT for a Commit.

use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{Interface, GUID, HRESULT, IUnknown};
use windows::Win32::Foundation::{BOOL, HWND, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
#[cfg(test)]
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Memory::{VirtualProtect, PAGE_PROTECTION_FLAGS, PAGE_READWRITE};
use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetClientRect};

use crate::scan::Image;
use crate::{lock, log};

type CreateDeviceFn = unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT;
type CreateTargetFn = unsafe extern "system" fn(*mut c_void, HWND, BOOL, *mut *mut c_void) -> HRESULT;
type SetRootFn = unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT;

static ORIG_CREATE: AtomicUsize = AtomicUsize::new(0);
static ORIG_CREATE3: AtomicUsize = AtomicUsize::new(0);
static ORIG_TARGET_V1: AtomicUsize = AtomicUsize::new(0);
static ORIG_TARGET_DESKTOP: AtomicUsize = AtomicUsize::new(0);
static ORIG_SET_ROOT: AtomicUsize = AtomicUsize::new(0);
static ORIG_ADD_VISUAL: AtomicUsize = AtomicUsize::new(0);
static ORIG_SET_CONTENT: AtomicUsize = AtomicUsize::new(0);
static ORIG_REMOVE_ALL: AtomicUsize = AtomicUsize::new(0);
/// Swap chain vtables hooked: (vtable, original Present, original Present1)
static PRESENT_ORIGS: Mutex<Vec<(usize, usize, usize)>> = Mutex::new(Vec::new());
static ORIG_SC_COMP: AtomicUsize = AtomicUsize::new(0);
/// What makes Phoenix's surfaces: (vtable, slot, original). A device's interfaces don't share a vtable
static SURFACE_ORIGS: Mutex<Vec<(usize, usize, usize)>> = Mutex::new(Vec::new());
/// Phoenix draws its windows into composition surfaces (any swap chain it makes is for something else)
static HOSTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static SURFACES_LOGGED: AtomicUsize = AtomicUsize::new(0);
static ORIG_SC_HWND: AtomicUsize = AtomicUsize::new(0);

fn present_orig(this: *mut c_void) -> (usize, usize) {
    let vt = unsafe { *(this as *const usize) };
    lock(&PRESENT_ORIGS).iter().find(|e| e.0 == vt).map_or((0, 0), |e| (e.1, e.2))
}

/// Hooks Present and Present1 on a swap chain's class (once per vtable, each with its own original)
unsafe fn hook_presents(chain: *mut c_void, who: &str) {
    let vtable = *(chain as *const *mut usize);
    let mut g = lock(&PRESENT_ORIGS);
    if g.iter().any(|e| e.0 == vtable as usize) {
        return;
    }
    let (p8, p22) = (vtable.add(8), vtable.add(22));
    let o8 = match swap_ptr(p8, present as *const () as usize) {
        Ok(o) => o,
        Err(e) => return log(&format!("composition: can't hook Present: {e}")),
    };
    let o22 = match swap_ptr(p22, present1 as *const () as usize) {
        Ok(o) => o,
        Err(e) => {
            let _ = swap_ptr(p8, o8);
            return log(&format!("composition: can't hook Present1: {e}"));
        }
    };
    g.push((vtable as usize, o8, o22));
    log(&format!("composition: watching {who}'s Presents (swap chain class {:#x})", vtable as usize));
}

type CreateScCompFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *const c_void, *mut c_void, *mut *mut c_void) -> HRESULT;
type CreateScHwndFn = unsafe extern "system" fn(*mut c_void, *mut c_void, HWND, *const c_void, *const c_void, *mut c_void, *mut *mut c_void) -> HRESULT;

thread_local! {
    /// Evi is making a swap chain of its own on this thread (not one of Phoenix's)
    static MAKING_OURS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Makes one of Evi's own swap chains (create_sc_comp leaves them alone)
unsafe fn our_chain(factory: &IDXGIFactory2, d3d: &ID3D11Device, desc: &DXGI_SWAP_CHAIN_DESC1) -> windows::core::Result<IDXGISwapChain1> {
    MAKING_OURS.with(|m| m.set(true));
    let r = factory.CreateSwapChainForComposition(d3d, desc, None);
    MAKING_OURS.with(|m| m.set(false));
    r
}

unsafe extern "system" fn create_sc_comp(this: *mut c_void, dev: *mut c_void, desc: *const c_void, out: *mut c_void, chain: *mut *mut c_void) -> HRESULT {
    let orig: CreateScCompFn = std::mem::transmute(ORIG_SC_COMP.load(Ordering::SeqCst));
    // Phoenix's frame keeps its alpha when a wallpaper is on (backdrop.rs), so its see-through
    // panels show the picture under it; GPUI draws premultiplied colours either way
    let mut copy;
    let mut desc = desc;
    if !MAKING_OURS.with(|m| m.get()) && !desc.is_null() && !HOSTED.load(Ordering::SeqCst) {
        copy = *(desc as *const DXGI_SWAP_CHAIN_DESC1);
        let had = copy.AlphaMode;
        let premultiplied = had == DXGI_ALPHA_MODE_PREMULTIPLIED;
        let wall = crate::backdrop::on_at_start();
        if !premultiplied && wall {
            copy.AlphaMode = DXGI_ALPHA_MODE_PREMULTIPLIED;
            desc = &copy as *const DXGI_SWAP_CHAIN_DESC1 as *const c_void;
        }
        crate::backdrop::see(premultiplied || wall);
        log(&format!(
            "composition: Phoenix makes a {}x{} swap chain, alpha mode {} ({})",
            copy.Width,
            copy.Height,
            had.0,
            if premultiplied { "kept" } else if wall { "premultiplied for the wallpaper" } else { "no wallpaper on" }
        ));
    }
    let hr = orig(this, dev, desc, out, chain);
    if hr.is_ok() && !chain.is_null() && !(*chain).is_null() {
        hook_presents(*chain, "a composition swap chain");
    }
    hr
}

unsafe extern "system" fn create_sc_hwnd(this: *mut c_void, dev: *mut c_void, hwnd: HWND, desc: *const c_void, fs: *const c_void, out: *mut c_void, chain: *mut *mut c_void) -> HRESULT {
    let orig: CreateScHwndFn = std::mem::transmute(ORIG_SC_HWND.load(Ordering::SeqCst));
    let hr = orig(this, dev, hwnd, desc, fs, out, chain);
    if hr.is_ok() && !chain.is_null() && !(*chain).is_null() {
        hook_presents(*chain, "a window swap chain");
    }
    hr
}

static FACTORY_HOOKED: std::sync::Once = std::sync::Once::new();

/// Before Phoenix makes its swap chains: hook how they're made, on DXGI's factory class
pub unsafe fn hook_factory() {
    match CreateDXGIFactory2::<IDXGIFactory2>(DXGI_CREATE_FACTORY_FLAGS(0)) {
        Ok(f) => {
            // IDXGIFactory2: CreateSwapChainForHwnd is slot 15, CreateSwapChainForComposition 24
            hook_vtable(f.as_raw(), 15, create_sc_hwnd as *const () as usize, &ORIG_SC_HWND);
            hook_vtable(f.as_raw(), 24, create_sc_comp as *const () as usize, &ORIG_SC_COMP);
            log("composition: watching swap chains being made");
        }
        Err(e) => log(&format!("composition: no DXGI factory: {e}")),
    }
}
static PRESENT_THREAD_LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// How many frames Phoenix has presented (all its windows)
pub static FRAMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// One of Phoenix's frames went out
unsafe fn phoenix_presented(this: *mut c_void) {
    if state(|s| s.is_ours(this as usize)) {
        return;
    }
    // Evi's layers come and go with this frame (Phoenix presents a composition swap chain: its
    // Present is the frame, not a Commit)
    commit_changes(this);
    crate::backdrop::frame();
    FRAMES.fetch_add(1, Ordering::SeqCst);
    if !PRESENT_THREAD_LOGGED.swap(true, Ordering::Relaxed) {
        log(&format!("composition: Phoenix presents on thread {}", windows::Win32::System::Threading::GetCurrentThreadId()));
    }
}

unsafe extern "system" fn present(this: *mut c_void, sync: u32, flags: u32) -> HRESULT {
    let orig: unsafe extern "system" fn(*mut c_void, u32, u32) -> HRESULT = std::mem::transmute(present_orig(this).0);
    // Counted before it goes out: Phoenix laid this frame out already, and input after it is the next one's
    crate::cost::ui(crate::cost::Group::Layers, || phoenix_presented(this));
    let hr = orig(this, sync, flags);
    frame_out(this);
    hr
}

unsafe extern "system" fn present1(this: *mut c_void, sync: u32, flags: u32, params: *const c_void) -> HRESULT {
    let orig: unsafe extern "system" fn(*mut c_void, u32, u32, *const c_void) -> HRESULT = std::mem::transmute(present_orig(this).1);
    crate::cost::ui(crate::cost::Group::Layers, || phoenix_presented(this));
    let hr = orig(this, sync, flags, params);
    frame_out(this);
    hr
}

/// What the frame no longer shows can lose its cover once this one is composed
unsafe fn frame_out(this: *mut c_void) {
    if crate::cover::asked() && !state(|s| s.is_ours(this as usize)) {
        crate::cover::presented();
    }
}
/// How many of Phoenix's calls on a root have been logged (enough to see how it builds its tree)
static LOGGED_CALLS: AtomicUsize = AtomicUsize::new(0);
type AddVisualFn = unsafe extern "system" fn(*mut c_void, *mut c_void, BOOL, *mut c_void) -> HRESULT;
type OneArgFn = unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT;
type NoArgFn = unsafe extern "system" fn(*mut c_void) -> HRESULT;
const VISUAL_ADD: usize = std::mem::offset_of!(IDCompositionVisual_Vtbl, AddVisual) / 8;
const VISUAL_SET_CONTENT: usize = std::mem::offset_of!(IDCompositionVisual_Vtbl, SetContent) / 8;
const VISUAL_REMOVE_ALL: usize = std::mem::offset_of!(IDCompositionVisual_Vtbl, RemoveAllVisuals) / 8;

fn log_call(msg: String) {
    if LOGGED_CALLS.fetch_add(1, Ordering::Relaxed) < 60 {
        log(&msg);
    }
}

thread_local! {
    /// The visual that last got a plain surface to show (Phoenix's frames are virtual ones)
    static PLAIN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// (root, visual): the last such visual put on a root. Phoenix builds a window's tree in one go: its
    /// backdrop, one colour over the whole window, then a place for its frame, then SetRoot
    static BACKDROP: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

/// The Evi visual on `root`, if `root` is one of Phoenix's roots holding an Evi layer
fn evi_on(root: *mut c_void) -> Option<usize> {
    state(|s| s.evi_on(root as usize))
}

/// Phoenix added a visual to one of its roots: log it, and put Evi's layer back on top
unsafe extern "system" fn add_visual(this: *mut c_void, visual: *mut c_void, above: BOOL, reference: *mut c_void) -> HRESULT {
    let orig: AddVisualFn = std::mem::transmute(ORIG_ADD_VISUAL.load(Ordering::SeqCst));
    let hr = orig(this, visual, above, reference);
    if !visual.is_null() && PLAIN.replace(0) == visual as usize && reference.is_null() && hr.is_ok() {
        BACKDROP.set((this as usize, visual as usize));
    }
    if let Some(evi) = evi_on(this) {
        if evi != visual as usize {
            log_call(format!("composition: Phoenix adds visual {:#x} to root {:#x} (above {}, ref {:#x}) -> {hr:?}", visual as usize, this as usize, above.as_bool(), reference as usize));
            let root = IDCompositionVisual::from_raw_borrowed(&this).unwrap();
            let evi_ptr = evi as *mut c_void;
            let ours = IDCompositionVisual::from_raw_borrowed(&evi_ptr).unwrap();
            let _ = root.RemoveVisual(ours);
            let _ = orig(this, evi as *mut c_void, false.into(), std::ptr::null_mut());
            keep_back_down(this, orig);
        }
    }
    hr
}

/// Puts the wallpaper's layer on a root: right above Phoenix's backdrop, else under everything
unsafe fn put_down(root: *mut c_void, add: AddVisualFn, visual: &IDCompositionVisual, over: Option<&IDCompositionVisual>) -> HRESULT {
    match over {
        Some(o) if add(root, visual.as_raw(), true.into(), o.as_raw()).is_ok() => HRESULT(0),
        // (TRUE with no reference: under every sibling)
        _ => add(root, visual.as_raw(), true.into(), std::ptr::null_mut()),
    }
}

/// The wallpaper's layer back under all of Phoenix's visuals on this root but its backdrop
unsafe fn keep_back_down(root: *mut c_void, add: AddVisualFn) {
    // (held for a moment only: the wallpaper is read and drawn without it)
    let backs = lock(&crate::backdrop::BACKS);
    for b in backs.iter().filter(|b| b.root == root as usize) {
        let r = IDCompositionVisual::from_raw_borrowed(&root).unwrap();
        let _ = r.RemoveVisual(&b.visual);
        let _ = put_down(root, add, &b.visual, b.over.as_ref());
    }
}

unsafe extern "system" fn set_content(this: *mut c_void, content: *mut c_void) -> HRESULT {
    let orig: OneArgFn = std::mem::transmute(ORIG_SET_CONTENT.load(Ordering::SeqCst));
    if evi_on(this).is_some() {
        log_call(format!("composition: Phoenix sets root {:#x} content {:#x}", this as usize, content as usize));
    }
    if PLAIN.get() == this as usize {
        PLAIN.set(0);
    }
    // What Phoenix draws into: a swap chain's Presents are its frames
    if !content.is_null() && !state(|s| s.is_ours(content as usize)) {
        if let Some(unk) = IUnknown::from_raw_borrowed(&content) {
            if let Ok(chain) = unk.cast::<IDXGISwapChain1>() {
                hook_presents(chain.as_raw(), "Phoenix");
            } else {
                // Composition surfaces (what Phoenix draws into): EndDraw is a frame done
                if let Ok(s) = unk.cast::<IDCompositionSurface>() {
                    hook_end_draw(s.as_raw());
                }
                match unk.cast::<IDCompositionVirtualSurface>() {
                    Ok(s) => hook_end_draw(s.as_raw()),
                    Err(_) => PLAIN.set(this as usize),
                }
            }
        }
    }
    orig(this, content)
}

unsafe extern "system" fn remove_all(this: *mut c_void) -> HRESULT {
    let orig: NoArgFn = std::mem::transmute(ORIG_REMOVE_ALL.load(Ordering::SeqCst));
    let hr = orig(this);
    if let Some(evi) = evi_on(this) {
        log_call(format!("composition: Phoenix removes all visuals from root {:#x}; Evi goes back on", this as usize));
        let add = ORIG_ADD_VISUAL.load(Ordering::SeqCst);
        if add != 0 {
            let add: AddVisualFn = std::mem::transmute(add);
            let _ = add(this, evi as *mut c_void, false.into(), std::ptr::null_mut());
            keep_back_down(this, add);
        }
    }
    hr
}

/// A window Phoenix composes, and what Evi needs to attach to it.
#[derive(Clone, Copy)]
struct Target {
    hwnd: isize,
    /// IDCompositionTarget (raw, Phoenix's)
    target: usize,
    /// Phoenix's composition device that made it (raw), and whether it's a v1 IDCompositionDevice
    device: usize,
    v1: bool,
    /// Drawn above the window's own content (a window can have one topmost target and one not)
    topmost: bool,
}

/// Evi's layer on one of Phoenix's windows.
pub struct Layer {
    pub hwnd: isize,
    pub swapchain: IDXGISwapChain1,
    pub size: (u32, u32),
    /// Phoenix's IDCompositionTarget (raw) whose root holds this layer, and whether it's topmost
    target: usize,
    pub topmost: bool,
    visual: IDCompositionVisual,
    /// Phoenix's composition device and whether it's the v1 interface: to commit a change when
    /// Phoenix isn't drawing
    device: IUnknown,
    v1: bool,
}

/// What STATE has of a Layer, as addresses. It's there no longer than the Layer (`let_go`), so the
/// visual and the device are alive for whoever finds them here with STATE held
struct Page {
    hwnd: isize,
    target: usize,
    /// Phoenix's root visual Evi's visual is a child of
    root: usize,
    visual: usize,
    chain: usize,
    /// A change to the visual only shows once its own device commits, and Phoenix's frame may commit
    /// another device (2026-12-20: Evi's page stayed on the chat after settings closed: taken off,
    /// never committed)
    device: usize,
    v1: bool,
    /// Off the screen its content is unset, and its swap chain keeps the last frame drawn for when it
    /// comes back
    on: bool,
    /// Goes with Phoenix's next frame, since when
    leaving: Option<Instant>,
}

/// A layer whose turn it is to go: its visual, its device and whether that's the v1 interface
#[derive(Debug, PartialEq)]
struct Going {
    visual: usize,
    device: usize,
    v1: bool,
}

/// The same, kept alive to be used without STATE
struct Held {
    visual: IDCompositionVisual,
    device: IUnknown,
    v1: bool,
}

/// What drawing a frame of Evi's means for its layer
#[derive(Debug, PartialEq)]
enum Show {
    /// It's on: present the frame
    Present,
    /// It's off or about to be: don't
    Keep,
    /// It comes back now, with this frame
    PutOn,
    /// Phoenix drew no frame to take it off with: Evi does it
    TakeOff,
}

struct CompState {
    pages: Vec<Page>,
    /// The wallpaper's swap chains (raw)
    back_chains: Vec<usize>,
    targets: Vec<Target>,
    /// When Phoenix's thread last queued a page off
    phoenix_off: Option<Instant>,
}

/// How long a change waits for Phoenix to commit a frame before Evi commits it itself (Phoenix
/// isn't drawing then)
const COMMIT_WAIT: Duration = Duration::from_millis(80);
/// How long frames Evi drew before Phoenix's thread queued a page off may lag
const STALE_FOR: Duration = Duration::from_millis(100);

impl CompState {
    const fn new() -> CompState {
        CompState { pages: Vec::new(), back_chains: Vec::new(), targets: Vec::new(), phoenix_off: None }
    }

    /// Whether a swap chain is one of Evi's: its Presents aren't Phoenix's frames
    fn is_ours(&self, chain: usize) -> bool {
        self.back_chains.contains(&chain) || self.pages.iter().any(|p| p.chain == chain)
    }

    fn evi_on(&self, root: usize) -> Option<usize> {
        self.pages.iter().find(|p| p.root == root).map(|p| p.visual)
    }

    /// Everything about the layers on a target of Phoenix's, what waits for a frame too
    fn forget(&mut self, target: usize) {
        self.pages.retain(|p| p.target != target);
    }

    fn show(&mut self, visual: usize, on: bool, now: Instant) -> Show {
        let Some(p) = self.pages.iter_mut().find(|p| p.visual == visual) else {
            return if on { Show::Present } else { Show::Keep };
        };
        if on {
            // Phoenix's thread just queued it off: a frame Evi drew before hearing so doesn't undo it.
            // (Off already, there's nothing to present into: it comes back)
            if p.on && p.leaving.is_some() && self.phoenix_off.is_some_and(|t| now.saturating_duration_since(t) < STALE_FOR) {
                return Show::Present;
            }
            p.leaving = None;
            return if p.on { Show::Present } else { Show::PutOn };
        }
        if !p.on {
            p.leaving = None;
            return Show::Keep;
        }
        let since = *p.leaving.get_or_insert(now);
        if now.saturating_duration_since(since) < COMMIT_WAIT {
            return Show::Keep;
        }
        p.leaving = None;
        Show::TakeOff
    }

    /// Its visual shows its swap chain now, or nothing: then it waits to go no more, also when
    /// Phoenix's thread queued it off again while it was being taken off
    fn shown(&mut self, visual: usize, on: bool) {
        if let Some(p) = self.pages.iter_mut().find(|p| p.visual == visual) {
            p.on = on;
            if !on {
                p.leaving = None;
            }
        }
    }

    fn off_with_phoenix(&mut self, hwnd: isize, now: Instant) {
        for p in self.pages.iter_mut().filter(|p| p.hwnd == hwnd && p.on) {
            p.leaving = Some(now);
            self.phoenix_off = Some(now);
        }
    }

    /// The layers that have waited at least this long to go. They wait no more
    fn take_leaving(&mut self, least: Duration, now: Instant) -> Vec<Going> {
        let due = |p: &&mut Page| p.leaving.is_some_and(|t| now.saturating_duration_since(t) >= least);
        self.pages
            .iter_mut()
            .filter(due)
            .map(|p| {
                p.leaving = None;
                Going { visual: p.visual, device: p.device, v1: p.v1 }
            })
            .collect()
    }

    fn waiting(&self) -> bool {
        self.pages.iter().any(|p| p.leaving.is_some())
    }
}

static STATE: Mutex<CompState> = Mutex::new(CompState::new());
static CONTENT: Mutex<()> = Mutex::new(());

/// The only way to STATE, held just for `f`: which calls nothing outside it (see the top)
fn state<R>(f: impl FnOnce(&mut CompState) -> R) -> R {
    f(&mut lock(&STATE))
}

/// `take_leaving`, with what it takes kept alive
unsafe fn leaving(least: Duration) -> Vec<Held> {
    let hold = |g: Going| {
        let (visual, device) = (g.visual as *mut c_void, g.device as *mut c_void);
        Some(Held { visual: IDCompositionVisual::from_raw_borrowed(&visual)?.clone(), device: IUnknown::from_raw_borrowed(&device)?.clone(), v1: g.v1 })
    };
    state(|s| s.take_leaving(least, Instant::now()).into_iter().filter_map(hold).collect())
}

/// A layer's visual shows its swap chain, or nothing. CONTENT is held; it shows once committed
unsafe fn fill(visual: &IDCompositionVisual, chain: Option<&IDXGISwapChain1>) {
    let r = match chain {
        Some(c) => visual.SetContent(c),
        None => visual.SetContent(None::<&IUnknown>),
    };
    if r.is_ok() {
        state(|s| s.shown(visual.as_raw() as usize, chain.is_some()));
    }
}

/// Takes the layers off that have waited this long: still to be committed, each on its device
unsafe fn take_off(least: Duration) -> Vec<Held> {
    // (nearly always: Phoenix's thread asks with every frame)
    if !waiting() {
        return Vec::new();
    }
    let _content = lock(&CONTENT);
    let going = leaving(least);
    for g in &going {
        fill(&g.visual, None);
    }
    going
}

/// Phoenix's Commit (its UI thread, before the frame goes): Evi's layers come and go in the same
/// composition as Phoenix's frame. An Evi page taken away a frame early showed the staff page under
/// it as settings closed (2026-12-20); a swap chain's Present doesn't wait for Phoenix's frame
unsafe fn commit_changes(this: *mut c_void) {
    let gone = take_off(Duration::ZERO);
    if gone.is_empty() {
        return;
    }
    // The device Phoenix is committing, as an identity (any interface of it)
    let identity = |u: &IUnknown| u.cast::<IUnknown>().ok().map(|u| u.as_raw());
    let phoenixs = IUnknown::from_raw_borrowed(&this).and_then(identity);
    let mut others: Vec<&Held> = Vec::new();
    for g in &gone {
        let same = phoenixs.is_some() && identity(&g.device) == phoenixs;
        if !same && !others.iter().any(|o| o.device.as_raw() == g.device.as_raw()) {
            others.push(g);
        }
    }
    // Evi's layer on another device than this frame's: committed with it, on Phoenix's thread
    static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    if SAID.fetch_add(1, Ordering::Relaxed) < 20 {
        log(&format!("composition: Evi's page changed with Phoenix's frame ({} other device(s) committed with it)", others.len()));
    }
    for g in others {
        commit_device(g.device.as_raw() as usize, g.v1);
    }
}

impl Layer {
    /// Whether Evi's layer shows: changed with Phoenix's next frame. Returns whether to present the
    /// frame just drawn (not while the layer waits to go: it keeps its last frame until Phoenix's
    /// frame takes it off)
    pub fn show(&self, on: bool) -> bool {
        let content = lock(&CONTENT);
        let (chain, present) = match state(|s| s.show(self.visual.as_raw() as usize, on, Instant::now())) {
            Show::Present => return true,
            Show::Keep => return false,
            // At once, with the frame just drawn (presented right after this)
            Show::PutOn => (Some(&self.swapchain), true),
            Show::TakeOff => (None, false),
        };
        unsafe { fill(&self.visual, chain) };
        drop(content);
        unsafe { commit_device(self.device.as_raw() as usize, self.v1) };
        present
    }

    /// For STATE, off as every new layer is
    fn page(&self, root: usize) -> Page {
        Page {
            hwnd: self.hwnd,
            target: self.target,
            root,
            visual: self.visual.as_raw() as usize,
            chain: self.swapchain.as_raw() as usize,
            device: self.device.as_raw() as usize,
            v1: self.v1,
            on: false,
            leaving: None,
        }
    }
}

/// Neither CONTENT nor STATE may be held: Phoenix's Commit is hooked, and this comes through it
pub(crate) unsafe fn commit_device(device: usize, v1: bool) {
    let dp = device as *mut c_void;
    let _ = if v1 {
        IDCompositionDevice::from_raw_borrowed(&dp).map(|d| d.Commit())
    } else {
        IUnknown::from_raw_borrowed(&dp).and_then(|u| u.cast::<IDCompositionDevice2>().ok()).map(|d| d.Commit())
    };
}

/// Changes Phoenix's frames didn't take within COMMIT_WAIT (it isn't drawing): Evi makes and
/// commits them itself (render.rs, each time round)
pub fn commit_overdue() {
    for g in unsafe { take_off(COMMIT_WAIT) } {
        unsafe { commit_device(g.device.as_raw() as usize, g.v1) };
        log("composition: Phoenix drew no frame to take Evi's page off with; Evi committed it");
    }
}

/// Whether a change waits for Phoenix's frame (render.rs comes back to commit it itself if
/// Phoenix doesn't draw)
pub fn waiting() -> bool {
    state(|s| s.waiting())
}

/// Phoenix is drawing a frame with no Evi page in it (settings closing, or one of its own pages):
/// Evi's page goes with that frame's Commit. Called on Phoenix's thread as it decides, so the
/// change is queued before that frame commits (Evi's drawing thread could be a frame late)
pub fn off_with_phoenix(hwnd: isize) {
    state(|s| s.off_with_phoenix(hwnd, Instant::now()));
}

/// The layers on a target of Phoenix's are done with. (Waits for a frame Evi is drawing on one)
fn let_go(target: usize) {
    let mut layers = lock(&LAYERS);
    state(|s| s.forget(target));
    let (gone, kept): (Vec<Layer>, Vec<Layer>) = layers.drain(..).partition(|l| l.target == target);
    *layers = kept;
    drop(layers);
    drop(gone);
}

// The swap chain is only used from the render thread once attached.
unsafe impl Send for Layer {}

pub static LAYERS: Mutex<Vec<Layer>> = Mutex::new(Vec::new());
pub static D3D: Mutex<Option<(ID3D11Device, IDXGIFactory2)>> = Mutex::new(None);
/// The wallpaper's device: its own, since it draws on a thread of its own (backdrop.rs)
pub static BACK_D3D: Mutex<Option<(ID3D11Device, IDXGIFactory2)>> = Mutex::new(None);

/// Swaps a function pointer in place (an import slot or a vtable entry), returning the old one.
unsafe fn swap_ptr(slot: *mut usize, new: usize) -> Result<usize, String> {
    let mut old = PAGE_PROTECTION_FLAGS(0);
    VirtualProtect(slot as *const c_void, 8, PAGE_READWRITE, &mut old).map_err(|e| format!("VirtualProtect: {e}"))?;
    let prev = std::ptr::read(slot);
    std::ptr::write(slot, new);
    let mut tmp = PAGE_PROTECTION_FLAGS(0);
    let _ = VirtualProtect(slot as *const c_void, 8, old, &mut tmp);
    Ok(prev)
}

/// Hooks one vtable entry once (all objects of a class share the vtable). `orig` keeps the original.
unsafe fn hook_vtable(object: *mut c_void, slot: usize, hook: usize, orig: &AtomicUsize) {
    let vtable = *(object as *const *mut usize);
    let entry = vtable.add(slot);
    if *entry == hook {
        return;
    }
    match swap_ptr(entry, hook) {
        Ok(prev) => {
            // Another class's vtable may come through later with a different original; keep the first
            let _ = orig.compare_exchange(0, prev, Ordering::SeqCst, Ordering::SeqCst);
        }
        Err(e) => log(&format!("composition: can't hook vtable slot {slot}: {e}")),
    }
}

/// Replaces Phoenix's imports of DCompositionCreateDevice and DCompositionCreateDevice3. Must run
/// before Phoenix makes its first window (the launcher loads Evi before Phoenix's own code runs).
pub unsafe fn hook_imports(img: &Image) -> Result<(), String> {
    imports(img, true)
}

/// Finds the imports `hook_imports` swaps, changing nothing (for checking a Phoenix build)
pub unsafe fn check(img: &Image) -> Result<(), String> {
    imports(img, false)
}

unsafe fn imports(img: &Image, apply: bool) -> Result<(), String> {
    let base = img.base;
    let rd32 = |o: usize| std::ptr::read_unaligned((base + o) as *const u32) as usize;
    let pe = rd32(0x3c);
    let import_dir = rd32(pe + 24 + 112 + 8); // optional header data directory 1 (PE32+)
    if import_dir == 0 {
        return Err("no import directory".into());
    }
    let mut desc = base + import_dir;
    let mut hooked = 0;
    loop {
        let int = std::ptr::read_unaligned(desc as *const u32) as usize;
        let name = std::ptr::read_unaligned((desc + 12) as *const u32) as usize;
        let iat = std::ptr::read_unaligned((desc + 16) as *const u32) as usize;
        if name == 0 {
            break;
        }
        let dll = std::ffi::CStr::from_ptr((base + name) as *const i8).to_string_lossy().to_ascii_lowercase();
        if dll == "dcomp.dll" || dll == "user32.dll" {
            let mut i = 0;
            loop {
                let thunk = std::ptr::read((base + if int != 0 { int } else { iat } + i * 8) as *const u64);
                if thunk == 0 {
                    break;
                }
                if thunk & (1 << 63) == 0 {
                    let f = std::ffi::CStr::from_ptr((base + thunk as usize + 2) as *const i8).to_string_lossy();
                    let slot = (base + iat + i * 8) as *mut usize;
                    let (hook, orig): (usize, &AtomicUsize) = match &*f {
                        "DCompositionCreateDevice" => (create_device as *const () as usize, &ORIG_CREATE),
                        "DCompositionCreateDevice3" => (create_device3 as *const () as usize, &ORIG_CREATE3),
                        "SetWindowDisplayAffinity" | "GetWindowDisplayAffinity" => {
                            if apply {
                                swap_ptr(slot, if f.starts_with('S') { crate::cover::phoenix_affinity as *const () as usize } else { crate::cover::phoenix_reads_affinity as *const () as usize })?;
                            }
                            i += 1;
                            continue;
                        }
                        _ => {
                            i += 1;
                            continue;
                        }
                    };
                    if apply {
                        orig.store(swap_ptr(slot, hook)?, Ordering::SeqCst);
                    }
                    hooked += 1;
                }
                i += 1;
            }
        }
        desc += 20;
    }
    if hooked == 0 {
        return Err("Phoenix doesn't import DCompositionCreateDevice".into());
    }
    if apply {
        log(&format!("composition: watching {hooked} device constructors"));
    }
    Ok(())
}

const V1_CREATE_TARGET: usize = std::mem::offset_of!(IDCompositionDevice_Vtbl, CreateTargetForHwnd) / 8;
const V1_CREATE_VSURFACE: usize = std::mem::offset_of!(IDCompositionDevice_Vtbl, CreateVirtualSurface) / 8;
// (Device3 and the desktop device begin as Device2 does)
const CREATE_FACTORY: usize = std::mem::offset_of!(IDCompositionDevice2_Vtbl, CreateSurfaceFactory) / 8;
const CREATE_VSURFACE: usize = std::mem::offset_of!(IDCompositionDevice2_Vtbl, CreateVirtualSurface) / 8;

const FACTORY_VSURFACE: usize = std::mem::offset_of!(IDCompositionSurfaceFactory_Vtbl, CreateVirtualSurface) / 8;

type CreateFactoryFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT;
type CreateSurfaceFn = unsafe extern "system" fn(*mut c_void, u32, u32, u32, u32, *mut *mut c_void) -> HRESULT;

/// Hooks one entry of an interface that makes surfaces, once for each vtable
unsafe fn hook_surfaces(object: *mut c_void, slot: usize, hook: usize) {
    let vtable = *(object as *const *mut usize);
    let mut g = lock(&SURFACE_ORIGS);
    if g.iter().any(|e| (e.0, e.1) == (vtable as usize, slot)) {
        return;
    }
    match swap_ptr(vtable.add(slot), hook) {
        Ok(o) => g.push((vtable as usize, slot, o)),
        Err(e) => log(&format!("composition: can't watch Phoenix make its surfaces: {e}")),
    }
}

unsafe fn surface_orig(this: *mut c_void, slot: usize) -> usize {
    let vt = *(this as *const usize);
    lock(&SURFACE_ORIGS).iter().find(|e| (e.0, e.1) == (vt, slot)).map_or(0, |e| e.2)
}

/// A window's frame is a virtual surface (its pictures and videos are other kinds, and stay as they are).
/// Phoenix makes it with its alpha, so its see-through panels show the wallpaper under them (backdrop.rs);
/// one without gets it when a wallpaper is on as Discord starts
unsafe fn frame_alpha(w: u32, h: u32, alpha: u32) -> u32 {
    let premultiplied = DXGI_ALPHA_MODE_PREMULTIPLIED.0 as u32;
    let gets = alpha != premultiplied && crate::backdrop::on_at_start();
    HOSTED.store(true, Ordering::SeqCst);
    if SURFACES_LOGGED.fetch_add(1, Ordering::Relaxed) < 6 {
        log(&format!("composition: Phoenix makes a {w}x{h} surface, alpha mode {alpha}{}", if gets { ", premultiplied for the wallpaper" } else { "" }));
    }
    let alpha = if gets { premultiplied } else { alpha };
    crate::backdrop::see(alpha == premultiplied);
    alpha
}

unsafe extern "system" fn create_factory(this: *mut c_void, rendering: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    let orig: CreateFactoryFn = std::mem::transmute(surface_orig(this, CREATE_FACTORY));
    let hr = orig(this, rendering, out);
    if hr.is_ok() && !out.is_null() && !(*out).is_null() {
        hook_surfaces(*out, FACTORY_VSURFACE, factory_vsurface as *const () as usize);
    }
    hr
}
unsafe extern "system" fn factory_vsurface(this: *mut c_void, w: u32, h: u32, f: u32, a: u32, out: *mut *mut c_void) -> HRESULT {
    let orig: CreateSurfaceFn = std::mem::transmute(surface_orig(this, FACTORY_VSURFACE));
    orig(this, w, h, f, frame_alpha(w, h, a), out)
}
unsafe extern "system" fn create_vsurface(this: *mut c_void, w: u32, h: u32, f: u32, a: u32, out: *mut *mut c_void) -> HRESULT {
    let orig: CreateSurfaceFn = std::mem::transmute(surface_orig(this, CREATE_VSURFACE));
    orig(this, w, h, f, frame_alpha(w, h, a), out)
}
unsafe extern "system" fn create_vsurface_v1(this: *mut c_void, w: u32, h: u32, f: u32, a: u32, out: *mut *mut c_void) -> HRESULT {
    let orig: CreateSurfaceFn = std::mem::transmute(surface_orig(this, V1_CREATE_VSURFACE));
    orig(this, w, h, f, frame_alpha(w, h, a), out)
}
const DESKTOP_CREATE_TARGET: usize = std::mem::offset_of!(IDCompositionDesktopDevice_Vtbl, CreateTargetForHwnd) / 8;
const TARGET_SET_ROOT: usize = std::mem::offset_of!(IDCompositionTarget_Vtbl, SetRoot) / 8;

/// Composition surface vtables whose EndDraw is hooked: (vtable, original EndDraw)
static END_DRAW_ORIGS: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

/// Phoenix finished drawing a frame into a surface; it shows once committed. The chat marks are read
/// here, on Phoenix's thread (its tree for this frame is out), and Evi draws them without holding it.
unsafe extern "system" fn end_draw(this: *mut c_void) -> HRESULT {
    let vt = *(this as *const usize);
    let orig = lock(&END_DRAW_ORIGS).iter().find(|e| e.0 == vt).map_or(0, |e| e.1);
    let orig: NoArgFn = std::mem::transmute(orig);
    crate::cost::ui(crate::cost::Group::Layers, || phoenix_presented(this));
    // (Reading UI Automation here, on Phoenix's thread mid-frame, crashed Phoenix: never do that)
    let hr = orig(this);
    // Phoenix's own frames end here: their Commit goes past the hook
    if hr.is_ok() {
        frame_out(this);
    }
    hr
}

/// IDCompositionSurface::EndDraw is slot 4 (after IUnknown and BeginDraw)
unsafe fn hook_end_draw(iface: *mut c_void) {
    let vtable = *(iface as *const *mut usize);
    let mut g = lock(&END_DRAW_ORIGS);
    if g.iter().any(|e| e.0 == vtable as usize) {
        return;
    }
    match swap_ptr(vtable.add(4), end_draw as *const () as usize) {
        Ok(o) => {
            g.push((vtable as usize, o));
            log(&format!("composition: watching Phoenix's frames (surface class {:#x})", vtable as usize));
        }
        Err(e) => log(&format!("composition: can't hook EndDraw: {e}")),
    }
}

/// Composition device vtables whose Commit is hooked: (vtable, original Commit)
static COMMIT_ORIGS: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

/// Phoenix commits as it puts a window's tree together. Its frames after that end in EndDraw, and
/// don't come through here
unsafe extern "system" fn commit(this: *mut c_void) -> HRESULT {
    let vt = *(this as *const usize);
    let orig = lock(&COMMIT_ORIGS).iter().find(|e| e.0 == vt).map_or(0, |e| e.1);
    let orig: NoArgFn = std::mem::transmute(orig);
    crate::cost::ui(crate::cost::Group::Layers, || phoenix_presented(this));
    let hr = orig(this);
    frame_out(this);
    hr
}

/// Hooks Commit (slot 3 on every composition device interface) on an interface's vtable
unsafe fn hook_commit(iface: *mut c_void) {
    let vtable = *(iface as *const *mut usize);
    let mut g = lock(&COMMIT_ORIGS);
    if g.iter().any(|e| e.0 == vtable as usize) {
        return;
    }
    match swap_ptr(vtable.add(3), commit as *const () as usize) {
        Ok(o) => {
            g.push((vtable as usize, o));
            log(&format!("composition: watching Phoenix's Commits (device interface {:#x})", vtable as usize));
        }
        Err(e) => log(&format!("composition: can't hook Commit: {e}")),
    }
}

unsafe fn watch_device(device: *mut c_void, iid: *const GUID) {
    if device.is_null() {
        return;
    }
    hook_commit(device);
    if let Some(unk) = IUnknown::from_raw_borrowed(&device) {
        let newer = [
            unk.cast::<IDCompositionDevice2>().ok().map(IUnknown::from),
            unk.cast::<IDCompositionDevice3>().ok().map(IUnknown::from),
            unk.cast::<IDCompositionDesktopDevice>().ok().map(IUnknown::from),
        ];
        for d in newer.iter().flatten() {
            hook_commit(d.as_raw());
            hook_surfaces(d.as_raw(), CREATE_FACTORY, create_factory as *const () as usize);
            hook_surfaces(d.as_raw(), CREATE_VSURFACE, create_vsurface as *const () as usize);
        }
    }
    let iid = *iid;
    if iid == IDCompositionDevice::IID {
        hook_vtable(device, V1_CREATE_TARGET, create_target_v1 as *const () as usize, &ORIG_TARGET_V1);
        hook_surfaces(device, V1_CREATE_VSURFACE, create_vsurface_v1 as *const () as usize);
        return;
    }
    // Device2/Device3 objects: their desktop-device interface is the one that makes targets
    let Some(unk) = IUnknown::from_raw_borrowed(&device) else { return };
    if let Ok(desktop) = unk.cast::<IDCompositionDesktopDevice>() {
        hook_vtable(desktop.as_raw(), DESKTOP_CREATE_TARGET, create_target_desktop as *const () as usize, &ORIG_TARGET_DESKTOP);
    }
}

unsafe extern "system" fn create_device(dxgi: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    let orig: CreateDeviceFn = std::mem::transmute(ORIG_CREATE.load(Ordering::SeqCst));
    // Phoenix's thread, before its swap chains are made (DXGI can't be used while Evi loads)
    FACTORY_HOOKED.call_once(|| hook_factory());
    let hr = orig(dxgi, iid, out);
    if hr.is_ok() && !out.is_null() {
        watch_device(*out, iid);
    }
    hr
}

unsafe extern "system" fn create_device3(dev: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    let orig: CreateDeviceFn = std::mem::transmute(ORIG_CREATE3.load(Ordering::SeqCst));
    // Phoenix's thread, before its swap chains are made (DXGI can't be used while Evi loads)
    FACTORY_HOOKED.call_once(|| hook_factory());
    let hr = orig(dev, iid, out);
    if hr.is_ok() && !out.is_null() {
        watch_device(*out, iid);
    }
    hr
}

fn is_gpui_window(hwnd: HWND) -> bool {
    let mut cls = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut cls) };
    String::from_utf16_lossy(&cls[..n.max(0) as usize]) == "Zed::Window"
}

/// Phoenix's calls on its visuals from its first tree on (they share a vtable; the hooks act on the
/// roots holding Evi, and look for the backdrop)
unsafe fn watch_visuals(device: *mut c_void, v1: bool) {
    let visual: Option<IDCompositionVisual> = if v1 {
        IDCompositionDevice::from_raw_borrowed(&device).and_then(|d| d.CreateVisual().ok())
    } else {
        IUnknown::from_raw_borrowed(&device).and_then(|u| u.cast::<IDCompositionDevice2>().ok()).and_then(|d| d.CreateVisual().ok()).and_then(|v| v.cast().ok())
    };
    if let Some(v) = visual {
        hook_vtable(v.as_raw(), VISUAL_ADD, add_visual as *const () as usize, &ORIG_ADD_VISUAL);
        hook_vtable(v.as_raw(), VISUAL_SET_CONTENT, set_content as *const () as usize, &ORIG_SET_CONTENT);
        hook_vtable(v.as_raw(), VISUAL_REMOVE_ALL, remove_all as *const () as usize, &ORIG_REMOVE_ALL);
    }
}

unsafe fn created_target(this: *mut c_void, hwnd: HWND, out: *mut *mut c_void, v1: bool, topmost: bool) {
    if out.is_null() || (*out).is_null() || !is_gpui_window(hwnd) {
        return;
    }
    let target = *out;
    hook_vtable(target, TARGET_SET_ROOT, set_root as *const () as usize, &ORIG_SET_ROOT);
    let made = Target { hwnd: hwnd.0 as isize, target: target as usize, device: this as usize, v1, topmost };
    state(|s| {
        // (one that's gone may have been at this address)
        s.targets.retain(|t| t.target != made.target);
        s.targets.push(made);
    });
    watch_visuals(this, v1);
    log(&format!("composition: Phoenix window {:#x} has a target {:#x} (topmost {topmost}, v1 {v1})", hwnd.0 as usize, target as usize));
}

unsafe extern "system" fn create_target_v1(this: *mut c_void, hwnd: HWND, topmost: BOOL, out: *mut *mut c_void) -> HRESULT {
    let orig: CreateTargetFn = std::mem::transmute(ORIG_TARGET_V1.load(Ordering::SeqCst));
    let hr = orig(this, hwnd, topmost, out);
    if hr.is_ok() {
        created_target(this, hwnd, out, true, topmost.as_bool());
    }
    hr
}

unsafe extern "system" fn create_target_desktop(this: *mut c_void, hwnd: HWND, topmost: BOOL, out: *mut *mut c_void) -> HRESULT {
    let orig: CreateTargetFn = std::mem::transmute(ORIG_TARGET_DESKTOP.load(Ordering::SeqCst));
    let hr = orig(this, hwnd, topmost, out);
    if hr.is_ok() {
        created_target(this, hwnd, out, false, topmost.as_bool());
    }
    hr
}

unsafe extern "system" fn set_root(this: *mut c_void, visual: *mut c_void) -> HRESULT {
    let orig: SetRootFn = std::mem::transmute(ORIG_SET_ROOT.load(Ordering::SeqCst));
    let hr = orig(this, visual);
    if visual.is_null() {
        log(&format!("composition: Phoenix clears target {:#x}'s root", this as usize));
        let_go(this as usize);
        crate::backdrop::forget(this as usize);
    }
    if hr.is_ok() && !visual.is_null() {
        let found = state(|s| s.targets.iter().find(|t| t.target == this as usize).copied());
        if let Some(Target { hwnd, device, v1, topmost, .. }) = found {
            if let Err(e) = attach(HWND(hwnd as _), device as *mut c_void, v1, visual, this as usize, topmost) {
                log(&format!("composition: couldn't add Evi's layer: {e}"));
            }
        }
    }
    hr
}

/// Evi's own D3D11 device, for its pages' swap chains.
fn d3d() -> windows::core::Result<(ID3D11Device, IDXGIFactory2)> {
    kept(&D3D)
}

fn kept(place: &Mutex<Option<(ID3D11Device, IDXGIFactory2)>>) -> windows::core::Result<(ID3D11Device, IDXGIFactory2)> {
    let mut g = lock(place);
    if let Some(d) = g.as_ref() {
        return Ok(d.clone());
    }
    let made = unsafe { new_device()? };
    *g = Some(made.clone());
    Ok(made)
}

/// A D3D11 device one thread draws on. Another thread may make swap chains on it, but not draw:
/// Direct2D keeps its state on the device, and two threads' drawing mixes it up for good
pub(crate) unsafe fn new_device() -> windows::core::Result<(ID3D11Device, IDXGIFactory2)> {
    let create = |driver| -> windows::core::Result<Option<ID3D11Device>> {
        let mut dev = None;
        D3D11CreateDevice(
            None,
            driver,
            None,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut dev),
            None,
            None,
        )?;
        Ok(dev)
    };
    let made = create(D3D_DRIVER_TYPE_HARDWARE);
    // Only for tests: a build machine has no graphics card
    #[cfg(test)]
    let made = made.or_else(|_| create(D3D_DRIVER_TYPE_WARP));
    let dev: ID3D11Device = made?.unwrap();
    // Phoenix's UI thread makes swap chains on it, one of Evi's threads draws with it
    if let Ok(mt) = dev.cast::<ID3D11Multithread>() {
        let _ = mt.SetMultithreadProtected(true);
    }
    let dxgi: IDXGIDevice = dev.cast()?;
    let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
    Ok((dev, factory))
}

pub fn back_device() -> windows::core::Result<(ID3D11Device, IDXGIFactory2)> {
    kept(&BACK_D3D)
}

/// A swap chain for the wallpaper under one window, on the wallpaper's own device
pub unsafe fn back_chain(size: (u32, u32)) -> windows::core::Result<IDXGISwapChain1> {
    let (d3d, factory) = back_device()?;
    let chain = our_chain(&factory, &d3d, &layer_desc(size))?;
    state(|s| s.back_chains.push(chain.as_raw() as usize));
    hook_presents(chain.as_raw(), "Evi");
    Ok(chain)
}

/// One of them isn't used any more (its address may be one of Phoenix's next)
pub fn back_chain_gone(chain: &IDXGISwapChain1) {
    state(|s| s.back_chains.retain(|&c| c != chain.as_raw() as usize));
}

fn layer_desc(size: (u32, u32)) -> DXGI_SWAP_CHAIN_DESC1 {
    DXGI_SWAP_CHAIN_DESC1 {
        Width: size.0,
        Height: size.1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
        AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
        ..Default::default()
    }
}

pub fn client_size(hwnd: isize) -> (u32, u32) {
    let mut r = RECT::default();
    unsafe {
        let _ = GetClientRect(HWND(hwnd as _), &mut r);
    }
    ((r.right - r.left).max(1) as u32, (r.bottom - r.top).max(1) as u32)
}

/// Runs on Phoenix's UI thread, inside its SetRoot: adds Evi's visual as the root's last child.
unsafe fn attach(hwnd: HWND, device: *mut c_void, v1: bool, root: *mut c_void, target: usize, topmost: bool) -> Result<(), String> {
    let root_raw = root as usize;
    // Watch Phoenix's calls on its roots (shared vtable; the hooks only act on roots holding Evi)
    hook_vtable(root, VISUAL_ADD, add_visual as *const () as usize, &ORIG_ADD_VISUAL);
    hook_vtable(root, VISUAL_SET_CONTENT, set_content as *const () as usize, &ORIG_SET_CONTENT);
    hook_vtable(root, VISUAL_REMOVE_ALL, remove_all as *const () as usize, &ORIG_REMOVE_ALL);
    let root = IDCompositionVisual::from_raw_borrowed(&root).ok_or("no root")?.clone();
    // Phoenix set this target's root again (a new swap chain after a device loss): Evi's visual is
    // on the old root. Layers on the window's other target stay.
    let_go(target);
    let visual: IDCompositionVisual = if v1 {
        let dev = IDCompositionDevice::from_raw_borrowed(&device).ok_or("no device")?;
        dev.CreateVisual().map_err(|e| e.to_string())?
    } else {
        let unk = IUnknown::from_raw_borrowed(&device).ok_or("no device")?;
        let dev: IDCompositionDevice2 = unk.cast().map_err(|e| e.to_string())?;
        dev.CreateVisual().map_err(|e| e.to_string())?.cast().map_err(|e| e.to_string())?
    };
    let (d3d, factory) = d3d().map_err(|e| e.to_string())?;
    let size = client_size(hwnd.0 as isize);
    let swapchain = our_chain(&factory, &d3d, &layer_desc(size)).map_err(|e| e.to_string())?;
    // Swap chains share a vtable: Phoenix's Presents come through here too (IDXGISwapChain::Present
    // is slot 8, IDXGISwapChain1::Present1 slot 22)
    hook_presents(swapchain.as_raw(), "Evi");
    // No content until Evi has something to show (`show`): Windows has nothing of Evi's to compose
    // insertAbove FALSE with no reference = above every sibling (TRUE would put Evi under Phoenix)
    let add: AddVisualFn = std::mem::transmute(ORIG_ADD_VISUAL.load(Ordering::SeqCst));
    add(root.as_raw(), visual.as_raw(), false.into(), std::ptr::null_mut()).ok().map_err(|e| e.to_string())?;
    // The window's main target: the wallpaper's layer under everything (TRUE with no reference). It has no
    // content while no wallpaper is on, so Windows has nothing more to compose (backdrop.rs)
    if !topmost {
        let back: Result<(), String> = (|| {
            let bv: IDCompositionVisual = if v1 {
                IDCompositionDevice::from_raw_borrowed(&device).ok_or("no device")?.CreateVisual().map_err(|e| e.to_string())?
            } else {
                let unk = IUnknown::from_raw_borrowed(&device).ok_or("no device")?;
                let dev: IDCompositionDevice2 = unk.cast().map_err(|e| e.to_string())?;
                dev.CreateVisual().map_err(|e| e.to_string())?.cast().map_err(|e| e.to_string())?
            };
            let (on, own) = BACKDROP.replace((0, 0));
            let own = own as *mut c_void;
            let over = if on == root_raw { IDCompositionVisual::from_raw_borrowed(&own).cloned() } else { None };
            put_down(root.as_raw(), add, &bv, over.as_ref()).ok().map_err(|e| e.to_string())?;
            log(&format!("wallpaper: its layer is {} on window {:#x}", if over.is_some() { "above Phoenix's backdrop" } else { "under everything" }, hwnd.0 as usize));
            crate::backdrop::add(crate::backdrop::Back::new(hwnd.0 as isize, target, root_raw, bv, over, IUnknown::from_raw_borrowed(&device).ok_or("no device")?.clone(), v1));
            Ok(())
        })();
        if let Err(e) = back {
            log(&format!("wallpaper: no layer under Phoenix: {e}"));
        }
    }
    // Phoenix commits right after SetRoot too; committing here as well is harmless on its own thread
    if v1 {
        IDCompositionDevice::from_raw_borrowed(&device).unwrap().Commit().map_err(|e| e.to_string())?;
    } else {
        let unk = IUnknown::from_raw_borrowed(&device).unwrap();
        unk.cast::<IDCompositionDevice2>().map_err(|e| e.to_string())?.Commit().map_err(|e| e.to_string())?;
    }
    log(&format!("composition: Evi's layer is on window {:#x} target {target:#x} (topmost {topmost}, {}x{})", hwnd.0 as usize, size.0, size.1));
    let device = IUnknown::from_raw_borrowed(&device).ok_or("no device")?.clone();
    let layer = Layer { hwnd: hwnd.0 as isize, swapchain, size, target, topmost, visual, device, v1 };
    // In STATE first: the render thread draws on it as soon as it's in LAYERS
    state(|s| s.pages.push(layer.page(root_raw)));
    lock(&LAYERS).push(layer);
    crate::render::wake();
    Ok(())
}

/// A desktop device made through Evi's hook, as Phoenix's import leads to it
#[cfg(test)]
pub(crate) unsafe fn device_as_phoenix(dxgi: &IDXGIDevice) -> IDCompositionDesktopDevice {
    use windows::core::{s, w};
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    let f = GetProcAddress(LoadLibraryW(w!("dcomp.dll")).unwrap(), s!("DCompositionCreateDevice3")).unwrap();
    ORIG_CREATE3.store(f as usize, Ordering::SeqCst);
    let mut out = std::ptr::null_mut();
    create_device3(dxgi.as_raw(), &IDCompositionDesktopDevice::IID, &mut out).ok().unwrap();
    IDCompositionDesktopDevice::from_raw(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Draws into a composition surface as Phoenix does for its frames, with `before` in between
    pub(crate) fn draw_a_frame(before: impl FnOnce()) {
        unsafe {
            let (d3d, _) = new_device().unwrap();
            let dxgi: IDXGIDevice = d3d.cast().unwrap();
            let device: IDCompositionDesktopDevice = DCompositionCreateDevice3(&dxgi).unwrap();
            let surface = device.CreateSurface(8, 8, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_PREMULTIPLIED).unwrap();
            hook_end_draw(surface.as_raw());
            before();
            let mut at = windows::Win32::Foundation::POINT::default();
            let _target: ID3D11Texture2D = surface.BeginDraw(None, &mut at).unwrap();
            surface.EndDraw().unwrap();
        }
    }

    /// Two windows with a layer each, the first with one on its other target too. Their addresses are
    /// made up: this state isn't STATE, so nothing follows them
    fn three_layers() -> CompState {
        let mut s = CompState::new();
        for (n, hwnd) in [(1, 10), (2, 10), (3, 20)] {
            s.pages.push(Page { hwnd, target: n, root: 100 + n, visual: 200 + n, chain: 300 + n, device: 400, v1: false, on: true, leaving: None });
        }
        s
    }

    fn visuals(going: &[Going]) -> Vec<usize> {
        going.iter().map(|g| g.visual).collect()
    }

    #[test]
    fn a_page_goes_with_phoenixs_frame() {
        let (mut s, t) = (three_layers(), Instant::now());
        s.shown(202, false);
        assert!(!s.waiting());
        s.off_with_phoenix(10, t);
        assert!(s.waiting());
        assert_eq!(s.take_leaving(Duration::ZERO, t), [Going { visual: 201, device: 400, v1: false }], "not what's off, nor another window's");
        assert!(!s.waiting() && s.take_leaving(Duration::ZERO, t).is_empty(), "once");
        // Its visual's content is out
        s.shown(201, false);
        s.off_with_phoenix(10, t);
        assert!(!s.waiting(), "it's off already");
        assert_eq!(s.show(201, true, t), Show::PutOn);
    }

    #[test]
    fn a_late_frame_of_evis_doesnt_keep_a_page() {
        let (mut s, t) = (three_layers(), Instant::now());
        s.off_with_phoenix(10, t);
        assert_eq!(s.show(201, true, t + Duration::from_millis(20)), Show::Present);
        assert!(s.waiting(), "drawn before Evi heard");
        assert_eq!(s.show(201, true, t + STALE_FOR), Show::Present);
        assert_eq!(visuals(&s.take_leaving(Duration::ZERO, t + STALE_FOR)), [202], "it's wanted again");
    }

    #[test]
    fn a_page_queued_off_while_it_goes_can_come_back() {
        let (mut s, t) = (three_layers(), Instant::now());
        s.off_with_phoenix(20, t);
        // `take_off` has it, and Phoenix's thread queues it once more before its content is out
        assert_eq!(visuals(&s.take_leaving(Duration::ZERO, t)), [203]);
        s.off_with_phoenix(20, t);
        assert!(s.waiting());
        s.shown(203, false);
        assert!(!s.waiting(), "it's off: nothing is left to wait for");
        assert_eq!(s.show(203, true, t + STALE_FOR / 2), Show::PutOn, "not presented into a swap chain nothing shows");
    }

    #[test]
    fn evi_takes_a_page_off_when_phoenix_draws_nothing() {
        let (mut s, t) = (three_layers(), Instant::now());
        let soon = t + COMMIT_WAIT / 2;
        assert_eq!(s.show(203, false, t), Show::Keep);
        assert_eq!(s.show(203, false, soon), Show::Keep);
        assert!(s.take_leaving(COMMIT_WAIT, soon).is_empty() && s.waiting());
        assert_eq!(visuals(&s.take_leaving(COMMIT_WAIT, t + COMMIT_WAIT)), [203]);
        // The same from drawing
        assert_eq!(s.show(201, false, t), Show::Keep);
        assert_eq!(s.show(201, false, t + COMMIT_WAIT), Show::TakeOff);
        assert!(!s.waiting());
    }

    #[test]
    fn nothing_of_a_gone_layer_is_left() {
        let (mut s, t) = (three_layers(), Instant::now());
        s.back_chains.push(999);
        s.off_with_phoenix(10, t);
        s.forget(1);
        assert_eq!((s.evi_on(101), s.evi_on(102)), (None, Some(202)));
        assert!(!s.is_ours(301) && s.is_ours(302) && s.is_ours(999));
        assert_eq!(visuals(&s.take_leaving(Duration::ZERO, t)), [202], "its visual may be freed");
        assert_eq!((s.show(201, true, t), s.show(201, false, t)), (Show::Present, Show::Keep));
    }

    /// With real visuals, and the state in use elsewhere as Phoenix's thread asks: the page goes all the same
    #[test]
    fn a_page_goes_while_the_state_is_in_use() {
        unsafe {
            let (d3d, factory) = new_device().unwrap();
            let dxgi: IDXGIDevice = d3d.cast().unwrap();
            let desktop: IDCompositionDesktopDevice = DCompositionCreateDevice3(&dxgi).unwrap();
            let device: IDCompositionDevice2 = desktop.cast().unwrap();
            let visual: IDCompositionVisual = device.CreateVisual().unwrap().cast().unwrap();
            let swapchain = our_chain(&factory, &d3d, &layer_desc((8, 8))).unwrap();
            let (hwnd, target) = (-71, usize::MAX);
            let layer = Layer { hwnd, swapchain, size: (8, 8), target, topmost: false, visual, device: device.cast().unwrap(), v1: false };
            state(|s| s.pages.push(layer.page(usize::MAX)));
            // (CONTENT: another test's frame may be the one taking it off)
            let on = || {
                let _content = lock(&CONTENT);
                state(|s| s.pages.iter().find(|p| p.target == target).map(|p| p.on))
            };
            assert_eq!(on(), Some(false), "a new layer has nothing on it");
            assert!(layer.show(true));
            assert_eq!(on(), Some(true));

            let (held, holds) = std::sync::mpsc::channel();
            let busy = std::thread::spawn(move || {
                state(|_| {
                    held.send(()).unwrap();
                    std::thread::sleep(Duration::from_millis(50));
                })
            });
            holds.recv().unwrap();
            off_with_phoenix(hwnd);
            busy.join().unwrap();
            commit_changes(device.as_raw());
            assert_eq!(on(), Some(false));
            state(|s| s.forget(target));
        }
    }
}
