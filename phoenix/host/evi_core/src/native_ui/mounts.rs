//! Plugins' text inside Phoenix's own panels, in one of Phoenix's text styles, and lines of it with
//! icons and buttons (`Mount::MemberList`, `Mount::UserPanel`) (2.0.101989).
use super::*;
use crate::{
    gpui_abi::rgb_to_hsla,
    native_rows::{
        glyph_url,
        lists::{px, Arena, Div, SHARED_STR_NEW},
    },
    plugins::{people::token_argb, services::{self, lines::Line}},
};
use evi_plugin::extensions::ui::{Glyph, Image, Mount, TextStyle, Widget};
use std::{
    ffi::c_void,
    mem::{transmute, MaybeUninit},
    panic::{catch_unwind, AssertUnwindSafe},
};

static TEXT: AtomicBool = AtomicBool::new(false);
static MEMBERS: AtomicBool = AtomicBool::new(false);
static PANEL: AtomicBool = AtomicBool::new(false);

pub(super) fn can_draw() -> bool {
    TEXT.load(Ordering::Acquire)
}

pub(crate) fn available(at: &Mount) -> bool {
    let line = match at {
        Mount::MemberList => &MEMBERS,
        Mount::UserPanel => &PANEL,
        _ => return false,
    };
    line.load(Ordering::Acquire) && can_draw() && header::available()
}

const TEXT_VARIANT: usize = 0x0b52_5730;
const TRUNCATE: usize = 0x0b52_53a0;
const STRING_INTO_ANY: usize = 0x0ce9_dfe0;
/// 0x28 bytes for each of Phoenix's text styles
const TEXT_STYLES: usize = 0x1759_9d88;
pub(super) const BODY_XS_MEDIUM: u16 = 13;
const BODY_XS_SEMIBOLD: u16 = 14;
pub(super) const BODY_SM_MEDIUM: u16 = 16;
const BODY_SM_SEMIBOLD: u16 = 17;

pub(super) fn text_group() -> Group {
    Group {
        name: "native_line_text",
        active: &TEXT,
        layout: Layout {
            // Size and line height, then weight, of the styles above: 12, 16 and 500; 12, 16 and 600; 14, 18 and 500; 14, 18 and 600
            cells: &[
                (TEXT_STYLES, 0x218, 0x4180_0000_4140_0000), (TEXT_STYLES, 0x220, 0x1f4_0000_0000),
                (TEXT_STYLES, 0x240, 0x4180_0000_4140_0000), (TEXT_STYLES, 0x248, 0x258_0000_0000),
                (TEXT_STYLES, 0x290, 0x4190_0000_4160_0000), (TEXT_STYLES, 0x298, 0x1f4_0000_0000),
                (TEXT_STYLES, 0x2b8, 0x4190_0000_4160_0000), (TEXT_STYLES, 0x2c0, 0x258_0000_0000),
            ],
            ..Default::default()
        },
        uses: &[TEXT_VARIANT, TRUNCATE, STRING_INTO_ANY],
        sites: vec![],
        hook: None,
        data: &[],
        evidence: &[
            (TEXT_VARIANT, &[0x55, 0x56, 0x57, 0x48, 0x81, 0xec, 0xc0, 0, 0, 0]),
            (TEXT_VARIANT + 0x1a, &[0x66, 0x44, 0x89, 0xc7]),
            // The table, and where a style's size, line height and weight are in it
            (0x0b52_580c, &[0x4f, 0x8d, 0x34, 0xbf, 0x4c, 0x8d, 0x25, 0x71, 0x45, 7, 0xc]),
            (0x0b52_5861, &[0x4f, 0x8d, 0x34, 0xf4, 0xf3, 0x41, 0x0f, 0x10, 0x76, 0x10]),
            (0x0b52_58c8, &[0xf3, 0x41, 0x0f, 0x10, 0x76, 0x14]),
            (0x0b52_592e, &[0x66, 0x41, 0x8b, 0x5e, 0x1c]),
            // Overflow hidden, one line, an ellipsis
            (TRUNCATE, &[0x55, 0x56, 0x57, 0x48, 0x81, 0xec, 0x40, 1, 0, 0]),
            (TRUNCATE + 0x36, &[0xc6, 0x80, 0xcd, 0, 0, 0, 1]),
            // Moves a 24-byte SharedString into the arena
            (STRING_INTO_ANY, &[0x55, 0x56, 0x53, 0x48, 0x81, 0xec, 0x90, 0, 0, 0]),
            (STRING_INTO_ANY + 0x3d, &[0x48, 0x8b, 0x42, 0x10, 0x48, 0x89, 0x45, 0xc0, 0x0f, 0x10, 2]),
            // Style: the text's colour, padding (top, bottom, left, right), gap, a height that's all of the parent's
            (0x0b52_55f9, &[0xc7, 0x80, 0x88, 0, 0, 0, 1, 0, 0, 0, 0x0f, 0x10, 0x45, 0x34, 0x0f, 0x11, 0x80, 0x8c, 0, 0, 0]),
            (0x0b1e_98b3, &[0x48, 0x89, 0x88, 0x98, 1, 0, 0, 0x48, 0x89, 0x88, 0xa8, 1, 0, 0, 0x48, 0x89, 0x88, 0xb0, 1, 0, 0, 0x48, 0x89, 0x88, 0xa0, 1, 0, 0]),
            (0x0b1e_9e73, &[0x48, 0x89, 0x88, 0xb8, 1, 0, 0, 0x48, 0x89, 0x88, 0xc0, 1, 0, 0]),
            (0x06da_4f46, &[0x48, 0xb9, 2, 0, 0, 0, 0, 0, 0x80, 0x3f, 0x48, 0x89, 0x88, 0xf0, 1, 0, 0]),
        ],
    }
}

/// Straight ARGB as GPUI has a colour
pub(super) fn hsla(argb: u32) -> [f32; 4] {
    let [a, r, g, b] = argb.to_be_bytes();
    rgb_to_hsla([r, g, b, a])
}

/// A line of text that ends in dots where there's no room
pub(super) unsafe fn text(arena: &Arena, value: &str, variant: u16, argb: u32) -> Div {
    let text_variant: unsafe extern "C" fn(*mut Div, *mut Div, u16) -> *mut Div = transmute(at(TEXT_VARIANT));
    let truncate: unsafe extern "C" fn(*mut Div, *mut Div) -> *mut Div = transmute(at(TRUNCATE));
    let string: unsafe extern "C" fn(*mut [u64; 3], *const u8, usize) -> *mut u8 = transmute(at(SHARED_STR_NEW));
    let into_any: unsafe extern "C" fn(*mut [u64; 4], *mut [u64; 3]) -> *mut u8 = transmute(at(STRING_INTO_ANY));

    let mut plain = arena.div();
    let s = arena.style_mut(&mut plain);
    px(s, 0x1f8, 0.0);
    s.add(0x88).cast::<u32>().write(1);
    s.add(0x8c).cast::<[f32; 4]>().write(hsla(argb));
    let (mut sized, mut cut) = (MaybeUninit::<Div>::uninit(), MaybeUninit::<Div>::uninit());
    text_variant(sized.as_mut_ptr(), &mut plain, variant);
    truncate(cut.as_mut_ptr(), sized.as_mut_ptr());
    let mut cut = cut.assume_init();
    let (mut shared, mut any) = ([0; 3], [0; 4]);
    string(&mut shared, value.as_ptr(), value.len());
    into_any(&mut any, &mut shared);
    arena.push_any(&mut cut, &mut any);
    cut
}

pub(super) unsafe fn flex(arena: &Arena, gap: f32, [top, right, bottom, left]: [f32; 4]) -> Div {
    let mut row = arena.flex();
    let s = arena.style_mut(&mut row);
    for (at, value) in [(0x1b8, gap), (0x1c0, gap), (0x198, top), (0x1a0, right), (0x1a8, bottom), (0x1b0, left)] {
        px(s, at, value);
    }
    row
}

/// (a part of the parent's: all of it)
pub(super) unsafe fn whole_width(style: *mut u8) {
    style.add(0x1e8).cast::<[u32; 2]>().write([2, 1f32.to_bits()]);
}

fn opaque(rgb: u32) -> u32 {
    0xff00_0000 | rgb
}

fn picture(image: &Image, argb: u32) -> Option<std::sync::Arc<str>> {
    glyph_url(&Glyph { image: image.clone(), argb: Some(argb), fallback: None }, 16.0)
}

unsafe fn line(arena: &Arena, Line { plugin, scope, key, pieces }: Line, padding: [f32; 4]) -> Div {
    let mut row = flex(arena, 6.0, padding);
    whole_width(arena.style_mut(&mut row));
    let parent = (&mut row as *mut Div).cast();
    for piece in pieces {
        match piece.widget {
            Widget::Text { value, style, rgb } => {
                let (variant, token) = match style {
                    TextStyle::Heading => (BODY_SM_SEMIBOLD, "text-strong"),
                    TextStyle::Label => (BODY_XS_SEMIBOLD, "text-default"),
                    TextStyle::Muted => (BODY_XS_MEDIUM, "text-muted"),
                    _ => (BODY_XS_MEDIUM, "text-default"),
                };
                let argb = rgb.map_or_else(|| token_argb(&[token, "text-muted"]), opaque);
                arena.child(parent, &mut text(arena, &value, variant, argb));
            }
            Widget::Icon(image) => {
                if let Some(url) = picture(&image, token_argb(&["icon-muted"])) {
                    arena.image_box(parent, &url, 16.0, 0.0);
                }
            }
            Widget::Button { label, icon, active, disabled, active_rgb, .. } => {
                let argb = match (active, active_rgb) {
                    (true, Some(rgb)) => opaque(rgb),
                    (true, None) => token_argb(&["interactive-icon-active", "text-strong"]),
                    _ if disabled => token_argb(&["icon-muted"]),
                    _ => token_argb(&["interactive-icon-default", "icon-muted"]),
                };
                let url = icon.and_then(|image| picture(&image, argb));
                if url.is_none() && label.trim().is_empty() {
                    continue;
                }
                let mut button = flex(arena, 4.0, [4.0; 4]);
                let inside = (&mut button as *mut Div).cast();
                if let Some(url) = url {
                    arena.image_box(inside, &url, 16.0, 0.0);
                }
                if !label.is_empty() {
                    arena.child(inside, &mut text(arena, &label, BODY_XS_SEMIBOLD, argb));
                }
                if !disabled {
                    *arena.style_mut(&mut button).add(0x27d) = 5; // CursorStyle::PointingHand
                    let (plugin, node) = (plugin.clone(), piece.tag);
                    header::attach_mouse_up(&mut button, Box::new(move |_| services::press(plugin.clone(), scope, key, node)));
                }
                arena.child(parent, &mut button);
            }
            _ => {}
        }
    }
    row
}

const MEMBERS_SITE: usize = 0x0ddf_2a66;
const ASIDE_CHILD: usize = 0x0b1e_4570;

pub(super) fn members_group() -> Group {
    Group {
        name: "native_member_line",
        active: &MEMBERS,
        layout: Default::default(),
        uses: &[],
        sites: vec![Site::new(MEMBERS_SITE, ASIDE_CHILD, members as *const ())],
        hook: None,
        data: &[(0x1818_01b8, b"member-list-aside")],
        evidence: &[
            // The list's outer element, a column, just before the scrolling part is added to it
            (0x0ddf_2802, &[0x4c, 0x8d, 5, 0xaf, 0xd9, 0x38, 0xa]),
            (0x0ddf_2843, &[0xe8, 0x88, 0x4a, 0xa1, 0xfd]),
            (0x0b80_72f3, &[0xc6, 0x80, 0x77, 2, 0, 0, 1]),
            (0x0ddf_286b, &[0xe8, 0x20, 3, 0x73, 0xfd]),
            (0x0b52_2bb3, &[0xc6, 0x80, 0x78, 2, 0, 0, 1]),
            (0x0ddf_2a55, &[0x48, 0x8d, 0x8d, 0xf0, 0x12, 0, 0, 0x48, 0x8d, 0x95, 0xe0, 9, 0, 0, 0x49, 0x89, 0xf0]),
            (MEMBERS_SITE + 5, &[0x90, 0x31, 0xc0]),
            (ASIDE_CHILD, &[0x55, 0x56, 0x48, 0x83, 0xec, 0x78]),
            // Its children are pushed as any Div's are
            (ASIDE_CHILD + 0x3f, &[0xe8, 0x9c, 0x65, 0x60, 0]),
            (0x0b7e_ab50, &[0xe9, 0xbb, 0xaf, 0x74, 1]),
        ],
    }
}

unsafe extern "C" fn members(out: *mut Div, aside: *mut Div, list: *mut Div) -> *mut Div {
    if available(&Mount::MemberList) && !aside.is_null() {
        let _ = crate::cost::ui(crate::cost::Group::Views, || catch_unwind(AssertUnwindSafe(|| {
            let arena = Arena::get();
            for at in services::lines::at(&Mount::MemberList) {
                arena.child(aside.cast(), &mut line(&arena, at, [12.0, 16.0, 0.0, 16.0]));
            }
        })));
    }
    let child: unsafe extern "C" fn(*mut Div, *mut Div, *mut Div) -> *mut Div = transmute(at(ASIDE_CHILD));
    child(out, aside, list)
}

const PANELS_SITE: usize = 0x08d5_a4a8;
const PANELS_COLLECT: usize = 0x08d8_5fb2;
const HOSTED: usize = 0x08bf_49c8;
const VEC_GROW: usize = 0x13f3_d778;
const HOSTED_SIZE: usize = 0x168;

pub(super) fn panel_group() -> Group {
    Group {
        name: "native_panel_line",
        active: &PANEL,
        layout: Default::default(),
        uses: &[HOSTED, VEC_GROW],
        sites: vec![Site::new(PANELS_SITE, PANELS_COLLECT, panels as *const ())],
        hook: None,
        data: &[(0x1724_e89d, b"voice-panel")],
        evidence: &[
            // The voice panel is the last of the elements collected here, above your name
            (0x08d5_a287, &[0x48, 0x8d, 0x15, 0xf, 0x46, 0x4f, 0xe, 0x48, 0x8d, 0x8d, 0x10, 0x18, 0, 0, 0x41, 0xb8, 0xb, 0, 0, 0]),
            (0x08d5_a49a, &[0x48, 0x8d, 0x8d, 0xf0, 0x2a, 0, 0, 0x48, 0x8d, 0x95, 0x10, 0x18, 0, 0]),
            (PANELS_SITE + 5, &[0x90, 0x48, 0x8b, 0x85, 0, 0x2b, 0, 0]),
            // Vec { cap, ptr, len } of 0x168-byte elements, and how Phoenix grows one
            (0x08d8_6030, &[0x48, 0xc7, 0x46, 8, 8, 0, 0, 0, 0x48, 0x89, 0x46, 0x10]),
            (0x08d8_60cd, &[0x49, 0x89, 0x3e, 0x49, 0x89, 0x5e, 8, 0x49, 0xc7, 0x46, 0x10, 1, 0, 0, 0]),
            (0x08b9_8965, &[0x48, 0xc7, 0x44, 0x24, 0x20, 0x68, 1, 0, 0, 0x41, 0xb8, 1, 0, 0, 0, 0x41, 0xb9, 8, 0, 0, 0, 0x48, 0x89, 0xf1, 0x4c, 0x89, 0xf2]),
            (VEC_GROW, &[0x48, 0x83, 0xec, 0x28, 0x48, 0x8b, 0x44, 0x24, 0x50, 0x48, 0x89, 0x44, 0x24, 0x20]),
            // (out, name, name length, AnyElement) -> one such element
            (HOSTED, &[0x55, 0x56, 0x57, 0x48, 0x81, 0xec, 0xf0, 4, 0, 0]),
            (HOSTED + 0x124, &[0x41, 0xb8, 0x68, 1, 0, 0, 0x48, 0x89, 0xf1]),
            // Style: display flex, a column
            (0x0cff_d74f, &[0xc6, 0x80, 0x77, 2, 0, 0, 1]),
            (0x0cff_daef, &[0xc6, 0x80, 0x78, 2, 0, 0, 1]),
        ],
    }
}

#[repr(C)]
struct PhxVec {
    cap: usize,
    ptr: *mut [u64; HOSTED_SIZE / 8],
    len: usize,
}

unsafe extern "C" fn panels(out: *mut PhxVec, elements: *mut c_void) -> *mut PhxVec {
    let collect: unsafe extern "C" fn(*mut PhxVec, *mut c_void) -> *mut PhxVec = transmute(at(PANELS_COLLECT));
    let out = collect(out, elements);
    if available(&Mount::UserPanel) && !out.is_null() {
        let _ = crate::cost::ui(crate::cost::Group::Views, || catch_unwind(AssertUnwindSafe(|| add_lines(&mut *out))));
    }
    out
}

unsafe fn add_lines(panels: &mut PhxVec) {
    let lines = services::lines::at(&Mount::UserPanel);
    if lines.is_empty() {
        return;
    }
    let arena = Arena::get();
    let mut column = arena.div();
    let s = arena.style_mut(&mut column);
    *s.add(0x277) = 1; // Display::Flex
    *s.add(0x278) = 1; // FlexDirection::Column
    whole_width(s);
    for at in lines {
        arena.child((&mut column as *mut Div).cast(), &mut line(&arena, at, [6.0, 8.0, 6.0, 12.0]));
    }
    let host: unsafe extern "C" fn(*mut [u64; HOSTED_SIZE / 8], *const u8, usize, *mut [u64; 4]) = transmute(at(HOSTED));
    let grow: unsafe extern "C" fn(*mut PhxVec, usize, usize, usize, usize) = transmute(at(VEC_GROW));
    const NAME: &str = "evi-lines";
    let mut hosted = MaybeUninit::uninit();
    host(hosted.as_mut_ptr(), NAME.as_ptr(), NAME.len(), &mut arena.any(&mut column));
    if panels.len == panels.cap {
        grow(panels, panels.len, 1, 8, HOSTED_SIZE);
    }
    panels.ptr.add(panels.len).write(hosted.assume_init());
    panels.len += 1;
}
