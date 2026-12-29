//! Evi's settings page as part of Phoenix's own frame.
//!
//! GPUI draws an app's own Direct3D 11 texture as it draws any picture (`GpuTexture`,
//! `Window::paint_gpu_texture`; Discord's clips editor and camera effects use it): in its place in
//! the frame, cut off, faded, moved and covered with everything around it. Evi's page is drawn on
//! Evi's thread (render.rs) into a texture shared between the two graphics devices. GPUI runs a job
//! of Evi's right before it draws, which copies the newest page into one lasting texture on GPUI's
//! device, and the page's element (page_body.rs) paints that one.
//!
//! A page drawn again shows in the next frame, and no thread waits for the other. Only a page that's
//! just been opened is waited for, right before the frame is drawn: it's there in the same frame as
//! the rest of Phoenix's switch to it (2-3 ms to draw, begun when Phoenix began the frame).
//!
//! A dialog over the page is a second picture, of the whole window. It's painted when everything
//! else in the frame has been (frame.rs's hook), so nothing of Phoenix's is over it.
//! (work/pages/surface/FINDINGS.md: what each function takes, and how it's known)

use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Duration;

use windows::core::{w, Interface};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{IDXGIKeyedMutex, IDXGIResource};
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, PostMessageW, RegisterWindowMessageW, SetTimer};

use crate::{log, scan::Image};

// ---- What Evi calls of Phoenix's -------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Addrs {
    /// `Window::paint_gpu_texture(window, &bounds, &radii, &GpuTexture)`, in logical px
    pub paint: usize,
    /// `push_job(window + registry, data, vtable)`: a boxed FnOnce, run before the frame is drawn
    pub push_job: usize,
    /// `GpuTexture::new(out, view, w, h)`: keeps the view
    pub new: usize,
    /// A job's context -> its device and context, or null
    pub d3d11: usize,
    pub registry: usize,
    /// The frame being built, in the Window
    pub scene: usize,
}

type PaintFn = unsafe extern "C" fn(*mut u8, *const [f32; 4], *const [f32; 4], *const Texture);
type PushFn = unsafe extern "C" fn(*mut u8, *const c_void, *const JobVt);
type NewFn = unsafe extern "C" fn(*mut Texture, *mut c_void, i32, i32) -> *mut Texture;
type D3d11Fn = unsafe extern "C" fn(*const c_void) -> *const [*mut c_void; 2];

static ADDRS: OnceLock<Addrs> = OnceLock::new();

unsafe fn bytes(from: usize, to: usize) -> &'static [u8] {
    std::slice::from_raw_parts(from as *const u8, to.saturating_sub(from))
}

/// The 32-bit numbers after each `pat` in a function
fn after(code: &[u8], pat: &[u8]) -> Vec<(usize, usize)> {
    let n = pat.len();
    (0..code.len().saturating_sub(n + 4)).filter(|&i| code[i..i + n] == *pat).map(|i| (i, u32::from_le_bytes(code[i + n..i + n + 4].try_into().unwrap()) as usize)).collect()
}

fn one(mut v: Vec<usize>, what: &str) -> Result<usize, String> {
    v.sort_unstable();
    v.dedup();
    match v[..] {
        [a] => Ok(a),
        _ => Err(format!("{what}: {} candidates", v.len())),
    }
}

/// Functions that load the text's address
fn text_users(img: &Image, text: &[u8]) -> Vec<usize> {
    let mut v: Vec<usize> = img.find_leas(&img.find_bytes_anywhere(text)).into_iter().filter_map(|l| img.function_start(l)).collect();
    v.sort_unstable();
    v.dedup();
    v
}

pub unsafe fn find(img: &Image) -> Result<Addrs, String> {
    let calls = |f: usize| crate::frame::calls_in(img, f);
    let code = |f: usize| img.function_bounds(f).map_or(&[][..], |(s, e)| bytes(s, e));

    // mana_gpui's texture element: paints its texture, then pushes the job that draws it. Both use
    // the same place in the Window, which says they're the two
    let locs: Vec<usize> = img.panic_locations(b"\\gpu_texture.rs").into_iter().map(|l| l.0).collect();
    let mut users: Vec<usize> = img.find_leas(&locs).into_iter().filter_map(|l| img.function_start(l)).collect();
    users.sort_unstable();
    users.dedup();
    let mut found: Vec<(usize, usize, usize)> = Vec::new();
    for f in users {
        let c = code(f);
        if c.len() > 0x400 {
            continue;
        }
        let made = calls(f);
        let Some(&(_, paint)) = made.first() else { continue };
        // paint: `lea rdx,[rcx+registry]` near its start
        let p = code(paint);
        let takes: Vec<usize> = after(&p[..p.len().min(0x180)], &[0x48, 0x8d, 0x91]).into_iter().map(|x| x.1).collect();
        // here: `add rsi,registry; .. mov rcx,rsi; .. call push_job`
        for (at, registry) in after(c, &[0x48, 0x81, 0xc6]) {
            if !takes.contains(&registry) {
                continue;
            }
            if let Some(&(site, push)) = made.iter().find(|m| m.0 > f + at) {
                if site - (f + at) < 0x40 && push != paint {
                    found.push((paint, push, registry));
                }
            }
        }
    }
    found.sort_unstable();
    found.dedup();
    let [(paint, push_job, registry)] = found[..] else { return Err(format!("GPUI's texture painting: {} candidates", found.len())) };
    // The frame's scene: added to the Window before the texture goes into it (`add rbx,scene`)
    let p = code(paint);
    let scene = one(after(p, &[0x48, 0x81, 0xc3]).into_iter().map(|x| x.1).filter(|&o| o < 0x10000 && o < registry).collect(), "the frame in the window")?;

    // Makes a GpuTexture: numbers it (`lock xadd`), with the top bit set
    let news = text_users(img, b"CreateShaderResourceView returned no view")
        .into_iter()
        .flat_map(calls)
        .map(|c| c.1)
        .filter(|&f| {
            let c = code(f);
            let has = |pat: &[u8]| c.windows(pat.len()).any(|w| w == pat);
            c.len() < 0x140 && has(&[0x0f, 0xc1]) && has(&[0, 0, 0, 0x80]) && has(&[0xb9, 0x18, 0, 0, 0, 0xba, 8, 0, 0, 0]) && has(&[0x43, 0x1c, 1, 0, 0, 0]) && has(&[0x89, 0x7b, 0x10]) && has(&[0x89, 0x73, 0x14])
        })
        .collect();
    let new = one(news, "making a GPUI texture")?;

    // A job's context as Direct3D 11's: `(&dyn Any).downcast_ref()`
    let d3d11 = text_users(img, b"the window renderer isn't Direct3D 11")
        .into_iter()
        .flat_map(calls)
        .map(|c| c.1)
        .filter(|&f| {
            let c = code(f);
            c.len() < 0x60 && c.windows(11).any(|w| w == [0x48, 0x8b, 0x31, 0x48, 0x8b, 0x41, 0x08, 0x48, 0x8b, 0x40, 0x18])
        })
        .collect();
    let d3d11 = one(d3d11, "a GPUI job's device")?;
    Ok(Addrs { paint, push_job, new, d3d11, registry, scene })
}

// ---- Should it ever crash Discord --------------------------------------------------------------------

/// Written down while a page is first shown in the frame, and gone once that went well: what's left
/// of it says Discord closed right then. Twice in a row with the same Evi and Phoenix, and pages go
/// over the frame again (the starter only guards against crashes right after Discord starts)
struct Fuse {
    file: std::path::PathBuf,
    key: String,
}
static FUSE: OnceLock<Fuse> = OnceLock::new();
/// Shown this long, a page went well
const WENT_WELL: Duration = Duration::from_secs(5);

impl Fuse {
    fn times(&self) -> u32 {
        let said = std::fs::read_to_string(&self.file).unwrap_or_default();
        said.strip_prefix(self.key.as_str()).and_then(|n| n.trim().parse().ok()).unwrap_or(0)
    }
    fn blown(&self) -> bool {
        self.times() >= 2
    }
    fn light(&self) {
        let _ = std::fs::write(&self.file, format!("{} {}", self.key, self.times() + 1));
    }
    fn out(&self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

/// Phoenix is about to get Evi's element, or a dialog, for the first time this run
pub fn first_try(which: Which) {
    static ONCE: [std::sync::Once; 2] = [std::sync::Once::new(), std::sync::Once::new()];
    ONCE[which as usize].call_once(|| {
        if let Some(f) = FUSE.get() {
            f.light();
            let _ = std::thread::Builder::new().name("evi fuse".into()).spawn(|| {
                std::thread::sleep(WENT_WELL);
                FUSE.get().unwrap().out();
            });
        }
    });
}

/// This page goes in the frame. (Dialogs and pop-ups are drawn over it, on Evi's own layer)
pub fn shows(page: &str) -> bool {
    crate::pages::PAGES.iter().any(|p| p.1 == page) && on()
}

pub fn install(img: &Image) -> Result<(), String> {
    if let Some(dir) = crate::own_dir() {
        let f = FUSE.get_or_init(|| Fuse { file: dir.join("page-in-frame.txt"), key: format!("{} {} {:016x}", env!("CARGO_PKG_VERSION"), env!("EVI_BUILD"), img.id) });
        if f.blown() {
            return Err("Discord closed twice while showing one".into());
        }
    }
    let a = unsafe { find(img)? };
    crate::page_element::install(img);
    log(&format!("pages: can be part of GPUI's frame ({})", said(img, &a)));
    let _ = ADDRS.set(a);
    Ok(())
}

pub fn said(img: &Image, a: &Addrs) -> String {
    format!("paint {:#x}, job {:#x}, new {:#x}, device {:#x}; registry +{:#x}, scene +{:#x}", a.paint - img.base, a.push_job - img.base, a.new - img.base, a.d3d11 - img.base, a.registry, a.scene)
}

/// Something didn't go as it should: pages are drawn over the frame as before, for good
static OFF: AtomicBool = AtomicBool::new(false);

pub fn off(why: &str) {
    if !OFF.swap(true, Ordering::AcqRel) {
        log(&format!("pages: not part of GPUI's frame any more: {why}"));
        crate::render::wake();
    }
}

/// Evi's pages can go in the frame
pub fn on() -> bool {
    ADDRS.get().is_some() && !OFF.load(Ordering::Acquire) && crate::page_element::ready()
}

// ---- Evi's side: its render thread ------------------------------------------------------------------

/// The page as last finished, for the job to copy
#[derive(Clone, Copy, Default)]
struct Ready {
    /// The shared texture, as the other device opens it; another one, another number
    handle: usize,
    made: u64,
    size: (u32, u32),
    /// Up by one with every page drawn
    drawn: u64,
    page: &'static str,
}
/// Evi's two pictures: the page, and what's over it
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Which {
    Page,
    Over,
}
static READY: [Mutex<Option<Ready>>; 2] = [Mutex::new(None), Mutex::new(None)];
static READY_CV: Condvar = Condvar::new();
/// The one "page" of the picture over the page
const DIALOG: &str = "dialog";

/// What Evi's thread draws a page into
pub struct Canvas {
    pub texture: ID3D11Texture2D,
    pub size: (u32, u32),
    ctx: ID3D11DeviceContext,
    shared: ID3D11Texture2D,
    lock: IDXGIKeyedMutex,
    ready: Ready,
    which: Which,
}

fn desc(size: (u32, u32), bind: D3D11_BIND_FLAG, misc: D3D11_RESOURCE_MISC_FLAG) -> D3D11_TEXTURE2D_DESC {
    D3D11_TEXTURE2D_DESC {
        Width: size.0,
        Height: size.1,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: misc.0 as u32,
    }
}

fn texture(dev: &ID3D11Device, d: &D3D11_TEXTURE2D_DESC) -> windows::core::Result<ID3D11Texture2D> {
    let mut t = None;
    unsafe { dev.CreateTexture2D(d, None, Some(&mut t))? };
    t.ok_or_else(windows::core::Error::from_win32)
}

/// AcquireSync, telling "not now" from "yours" (both are successes to `windows`)
unsafe fn acquire(m: &IDXGIKeyedMutex, ms: u32) -> bool {
    const ABANDONED: i32 = 0x80;
    let r = (Interface::vtable(m).AcquireSync)(m.as_raw(), 0, ms).0;
    r == 0 || r == ABANDONED
}

impl Canvas {
    pub fn new(dev: &ID3D11Device, size: (u32, u32), which: Which) -> windows::core::Result<Canvas> {
        static MADE: AtomicUsize = AtomicUsize::new(0);
        unsafe {
            let texture = texture(dev, &desc(size, D3D11_BIND_RENDER_TARGET, D3D11_RESOURCE_MISC_FLAG(0)))?;
            let shared = self::texture(dev, &desc(size, D3D11_BIND_FLAG(D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0), D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX))?;
            let handle = shared.cast::<IDXGIResource>()?.GetSharedHandle()?.0 as usize;
            let made = MADE.fetch_add(1, Ordering::Relaxed) as u64 + 1;
            Ok(Canvas { ctx: dev.GetImmediateContext()?, lock: shared.cast()?, texture, shared, size, ready: Ready { handle, made, size, drawn: 0, page: "" }, which })
        }
    }

    /// The page in `texture` is finished: the next frame shows it. Its number, for `wait_shown`
    pub fn publish(&mut self, page: &'static str) -> u64 {
        unsafe {
            // (GPUI's side only ever holds it for one copy)
            if !acquire(&self.lock, 100) {
                off("the shared texture stayed locked");
                return 0;
            }
            self.ctx.CopyResource(&self.shared, &self.texture);
            let _ = self.lock.ReleaseSync(0);
            self.ctx.Flush();
        }
        self.ready.drawn += 1;
        self.ready.page = page;
        *crate::lock(&READY[self.which as usize]) = Some(self.ready);
        READY_CV.notify_all();
        ask();
        self.ready.drawn
    }

    /// The dialog in `texture` is finished
    pub fn publish_over(&mut self) {
        self.publish(DIALOG);
    }
}

/// The page last copied for GPUI, by its number, and the one Phoenix last opened
static COPIED: Mutex<(u64, &'static str)> = Mutex::new((0, ""));
static COPIED_CV: Condvar = Condvar::new();

/// Until GPUI has taken page `drawn` (or `most` has passed): Evi draws no more pages than are shown.
/// Not once another page is open: the frame showing that one is waiting for it
pub fn wait_shown(drawn: u64, page: &'static str, most: Duration) {
    let g = crate::lock(&COPIED);
    let _ = COPIED_CV.wait_timeout_while(g, most, |c| c.0 != drawn && c.1 == page && on()).unwrap_or_else(|e| e.into_inner());
}

/// Phoenix opens this page ("" for one of its own), on its UI thread, before it builds the frame
pub fn opens(page: &'static str) {
    if std::mem::replace(&mut crate::lock(&COPIED).1, page) != page {
        COPIED_CV.notify_all();
    }
}

// ---- Asking Phoenix for a frame: a message to its window, answered on its UI thread ----------------------

static ASKED: AtomicBool = AtomicBool::new(false);
static REDRAW: AtomicBool = AtomicBool::new(false);
static LET_GO: [AtomicBool; 2] = [AtomicBool::new(false), AtomicBool::new(false)];
/// How often Evi's element was painted, whether it had a page to show or not
static PAINTS: AtomicUsize = AtomicUsize::new(0);

pub fn paints() -> usize {
    PAINTS.load(Ordering::Acquire)
}

/// The GPUI window a frame's scene is in
pub fn window_of(scene: usize) -> Option<usize> {
    ADDRS.get().map(|a| scene.wrapping_sub(a.scene))
}

fn message() -> u32 {
    static M: OnceLock<u32> = OnceLock::new();
    *M.get_or_init(|| unsafe { RegisterWindowMessageW(w!("EviPageInFrame")) })
}

/// Phoenix draws the view Evi's page is in again (any thread, never waits)
fn ask() {
    REDRAW.store(true, Ordering::Release);
    send();
}

pub(crate) fn send() {
    if ASKED.swap(true, Ordering::AcqRel) {
        return;
    }
    let sent = crate::pages::main_hwnd().is_some_and(|h| unsafe { PostMessageW(HWND(h as _), message(), WPARAM(0), LPARAM(0)) }.is_ok());
    if !sent {
        ASKED.store(false, Ordering::Release);
    }
}

/// No page (or dialog) of Evi's is open: GPUI's side needs no texture for it
pub fn let_go(which: Which) {
    LET_GO[which as usize].store(true, Ordering::Release);
    send();
}

/// Evi's thread draws no more, for good: neither of its pictures stays in Phoenix's frames
pub(crate) fn stop(why: &str) {
    over_off(why);
    off(why);
    let_go(Which::Over);
    let_go(Which::Page);
    ask();
}

// ---- What's over the page --------------------------------------------------------------------------------

/// Dialogs went back to Evi's own layer, for good
static OVER_OFF: AtomicBool = AtomicBool::new(false);
static OVER_PAINTS: AtomicUsize = AtomicUsize::new(0);

/// A dialog over a page in the frame can be in the frame too
pub fn over_on() -> bool {
    on() && !OVER_OFF.load(Ordering::Acquire) && crate::frame::hooked()
}

pub fn over_off(why: &str) {
    if !OVER_OFF.swap(true, Ordering::AcqRel) {
        log(&format!("pages: dialogs aren't part of GPUI's frame any more: {why}"));
        over_gone();
        crate::render::wake();
    }
}

/// How often a dialog was painted
pub fn over_paints() -> usize {
    OVER_PAINTS.load(Ordering::Acquire)
}

/// No dialog is open: gone with the next frame
pub fn over_gone() {
    if crate::lock(&READY[Which::Over as usize]).take().is_some() {
        ask();
    }
}

/// A frame of Phoenix's is complete but for being sorted (frame.rs, its UI thread): Evi's dialog
/// goes over all of it, when this is the window its page is in
pub unsafe fn paint_over(scene: *mut u8, scale: f32) {
    let Some(a) = ADDRS.get().filter(|_| over_on()) else { return };
    let Some(ready) = crate::try_lock(&READY[Which::Over as usize]).and_then(|r| *r) else { return };
    let window = (scene as usize).wrapping_sub(a.scene);
    if window != crate::page_element::window() || !(0.25..=8.0).contains(&scale) {
        return;
    }
    first_try(Which::Over);
    if put(a, Which::Over, window as *mut u8, [0.0; 2], ready.size, scale, DIALOG) && OVER_PAINTS.fetch_add(1, Ordering::AcqRel) == 0 {
        log("pages: Evi's dialog is part of GPUI's frame");
    }
}

/// Evi's window procedure: whether this message was Evi's own
pub unsafe fn answer(hwnd: HWND, msg: u32) -> bool {
    if msg != message() || msg == 0 {
        return false;
    }
    ASKED.store(false, Ordering::Release);
    for which in [Which::Page, Which::Over] {
        if LET_GO[which as usize].swap(false, Ordering::AcqRel) {
            if which == Which::Page {
                PAINTED.set("");
            }
            KEPT.with(|k| {
                if let Ok(mut k) = k[which as usize].try_borrow_mut() {
                    *k = None;
                }
            });
        }
    }
    if REDRAW.swap(false, Ordering::AcqRel) && !crate::page_element::redraw(hwnd) {
        // GPUI is busy further up: once more in a moment
        SetTimer(hwnd, TIMER, 15, Some(later));
    }
    crate::redraw::answer(hwnd);
    crate::native_ui::compose::answer(hwnd);
    true
}
const TIMER: usize = 0x4576_6950;

unsafe extern "system" fn later(hwnd: HWND, _: u32, id: usize, _: u32) {
    let _ = KillTimer(hwnd, id);
    ask();
}

impl Drop for Canvas {
    fn drop(&mut self) {
        let mut r = crate::lock(&READY[self.which as usize]);
        if r.is_some_and(|r| r.made == self.ready.made) {
            *r = None;
        }
    }
}

// ---- GPUI's side: its UI thread, while it builds and draws a frame -------------------------------------

/// GPUI's GpuTexture (0x20 bytes): an `Arc<dyn Any>` of the view, its size and its id
#[repr(C)]
#[derive(Clone, Copy)]
struct Texture {
    /// strong, weak, the view
    arc: *mut [usize; 3],
    vtable: usize,
    w: i32,
    h: i32,
    id: u32,
    kind: u32,
}

#[repr(C)]
struct JobVt {
    drop: usize,
    size: usize,
    align: usize,
    call: unsafe extern "C" fn(*const c_void, *const c_void),
}
/// (nothing in the box: size 0, so nothing is freed)
static JOBS: [JobVt; 2] = [JobVt { drop: 0, size: 0, align: 1, call: job_page }, JobVt { drop: 0, size: 0, align: 1, call: job_over }];

/// The shared texture, opened on GPUI's device
struct Opened {
    made: u64,
    texture: ID3D11Texture2D,
    lock: IDXGIKeyedMutex,
}

/// The lasting texture on GPUI's device
struct Kept {
    dev: ID3D11Device,
    texture: ID3D11Texture2D,
    gpui: Texture,
    size: (u32, u32),
    opened: Option<Opened>,
    /// The `Ready` it holds
    made: u64,
    drawn: u64,
    page: &'static str,
}
thread_local! {
    static KEPT: [std::cell::RefCell<Option<Kept>>; 2] = const { [std::cell::RefCell::new(None), std::cell::RefCell::new(None)] };
    /// GPUI's device as its last job said, for a texture that has to be there before the next one
    static DEVICE: std::cell::RefCell<Option<ID3D11Device>> = const { std::cell::RefCell::new(None) };
    /// The page the frame being built paints
    static PAINTED: std::cell::Cell<&'static str> = const { std::cell::Cell::new("") };
    /// ... for the first time since it was opened: only that frame waits for it, whatever happens
    static FIRST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl Kept {
    unsafe fn new(dev: &ID3D11Device, size: (u32, u32), make: impl FnOnce(ID3D11ShaderResourceView, (u32, u32)) -> Option<Texture>) -> Result<Kept, String> {
        let e = |e: windows::core::Error| format!("no texture on GPUI's device: {e}");
        let bind = D3D11_BIND_FLAG(D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0);
        let t = texture(dev, &desc(size, bind, D3D11_RESOURCE_MISC_FLAG(0))).map_err(e)?;
        let mut view = None;
        dev.CreateShaderResourceView(&t, None, Some(&mut view)).map_err(e)?;
        let gpui = make(view.ok_or("no view")?, size).ok_or("GPUI's texture isn't as Evi knows it")?;
        Ok(Kept { dev: dev.clone(), texture: t, gpui, size, opened: None, made: 0, drawn: 0, page: "" })
    }

    /// Nothing in it: another page's picture never shows
    unsafe fn blank(&mut self, ctx: &ID3D11DeviceContext) {
        let mut v = None;
        if self.dev.CreateRenderTargetView(&self.texture, None, Some(&mut v)).is_ok() {
            if let Some(v) = v {
                ctx.ClearRenderTargetView(&v, &[0.0; 4]);
            }
        }
        (self.made, self.drawn, self.page) = (0, 0, "");
    }
}

/// GPUI's own texture around a view
unsafe fn gpui_texture(a: &Addrs, view: ID3D11ShaderResourceView, size: (u32, u32)) -> Option<Texture> {
    let new: NewFn = std::mem::transmute(a.new);
    let mut t = std::mem::MaybeUninit::<Texture>::zeroed();
    new(t.as_mut_ptr(), view.into_raw(), size.0 as i32, size.1 as i32);
    let t = t.assume_init();
    let good = !t.arc.is_null() && (*t.arc)[0] == 1 && (t.w, t.h) == (size.0 as i32, size.1 as i32) && t.kind == 1 && t.id >> 31 == 1;
    good.then_some(t)
}

impl Drop for Kept {
    fn drop(&mut self) {
        // Frames still showing it hold it too: then theirs is the last, and frees it as GPUI does.
        // If not, the view goes, and the 24 bytes stay (they're from Phoenix's allocator)
        unsafe {
            let arc = &mut *self.gpui.arc;
            let strong = &*(&arc[0] as *const usize as *const AtomicUsize);
            if strong.load(Ordering::Acquire) > 1 {
                strong.fetch_sub(1, Ordering::AcqRel);
            } else {
                drop(ID3D11ShaderResourceView::from_raw(arc[2] as *mut c_void));
            }
        }
    }
}

/// The page's element is painted at `corner` (logical px, `scale` to a device px), `size` device px
/// large, in `window`: Evi's page goes there, pixel for pixel. Whether there was one to show
pub unsafe fn paint(window: *mut u8, corner: [f32; 2], size: (u32, u32), scale: f32, page: &'static str) -> bool {
    PAINTS.fetch_add(1, Ordering::AcqRel);
    let Some(a) = ADDRS.get().filter(|_| on()) else { return false };
    if PAINTED.replace(page) != page {
        FIRST.set(true);
    }
    put(a, Which::Page, window, corner, size, scale, page)
}

unsafe fn put(a: &Addrs, which: Which, window: *mut u8, corner: [f32; 2], size: (u32, u32), scale: f32, page: &str) -> bool {
    // (Evi's thread only holds it to put a few numbers in)
    let ready = crate::try_lock(&READY[which as usize]).and_then(|r| *r);
    KEPT.with(|k| {
        let Ok(mut k) = k[which as usize].try_borrow_mut() else { return false };
        let mut newer = ready.is_some_and(|r| k.as_ref().is_none_or(|k| (k.made, k.drawn) != (r.made, r.drawn)));
        if k.as_ref().is_none_or(|k| k.page != page) {
            // Just opened: painted all the same, as the job has it in the texture before the frame
            // is drawn (or nothing). So the texture has to be there, in its size
            if k.as_ref().is_none_or(|k| k.size != size) {
                *k = DEVICE.with_borrow(|d| d.as_ref().and_then(|d| Kept::new(d, size, |v, s| gpui_texture(a, v, s)).ok()));
            }
            newer |= k.is_some();
        }
        if newer {
            let push: PushFn = std::mem::transmute(a.push_job);
            push(window.add(a.registry), std::ptr::without_provenance(1), &JOBS[which as usize]);
        }
        let Some(k) = k.as_ref() else { return false };
        let on_px = |v: f32| (v * scale).round() / scale;
        let bounds = [on_px(corner[0]), on_px(corner[1]), k.size.0 as f32 / scale, k.size.1 as f32 / scale];
        let paint: PaintFn = std::mem::transmute(a.paint);
        paint(window, &bounds, &[0.0; 4], &k.gpui);
        true
    })
}

/// How long a frame waits for a page that's just been opened: a page's first drawing at its slowest
const OPENS_WITHIN: Duration = Duration::from_millis(16);

/// The page as last drawn, once it's `page`: waited for when that's on its way
fn once_drawn(ready: &Mutex<Option<Ready>>, cv: &Condvar, page: &str, most: Duration) -> Option<Ready> {
    let g = cv.wait_timeout_while(crate::lock(ready), most, |r| r.is_none_or(|r| r.page != page)).unwrap_or_else(|e| e.into_inner()).0;
    g.filter(|r| r.page == page)
}

unsafe extern "C" fn job_page(_: *const c_void, cx: *const c_void) {
    job(cx, Which::Page);
}

unsafe extern "C" fn job_over(_: *const c_void, cx: *const c_void) {
    job(cx, Which::Over);
}

unsafe fn job(cx: *const c_void, which: Which) {
    if catch_unwind(AssertUnwindSafe(|| copy_newest(cx, which))).is_err() {
        off("its job panicked");
    }
}

unsafe fn copy_newest(cx: *const c_void, which: Which) {
    let Some(a) = ADDRS.get().filter(|_| on()) else { return };
    let d3d11: D3d11Fn = std::mem::transmute(a.d3d11);
    let both = d3d11(cx);
    if both.is_null() {
        return off("Phoenix doesn't draw with Direct3D 11");
    }
    let [dev, ctx] = *both;
    let (Some(dev), Some(ctx)) = (ID3D11Device::from_raw_borrowed(&dev), ID3D11DeviceContext::from_raw_borrowed(&ctx)) else { return off("no device") };
    // (each says itself what it is, before anything is asked of it)
    if dev.cast::<ID3D11Device>().is_err() || ctx.cast::<ID3D11DeviceContext>().is_err() {
        return off("GPUI's device isn't where Evi knows it");
    }
    DEVICE.with_borrow_mut(|d| {
        if d.as_ref() != Some(dev) {
            *d = Some(dev.clone());
        }
    });
    let of_page = which == Which::Page;
    let page = if of_page { PAINTED.get() } else { DIALOG };
    let shown = KEPT.with(|k| {
        let k = &mut *k[which as usize].borrow_mut();
        // (`paint` made its texture: it's painted in this frame, whatever is in it)
        let opens = k.as_ref().is_some_and(|k| k.page != page);
        let began = std::time::Instant::now();
        let first = of_page && FIRST.take();
        let ready = once_drawn(&READY[which as usize], &READY_CV, page, if opens && first { OPENS_WITHIN } else { Duration::ZERO });
        if let Some(k) = k.as_mut().filter(|k| opens && ready.is_none_or(|r| r.size != k.size)) {
            k.blank(ctx);
        }
        if let Some(ready) = ready {
            match bring(k, dev, ctx, ready, |v, s| gpui_texture(a, v, s)) {
                Ok(true) => ask(),
                Ok(false) => {}
                Err(e) => off(&e),
            }
        }
        if opens && first {
            said_open(page, k.as_ref().is_some_and(|k| k.page == page), began.elapsed());
        }
        k.as_ref().map_or(0, |k| k.drawn)
    });
    if of_page {
        crate::lock(&COPIED).0 = shown;
        COPIED_CV.notify_all();
    }
}

/// Whether pages open in the frame that opens them: the first few of a run, and every one that didn't
fn said_open(page: &str, there: bool, waited: Duration) {
    static SAID: AtomicUsize = AtomicUsize::new(0);
    let ms = waited.as_secs_f32() * 1000.0;
    if !there {
        log(&format!("pages: {page} wasn't drawn when Phoenix's frame was ({ms:.1} ms waited): in the next one"));
    } else if SAID.fetch_add(1, Ordering::Relaxed) < 40 {
        log(&format!("pages: {page} opened in Phoenix's own frame ({ms:.1} ms waited)"));
    }
}

/// Copies the newest page into the lasting texture, made or made again where it has to be. Whether
/// another frame is needed: for a new texture, which only the next one can paint, or a page that
/// was just being drawn
unsafe fn bring(kept: &mut Option<Kept>, dev: &ID3D11Device, ctx: &ID3D11DeviceContext, ready: Ready, make: impl FnOnce(ID3D11ShaderResourceView, (u32, u32)) -> Option<Texture>) -> Result<bool, String> {
    let mut again = false;
    if kept.as_ref().is_none_or(|k| k.dev != *dev || k.size != ready.size) {
        *kept = Some(Kept::new(dev, ready.size, make)?);
        again = true;
    }
    let k = kept.as_mut().unwrap();
    if k.opened.as_ref().is_none_or(|o| o.made != ready.made) {
        let mut t: Option<ID3D11Texture2D> = None;
        // (another graphics card than Evi's can't open it)
        dev.OpenSharedResource(HANDLE(ready.handle as *mut c_void), &mut t).map_err(|e| format!("GPUI's device can't open Evi's texture: {e}"))?;
        let t = t.ok_or("GPUI's device opened nothing")?;
        k.opened = Some(Opened { made: ready.made, lock: t.cast().map_err(|e| format!("no lock: {e}"))?, texture: t });
    }
    let o = k.opened.as_ref().unwrap();
    // (another page's picture must not stay for a frame: Evi's thread holds it for one copy at most)
    if !acquire(&o.lock, if k.page == ready.page { 0 } else { 3 }) {
        if k.page != ready.page {
            k.blank(ctx);
        }
        return Ok(true);
    }
    ctx.CopyResource(&k.texture, &o.texture);
    let _ = o.lock.ReleaseSync(0);
    (k.made, k.drawn) = (ready.made, ready.drawn);
    k.page = ready.page;
    Ok(again)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_crashes_in_a_row_put_pages_back_over_the_frame() {
        let file = std::env::temp_dir().join(format!("evi-fuse-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let f = |key: &str| Fuse { file: file.clone(), key: key.into() };
        let now = f("0.4.0 abc 12");
        assert!(!now.blown());
        now.light();
        assert!(!now.blown(), "closing Discord once is nothing");
        now.light();
        assert!(now.blown());
        // Another Evi or Phoenix tries again, and a page that went well clears it
        assert!(!f("0.4.1 abc 12").blown());
        now.out();
        assert!(!now.blown());
    }

    #[test]
    fn a_page_just_opened_is_waited_for_and_no_other() {
        static R: Mutex<Option<Ready>> = Mutex::new(None);
        static CV: Condvar = Condvar::new();
        let put = |page, drawn| {
            *R.lock().unwrap() = Some(Ready { page, drawn, ..Default::default() });
            CV.notify_all();
        };
        // Another page's picture isn't this one's, and the wait has an end
        put("general", 1);
        let t = std::time::Instant::now();
        assert!(once_drawn(&R, &CV, "themes", Duration::from_millis(20)).is_none());
        assert!(t.elapsed() >= Duration::from_millis(15));
        // Drawn meanwhile: there at once
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(20));
                put("themes", 2);
            });
            assert_eq!(once_drawn(&R, &CV, "themes", Duration::from_secs(20)).map(|r| r.drawn), Some(2));
        });
        assert!(t.elapsed() < Duration::from_secs(10));
        // There already: no wait
        assert!(once_drawn(&R, &CV, "themes", Duration::ZERO).is_some());
    }

    #[test]
    fn nothing_stays_in_the_frame_once_evis_thread_stops() {
        /// As it was for the other tests, however this one ends
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                for flag in [&OFF, &OVER_OFF, &REDRAW, &ASKED, &LET_GO[0], &LET_GO[1]] {
                    flag.store(false, Ordering::Release);
                }
                *crate::lock(&READY[Which::Over as usize]) = None;
            }
        }
        drop(Reset);
        let _reset = Reset;
        *crate::lock(&READY[Which::Over as usize]) = Some(Ready { page: DIALOG, drawn: 1, ..Default::default() });
        stop("a test");
        assert!(OFF.load(Ordering::Acquire) && OVER_OFF.load(Ordering::Acquire));
        for which in [Which::Page, Which::Over] {
            assert!(LET_GO[which as usize].load(Ordering::Acquire), "{which:?}'s texture is let go of");
        }
        assert!(REDRAW.load(Ordering::Acquire), "Phoenix draws a frame without it");
        assert!(crate::lock(&READY[Which::Over as usize]).is_none());
    }

    unsafe fn first_pixel(dev: &ID3D11Device, t: &ID3D11Texture2D) -> [u8; 4] {
        let mut d = D3D11_TEXTURE2D_DESC::default();
        t.GetDesc(&mut d);
        (d.Usage, d.BindFlags, d.MiscFlags, d.CPUAccessFlags) = (D3D11_USAGE_STAGING, 0, 0, D3D11_CPU_ACCESS_READ.0 as u32);
        let copy = texture(dev, &d).unwrap();
        let ctx = dev.GetImmediateContext().unwrap();
        ctx.CopyResource(&copy, t);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
        let p = *(m.pData as *const [u8; 4]);
        ctx.Unmap(&copy, 0);
        p
    }

    unsafe fn paint_all(dev: &ID3D11Device, t: &ID3D11Texture2D, c: [f32; 4]) {
        let mut v = None;
        dev.CreateRenderTargetView(t, None, Some(&mut v)).unwrap();
        dev.GetImmediateContext().unwrap().ClearRenderTargetView(&v.unwrap(), &c);
    }

    /// Two devices, as in Phoenix: what Evi's thread draws arrives on the other, resized too, and a
    /// page being drawn is left for the next frame
    #[test]
    fn a_page_gets_to_gpuis_device() {
        unsafe {
            let (evi, _) = crate::comp::new_device().unwrap();
            let (gpui, _) = crate::comp::new_device().unwrap();
            let ctx = gpui.GetImmediateContext().unwrap();
            let make = |view: ID3D11ShaderResourceView, size: (u32, u32)| {
                let arc = Box::into_raw(Box::new([1usize, 1, view.into_raw() as usize]));
                Some(Texture { arc, vtable: 0, w: size.0 as i32, h: size.1 as i32, id: 1 << 31, kind: 1 })
            };
            let mut kept = None;
            let mut canvas = Canvas::new(&evi, (64, 40), Which::Page).unwrap();
            paint_all(&evi, &canvas.texture, [1.0, 0.0, 0.0, 1.0]);
            canvas.publish("themes");
            // A new texture: it's painted from the next frame on
            assert!(bring(&mut kept, &gpui, &ctx, canvas.ready, make).unwrap());
            assert_eq!(first_pixel(&gpui, &kept.as_ref().unwrap().texture), [0, 0, 255, 255]);
            assert_eq!(kept.as_ref().unwrap().page, "themes");
            let same = kept.as_ref().unwrap().gpui.arc;
            // The same page drawn again shows in the frame at hand, in the same texture
            paint_all(&evi, &canvas.texture, [0.0, 1.0, 0.0, 1.0]);
            canvas.publish("themes");
            assert!(!bring(&mut kept, &gpui, &ctx, canvas.ready, make).unwrap());
            assert_eq!(first_pixel(&gpui, &kept.as_ref().unwrap().texture), [0, 255, 0, 255]);
            assert_eq!(kept.as_ref().unwrap().gpui.arc, same);
            // Evi's thread has it: the picture stays, and another frame is asked for
            assert!(acquire(&canvas.lock, 0));
            let was = kept.as_ref().unwrap().drawn;
            assert!(bring(&mut kept, &gpui, &ctx, Ready { drawn: 9, ..canvas.ready }, make).unwrap());
            assert_eq!(kept.as_ref().unwrap().drawn, was);
            canvas.lock.ReleaseSync(0).unwrap();
            // Another page goes into the same texture, for the frame at hand
            paint_all(&evi, &canvas.texture, [1.0, 1.0, 1.0, 1.0]);
            canvas.publish("general");
            assert!(!bring(&mut kept, &gpui, &ctx, canvas.ready, make).unwrap());
            assert_eq!((kept.as_ref().unwrap().page, kept.as_ref().unwrap().gpui.arc), ("general", same));
            assert_eq!(first_pixel(&gpui, &kept.as_ref().unwrap().texture), [255; 4]);
            // One that isn't drawn in time shows nothing, not the page before it
            assert!(acquire(&canvas.lock, 0));
            assert!(bring(&mut kept, &gpui, &ctx, Ready { drawn: 9, page: "plugins", ..canvas.ready }, make).unwrap());
            canvas.lock.ReleaseSync(0).unwrap();
            assert_eq!(first_pixel(&gpui, &kept.as_ref().unwrap().texture), [0; 4]);
            assert_eq!(kept.as_ref().unwrap().page, "");
            // Another size: both textures anew
            let mut canvas = Canvas::new(&evi, (80, 40), Which::Page).unwrap();
            paint_all(&evi, &canvas.texture, [0.0, 0.0, 1.0, 1.0]);
            canvas.publish("themes");
            assert!(bring(&mut kept, &gpui, &ctx, canvas.ready, make).unwrap());
            assert_eq!(kept.as_ref().unwrap().size, (80, 40));
            assert_eq!(first_pixel(&gpui, &kept.as_ref().unwrap().texture), [255, 0, 0, 255]);
        }
    }
}
