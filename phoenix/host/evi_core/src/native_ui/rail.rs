//! A plugin's round buttons in the server list, between the line under Home and the first server
//! (`Mount::ServerList`, 2.0.101989).
//!
//! Phoenix's server list is a virtual one: rows with a height of their own each, made only when what
//! the list shows changed. The buttons are part of the line's row, so dragging, scrolling and resizing
//! go on by Phoenix's own heights. Three of its calls:
//!  - "is it what it was?" is answered no when there are more or fewer buttons than the rows were made for
//!  - the line's height gets room for them
//!  - the line's element becomes a column: the line, then the buttons
//!
//! The column goes by what the heights were made with (`ROOM`), never by what's wanted since, so nothing
//! lies over the first server, not even for one frame.
use super::{
    header::{attach_mouse_up, flex_none, DIV_INTERACTIVITY},
    *,
};
use crate::{
    gpui_abi::rgb_to_hsla,
    native_rows::{
        actions::{GROUP_HOVER, THREAD_F32, ZOOM},
        lists::{fill, px, Arena, Div, CORNER_RADII, INTO_ANY, SHARED_STR_NEW},
    },
    plugins::{
        people,
        services::{self, ListButton},
    },
};
use std::{
    cell::RefCell,
    mem::{transmute, MaybeUninit},
    panic::{catch_unwind, AssertUnwindSafe},
    sync::atomic::AtomicU32,
};

static READY: AtomicBool = AtomicBool::new(false);

/// `(&Before, &Now) -> bool`: whether the list shows what it did
const SAME_SITE: usize = 0x026a_56ae;
const SAME_FN: usize = 0x0265_aec8;
/// `(index, &Item, folders.., state.., density) -> f32`: how high its row is, before the zoom
const HEIGHT_SITE: usize = 0x0266_8f0e;
const HEIGHT_FN: usize = 0x0265_1164;
/// The line's `Div` becomes any element
const LINE_SITE: usize = 0x0269_a782;

/// `(*mut Div, *mut Div, name, len)`: what `GROUP_HOVER` goes by
pub(super) const SET_GROUP_FN: usize = 0x0a5c_1270;
/// `(*mut Div, *mut Div, &ElementId)`
const SET_ID_FN: usize = 0x0b7e_b540;
/// `(*mut Tip, *mut Div, &SharedString, &TipHow)`
const TIP_FN: usize = 0x0e79_9f86;
/// `(*mut AnyElement, *mut Tip)`
const TIP_ANY_FN: usize = 0x0e7c_f00e;

/// The kind of item the line is
const LINE: u32 = 9;
/// As the servers, before the zoom
const SIDE: f32 = 40.0;
const PICTURE: f32 = 20.0;
/// How many show, whatever plugins ask for
const MOST: usize = 4;
/// Each one's own group, so the mouse on one doesn't light the others
const NAMES: [&str; MOST] = ["evi-server-list-0", "evi-server-list-1", "evi-server-list-2", "evi-server-list-3"];

/// The boxed style `GROUP_HOVER` made, in a div's `Interactivity`
const HOVER_STYLE: usize = 0x420;
const OPACITY: usize = 0x100;

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire) && header::available()
}

/// Whether `hovering`, `swapped` and `tipped` can be called
pub(super) fn lights_up() -> bool {
    READY.load(Ordering::Acquire)
}

pub(super) fn group() -> Group {
    Group {
        name: "native_rail_button",
        active: &READY,
        layout: Default::default(),
        uses: &[INTO_ANY, SHARED_STR_NEW, DIV_INTERACTIVITY, GROUP_HOVER, ZOOM, THREAD_F32, SET_GROUP_FN, SET_ID_FN, TIP_FN, TIP_ANY_FN],
        sites: vec![
            Site::new(SAME_SITE, SAME_FN, same as *const ()),
            Site::new(HEIGHT_SITE, HEIGHT_FN, height as *const ()),
            Site::new(LINE_SITE, INTO_ANY, line as *const ()),
        ],
        hook: None,
        data: &[(0x143c_9db8, b"separator")],
        evidence: &[
            // `if same(&self.before, &now) { nothing to make }`
            (0x026a_5699, &[
                0x48, 0x8d, 0x88, 0x98, 0, 0, 0, 0xc6, 0x85, 0x0f, 5, 0, 0, 1, 0x48, 0x8d, 0x95, 0xf0, 0, 0, 0, 0xe8, 0x15, 0x58, 0xfb, 0xff, 0x90, 0x84,
                0xc0, 0x74, 0x3a,
            ]),
            (SAME_FN, &[
                0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x8a, 0x81, 0xa0, 0, 0, 0, 0x3a, 0x82, 0xa0, 0, 0, 0, 0x0f, 0x85, 7, 1, 0, 0, 0x48, 0x89, 0xd6, 0x48,
                0x89, 0xcf, 0x8a, 2, 0x83, 0x39, 1, 0x75, 0x17, 0x84, 0xc0,
            ]),
            // Every row: `height(index, &item, ..)`, not under 0, in quarters of a pixel
            (0x0266_8ee9, &[
                0xf3, 0x0f, 0x11, 0x44, 0x24, 0x38, 0x44, 0x88, 0x64, 0x24, 0x30, 0x4c, 0x89, 0x6c, 0x24, 0x28, 0x48, 0x8b, 0x45, 0, 0x48, 0x89, 0x44, 0x24, 0x20, 0x48, 0x89, 0xf9,
                0x4c, 0x89, 0xfa, 0x49, 0x89, 0xd8, 0x4d, 0x89, 0xf1, 0xe8, 0x51, 0x82, 0xfe, 0xff, 0x90, 0xf3, 0x0f, 0x5f, 0xc6, 0xf3, 0x0f, 0x59, 0xc7,
            ]),
            // The gap above (none for the first), then by the item's kind; the line is 1 px
            (HEIGHT_FN, &[
                0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x40, 0x0f, 0x29, 0x7c, 0x24, 0x30, 0x0f, 0x29, 0x74, 0x24, 0x20, 0x4c, 0x89, 0xcf, 0x4c, 0x89, 0xc6, 0x48, 0x89, 0xd3, 0x0f, 0x57,
                0xff, 0x0f, 0x57, 0xf6, 0x48, 0x85, 0xc9, 0x74, 0x1b, 0x48, 0x8d, 0x0d, 0x48, 0x3f, 0xd7, 0x11, 0xe8, 0x3b, 0xcb, 0x81, 8, 0x0f, 0xb6, 0xc0, 0x48, 0x8d, 0x0d, 0x9d,
                0x53, 0xd7, 0x11,
            ]),
            (0x0265_11a4, &[
                0x8b, 3, 0x48, 0x85, 0xc0, 0x75, 9, 0xf3, 0x0f, 0x10, 0xbc, 0x24, 0x98, 0, 0, 0, 0xf3, 0x0f, 0x10, 5, 0x10, 0xf2, 0xab, 0x11, 0x48, 0x8d, 0x0d, 0x6d,
                0x55, 0xd7, 0x11, 0x48, 0x63, 4, 0x81, 0x48, 1, 0xc8, 0xff, 0xe0,
            ]),
            (0x0265_121a, &[0xf3, 0x0f, 0x10, 5, 0x82, 0xc4, 0xab, 0x11, 0xeb, 0xa8]),
            // The line: a kind 9 item, and its element, then the part all items share (centred, the gap above)
            (0x026a_9564, &[
                0xc7, 4, 8, 9, 0, 0, 0, 0x48, 0xff, 0xc6, 0x48, 0x89, 0xb5, 0x20, 5, 0, 0, 0x48, 0x8d, 0x0d, 0x3c, 8, 0xd2, 0x11, 0xba, 9, 0, 0,
                0,
            ]),
            (0x0269_a731, &[0x48, 0x8d, 0x15, 0x80, 0xf6, 0xd2, 0x11, 0x48, 0x8d, 0x8d, 0x10, 1, 0, 0, 0x41, 0xb8, 9, 0, 0, 0]),
            (0x0269_a76d, &[
                0xc6, 0x85, 0x27, 0x0b, 0, 0, 1, 0x48, 0x8d, 0x8d, 0xe0, 9, 0, 0, 0x48, 0x8d, 0x95, 0xe0, 4, 0, 0, 0xe8, 0xf9, 0x34, 0x96, 0x0a, 0x90, 0xe9,
                0x61, 0x18, 0, 0,
            ]),
            // `set_group(out, div, name, len)`: `Interactivity.group`
            (SET_GROUP_FN, &[
                0x55, 0x56, 0x48, 0x83, 0xec, 0x78, 0x48, 0x8d, 0x6c, 0x24, 0x70, 0x48, 0xc7, 0x45, 0, 0xfe, 0xff, 0xff, 0xff, 0x48, 0x89, 0x55, 0xf0, 0x48, 0x89, 0xce, 0x48, 0x8d,
                0x4d, 0xb8, 0x4c, 0x89, 0xc2, 0x4d, 0x89, 0xc8, 0xe8, 0xca, 0x43, 0x72, 3, 0x90, 0x48, 0x8b, 0x45, 0xc8, 0x48, 0x89, 0x45, 0xe0, 0x0f, 0x10, 0x45, 0xb8, 0x0f, 0x29,
                0x45, 0xd0,
            ]),
            (0x0a5c_12b8, &[0x48, 0x8d, 0x88, 0xf0, 3, 0, 0]),
            (0x0a5c_12f0, &[0x48, 0x8b, 0x45, 0xe0, 0x48, 0x8b, 0x4d, 0xe8, 0x48, 0x89, 0x41, 0x10, 0x0f, 0x28, 0x45, 0xd0, 0x0f, 0x11, 1]),
            // `set_id(out, div, &id)`: `Interactivity.element_id`, 0x28 bytes
            (SET_ID_FN, &[
                0x55, 0x56, 0x48, 0x83, 0xec, 0x78, 0x48, 0x8d, 0x6c, 0x24, 0x70, 0x48, 0xc7, 0x45, 0, 0xfe, 0xff, 0xff, 0xff, 0x48, 0x89, 0xce, 0x49, 0x8b, 0x40, 0x20, 0x48, 0x89,
                0x45, 0xd0, 0x41, 0x0f, 0x10, 0, 0x4c, 0x89, 0x45, 0xe8, 0x41, 0x0f, 0x10, 0x48, 0x10, 0x0f, 0x29, 0x4d, 0xc0, 0x0f, 0x29, 0x45, 0xb0, 0xc6, 0x45, 0xff, 1, 0x48,
                0x89, 0x55, 0xe0, 0x48, 0x89, 0xd1, 0xe8, 0xfd, 0xf1, 0x7f, 1, 0x90, 0x48, 0x89, 0xc1, 0x48, 5, 0xc8, 3, 0, 0, 0x48, 0x89, 0x45, 0xf0, 0x80, 0xb9, 0xc8,
                3, 0, 0, 0xff, 0x74, 0x0a, 0x48, 0x8b, 0x4d, 0xf0, 0xe8, 0x3d, 0xad, 0xff, 0xff, 0x90,
            ]),
            (0x0b7e_b5a4, &[
                0x48, 0x8b, 0x4d, 0xe8, 0x48, 0x8b, 0x41, 0x20, 0x48, 0x8b, 0x55, 0xf0, 0x48, 0x89, 0x42, 0x20, 0x0f, 0x10, 1, 0x0f, 0x10, 0x49, 0x10, 0x0f, 0x11, 0x4a, 0x10, 0x0f,
                0x11, 2,
            ]),
            // An id that's a name: 5, its hash, then the text (0x18: one that's never freed, its place, its length)
            (0x0013_851c, &[
                0x4c, 0x8d, 0x85, 0, 6, 0, 0, 0x41, 0xc6, 0x40, 0x10, 0x18, 0x48, 0x8d, 5, 0xf1, 0xa5, 0xfe, 0x13, 0x49, 0x89, 0x40, 0x18, 0x49, 0xc7, 0x40, 0x20, 0x13,
                0, 0, 0, 0x49, 0x89, 0x50, 8, 0x41, 0xc6, 0, 5, 0xc6, 0x85, 0x36, 0x0b, 0, 0, 0, 0x48, 0x8d, 0x8d, 0x40, 2, 0, 0, 0x48, 0x8d, 0x95,
                0, 7, 0, 0, 0xe8, 0xe3, 0x2f, 0x6b, 0x0b,
            ]),
            // `group_hover(out, div, name, len, rgba)`: a boxed style, and where a drawn div reads it
            (GROUP_HOVER, &[0x55, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x58, 5, 0, 0, 0x48, 0x8d, 0xac, 0x24, 0x80, 0, 0, 0]),
            (0x0379_b2d6, &[0x48, 0x8b, 0x8d, 0xc0, 4, 0, 0, 0xe8, 0x9e, 0xf4, 0x84, 9, 0x90, 0x48, 5, 8, 4, 0, 0, 0x48]),
            (0x0cff_afd6, &[0xc6, 0x86, 8, 4, 0, 0, 0xff]),
            (0x0cf9_9f51, &[0x41, 0x80, 0xbf, 8, 4, 0, 0, 0xff]),
            (0x0cf9_9ff9, &[0x49, 0x8b, 0x97, 0x20, 4, 0, 0]),
            // A style's opacity: there's one, and it's this
            (0x0a8d_96d6, &[0x48, 0xb9, 1, 0, 0, 0, 0, 0, 0, 0x3f, 0x48, 0x89, 0x88, 0, 1, 0, 0]),
            // `tooltip(out, div, &text, &how)`, and what most of Phoenix's say for `how`
            (0x0a42_a725, &[
                0x56, 0x48, 0x81, 0xec, 0xb0, 0, 0, 0, 0x48, 0x89, 0xce, 0xb0, 0xff, 0x4c, 0x8d, 0x4c, 0x24, 0x28, 0x41, 0x88, 0x41, 0x40, 0x41, 0xc6, 0x81, 0x82, 0, 0,
                0, 0, 0x31, 0xc9, 0x41, 0x89, 0x49, 8, 0x41, 0x89, 9, 0x49, 0x89, 0x49, 0x10, 0x41, 0x89, 0x49, 0x18, 0x41, 0xc6, 0x41, 0x38, 2, 0x49, 0x89, 0x49, 0x70,
                0x41, 0x88, 0x41, 0x58, 0x66, 0x41, 0xc7, 0x81, 0x80, 0, 0, 0, 0, 1, 0x48, 0x89, 0xf1, 0xe8, 0x13, 0xf8, 0x36, 4,
            ]),
            (TIP_FN, &[
                0x55, 0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0xd8, 2, 0, 0, 0x48, 0x8d, 0xac, 0x24, 0x80, 0, 0, 0, 0x48, 0xc7, 0x85, 0x50, 2,
                0, 0, 0xfe, 0xff, 0xff, 0xff, 0x4d, 0x89, 0xcf, 0x4d, 0x89, 0xc6, 0x48, 0x89, 0xce, 0x48, 0x8d, 0xbd, 0xa8, 0, 0, 0, 0x41, 0xb8, 0x88, 0, 0, 0,
                0x48, 0x89, 0xf9, 0xe8, 0x2a, 0x35, 0x49, 5, 0x49, 0x8b, 0x46, 0x10, 0x48, 0x8d, 0x9d, 0x30, 1, 0, 0, 0x48, 0x89, 0x43, 0x10, 0x41, 0x0f, 0x10, 6, 0x0f,
                0x29, 3, 0x4c, 0x8d, 0x75, 0xa0, 0x41, 0xb8, 0x88, 0, 0, 0, 0x4c, 0x89, 0xf1, 0x4c, 0x89, 0xfa, 0xe8, 0xff, 0x34, 0x49, 5,
            ]),
            (TIP_ANY_FN, &[
                0x56, 0x57, 0x48, 0x81, 0xec, 0xe8, 0, 0, 0, 0x48, 0x89, 0xce, 0x48, 0x8d, 0x7c, 0x24, 0x28, 0x48, 0x89, 0xf9, 0xe8, 0x5f, 0xba, 0xfb, 0xff, 0x48, 0x89, 0xf1,
                0x48, 0x89, 0xfa, 0xe8, 0x5e, 0x81, 0xd5, 0xfc, 0x48, 0x89, 0xf0,
            ]),
            // The zoom
            (0x0d3a_bb80, &[0x48, 0x83, 0xec, 0x28, 0x48, 0x8b, 1, 0x31, 0xc9, 0xff, 0x15]),
        ],
    }
}

/// A button as it's drawn: its pictures and colours are made before the list is
struct Drawn {
    button: ListButton,
    /// Straight ARGB: background, icon, and both under the mouse
    colours: [u32; 4],
    /// What the pictures were made for
    size: u32,
    pictures: [motion::Art; 2],
}

thread_local! {
    /// Phoenix's UI thread's
    static DRAWN: RefCell<Vec<Drawn>> = const { RefCell::new(Vec::new()) };
}
/// How many buttons the rows have room for
static ROOM: AtomicUsize = AtomicUsize::new(0);
/// How many the rows were last made again for: once is enough, also in a list without the line
static ASKED: AtomicUsize = AtomicUsize::new(0);
/// Between items, before the zoom (f32): Discord's setting for how close together things are
static GAP: AtomicU32 = AtomicU32::new(0);

pub(super) unsafe fn zoom() -> f32 {
    let thread_f32: unsafe extern "C" fn(usize) -> f32 = transmute(at(THREAD_F32));
    thread_f32(at(ZOOM))
}

/// Reads what plugins want there. A plugin that's busy right now is asked with a later frame: until then
/// it's all as it was, so the list doesn't jump.
unsafe fn look() -> usize {
    let zoom = zoom();
    DRAWN.with_borrow_mut(|drawn| {
        let Some(buttons) = services::server_list() else {
            crate::redraw::soon();
            return drawn.len();
        };
        let size = (PICTURE * zoom * crate::frame::scale()).round() as u32;
        let mut had = std::mem::take(drawn);
        for button in buttons {
            let colours = button.paints().map(people::paint_argb);
            if let Some(i) = had.iter().position(|d| d.colours == colours && d.size == size && d.button == button) {
                drawn.push(had.swap_remove(i));
                continue;
            }
            let picture = |argb| motion::art(&button.image, button.owner(), argb, PICTURE * zoom);
            if let (Some(resting), Some(hovered)) = (picture(colours[1]), picture(colours[3])) {
                drawn.push(Drawn { button, colours, size, pictures: [resting, hovered] });
            }
            if drawn.len() == MOST {
                break;
            }
        }
        drawn.len()
    })
}

fn wanted() -> usize {
    if !available() {
        return 0;
    }
    crate::cost::ui(crate::cost::Group::Views, || catch_unwind(AssertUnwindSafe(|| unsafe { look() }))).unwrap_or(0)
}

unsafe extern "C" fn same(before: *const u8, now: *const u8) -> bool {
    let orig: unsafe extern "C" fn(*const u8, *const u8) -> bool = transmute(at(SAME_FN));
    let n = wanted();
    let again = n != ROOM.load(Ordering::Relaxed) && n != ASKED.swap(n, Ordering::Relaxed);
    orig(before, now) && !again
}

/// The line's row, `n` buttons under it
fn with_room(row: f32, n: usize) -> (f32, f32) {
    let gap = (row - 1.0).max(0.0);
    (row + n as f32 * (gap + SIDE), gap)
}

#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn height(index: usize, item: *const u32, a: *const u8, b: usize, c: *const u8, d: usize, e: u8, f: f32) -> f32 {
    let orig: unsafe extern "C" fn(usize, *const u32, *const u8, usize, *const u8, usize, u8, f32) -> f32 = transmute(at(HEIGHT_FN));
    let row = orig(index, item, a, b, c, d, e, f);
    if *item != LINE {
        return row;
    }
    let n = wanted();
    let (row, gap) = with_room(row, n);
    GAP.store(gap.to_bits(), Ordering::Relaxed);
    ROOM.store(n, Ordering::Relaxed);
    row
}

unsafe extern "C" fn line(out: *mut u8, div: *mut Div) -> *mut u8 {
    let into_any: unsafe extern "C" fn(*mut u8, *mut Div) -> *mut u8 = transmute(at(INTO_ANY));
    let room = ROOM.load(Ordering::Relaxed);
    if room == 0 || !available() {
        return into_any(out, div);
    }
    // All of them made before the line is touched: what can go wrong does while it's still whole
    let buttons = crate::cost::ui(crate::cost::Group::Views, || catch_unwind(AssertUnwindSafe(|| buttons(room)))).unwrap_or_default();
    if buttons.is_empty() {
        return into_any(out, div);
    }
    let arena = Arena::get();
    let gap = f32::from_bits(GAP.load(Ordering::Relaxed)) * zoom();
    let mut column = arena.flex();
    let s = arena.style_mut(&mut column);
    flex_none(s);
    *s.add(0x278) = 1; // FlexDirection::Column
    let mut parts = vec![arena.any(&mut *div)];
    for button in buttons {
        let mut space = arena.cell(1.0, gap);
        flex_none(arena.style_mut(&mut space));
        parts.push(arena.any(&mut space));
        parts.push(button);
    }
    for part in &mut parts {
        arena.push_any(&mut column, part);
    }
    into_any(out, &mut column)
}

/// Each as an element of its own
unsafe fn buttons(room: usize) -> Vec<[u64; 4]> {
    let arena = Arena::get();
    let zoom = zoom();
    DRAWN.with_borrow(|drawn| drawn.iter().zip(NAMES).take(room).map(|(d, name)| button(&arena, d, name, zoom)).collect())
}

/// What one of Phoenix's functions makes of a div, which is moved into it
pub(super) unsafe fn made(f: impl FnOnce(*mut Div)) -> Div {
    let mut out = MaybeUninit::<Div>::uninit();
    f(out.as_mut_ptr());
    out.assume_init()
}

/// `div`, and what of its style changes while the mouse is on the group of that name
pub(super) unsafe fn hovering(mut div: Div, name: &str, argb: u32, change: impl FnOnce(*mut u8)) -> Div {
    let group_hover: unsafe extern "C" fn(*mut Div, *mut Div, *const u8, usize, u32) -> *mut Div = transmute(at(GROUP_HOVER));
    // (RGBA, red in the highest byte)
    let mut div = made(|out| { group_hover(out, &mut div, name.as_ptr(), name.len(), argb.rotate_left(8)); });
    let interactivity: unsafe extern "C" fn(*mut Div) -> *mut u8 = transmute(at(DIV_INTERACTIVITY));
    let style = interactivity(&mut div).add(HOVER_STYLE).cast::<*mut u8>().read();
    if !style.is_null() {
        change(style);
    }
    div
}

pub(super) unsafe fn corners(style: *mut u8, radius: f32) {
    for corner in 0..4 {
        px(style, CORNER_RADII + 8 * corner, radius);
    }
}

pub(super) unsafe fn opacity(style: *mut u8, value: f32) {
    style.add(OPACITY).cast::<[u32; 2]>().write([1, value.to_bits()]);
}

unsafe fn button(arena: &Arena, d: &Drawn, name: &'static str, zoom: f32) -> [u64; 4] {
    let (side, picture) = (SIDE * zoom, PICTURE * zoom);
    let [back, _, back_hovered, _] = d.colours;
    let mut circle = arena.cell(side, side);
    let s = arena.style_mut(&mut circle);
    flex_none(s);
    corners(s, side / 2.0);
    fill(s, argb_hsla(back));
    let mut circle = hovering(circle, name, back_hovered, |s| corners(s, side * 0.3));
    swapped(arena, &mut circle, &d.pictures, name, side, picture);

    let mut whole = arena.cell(side, side);
    let s = arena.style_mut(&mut whole);
    flex_none(s);
    *s.add(0x27d) = 5; // CursorStyle::PointingHand
    arena.child((&mut whole as *mut Div).cast(), &mut circle);
    for art in &d.pictures {
        art.follow(arena, &mut whole);
    }
    let button = d.button.clone();
    attach_mouse_up(&mut whole, Box::new(move |_| button.press()));
    tipped(whole, name, &d.button.label, RIGHT)
}

/// The icon as it is and as it is under the mouse, one over the other in the middle of `into`: a picture
/// can't change its colour, so one goes as the other comes
pub(super) unsafe fn swapped(arena: &Arena, into: &mut Div, pictures: &[motion::Art; 2], name: &str, side: f32, picture: f32) {
    for (art, [resting, hovered]) in pictures.iter().zip([[1.0, 0.0], [0.0, 1.0]]) {
        let mut layer = arena.cell(picture, picture);
        let s = arena.style_mut(&mut layer);
        *s.add(0x275) = 1; // Position::Absolute
        px(s, 0x1c8, (side - picture) / 2.0);
        px(s, 0x1e0, (side - picture) / 2.0);
        opacity(s, resting);
        arena.child((&mut layer as *mut Div).cast(), &mut art.icon(arena));
        let mut layer = hovering(layer, name, 0, |s| opacity(s, hovered));
        arena.child((into as *mut Div).cast(), &mut layer);
    }
}

fn argb_hsla(argb: u32) -> [f32; 4] {
    rgb_to_hsla(argb.rotate_left(8).to_be_bytes())
}

/// A text as GPUI keeps one that's never freed
#[repr(C)]
struct StaticStr {
    kind: u64,
    text: *const u8,
    len: usize,
}

/// `ElementId::Name`
#[repr(C)]
struct NameId {
    kind: u64,
    hash: u64,
    name: StaticStr,
}

/// What a tooltip is told besides its text: Phoenix's own say nothing but these, and on which side
#[repr(C, align(8))]
struct TipHow([u8; 0x88]);

impl TipHow {
    fn on(side: u8) -> Self {
        let mut how = [0; 0x88];
        // None of what there could be one of
        (how[0x38], how[0x40], how[0x58]) = (2, 0xff, 0xff);
        how[0x81] = 1;
        how[0x82] = side;
        Self(how)
    }
}

const _: () = assert!(std::mem::size_of::<NameId>() == 0x28 && std::mem::size_of::<TipHow>() == 0x88);

/// `BELOW` is what the channel header's own buttons say, `RIGHT` the servers
pub(super) const ABOVE: u8 = 0;
pub(super) const BELOW: u8 = 1;
const RIGHT: u8 = 3;

/// The group `name` for what's `hovering` in it, with Phoenix's own tooltip. Without its id it wouldn't
/// know the mouse has been on it.
pub(super) unsafe fn tipped(mut div: Div, name: &'static str, label: &str, side: u8) -> [u64; 4] {
    let set_group: unsafe extern "C" fn(*mut Div, *mut Div, *const u8, usize) -> *mut Div = transmute(at(SET_GROUP_FN));
    let mut div = made(|out| { set_group(out, &mut div, name.as_ptr(), name.len()); });
    let set_id: unsafe extern "C" fn(*mut Div, *mut Div, *const NameId) -> *mut Div = transmute(at(SET_ID_FN));
    let text: unsafe extern "C" fn(*mut [u64; 3], *const u8, usize) -> *mut u8 = transmute(at(SHARED_STR_NEW));
    let tooltip: unsafe extern "C" fn(*mut [u64; 0x1f], *mut Div, *const [u64; 3], *const TipHow) -> *mut u8 = transmute(at(TIP_FN));
    let tip_any: unsafe extern "C" fn(*mut [u64; 4], *mut [u64; 0x1f]) -> *mut u8 = transmute(at(TIP_ANY_FN));
    let id = NameId { kind: 5, hash: hash(name), name: StaticStr { kind: 0x18, text: name.as_ptr(), len: name.len() } };
    let mut div = made(|out| { set_id(out, &mut div, &id); });
    let mut words = [0; 3];
    text(&mut words, label.as_ptr(), label.len());
    // (The div and the text are the tooltip's from here)
    let mut tip = MaybeUninit::<[u64; 0x1f]>::uninit();
    tooltip(tip.as_mut_ptr(), &mut div, &words, &TipHow::on(side));
    let mut element = [0; 4];
    tip_any(&mut element, tip.as_mut_ptr());
    element
}

/// The same for the same name, which is all GPUI wants of it
const fn hash(name: &str) -> u64 {
    let (bytes, mut h, mut i) = (name.as_bytes(), 0xcbf2_9ce4_8422_2325_u64, 0);
    while i < bytes.len() {
        h = (h ^ bytes[i] as u64).wrapping_mul(0x0000_0100_0000_01b3);
        i += 1;
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_row_is_as_high_as_what_is_in_it() {
        // The three densities' gaps
        for gap in [6.0, 8.0, 10.0] {
            assert_eq!(with_room(gap + 1.0, 0), (gap + 1.0, gap));
            assert_eq!(with_room(gap + 1.0, 1), (gap + 1.0 + gap + 40.0, gap));
            assert_eq!(with_room(gap + 1.0, 2).0, gap + 1.0 + 2.0 * (gap + 40.0));
        }
    }

    #[test]
    fn what_phoenix_is_told_is_laid_out_as_it_writes_it() {
        let how = TipHow::on(RIGHT).0;
        assert_eq!(u16::from_le_bytes([how[0x80], how[0x81]]), 0x100);
        assert_eq!(how.iter().filter(|b| **b != 0).count(), 5);
        assert_eq!((std::mem::offset_of!(NameId, hash), std::mem::offset_of!(NameId, name)), (8, 0x10));
        assert_eq!((std::mem::offset_of!(StaticStr, text), std::mem::offset_of!(StaticStr, len)), (8, 0x10));
        assert_eq!(NAMES.iter().map(|n| hash(n)).collect::<std::collections::HashSet<_>>().len(), MOST);
        // Discord's green as GROUP_HOVER takes it
        assert_eq!(0xff23_a55a_u32.rotate_left(8), 0x23a5_5aff);
    }

    #[test]
    fn a_hovered_style_changes_corners_and_opacity_only() {
        let mut s = [0u8; 0x280];
        unsafe {
            corners(s.as_mut_ptr(), 12.0);
            opacity(s.as_mut_ptr(), 1.0);
        }
        assert_eq!(s[OPACITY..OPACITY + 8], [&1u32.to_le_bytes()[..], &1f32.to_le_bytes()].concat()[..]);
        assert!(s[..OPACITY].iter().chain(&s[OPACITY + 8..CORNER_RADII]).chain(&s[CORNER_RADII + 32..]).all(|b| *b == 0));
    }

    #[test]
    fn nothing_is_there_until_the_hooks_are() {
        assert!(!available());
        assert_eq!(wanted(), 0);
        assert_eq!(group().sites.len(), 3);
    }
}
