//! Plugins' text inside Phoenix's own panels, in one of Phoenix's text styles (2.0.101989).
use super::*;
use crate::{
    gpui_abi::rgb_to_hsla,
    native_rows::lists::{px, Arena, Div, SHARED_STR_NEW},
};
use std::mem::{transmute, MaybeUninit};

static TEXT: AtomicBool = AtomicBool::new(false);

pub(super) fn can_draw() -> bool {
    TEXT.load(Ordering::Acquire)
}

const TEXT_VARIANT: usize = 0x0b52_5730;
const TRUNCATE: usize = 0x0b52_53a0;
const STRING_INTO_ANY: usize = 0x0ce9_dfe0;
/// 0x28 bytes for each of Phoenix's text styles
const TEXT_STYLES: usize = 0x1759_9d88;
pub(super) const BODY_XS_MEDIUM: u16 = 13;

pub(super) fn text_group() -> Group {
    Group {
        name: "native_line_text",
        active: &TEXT,
        layout: Layout {
            // Size 12, line height 16 and weight 500 of the style above
            cells: &[(TEXT_STYLES, 0x218, 0x4180_0000_4140_0000), (TEXT_STYLES, 0x220, 0x1f4_0000_0000)],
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
            // Style: the text's colour
            (0x0b52_55f9, &[0xc7, 0x80, 0x88, 0, 0, 0, 1, 0, 0, 0, 0x0f, 0x10, 0x45, 0x34, 0x0f, 0x11, 0x80, 0x8c, 0, 0, 0]),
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
