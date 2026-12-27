//! Icons with a row's own round buttons (`Slot::Actions`).
use super::{
    all_marks,
    lists::{fill, px, Arena, Div, CORNER_RADII},
    tips, RowIcon,
};
use crate::{
    gpui_abi::rgb_to_hsla,
    native_ui::{at, offset, Arg, Extra, Group, Layout, Site},
};
use evi_plugin::{Place, Slot};
use std::{
    ffi::c_void,
    mem::{transmute, MaybeUninit},
    panic::catch_unwind,
    sync::atomic::{AtomicBool, Ordering},
};

static READY: AtomicBool = AtomicBool::new(false);

pub(crate) fn ready() -> bool {
    READY.load(Ordering::Acquire)
}

const BUTTONS_SITE: usize = 0x02a8_7517;
const CHILDREN: usize = 0x0b1e_5170;
pub(crate) const ZOOM: usize = 0x143f_fa10;
pub(crate) const THREAD_F32: usize = 0x0d3a_bb80;
const SIDE: f32 = 36.0;
const PICTURE: f32 = 20.0;

/// In the frame of the function that builds a row: whose it is, the theme, and whether the row is active
const USER: usize = 0x02a7_aac6;
const THEME: usize = 0x02a7_af22;
const ACTIVE: usize = 0x02a7_dc3c;

const BACKGROUND: usize = 0x68;
const BACKGROUND_ACTIVE: usize = 0x6c;

/// `(*mut Div, *mut Div, name, its length, RGBA)`
pub(crate) const GROUP_HOVER: usize = 0x0379_b221;
const ROW: &[u8] = b"friend-row";

pub(crate) fn group() -> Group {
    Group {
        name: "native_friend_actions",
        active: &READY,
        layout: Layout {
            // The user, the buttons' Vec, their container and the theme stay where they were put
            apart: &[
                (USER, 0x02a8_7117), (0x02a7_c9be, 0x02a8_457b), (0x02a7_c9be, 0x02a8_74de), (0x02a8_7490, 0x02a8_74ce), (0x02a8_74c7, 0x02a8_7510),
                (THEME, THEME + 7), (THEME, 0x02a8_729a), (THEME, 0x02a8_7a3f),
            ],
            ..Default::default()
        },
        uses: &[ZOOM, THREAD_F32, GROUP_HOVER],
        sites: vec![Site::with(BUTTONS_SITE, CHILDREN, friend as *const (), &[Extra::Address(Arg::R9, USER)])],
        hook: None,
        data: &[
            (0x1440_d56a, b"FRIENDS_ROW_ACTION_BUTTON_ACCESSIBILITY_LABEL_SEND_MESSAGE"),
            (0x1410_fe6c, &[0, 0, 0x10, 0x42]),
            (0x143f_f89c, ROW),
            (0x1410_d69c, &[0, 0, 0xa0, 0x41]),
        ],
        evidence: &[
            // The row's user, read again right after the site through r15
            (USER, &[0x48, 0x89, 0x85, 0x88, 0x39, 0, 0]),
            (0x02a8_7117, &[0x4c, 0x8d, 0xbd, 0x88, 0x39, 0, 0]),
            (0x02a8_7647, &[0x4c, 0x8d, 0x85, 0xd0, 0x18, 0, 0, 0x4d, 0x89, 0x38]),
            // The buttons' Vec starts empty; Message is the first a friend's row adds
            (0x02a7_c9be, &[0x48, 0x89, 0x85, 0x60, 0x39, 0, 0, 0x48, 0xc7, 0x85, 0x68, 0x39, 0, 0, 8, 0, 0, 0, 0x48, 0x89, 0x85, 0x70, 0x39, 0, 0]),
            (0x02a7_ddce, &[0x48, 0x8d, 0x15, 0x95, 0xf7, 0x98, 0x11]),
            (0x02a8_457b, &[0x48, 0x8b, 0xb5, 0x70, 0x39, 0, 0, 0x48, 0x3b, 0xb5, 0x60, 0x39, 0, 0]),
            (0x02a8_4598, &[0x48, 0x8b, 0x85, 0x68, 0x39, 0, 0, 0x48, 0x89, 0xf1, 0x48, 0xc1, 0xe1, 5]),
            // The container: a new Div, flex, a gap of 10 px by the zoom, then that Vec as its children
            (0x02a8_7490, &[0x48, 0x8d, 0x8d, 0xc0, 0x27, 0, 0, 0x48, 0x8d, 0x95, 0x20, 0x2f, 0, 0]),
            (0x02a8_74ab, &[0x48, 0x8d, 0xd, 0x5e, 0x85, 0x97, 0x11, 0xe8, 0xc9, 0x46, 0x92, 0xa, 0x90, 0xf3, 0xf, 0x59, 5, 0x84, 0x8f, 0x68, 0x11]),
            (0x02a8_74c7, &[0x48, 0x8d, 0x8d, 0x20, 0x2f, 0, 0, 0x48, 0x8d, 0x95, 0xc0, 0x27, 0, 0, 0x0f, 0x28, 0xd0, 0xe8, 0x63, 0x29, 0x76, 8]),
            (0x02a8_74de, &[
                0x48, 0x8b, 0x85, 0x70, 0x39, 0, 0, 0x4c, 0x8d, 0x85, 0xd0, 0x18, 0, 0, 0x49, 0x89, 0x40, 0x10, 0x0f, 0x10, 0x85, 0x60, 0x39, 0, 0, 0x41, 0x0f,
                0x29, 0,
            ]),
            (0x02a8_7509, &[0x48, 0x8d, 0x8d, 0xc0, 0x27, 0, 0, 0x48, 0x8d, 0x95, 0x20, 0x2f, 0, 0]),
            (BUTTONS_SITE + 5, &[0x90, 0x31, 0xc0]),
            (0x0b1e_9e6b, &[0x66, 0x0f, 0x7e, 0xf1, 0x48, 0xc1, 0xe1, 0x20, 0x48, 0x89, 0x88, 0xb8, 1, 0, 0, 0x48, 0x89, 0x88, 0xc0, 1, 0, 0]),
            // (out, Div, Vec): what's in the Vec goes after what the Div has
            (CHILDREN, &[0x55, 0x56, 0x48, 0x83, 0xec, 0x58]),
            (CHILDREN + 0x16, &[0x49, 0x8b, 0, 0x49, 0x8b, 0x48, 8, 0x4d, 0x8b, 0x40, 0x10]),
            (CHILDREN + 0x38, &[0x48, 0x89, 0x55, 0xf8, 0x48, 0x8d, 0x4a, 0x40]),
            // (&LocalKey<f32>) -> f32
            (THREAD_F32, &[0x48, 0x83, 0xec, 0x28, 0x48, 0x8b, 1, 0x31, 0xc9]),
            (THREAD_F32 + 0x14, &[0xf3, 0x0f, 0x10, 0, 0x48, 0x83, 0xc4, 0x28, 0xc3]),
            // The theme's colours: its kind, then where they are
            (THEME, &[0x48, 0x89, 0x8d, 0x48, 0x36, 0, 0, 0x48, 0x89, 0x95, 0x50, 0x36, 0, 0]),
            (0x02a8_729a, &[
                0x48, 0x8b, 0x8d, 0x48, 0x36, 0, 0, 0x48, 0x8b, 0x85, 0x50, 0x36, 0, 0, 0x48, 0x85, 0xc9, 0x74, 0x66, 0x83, 0xf9, 2, 0x75, 0x5d, 0x48, 0x83, 0xc0,
                0x10,
            ]),
            (0x02a8_730f, &[0x48, 0x83, 0xc0, 0x70]),
            (0x02a8_7a3f, &[0x48, 0x8d, 0x8d, 0x48, 0x36, 0, 0]),
            // A colour is RGBA, red in the highest byte
            (0x0cfc_d060, &[0x48, 0x89, 0xc8, 0x0f, 0xca, 0x66, 0x0f, 0x6e, 0xc2]),
            // Message: 36 px by the zoom, round, its picture centred, another background in an active row
            (0x02a8_12f6, &[0x48, 0x8d, 0xd, 0x13, 0xe7, 0x97, 0x11, 0xe8, 0x7e, 0xa8, 0x92, 0xa, 0x90, 0xf3, 0xf, 0x59, 5, 0x61, 0xeb, 0x68, 0x11]),
            (0x02a8_143b, &[0x44, 0x8b, 0x40, 0x68]),
            (0x02a8_30b7, &[0x44, 0x8b, 0x40, 0x6c]),
            (ACTIVE, &[0x8a, 0x85, 0x1e, 0x3c, 0, 0]),
            (0x02a7_dc7d, &[0x88, 0x42, 0x72]),
            (0x02a8_14b8, &[0x80, 0xbd, 0xa2, 0x38, 0, 0, 0]),
            // Its picture (0x5d): 20 px by the zoom
            (0x02a7_dc77, &[0x66, 0xc7, 0x42, 0x70, 0x5d, 0]),
            (0x02a8_3162, &[0x48, 0x8d, 0x8d, 0x20, 0x2f, 0, 0, 0xe8, 0x32, 0x21, 0x55, 0xa, 0x90, 0xf, 0xb7, 0x8d, 0xa0, 0x38, 0, 0]),
            (0x02a8_31ab, &[0x48, 0x8d, 0xd, 0x5e, 0xc8, 0x97, 0x11, 0xe8, 0xc9, 0x89, 0x92, 0xa, 0x90, 0xf3, 0xf, 0x59, 5, 0xdc, 0xa4, 0x68, 0x11]),
            (0x02a8_31c7, &[0x48, 0x8d, 0x8d, 0x20, 0x2f, 0, 0, 0x48, 0x8d, 0x95, 0xc0, 0x27, 0, 0, 0x0f, 0x28, 0xd0, 0xe8, 0xe3, 0x8f, 0x76, 8]),
            (0x0b1e_c1cf, &[0x66, 0x0f, 0x7e, 0xd1, 0x48, 0xc1, 0xe1, 0x20, 0x48, 0x89, 0x88, 0xe8, 1, 0, 0, 0x48, 0x89, 0x88, 0xf0, 1, 0, 0]),
            (0x0e10_4e01, &[0x48, 0x89, 0x82, 0xe8, 1, 0, 0, 0x48, 0x89, 0x82, 0xf0, 1, 0, 0]),
            (0x0e32_81bd, &[0x0f, 0x11, 0x82, 0x30, 1, 0, 0, 0x0f, 0x11, 0x82, 0x40, 1, 0, 0]),
            (0x0b0d_0818, &[0xc6, 0x82, 0x77, 2, 0, 0, 1]),
            (0x0b0d_07b8, &[0xc6, 0x82, 0x79, 2, 0, 0, 4]),
            (0x0b0d_07e8, &[0xc6, 0x82, 0x7c, 2, 0, 0, 4]),
            // The row's group, and what Message does while the mouse is on that group
            (0x02a8_5d2b, &[0x4c, 0x8d, 5, 0x6a, 0x9b, 0x97, 0x11]),
            (0x02a8_5d40, &[0x41, 0xb9, 0x0a, 0, 0, 0, 0xe8, 0x25, 0xb5, 0xb3, 7]),
            (0x0a5c_12b8, &[0x48, 0x8d, 0x88, 0xf0, 3, 0, 0]),
            (0x02a8_1497, &[0x4c, 0x8d, 5, 0xfe, 0xe3, 0x97, 0x11]),
            (0x02a8_14ac, &[0x41, 0xb9, 0x0a, 0, 0, 0, 0xe8, 0x71, 0xc9, 5, 0]),
            (0x02ad_de8f, &[0x44, 0x8b, 0x40, 0x6c]),
            // group_hover(out, Div, name, its length, RGBA): copies the name, boxes a style with that background
            (GROUP_HOVER, &[0x55, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x58, 5, 0, 0, 0x48, 0x8d, 0xac, 0x24, 0x80, 0, 0, 0]),
            (GROUP_HOVER + 0x1e, &[0x48, 0x89, 0x95, 0xc0, 4, 0, 0, 0x48, 0x89, 0xce, 0x48, 0x8d, 0x8d, 0xa0, 4, 0, 0, 0x4c, 0x89, 0xc2, 0x4d, 0x89, 0xc8, 0xe8, 8, 0xa4, 0x54, 0xa]),
            (GROUP_HOVER + 0x45, &[0x44, 0x8b, 0x85, 0x20, 5, 0, 0]),
            (GROUP_HOVER + 0x57, &[0xe8, 0xa3, 0x0a, 3, 8]),
            (GROUP_HOVER + 0xb5, &[0x48, 0x8b, 0x8d, 0xc0, 4, 0, 0, 0xe8, 0x9e, 0xf4, 0x84, 9, 0x90, 0x48, 5, 8, 4, 0, 0]),
            (GROUP_HOVER + 0xf4, &[0x41, 0xb8, 0x88, 0, 0, 0, 0x48, 0x89, 0xf1, 0x48, 0x8b, 0x95, 0xc0, 4, 0, 0]),
            (0x0b7c_bd62, &[0x48, 0xc7, 0x85, 0xf8, 0, 0, 0, 0, 0, 0, 0]),
            // GPUI: a new Div has none (0xff); a drawn one with the mouse on its group takes the boxed style
            (0x0cff_afd6, &[0xc6, 0x86, 8, 4, 0, 0, 0xff]),
            (0x0cf9_9f51, &[0x41, 0x80, 0xbf, 8, 4, 0, 0, 0xff]),
            (0x0cf9_9ff9, &[0x49, 0x8b, 0x97, 0x20, 4, 0, 0]),
        ],
    }
}

unsafe extern "C" fn friend(out: *mut Div, container: *mut Div, buttons: *mut c_void, user: *const u64) -> *mut Div {
    if ready() {
        let _ = catch_unwind(|| crate::cost::ui(crate::cost::Group::Rows, || {
            let frame = Frame { user };
            for icon in all_marks(*user, Place::FriendsList).iter().filter(|i| i.slot == Slot::Actions) {
                button(&Arena::get(), container, icon, &frame);
            }
        }));
    }
    let children: unsafe extern "C" fn(*mut Div, *mut Div, *mut c_void) -> *mut Div = transmute(at(CHILDREN));
    children(out, container, buttons)
}

pub(crate) unsafe fn zoom() -> f32 {
    let thread_f32: unsafe extern "C" fn(usize) -> f32 = transmute(at(THREAD_F32));
    thread_f32(at(ZOOM))
}

/// The Div with another background (RGBA) while the mouse is on the one that has this group's name
pub(crate) unsafe fn group_hover(div: &mut Div, group: &[u8], colour: u32) -> Div {
    let group_hover: unsafe extern "C" fn(*mut Div, *mut Div, *const u8, usize, u32) -> *mut Div = transmute(at(GROUP_HOVER));
    let mut out = MaybeUninit::<Div>::uninit();
    group_hover(out.as_mut_ptr(), div, group.as_ptr(), group.len(), colour);
    out.assume_init()
}

/// How large the picture is, as in Phoenix's own buttons. Only on Phoenix's own thread, once `ready`
pub(super) unsafe fn picture() -> f32 {
    PICTURE * zoom()
}

/// frame.rs makes what has a tag invisible, so the circle that's seen is around the cell that has it
unsafe fn button(arena: &Arena, container: *mut Div, icon: &RowIcon, frame: &Frame) {
    let side = SIDE * zoom();
    let (mut circle, mut cell) = (arena.cell(side, side), arena.cell(side, side));
    let s = arena.style_mut(&mut circle);
    px(s, 0x1f8, side);
    for corner in 0..4 {
        px(s, CORNER_RADII + 8 * corner, side / 2.0);
    }
    fill(s, rgb_to_hsla(frame.colour(frame.resting()).to_be_bytes()));
    let mut circle = group_hover(&mut circle, ROW, frame.colour(BACKGROUND_ACTIVE));
    let s = arena.style_mut(&mut cell);
    *s.add(0x277) = 1;
    *s.add(0x279) = 4;
    *s.add(0x27c) = 4;
    if icon.tag != 0 {
        fill(s, tips::background(icon.tag));
    }
    if let Some(url) = icon.picture() {
        arena.image_box((&mut cell as *mut Div).cast(), url, picture(), 0.0);
    }
    arena.child((&mut circle as *mut Div).cast(), &mut cell);
    arena.child(container.cast(), &mut circle);
}

/// Around the user's id in the frame of the function that builds the row
struct Frame {
    user: *const u64,
}

impl Frame {
    fn at(&self, place: usize, was: i32) -> *const u8 {
        self.user.cast::<u8>().wrapping_offset((offset(place, was) - offset(USER, 0x3988)) as isize)
    }

    /// Which background Phoenix gives this row's Message button
    unsafe fn resting(&self) -> usize {
        if *self.at(ACTIVE, 0x3c1e) == 0 { BACKGROUND } else { BACKGROUND_ACTIVE }
    }

    /// RGBA, red in the highest byte
    unsafe fn colour(&self, at: usize) -> u32 {
        let theme = self.at(THEME, 0x3648);
        let colours = theme.add(8).cast::<*const u8>().read().add(match theme.cast::<u32>().read() {
            0 => 0,
            2 => 0x10,
            _ => 0x70,
        });
        colours.add(at).cast::<u32>().read()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_circle_has_the_message_buttons_colours() {
        for (kind, start) in [(0u64, 0usize), (1, 0x70), (2, 0x10)] {
            let mut theme = [0u32; 64];
            theme[(start + BACKGROUND) / 4] = 0x2021_24ff;
            theme[(start + BACKGROUND_ACTIVE) / 4] = 0xff00_0080;
            let mut kept = vec![0u64; 0x3c20 / 8];
            kept[0x3648 / 8] = kind;
            kept[0x3648 / 8 + 1] = theme.as_ptr() as u64;
            for (active, expected) in [(0, 0x2021_24ff), (1, 0xff00_0080)] {
                unsafe {
                    *kept.as_mut_ptr().cast::<u8>().add(0x3c1e) = active;
                    let frame = Frame { user: kept.as_ptr().add(0x3988 / 8) };
                    assert_eq!(frame.colour(frame.resting()), expected, "{kind}");
                    assert_eq!(frame.colour(BACKGROUND_ACTIVE), 0xff00_0080, "{kind}");
                }
            }
        }
    }
}
