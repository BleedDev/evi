//! Phoenix 2.0.101989. Only the host knows the two representations of a row.
use super::{header_marks, lists, marks, tips, RowIcon, What, ICON, READY};
use crate::{
    gpui_abi::PhxString,
    native_ui::{at, menu, offset},
};
#[cfg(windows)]
use crate::native_ui::{Arg, Check, Extra, Group, Layout, Site};
use evi_plugin::{Place, Slot};
use std::{ffi::c_void, mem::{transmute, MaybeUninit}, sync::atomic::{AtomicBool, Ordering}};

#[cfg(windows)]
const MEMBER_SITE: usize = 0x0ddd_7c52;
#[cfg(windows)]
const MEMBER_NAME: usize = 0x0dde_0c5d;
pub(super) const DIV_NEW: usize = 0x06c3_f7f0;
#[cfg(windows)]
/// Phoenix has it several times over: the one the chat header calls
const DIV_NEW_CALL: usize = 0x05f0_e56d;
#[cfg(windows)]
const DIV_SIZE: usize = 0x1253_13ea;
#[cfg(windows)]
pub(super) const DIV_ROW: usize = 0x1254_dda2;
#[cfg(windows)]
pub(super) const DIV_CENTER: usize = 0x1254_e0cb;
/// The chat header gives the time 4 of Phoenix's pixels of space before it with these two
#[cfg(windows)]
const DIV_MARGIN_LEFT: usize = 0x0a06_09e3;
#[cfg(windows)]
const DIV_MARGIN_LEFT_CALL: usize = 0x05f0_df10;
#[cfg(windows)]
const PIXELS: usize = 0x0d3b_3358;
#[cfg(windows)]
const PIXELS_CALL: usize = 0x05f0_defd;
pub(super) const DIV_APPEND: usize = 0x1250_c5e7;
#[cfg(windows)]
pub(super) const DIV_MIN_WIDTH: usize = 0x1253_46fd;
#[cfg(windows)]
const DIV_BACKGROUND: usize = 0x1253_0e8b;

/// The time's own look: 12 px high in lines of 16, weight 500
#[cfg(windows)]
const DIV_VARIANT: usize = 0x0e78_69ef;
#[cfg(windows)]
const DIV_VARIANT_CALL: usize = 0x05f0_df24;
#[cfg(windows)]
const BODY_XS_MEDIUM: u16 = 13;
#[cfg(windows)]
const DIV_TEXT_COLOUR: usize = 0x0a17_ca8c;
#[cfg(windows)]
const DIV_TEXT_COLOUR_CALL: usize = 0x05f0_dfba;
#[cfg(windows)]
const DIV_FLEX_NONE: usize = 0x0b0c_c9f0;
#[cfg(windows)]
const DIV_TEXT: usize = 0x0ab5_19d0;
#[cfg(windows)]
const DIV_TOOLTIP: usize = 0x0abd_5c20;
/// A div's style, for changing it: DIV_SIZE begins with it
#[cfg(windows)]
const DIV_STYLE: usize = 0x1254_bf7f;
#[cfg(windows)]
const DIV_STYLE_CALL: usize = DIV_SIZE + 0x24;
#[cfg(windows)]
const DIV_FONT_SIZE: usize = 0x0e72_32c4;

const RVA_DIV_INNER: usize = 0x0b01_ece0;
const RVA_DIV_PUSH_CHILD: usize = 0x0ae2_e1a0;
const RVA_ICON_BUILD: usize = 0x0a04_54ca;
const RVA_ICON_INTO_ANY: usize = 0x0062_1a1a;
const RVA_HEADER_FN: usize = 0x05f0_b874;
#[cfg(windows)]
const RVA_HEADER_SITE: usize = 0x05f0_e556;

#[cfg(windows)]
const EVIDENCE: &[Check] = &[
    // Chat header & retained div helpers
    (0x05f0_dc4c, &[0x48, 0x89, 0x8d, 0xd0, 5, 0, 0]),
    (0x05f0_e50b, &[0x4c, 0x8d, 0x8d, 0x30, 4, 0, 0, 0x49, 0x89, 0x11]),
    (0x05f0_e520, &[0x49, 0x89, 0x41, 0x10, 0x49, 0x89, 0x49, 0x18]),
    (DIV_MIN_WIDTH, &[0x55, 0x48, 0x83, 0xec, 0x40, 0x48, 0x8d, 0x6c, 0x24, 0x40]),
    (DIV_MIN_WIDTH + 0x32, &[0x48, 0x89, 0x88, 0xf8, 1, 0, 0]),
    (DIV_BACKGROUND, &[0x55, 0x56, 0x48, 0x83, 0xec, 0x38, 0x48, 0x8d, 0x6c, 0x24, 0x30]),
    (DIV_BACKGROUND + 0x26, &[0x48, 0xc7, 0x80, 0x50, 1, 0, 0, 0, 0, 0, 0, 0x0f, 0x10, 6, 0x0f, 0x11, 0x80, 0x58, 1, 0, 0]),
    (DIV_ROW, &[0x55, 0x48, 0x83, 0xec, 0x30, 0x48, 0x8d, 0x6c, 0x24, 0x30]),
    (DIV_CENTER, &[0x55, 0x48, 0x83, 0xec, 0x30, 0x48, 0x8d, 0x6c, 0x24, 0x30]),
    (PIXELS_CALL - 2, &[0xb1, 4, 0xe8, 0x56, 0x54, 0x4a, 7]),
    (PIXELS_CALL + 0xd, &[0x48, 0x89, 0xf1, 0x0f, 0x28, 0xc8, 0xe8, 0xce, 0x2a, 0x15, 4]),
    (PIXELS, &[0x0f, 0xb6, 0xc1]),
    (DIV_MARGIN_LEFT, &[0x55, 0x48, 0x83, 0xec, 0x40, 0x48, 0x8d, 0x6c, 0x24, 0x40]),
    (DIV_MARGIN_LEFT + 0x32, &[0x48, 0x89, 0x88, 0x30, 2, 0, 0]),
    (DIV_APPEND, &[0x55, 0x56, 0x48, 0x81, 0xec, 0x88, 0, 0, 0]),
    (DIV_NEW, &[0xe9, 0x6b, 0x85, 0x35, 0x04]),
    (DIV_NEW_CALL, &[0xe8, 0x7e, 0x12, 0xd3, 0, 0x90, 0xc6, 0x85, 0x32, 6, 0, 0, 1, 0x48, 0x89, 0xc1]),
    (DIV_SIZE, &[0x55, 0x48, 0x83, 0xec, 0x40, 0x48, 0x8d, 0x6c, 0x24, 0x40]),
    (DIV_SIZE + 0x32, &[0x48, 0x89, 0x88, 0xe8, 1, 0, 0, 0x48, 0x89, 0x88, 0xf0, 1, 0, 0]),
    (0x0ddd_618d, &[0x48, 0x81, 0xec, 8, 9, 0, 0, 0x48, 0x8d, 0xac, 0x24, 0x80, 0, 0, 0]),
    (0x0ddd_61ea, &[0x48, 0x8b, 0x82, 0x70, 2, 0, 0, 0x48, 0x89, 0x85, 0x68, 7, 0, 0]),
    (MEMBER_SITE + 5, &[0x90, 0x48, 0x89, 0x85, 0x60, 3, 0, 0]),
    (MEMBER_NAME, &[0x55, 0x56, 0x48, 0x81, 0xec, 0x98, 0, 0, 0]),
    (RVA_ICON_BUILD, &[0x55, 0x56, 0x53, 0x48, 0x83, 0xec, 0x60]),
    (RVA_ICON_INTO_ANY, &[0x55, 0x56, 0x57, 0x48, 0x81, 0xec, 0xe0, 0x00]),
    (RVA_DIV_PUSH_CHILD, &[0x55, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x58]),
    (RVA_DIV_INNER, &[0xe9, 0x4b, 0xbd, 0xf9, 0xff]),
    (RVA_HEADER_FN, &[0x55, 0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53]),
    // Friends & DM arena list layout
    (0x02a7_aa8a, &[0x49, 0x8b, 0x46, 0x70, 0x49, 0x8b, 0x56, 0x10]),
    (0x02a7_aac6, &[0x48, 0x89, 0x85, 0x88, 0x39, 0, 0]),
    (0x02a8_70e4, &[0x48, 0x8d, 0x8d, 0xc0, 0x27, 0, 0, 0x48, 0x8d, 0x95, 0xb0, 0x1e, 0, 0]),
    (lists::FRIEND_SITE + 5, &[0x90]),
    (lists::FRIEND_TAG, &[0x55, 0x56, 0x48, 0x83, 0xec, 0x38, 0x48, 0x8d, 0x6c, 0x24, 0x30]),
    (0x015a_dc65, &[0x48, 0x8b, 0x41, 0x58, 0x48, 0x89, 0x85, 0x20, 0x17, 0, 0]),
    (0x015b_22d2, &[0x48, 0x8b, 0x95, 0x20, 0x17, 0, 0]),
    (0x015b_231e, &[0xe8, 0x2f, 0x83, 0x83, 0x10]),
    (0x11de_a686, &[0x48, 0x89, 0xd7, 0x48, 0x89, 0xce]),
    (0x11de_ac73, &[0x48, 0x8d, 0x8d, 0x88, 5, 0, 0, 0x48, 0x8d, 0x55, 0xb0]),
    (lists::DM_SITE + 5, &[0x90]),
    (lists::DM_TAG, &[0x55, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0xc8, 0, 0, 0]),
    (lists::NEW, &[0x55, 0x56, 0x57, 0x48, 0x81, 0xec, 0x40, 5, 0, 0]),
    (lists::STYLE, &[0x48, 0x83, 0xec, 0x28, 0x48, 0x8b, 1, 0x48, 0x85, 0xc0]),
    (lists::STYLE + 0x12, &[0x48, 0x8b, 0x41, 8, 0x48, 0x8b, 0x80, 0x48, 4, 0, 0]),
    (0x0cff_ae35, &[0xc7, 0x80, 0x54, 1, 0, 0, 2, 0, 0, 0]),
    (0x0cff_ade5, &[0xc7, 0x80, 0x10, 1, 0, 0, 2, 0, 0, 0]),
    (0x0cff_aea3, &[0xc7, 0x80, 0xe8, 1, 0, 0, 0xfe, 0xff, 0xff, 0xff]),
    (0x0cff_af1a, &[0xc7, 0x80, 0x50, 2, 0, 0, 0, 0, 0, 0]),
    (0x0cff_af45, &[0xc7, 0x80, 0x72, 2, 0, 0, 2, 2, 2, 2]),
    (lists::INTO_ANY, &[0xe9, 0x6b, 5, 0xea, 0xff]),
    (0x0ce9_e1f0, &[0x55, 0x56, 0x53, 0x48, 0x81, 0xec, 0x70, 1, 0, 0]),
    (lists::PUSH, &[0x48, 0x83, 0xc1, 0x40, 0xe9, 0x97, 0x39, 0, 0]),
    (lists::SHARED_STR_NEW, &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x40, 0x4c]),
    (lists::IMG_NEW, &[0x55, 0x56, 0x48, 0x81, 0xec, 0x28, 0x05, 0x00, 0x00, 0x48, 0x8d, 0xac]),
    (lists::IMG_SIZE_FULL, &[0x56, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xce, 0x48, 0x8b, 0x82, 0x48]),
    (lists::IMG_INTO_ANY, &[0x55, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x18, 0x0b, 0x00, 0x00, 0x48]),
    // Phoenix has other kinds of image with the same code, of other sizes: these are of the size `Img` is
    (lists::IMG_NEW + 0x50, &[0x41, 0xb8, 0xf8, 4, 0, 0]),
    (lists::IMG_SIZE_FULL + 0x27, &[0x41, 0xb8, 0x68, 5, 0, 0]),
    (lists::IMG_INTO_ANY + 0x41, &[0x41, 0xb8, 0x68, 5, 0, 0]),
    (lists::IMG_INTO_ANY + 0x9a, &[0x41, 0xb8, 0x68, 5, 0, 0]),
    (lists::IMG_NEW_CALL - 0xb, &[0x48, 0x8d, 0x4d, 0xa8, 0x48, 0x8d, 0x95, 0x78, 0x0a, 0, 0, 0xe8, 0x2c, 0x2e, 0x2a, 3]),
    (lists::IMG_SIZE_FULL_CALL - 0xb, &[0x48, 0x8d, 0x4d, 0xa8, 0x48, 0x8d, 0x95, 0x10, 5, 0, 0, 0xe8, 0xf3, 0x36, 0xb1, 0]),
    (lists::IMG_INTO_ANY_CALL - 0xb, &[0x48, 0x8d, 0x8d, 0x10, 5, 0, 0, 0x48, 0x8d, 0x55, 0xa8, 0xe8, 0xa4, 5, 0x85, 2]),
];

#[cfg(not(windows))]
#[path = "linux.rs"]
pub(super) mod linux;
#[cfg(not(windows))]
pub(crate) use linux::group;

#[cfg(windows)]
pub(crate) fn group() -> Group {
    Group {
        name: "native_person_rows",
        active: &READY,
        layout: Layout {
            moves: &[&[0x0ddd_61ea], &[0x02a7_aa8a], &[0x02a7_aa8e], &[0x015a_dc65]],
            leads: &[(DIV_NEW_CALL, DIV_NEW), (DIV_MARGIN_LEFT_CALL, DIV_MARGIN_LEFT), (PIXELS_CALL, PIXELS), (lists::IMG_NEW_CALL, lists::IMG_NEW), (lists::IMG_SIZE_FULL_CALL, lists::IMG_SIZE_FULL), (lists::IMG_INTO_ANY_CALL, lists::IMG_INTO_ANY)],
            ..Default::default()
        },
        uses: &[
            DIV_NEW, DIV_SIZE, DIV_ROW, DIV_CENTER, DIV_MARGIN_LEFT, PIXELS, DIV_APPEND, DIV_MIN_WIDTH, DIV_BACKGROUND, RVA_DIV_INNER, RVA_DIV_PUSH_CHILD, RVA_ICON_BUILD, RVA_ICON_INTO_ANY,
            lists::NEW, lists::STYLE, lists::INTO_ANY, lists::PUSH, lists::SHARED_STR_NEW, lists::IMG_NEW, lists::IMG_SIZE_FULL, lists::IMG_INTO_ANY,
        ],
        evidence: EVIDENCE,
        data: &[],
        hook: None,
        sites: vec![
            Site::new(RVA_HEADER_SITE, RVA_HEADER_FN, header_detour as *const ()),
            Site::with(MEMBER_SITE, MEMBER_NAME, member_name as *const (), &[Extra::Value(Arg::R8, 0x0ddd_61f1)]),
            Site::with(lists::FRIEND_SITE, lists::FRIEND_TAG, lists::friend as *const (), &[Extra::Value(Arg::R9, 0x02a7_aac6)]),
            Site::with(lists::DM_SITE, lists::DM_TAG, lists::dm as *const (), &[Extra::Register(Arg::R9, 0x11de_a686)]),
        ],
    }
}

static TEXTS: AtomicBool = AtomicBool::new(false);

/// Whether rows can have texts, and Phoenix's own tooltips
pub(crate) fn texts() -> bool {
    TEXTS.load(Ordering::Acquire) && menu::available()
}

#[cfg(windows)]
pub(crate) fn text_group() -> Group {
    Group {
        name: "native_row_text",
        active: &TEXTS,
        layout: Layout { leads: &[(DIV_VARIANT_CALL, DIV_VARIANT), (DIV_TEXT_COLOUR_CALL, DIV_TEXT_COLOUR), (DIV_STYLE_CALL, DIV_STYLE)], ..Default::default() },
        uses: &[DIV_VARIANT, DIV_TEXT_COLOUR, DIV_FLEX_NONE, DIV_TEXT, DIV_TOOLTIP, DIV_STYLE],
        sites: vec![],
        hook: None,
        data: &[],
        evidence: &[
            (DIV_VARIANT_CALL - 4, &[0x66, 0xba, 0x0d, 0, 0xe8, 0xc6, 0x8a, 0x87, 8]),
            (DIV_TEXT_COLOUR_CALL, &[0xe8, 0xcd, 0xea, 0x26, 4]),
            (DIV_STYLE_CALL, &[0xe8, 0x6c, 0xab, 1, 0]),
            (DIV_VARIANT, &[0x55, 0x56, 0x57, 0x48, 0x83, 0xec, 0x40, 0x48, 0x8d, 0x6c, 0x24, 0x40, 0x48, 0xc7, 0x45, 0xf8, 0xfe, 0xff, 0xff, 0xff, 0x66, 0x89, 0xd6, 0x48, 0x89, 0xcf]),
            (DIV_TEXT_COLOUR, &[0x55, 0x56, 0x48, 0x83, 0xec, 0x48, 0x48, 0x8d, 0x6c, 0x24, 0x40, 0x48, 0xc7, 0x45, 0, 0xfe, 0xff, 0xff, 0xff, 0x48, 0x89, 0xce]),
            (DIV_FLEX_NONE, &[0x55, 0x56, 0x48, 0x83, 0xec, 0x38, 0x48, 0x8d, 0x6c, 0x24, 0x30, 0x48, 0xc7, 0x45, 0, 0xfe, 0xff, 0xff, 0xff, 0x48, 0x89, 0x4d, 0xf8]),
            (DIV_TEXT, &[0x55, 0x56, 0x48, 0x81, 0xec, 0xd8, 0, 0, 0, 0x48, 0x8d, 0xac, 0x24, 0x80, 0, 0, 0]),
            (DIV_TOOLTIP, &[0x55, 0x48, 0x81, 0xec, 0xd0, 0, 0, 0, 0x48, 0x8d, 0xac, 0x24, 0x80, 0, 0, 0]),
            // Its fifth argument, then the third and fourth, and the box it keeps them in
            (DIV_TOOLTIP + 0x18, &[0x8b, 0x85, 0x80, 0, 0, 0]),
            (DIV_TOOLTIP + 0x41, &[0x4c, 0x89, 0x4d, 0xd8, 0x89, 0x45, 0xe0]),
            (DIV_TOOLTIP + 0x6c, &[0x66, 0xc7, 0x45, 0x20, 0xfe, 0xff]),
            (DIV_TOOLTIP + 0x7f, &[0xb9, 0x60, 0, 0, 0, 0xba, 8, 0, 0, 0]),
            (DIV_TOOLTIP + 0xdf, &[0x48, 5, 0xa0, 0, 0, 0]),
            (DIV_STYLE, &[0x56, 0x48, 0x83, 0xec, 0x20]),
            (DIV_STYLE + 0x44, &[0x48, 0x83, 0xc0, 0x10, 0x48, 0x83, 0xc4, 0x20]),
            // Where a style keeps the height of its letters: in pixels (0), and how many
            (DIV_FONT_SIZE + 0x29, &[0xc7, 0x40, 0x38, 0, 0, 0, 0, 0xf3, 0x0f, 0x11, 0x70, 0x3c]),
        ],
    }
}

type HeaderFn = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut *mut c_void) -> *mut c_void;
#[cfg(windows)]
type DivInnerFn = unsafe extern "C" fn(*mut *mut c_void) -> *mut c_void;
#[cfg(windows)]
type DivPushChildFn = unsafe extern "C" fn(*mut c_void, *const [u8; 32]);
#[cfg(windows)]
type IconBuildFn = unsafe extern "C" fn(*mut [u8; 0xa8], *const PhxString, f32, u8) -> *mut [u8; 0xa8];
#[cfg(windows)]
type IconIntoAnyFn = unsafe extern "C" fn(*mut [u8; 32], *mut [u8; 0xa8]) -> *mut [u8; 32];
/// A div with something done to it: it's given back, and the one passed is gone
type Div = *mut c_void;
#[cfg(windows)]
type Changed = unsafe extern "C" fn(Div) -> Div;
#[cfg(windows)]
type Sized = unsafe extern "C" fn(Div, f32) -> Div;
/// Phoenix takes the string over
#[cfg(windows)]
type Written = unsafe extern "C" fn(Div, *const [u64; 3]) -> Div;

/// How large Discord's own zoom makes one pixel. Only on Phoenix's own thread, while it builds a row
#[cfg(windows)]
pub(super) unsafe fn zoom() -> f32 {
    let pixels: unsafe extern "C" fn(u8) -> f32 = transmute(at(PIXELS));
    let zoom = pixels(1);
    if zoom.is_finite() && (0.1..=10.0).contains(&zoom) { zoom } else { 1.0 }
}

/// (not looked for there)
#[cfg(not(windows))]
pub(super) unsafe fn zoom() -> f32 {
    1.0
}

#[cfg(windows)]
unsafe fn smol(text: &str) -> MaybeUninit<[u64; 3]> {
    let mut out = MaybeUninit::<[u64; 3]>::uninit();
    menu::smol(out.as_mut_ptr().cast(), text);
    out
}

/// Phoenix's own tooltip over it, as over its icons: at once, and above unless there's no room
#[cfg(windows)]
unsafe fn tooltip(div: Div, tip: &str) -> Div {
    if tip.is_empty() || !texts() {
        return div;
    }
    let set: unsafe extern "C" fn(Div, *const [u64; 3], u8, u64, u32) -> Div = transmute(at(DIV_TOOLTIP));
    set(div, smol(tip).as_ptr(), 0, 0, 0)
}

/// A text as the time in a chat header looks, `px` high
#[cfg(windows)]
unsafe fn small_text(text: &str, px: u8) -> Div {
    let new_div: unsafe extern "C" fn() -> Div = transmute(at(DIV_NEW));
    let flex_none: Changed = transmute(at(DIV_FLEX_NONE));
    let variant: unsafe extern "C" fn(Div, u16) -> Div = transmute(at(DIV_VARIANT));
    let colour: unsafe extern "C" fn(Div, u32) -> Div = transmute(at(DIV_TEXT_COLOUR));
    let style: unsafe extern "C" fn(*mut Div) -> *mut u8 = transmute(at(DIV_STYLE));
    let put: Written = transmute(at(DIV_TEXT));
    let append: unsafe extern "C" fn(Div, Div) -> Div = transmute(at(DIV_APPEND));
    // 0xAARRGGBB to 0xRRGGBBAA
    let muted = crate::plugins::people::token_argb(&["text-muted", "chat-text-muted"]).rotate_left(8);
    let mut div = colour(variant(flex_none(new_div()), BODY_XS_MEDIUM), muted);
    if px != 12 {
        // What Discord's zoom and font scale made of 12
        let at = style(&mut div).add(offset(DIV_FONT_SIZE + 0x29, 0x38) as usize).cast::<[u32; 2]>();
        let [unit, size] = at.read_unaligned();
        if unit == 0 {
            at.write_unaligned([0, (f32::from_bits(size) * f32::from(px) / 12.0).to_bits()]);
        }
    }
    append(div, put(new_div(), smol(text).as_ptr()))
}

/// How far a piece is from what's before it
#[derive(Clone, Copy)]
pub(super) struct Space {
    pub icon: f32,
    pub text: f32,
}

#[cfg(not(windows))]
use linux::kept::append_marks;

/// `space`: they go after what's in `div_out`, in a row with it. None: into `div_out` itself, which has space between
/// what's in it
#[cfg(windows)]
pub(super) unsafe fn append_marks(div_out: &mut Div, icons: &[RowIcon], size_px: f32, space: Option<Space>) {
    if icons.is_empty() || (space.is_none() && (*div_out).is_null()) || !menu::available() {
        return;
    }
    let div_inner: DivInnerFn = transmute(at(RVA_DIV_INNER));
    let div_push: DivPushChildFn = transmute(at(RVA_DIV_PUSH_CHILD));
    let icon_build: IconBuildFn = transmute(at(RVA_ICON_BUILD));
    let icon_into_any: IconIntoAnyFn = transmute(at(RVA_ICON_INTO_ANY));
    let new_div: unsafe extern "C" fn() -> Div = transmute(at(DIV_NEW));
    let size_div: Sized = transmute(at(DIV_SIZE));
    let append: unsafe extern "C" fn(Div, Div) -> Div = transmute(at(DIV_APPEND));
    let min_width: Sized = transmute(at(DIV_MIN_WIDTH));
    let margin_left: Sized = transmute(at(DIV_MARGIN_LEFT));
    let background: unsafe extern "C" fn(Div, *const [f32; 4]) -> Div = transmute(at(DIV_BACKGROUND));
    let zoom = zoom();
    let size = size_px * zoom;
    if space.is_some() {
        let row: Changed = transmute(at(DIV_ROW));
        let center: Changed = transmute(at(DIV_CENTER));
        let before = std::mem::replace(div_out, center(row(new_div())));
        if !before.is_null() {
            *div_out = append(*div_out, before);
        }
    }
    for icon in icons {
        let mut slot = match &icon.what {
            What::Text(text, px) => small_text(text, *px),
            What::Picture(url) => {
                // Allocate a genuine Phoenix-owned Rust `String` so Phoenix frees its own buffer.
                let Some(src) = PhxString::clone_to_phoenix(url) else { continue };
                let mut slot = min_width(size_div(new_div(), size), size);
                if icon.tag != 0 {
                    slot = background(slot, &tips::background(icon.tag));
                }
                let holder = div_inner(&mut slot);
                let mut image = [0u8; 0xa8];
                icon_build(&mut image, &src, size, 0);
                image[0x9d] = 1; // Matches Phoenix's SVG icon builder at 0x906c55a.
                let mut any_elem = [0u8; 32];
                icon_into_any(&mut any_elem, &mut image);
                div_push(holder, &any_elem);
                slot
            }
        };
        if let Some(space) = space {
            let from = if icon.picture().is_some() { space.icon } else { space.text };
            slot = margin_left(slot, from * zoom);
        }
        if icon.tag == 0 {
            slot = tooltip(slot, &icon.tip);
        }
        *div_out = append(*div_out, slot);
    }
}

pub(crate) unsafe fn retained_pin(div: *mut u8, priority: usize) -> *mut u8 {
    if div.is_null() || !super::kept_ready() {
        return div;
    }
    std::panic::catch_unwind(|| {
        let mut row = div.cast();
        if let Some(url) = super::pin_url(priority) {
            append_marks(&mut row, &[RowIcon { slot: Slot::AfterName, what: What::Picture(url), tag: 0, tip: String::new() }], ICON, None);
        }
        row.cast()
    })
    .unwrap_or(div)
}

type MemberName = unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void;

#[cfg(windows)]
unsafe extern "C" fn member_name(div: *mut c_void, tags: *mut c_void, user: u64) -> *mut c_void {
    let original: MemberName = transmute(at(MEMBER_NAME));
    named_member(original(div, tags), user)
}

unsafe fn named_member(mut name: *mut c_void, user: u64) -> *mut c_void {
    if super::kept_ready() {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::cost::ui(crate::cost::Group::Rows, || {
            append_marks(&mut name, &marks(user, Place::MemberList), ICON, None);
        })));
    }
    name
}

/// As far from the name as in Discord on the desktop: an icon 4, a text 6
const IN_CHAT: Space = Space { icon: 4.0, text: 6.0 };

/// `children`: the badges, the app's tag, the time, and one more. Any may be missing
unsafe fn marks_in_header(message: u64, children: *mut Div) {
    let Some(user) = crate::discord::people::header_author(message) else { return };
    let (after, before): (Vec<_>, Vec<_>) = header_marks(user, message).into_iter().partition(|i| i.slot == Slot::AfterTimestamp);
    append_marks(&mut *children, &before, ICON, Some(IN_CHAT));
    let timestamp = children.add(2);
    if !(*timestamp).is_null() {
        append_marks(&mut *timestamp, &after, ICON, Some(IN_CHAT));
    }
}

#[cfg(windows)]
unsafe extern "C" fn header_detour(style: *mut c_void, name: *mut c_void, prefix: *mut c_void, children: *mut *mut c_void) -> *mut c_void {
    let orig: HeaderFn = transmute(at(RVA_HEADER_FN));
    if !children.is_null() && READY.load(Ordering::Acquire) {
        let _ = std::panic::catch_unwind(|| crate::cost::ui(crate::cost::Group::Rows, || {
            let msg = children.cast::<u8>().wrapping_offset((offset(0x05f0_dc4c, 0x5d0) - offset(0x05f0_e50b, 0x430)) as isize).cast::<u64>().read_unaligned();
            marks_in_header(msg, children);
        }));
    }
    orig(style, name, prefix, children)
}
