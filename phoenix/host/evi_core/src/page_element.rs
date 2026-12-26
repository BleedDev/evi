//! The element Evi's settings page is in Phoenix's own tree.
//!
//! Phoenix puts its native pages into settings as a child of a `us-page-native` box: a `dyn Native`
//! that hands out a GPUI element while the page is laid out. page_body.rs has Phoenix build that box
//! around Evi's child instead of its own page's. The element is one of GPUI's own divs, filling the
//! box, with three of its functions wrapped: where it's laid out is where Evi's page goes, and
//! painting it paints Evi's picture (in_frame.rs). Scale, fade, clipping and what's above it are
//! Phoenix's, like for anything else it draws.
//!
//! (work/pages/element/FINDINGS.md: each table's slots, and how they're known)

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::OnceLock;

use windows::Win32::Foundation::{HWND, RECT};

use crate::native_rows::lists;
use crate::native_ui::{at, offset, Check, Group, Layout};
use crate::{log, scan::Image};

// ---- What Evi calls of GPUI's (places in 2.0.101989, native_ui.rs) -------------------------------------

/// `Window::layout_bounds(out, window, layout id)`: in logical px, scrolling included
const LAYOUT_BOUNDS: usize = 0x0b95_b6d0;
/// `App::notify(app, id's low half, high half)`: that view is drawn again
const NOTIFY: usize = 0x0b92_9330;
/// `Window::request_animation_frame`: reads which view is being drawn
const VIEW: usize = 0x0b96_b3e0;
const SCALE_AT: usize = LAYOUT_BOUNDS + 0x4e;
const VIEWS_LEN_AT: usize = VIEW + 4;
const VIEWS_AT: usize = VIEW + 0x10;

static READY: AtomicBool = AtomicBool::new(false);

const EVIDENCE: &[Check] = &[
    (LAYOUT_BOUNDS + 0x38, &[0x83, 0xba, 0x88, 0x29, 0, 0, 2]),
    // out, window, id; the window's scale
    (LAYOUT_BOUNDS + 0x45, &[0x4c, 0x89, 0xc3, 0x48, 0x89, 0xd7, 0x48, 0x89, 0xce, 0xf3, 0x0f, 0x10, 0x9a, 0xb8, 0x43, 0, 0]),
    // x, y, then width and height
    (LAYOUT_BOUNDS + 0x137, &[0xf3, 0x44, 0x0f, 0x11, 0x0e, 0xf3, 0x41, 0x0f, 0x16, 0xc1, 0xf3, 0x0f, 0x11, 0x46, 4, 0x44, 0x0f, 0x13, 0x56, 8, 0x48, 0x89, 0xf0]),
    (NOTIFY + 0x23, &[0x45, 0x89, 0xc6, 0x41, 0x89, 0xd7, 0x48, 0x89, 0xcf]),
    (VIEW, &[0x48, 0x83, 0xec, 0x28, 0x48, 0x8b, 0x81, 0x40, 0x2e, 0, 0, 0x48, 0x85, 0xc0]),
    (VIEWS_AT, &[0x4c, 0x8b, 0x81, 0x38, 0x2e, 0, 0, 0x41, 0x8b, 0x54, 0xc0, 0xf8, 0x45, 0x8b, 0x44, 0xc0, 0xfc, 0x48, 0x83, 0xc4, 0x28]),
    // A div: made, styled (its width and height), handed over as any element
    (lists::NEW, &[0x55, 0x56, 0x57, 0x48, 0x81, 0xec, 0x40, 5, 0, 0]),
    (lists::STYLE, &[0x48, 0x83, 0xec, 0x28, 0x48, 0x8b, 1, 0x48, 0x85, 0xc0]),
    (0x0cff_aea3, &[0xc7, 0x80, 0xe8, 1, 0, 0, 0xfe, 0xff, 0xff, 0xff]),
    (lists::INTO_ANY, &[0xe9, 0x6b, 5, 0xea, 0xff]),
    (0x0ce9_e1f0, &[0x55, 0x56, 0x53, 0x48, 0x81, 0xec, 0x70, 1, 0, 0]),
];

pub(crate) fn group() -> Group {
    Group {
        name: "native_page",
        active: &READY,
        evidence: EVIDENCE,
        data: &[],
        uses: &[LAYOUT_BOUNDS, NOTIFY, VIEW, lists::NEW, lists::STYLE, lists::INTO_ANY],
        layout: Layout { moves: &[&[SCALE_AT], &[LAYOUT_BOUNDS + 0x38], &[VIEWS_LEN_AT, VIEWS_AT]], ..Default::default() },
        sites: vec![],
        hook: None,
    }
}

type BoundsFn = unsafe extern "C" fn(*mut [f32; 4], *mut u8, u64) -> *mut [f32; 4];
type NotifyFn = unsafe extern "C" fn(*mut u8, u32, u32);

/// Phoenix's code, to tell its functions from anything else (start, end)
static TEXT: OnceLock<(usize, usize)> = OnceLock::new();

pub fn install(img: &Image) {
    let _ = TEXT.set((img.text.0, img.text.0 + img.text.1));
}

fn code(a: usize) -> bool {
    TEXT.get().is_some_and(|t| a >= t.0 && a < t.1)
}

/// Its places are known in this Phoenix
pub fn ready() -> bool {
    READY.load(Ordering::Acquire) && TEXT.get().is_some()
}

// ---- The page's child ----------------------------------------------------------------------------------

/// A settings page's body, the native kind: what page_body.rs's function is given
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Body {
    tag: u32,
    _pad: u32,
    id: u64,
    rc: *mut Rc,
    vtable: *const [usize; 6],
}
const NATIVE: u32 = 2;

/// An `Rc<dyn ..>`'s box. Phoenix counts it up and down as it keeps the child; it never gets to 0
#[repr(C)]
struct Rc {
    strong: Cell<usize>,
    weak: Cell<usize>,
    data: [Cell<u64>; 4],
}
/// SAFETY: only Phoenix's UI thread builds settings
struct Ui<T>(T);
unsafe impl<T> Sync for Ui<T> {}

static RC: Ui<Rc> = Ui(Rc { strong: Cell::new(1 << 40), weak: Cell::new(1), data: [const { Cell::new(0) }; 4] });

/// Drop, size, align, then what a page view and a native child do
struct Tables {
    page: [usize; 6],
    native: [usize; 10],
}
static TABLES: OnceLock<Option<Tables>> = OnceLock::new();

/// The table a page view's child has, written right by where it's handed out:
/// `mov dword [out],4; mov [out+8],rc; lea rax,[table]`
unsafe fn native_table(child: usize) -> Option<usize> {
    let byte = |a: usize| (code(a)).then(|| *(a as *const u8));
    let mut f = child;
    for _ in 0..3 {
        if byte(f)? != 0xe9 {
            break;
        }
        f = (f + 5).wrapping_add_signed(((f + 1) as *const i32).read_unaligned() as isize);
    }
    if !code(f) || !code(f + 0x100) {
        return None;
    }
    let c = std::slice::from_raw_parts(f as *const u8, 0x100);
    for i in 0..0xe0 {
        if c[i] != 0xc7 || c[i + 1] > 7 || c[i + 2..i + 6] != [4, 0, 0, 0] {
            continue;
        }
        let lea = (i + 6..i + 0x12).find(|&j| c[j..j + 3] == [0x48, 0x8d, 0x05])?;
        let d = i32::from_le_bytes(c[lea + 3..lea + 7].try_into().unwrap());
        return Some((f + lea + 7).wrapping_add_signed(d as isize));
    }
    None
}

/// Phoenix's two tables with Evi's functions in them
unsafe fn tables(genuine: *const [usize; 6]) -> Option<Tables> {
    let good = |t: &[usize]| t[1] == 0x20 && t[2] == 8 && code(t[0]) && t[3..].iter().all(|&f| code(f));
    let page = genuine.read();
    if !good(&page) {
        return None;
    }
    let native = (native_table(page[5])? as *const [usize; 10]).read();
    // Its fourth: `mov eax,[rcx]; mov edx,[rcx+4]; ret`
    if !good(&native) || (native[3] as *const [u8; 6]).read() != [0x8b, 1, 0x8b, 0x51, 4, 0xc3] {
        return None;
    }
    let mut t = Tables { page, native };
    t.page[0] = nothing as *const () as usize;
    t.page[3] = child as *const () as usize;
    t.page[5] = child as *const () as usize;
    t.native[0] = nothing as *const () as usize;
    // (the fourth stays: it reads the entity from the start of the data, and answers in two registers)
    t.native[7] = element as *const () as usize;
    // (not kept from one frame to the next by the box around it: GPUI does that for the whole view)
    t.native[9] = no as *const () as usize;
    Some(t)
}

unsafe extern "C" fn nothing(_: *mut u8) {}

unsafe extern "C" fn no(_: *const u8) -> bool {
    false
}

unsafe extern "C" fn child(out: *mut [u64; 4], _: *const u8) -> *mut [u64; 4] {
    RC.0.strong.set(RC.0.strong.get() + 1);
    let native = TABLES.get().and_then(|t| t.as_ref()).map_or(0, |t| t.native.as_ptr() as u64);
    out.cast::<u32>().write(4);
    out.cast::<u64>().add(1).write(&RC.0 as *const Rc as u64);
    out.cast::<u64>().add(2).write(native);
    out
}

/// Evi's body in the place of Phoenix's `body`, or None when that isn't one Evi can stand in for
pub unsafe fn body(body: *const u8, page: &'static str) -> Option<Body> {
    let theirs = body.cast::<Body>();
    if (*theirs).tag != NATIVE {
        crate::in_frame::off(&format!("Phoenix's page isn't a native one (kind {})", (*theirs).tag));
        return None;
    }
    let theirs = theirs.read();
    let Some(t) = TABLES.get_or_init(|| tables(theirs.vtable)) else {
        crate::in_frame::off("Phoenix's page views aren't as Evi knows them");
        return None;
    };
    // Whose child it is, from where Phoenix's own reads it. (Its data is as Evi's: 8 bytes aligned)
    RC.0.data[0].set((*theirs.rc).data[0].get());
    PAGE.with(|p| p.set(page));
    crate::in_frame::first_try(crate::in_frame::Which::Page);
    Some(Body { rc: &RC.0 as *const Rc as *mut Rc, vtable: &t.page, ..theirs })
}

// ---- The element ---------------------------------------------------------------------------------------

/// `AnyElement`: its arena's mark, itself, its table, and an arena of its own (none)
type Any = [usize; 4];

/// GPUI's div's table, and Evi's copy: request_layout, prepaint and paint are Evi's
struct Wrapped {
    theirs: usize,
    was: [usize; 8],
    ours: [usize; 8],
}
static WRAPPED: OnceLock<Option<Wrapped>> = OnceLock::new();
const DIV_SIZE: usize = 0x110;
const REQUEST: usize = 4;
const PREPAINT: usize = 5;
const PAINT: usize = 6;

thread_local! {
    static PAGE: Cell<&'static str> = const { Cell::new("") };
    static LAYOUT: Cell<u64> = const { Cell::new(0) };
    static BOUNDS: Cell<[f32; 4]> = const { Cell::new([0.0; 4]) };
}

/// `element(out, self, style, app)`: Phoenix lays the page out
unsafe extern "C" fn element(out: *mut Any, _: *const u8, _style: *mut u8, _app: *mut u8) -> *mut Any {
    let arena = lists::Arena::get();
    arena.filling(out.cast());
    let any = &mut *out;
    let theirs = any[2];
    let w = WRAPPED.get_or_init(|| {
        let was = (theirs as *const [usize; 8]).read();
        let good = was[1] == DIV_SIZE && was[2] == 8 && code(was[0]) && was[3..].iter().all(|&f| code(f));
        if !good {
            return None;
        }
        let mut ours = was;
        ours[REQUEST] = request_layout as *const () as usize;
        ours[PREPAINT] = prepaint as *const () as usize;
        ours[PAINT] = paint as *const () as usize;
        Some(Wrapped { theirs, was, ours })
    });
    match w {
        Some(w) if w.theirs == theirs => any[2] = w.ours.as_ptr() as usize,
        // An empty div stays, and Evi's page is drawn over it
        _ => crate::in_frame::off("GPUI's divs aren't as Evi knows them"),
    }
    out
}

fn was(slot: usize) -> usize {
    // (only Evi's table leads here, and there's none without this)
    WRAPPED.get().and_then(|w| w.as_ref()).unwrap().was[slot]
}

unsafe extern "C" fn request_layout(this: *mut u8, window: *mut u8, app: *mut u8) -> u64 {
    let f: unsafe extern "C" fn(*mut u8, *mut u8, *mut u8) -> u64 = std::mem::transmute(was(REQUEST));
    let id = f(this, window, app);
    LAYOUT.set(id);
    id
}

unsafe extern "C" fn prepaint(this: *mut u8, window: *mut u8, app: *mut u8) {
    let f: unsafe extern "C" fn(*mut u8, *mut u8, *mut u8) = std::mem::transmute(was(PREPAINT));
    f(this, window, app);
    let bounds: BoundsFn = std::mem::transmute(at(LAYOUT_BOUNDS));
    let mut b = [0.0f32; 4];
    bounds(&mut b, window, LAYOUT.get());
    BOUNDS.set(b);
}

unsafe extern "C" fn paint(this: *mut u8, window: *mut u8, app: *mut u8) {
    let f: unsafe extern "C" fn(*mut u8, *mut u8, *mut u8) = std::mem::transmute(was(PAINT));
    f(this, window, app);
    crate::cost::ui(crate::cost::Group::Views, || {
        keep_view(window, app);
        let scale = window.add(offset(SCALE_AT, 0x43b8) as usize).cast::<f32>().read_unaligned();
        let b = BOUNDS.get();
        let Some(rect) = device(b, scale) else { return crate::in_frame::off(&format!("its place is odd: {b:?} at {scale}")) };
        crate::pages::element_at(rect);
        crate::in_frame::paint(window, [b[0], b[1]], ((rect.right - rect.left) as u32, (rect.bottom - rect.top) as u32), scale, PAGE.with(|p| p.get()));
    });
}

/// Logical px as whole device px, or None when they can't be a settings page's
fn device(b: [f32; 4], scale: f32) -> Option<RECT> {
    let sane = b.iter().all(|v| v.is_finite() && v.abs() < 20_000.0) && (0.25..=8.0).contains(&scale) && b[2] >= 1.0 && b[3] >= 1.0;
    let px = |v: f32| (v * scale).round() as i32;
    sane.then(|| RECT { left: px(b[0]), top: px(b[1]), right: px(b[0] + b[2]), bottom: px(b[1] + b[3]) })
}

// ---- Having Phoenix draw it again ------------------------------------------------------------------------

/// GPUI's App (there for as long as Phoenix is), and the view Evi's page was last painted in
static APP: AtomicUsize = AtomicUsize::new(0);
static SHOWN_IN: AtomicU64 = AtomicU64::new(0);
/// GPUI's Window that is in
static WINDOW: AtomicUsize = AtomicUsize::new(0);

pub fn window() -> usize {
    WINDOW.load(Ordering::Acquire)
}

/// The App is in a `RefCell`, whose count of who has it comes right before it: -1 while something
/// changes it, as now
unsafe fn borrowed(app: usize) -> isize {
    ((app - 8) as *const isize).read()
}

unsafe fn keep_view(window: *mut u8, app: *mut u8) {
    let field = |o: usize| window.add(o).cast::<usize>().read_unaligned();
    let len = field(offset(VIEWS_LEN_AT, 0x2e40) as usize);
    if len == 0 || len > 0x1000 {
        return crate::in_frame::off("no view is being drawn");
    }
    if borrowed(app as usize) != -1 {
        return crate::in_frame::off("GPUI's App isn't kept as Evi knows it");
    }
    let id = (field(offset(VIEWS_AT, 0x2e38) as usize) as *const u64).add(len - 1).read_unaligned();
    if APP.swap(app as usize, Ordering::AcqRel) == 0 {
        log(&format!("pages: Evi's page is part of GPUI's frame (view {id:#x})"));
    }
    SHOWN_IN.store(id, Ordering::Release);
    WINDOW.store(window as usize, Ordering::Release);
}

/// The view Evi's page is in is drawn with the next frame. On Phoenix's UI thread, from a window
/// message: false when GPUI is in the middle of something (a menu's or a drag's own loop), to be
/// asked again
pub unsafe fn redraw(hwnd: HWND) -> bool {
    let (app, id) = (APP.load(Ordering::Acquire), SHOWN_IN.load(Ordering::Acquire));
    if app == 0 || id == 0 {
        return true;
    }
    if borrowed(app) != 0 {
        return false;
    }
    let notify: NotifyFn = std::mem::transmute(at(NOTIFY));
    notify(app as *mut u8, id as u32, (id >> 32) as u32);
    // (GPUI draws when it's told to paint and something changed)
    let _ = windows::Win32::Graphics::Gdi::InvalidateRect(hwnd, None, false);
    true
}

/// For `check_build`: the children Phoenix's own page views hand out, as `native_table` finds them
pub unsafe fn find(img: &Image) -> Result<Vec<usize>, String> {
    install(img);
    let mut found = Vec::new();
    for at in img.find_text_hex("04 00 00 00 48 89 46 08 48 8d 05") {
        let Some(t) = img.function_start(at).and_then(|f| native_table(f)) else { continue };
        if img.rdata_left(t) < 80 {
            continue;
        }
        let v = (t as *const [usize; 10]).read();
        if v[1] == 0x20 && v[2] == 8 && code(v[0]) && v[3..].iter().all(|&f| code(f)) && (v[3] as *const [u8; 6]).read() == [0x8b, 1, 0x8b, 0x51, 4, 0xc3] {
            found.push(t);
        }
    }
    found.sort_unstable();
    found.dedup();
    // One kind of child, whatever it shows: they share everything that isn't about what's in them
    let of = |t: usize| (t as *const [usize; 10]).read();
    let same = found.iter().all(|&t| [0, 3, 6, 8, 9].iter().all(|&i| of(t)[i] == of(found[0])[i]));
    match found.len() {
        0 => Err("no page view hands out a child as Evi knows it".into()),
        _ if !same => Err("page views' children aren't of one kind".into()),
        _ => Ok(found),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_on_whole_pixels() {
        // Settings at 1.25: its page's place, as GPUI lays it out in logical px
        let r = device([622.4, 109.6, 1030.4, 1056.8], 1.25).unwrap();
        assert_eq!((r.left, r.top, r.right, r.bottom), (778, 137, 2066, 1458));
        assert!(device([0.0, 0.0, 0.0, 10.0], 1.0).is_none());
        assert!(device([0.0, f32::NAN, 5.0, 10.0], 1.0).is_none());
        assert!(device([0.0, 0.0, 5.0, 10.0], 0.0).is_none());
    }

    /// The count is right before what's in a RefCell, as long as Evi's compiler lays them out as
    /// Phoenix's does (checked again with every paint)
    #[test]
    fn a_refcells_count_comes_first() {
        struct App([usize; 4]);
        let c = std::rc::Rc::new(std::cell::RefCell::new(App([7; 4])));
        let at = c.as_ptr() as usize;
        unsafe {
            assert_eq!(borrowed(at), 0);
            let g = c.borrow_mut();
            assert_eq!((borrowed(at), g.0[0]), (-1, 7));
        }
    }
}
