//! Phoenix 2.0.101989. Only the host knows the two representations of a row.
use super::{lists, marks, tips, RowIcon, ICON, READY};
use crate::{
    gpui_abi::PhxString,
    native_ui::{at, offset, Arg, Check, Extra, Group, Layout, Site},
};
use evi_plugin::{Place, Slot};
use std::{ffi::c_void, sync::atomic::Ordering};

const MEMBER_SITE: usize = 0x0ddd_7c52;
const MEMBER_NAME: usize = 0x0dde_0c5d;
pub(super) const DIV_NEW: usize = 0x06c3_f7f0;
/// Phoenix has it several times over: the one the chat header calls
const DIV_NEW_CALL: usize = 0x05f0_e56d;
const DIV_SIZE: usize = 0x1253_13ea;
pub(super) const DIV_ROW: usize = 0x1254_dda2;
pub(super) const DIV_CENTER: usize = 0x1254_e0cb;
const DIV_GAP: usize = 0x0824_36d5;
pub(super) const DIV_APPEND: usize = 0x1250_c5e7;
pub(super) const DIV_MIN_WIDTH: usize = 0x1253_46fd;
const DIV_BACKGROUND: usize = 0x1253_0e8b;

const RVA_DIV_INNER: usize = 0x0b01_ece0;
const RVA_DIV_PUSH_CHILD: usize = 0x0ae2_e1a0;
const RVA_ICON_BUILD: usize = 0x0a04_54ca;
const RVA_ICON_INTO_ANY: usize = 0x0062_1a1a;
const RVA_HEADER_FN: usize = 0x05f0_b874;
const RVA_HEADER_SITE: usize = 0x05f0_e556;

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
    (DIV_GAP, &[0x55, 0x48, 0x83, 0xec, 0x40, 0x48, 0x8d, 0x6c, 0x24, 0x40]),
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

pub(crate) fn group() -> Group {
    Group {
        name: "native_person_rows",
        active: &READY,
        layout: Layout {
            moves: &[&[0x0ddd_61ea], &[0x02a7_aa8a], &[0x02a7_aa8e], &[0x015a_dc65]],
            leads: &[(DIV_NEW_CALL, DIV_NEW), (lists::IMG_NEW_CALL, lists::IMG_NEW), (lists::IMG_SIZE_FULL_CALL, lists::IMG_SIZE_FULL), (lists::IMG_INTO_ANY_CALL, lists::IMG_INTO_ANY)],
            ..Default::default()
        },
        uses: &[
            DIV_NEW, DIV_SIZE, DIV_ROW, DIV_CENTER, DIV_GAP, DIV_APPEND, DIV_MIN_WIDTH, DIV_BACKGROUND, RVA_DIV_INNER, RVA_DIV_PUSH_CHILD, RVA_ICON_BUILD, RVA_ICON_INTO_ANY,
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

type HeaderFn = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut *mut c_void) -> *mut c_void;
type DivInnerFn = unsafe extern "C" fn(*mut *mut c_void) -> *mut c_void;
type DivPushChildFn = unsafe extern "C" fn(*mut c_void, *const [u8; 32]);
type IconBuildFn = unsafe extern "C" fn(*mut [u8; 0xa8], *const PhxString, f32, u8) -> *mut [u8; 0xa8];
type IconIntoAnyFn = unsafe extern "C" fn(*mut [u8; 32], *mut [u8; 0xa8]) -> *mut [u8; 32];

/// Logical pixels
pub(super) const HEADER_ICON: f32 = 17.0;

/// `spaced`: how far apart they are in a row of their own, after what's in `div_out`. None: into `div_out` itself
pub(super) unsafe fn append_marks(div_out: &mut *mut c_void, icons: &[RowIcon], size_px: f32, spaced: Option<f32>) {
    if icons.is_empty() || (spaced.is_none() && (*div_out).is_null()) || !crate::native_ui::menu::available() {
        return;
    }
    let div_inner: DivInnerFn = std::mem::transmute(at(RVA_DIV_INNER));
    let div_push: DivPushChildFn = std::mem::transmute(at(RVA_DIV_PUSH_CHILD));
    let icon_build: IconBuildFn = std::mem::transmute(at(RVA_ICON_BUILD));
    let icon_into_any: IconIntoAnyFn = std::mem::transmute(at(RVA_ICON_INTO_ANY));
    let new_div: unsafe extern "C" fn() -> *mut c_void = std::mem::transmute(at(DIV_NEW));
    let size_div: unsafe extern "C" fn(*mut c_void, f32) -> *mut c_void = std::mem::transmute(at(DIV_SIZE));
    let append: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void = std::mem::transmute(at(DIV_APPEND));
    let min_width: unsafe extern "C" fn(*mut c_void, f32) -> *mut c_void = std::mem::transmute(at(DIV_MIN_WIDTH));
    let background: unsafe extern "C" fn(*mut c_void, *const [f32; 4]) -> *mut c_void = std::mem::transmute(at(DIV_BACKGROUND));
    let badges = *div_out;
    if let Some(space) = spaced {
        type Transform = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
        let row: Transform = std::mem::transmute(at(DIV_ROW));
        let center: Transform = std::mem::transmute(at(DIV_CENTER));
        let gap: unsafe extern "C" fn(*mut c_void, f32) -> *mut c_void = std::mem::transmute(at(DIV_GAP));
        *div_out = gap(center(row(new_div())), space);
        if !badges.is_null() {
            *div_out = append(*div_out, badges);
        }
    }
    for icon in icons {
        // Allocate a genuine Phoenix-owned Rust `String` so Phoenix frees its own buffer.
        let Some(src) = PhxString::clone_to_phoenix(&icon.url) else { continue };
        let mut slot = min_width(size_div(new_div(), size_px), size_px);
        if icon.tag != 0 {
            slot = background(slot, &tips::background(icon.tag));
        }
        let holder = div_inner(&mut slot);
        let mut image = [0u8; 0xa8];
        icon_build(&mut image, &src, size_px, 0);
        image[0x9d] = 1; // Matches Phoenix's SVG icon builder at 0x906c55a.
        let mut any_elem = [0u8; 32];
        icon_into_any(&mut any_elem, &mut image);
        div_push(holder, &any_elem);
        *div_out = append(*div_out, slot);
    }
}

pub(crate) unsafe fn retained_pin(div: *mut u8, priority: usize) -> *mut u8 {
    if div.is_null() || !READY.load(Ordering::Acquire) {
        return div;
    }
    std::panic::catch_unwind(|| {
        let mut row = div.cast();
        if let Some(url) = super::pin_url(priority) {
            append_marks(&mut row, &[RowIcon { slot: Slot::AfterName, url, tag: 0 }], ICON, None);
        }
        row.cast()
    })
    .unwrap_or(div)
}

unsafe extern "C" fn member_name(div: *mut c_void, tags: *mut c_void, user: u64) -> *mut c_void {
    let original: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void = std::mem::transmute(at(MEMBER_NAME));
    let mut name = original(div, tags);
    if READY.load(Ordering::Acquire) {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::cost::ui(crate::cost::Group::Rows, || {
            append_marks(&mut name, &marks(user, Place::MemberList), ICON, None);
        })));
    }
    name
}

unsafe extern "C" fn header_detour(style: *mut c_void, name: *mut c_void, prefix: *mut c_void, children: *mut *mut c_void) -> *mut c_void {
    let orig: HeaderFn = std::mem::transmute(at(RVA_HEADER_FN));
    if !children.is_null() && READY.load(Ordering::Acquire) {
        let _ = std::panic::catch_unwind(|| crate::cost::ui(crate::cost::Group::Rows, || {
            let msg = children.cast::<u8>().wrapping_offset((offset(0x05f0_dc4c, 0x5d0) - offset(0x05f0_e50b, 0x430)) as isize).cast::<u64>().read_unaligned();
            let Some(user) = crate::discord::people::header_author(msg) else { return };
            let (after, before): (Vec<_>, Vec<_>) = marks(user, Place::ChatHeader).into_iter().partition(|i| i.slot == Slot::AfterTimestamp);
            append_marks(&mut *children, &before, HEADER_ICON, Some(3.0));
            let timestamp = children.add(1);
            if !(*timestamp).is_null() {
                append_marks(&mut *timestamp, &after, HEADER_ICON, Some(3.0));
            }
        }));
    }
    orig(style, name, prefix, children)
}
