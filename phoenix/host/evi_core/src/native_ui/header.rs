//! Native GPUI toolbar icon-button injection (2.0.101989).
//! Appends plugin `Mount::HeaderActions` buttons directly into Phoenix's channel
//! header `Div` before `tb-pins` is attached, and exposes the shared GPUI `Div` + `Img` +
//! `Interactivity` `mouse_up_listeners` builder reused by `composer_actions`.
use super::*;
use crate::{
    gpui_abi,
    native_rows::lists::{px, Arena, Div, CORNER_RADII},
    plugins::{
        people::{self, Mark},
        services::{self, HeaderIcon},
    },
};
use evi_plugin::extensions::{
    ui::{Glyph, Image as UiImage, Mount},
    HeaderAnchor, Reply,
};
use std::{
    cell::RefCell,
    collections::VecDeque,
    ffi::c_void,
    mem::transmute,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{Arc, LazyLock},
};
#[cfg(windows)]
use windows::Win32::{
    Foundation::{HWND, POINT},
    Graphics::Gdi::ScreenToClient,
    UI::WindowsAndMessaging::GetCursorPos,
};

static READY: AtomicBool = AtomicBool::new(false);

const HEADER_PINS_SITE: usize = 0x089f_d572;
const HEADER_PINS_FN: usize = 0x0891_b9c0;
const DIV_INTERACTIVITY: usize = 0x0cfe_a780;
const VEC_GROW_DYN_FN: usize = 0x0025_f640;
const HITBOX_HOVERED: usize = 0x0b92_d7d0;
const MOUSE_UP_VEC_OFF: usize = 0x1b0;
/// GPUI's `MouseButton::Left`: `Navigate(Back | Forward)` takes 0 and 1. WM_LBUTTONUP passes 2 in
/// 2.0.101989 (0x0f09_20fe), 2.0.102170 and 2.0.102203.
const LEFT: u8 = 2;

/// The bubble phase (0) of the left button coming up
fn is_click(phase: u8, button: u8) -> bool {
    phase == 0 && button == LEFT
}

pub(super) fn interactivity_ready() -> bool {
    READY.load(Ordering::Acquire)
}

pub(crate) fn available() -> bool {
    interactivity_ready() && crate::native_rows::owns(evi_plugin::Place::DmList)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum IconMount {
    HeaderActions,
    ComposerActions,
}

impl IconMount {
    fn as_mount(self) -> Mount {
        match self {
            Self::HeaderActions => Mount::HeaderActions,
            Self::ComposerActions => Mount::ComposerActions,
        }
    }
}

#[cfg(not(windows))]
#[path = "linux/header.rs"]
mod linux;
#[cfg(not(windows))]
pub(super) use linux::group;

#[cfg(windows)]
pub(super) fn group() -> Group {
    Group {
        name: "native_header_actions",
        active: &READY,
        layout: Default::default(),
        uses: &[DIV_INTERACTIVITY, VEC_GROW_DYN_FN, HITBOX_HOVERED],
        sites: vec![Site::new(HEADER_PINS_SITE, HEADER_PINS_FN, detour as *const ())],
        hook: None,
        data: &[],
        evidence: &[
            // Channel header toolbar builder right before `call HEADER_PINS_FN`
            (0x089f_d567, &[0x48, 0x8d, 0x8d, 0xe0, 0x02, 0x00, 0x00, 0x48, 0x8d, 0x55, 0xd8]),
            (HEADER_PINS_SITE + 5, &[0x90, 0x48, 0x8b, 0x85, 0xd8, 0x06, 0x00, 0x00]),
            (HEADER_PINS_FN, &[0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53]),
            // `Div::interactivity(&mut self) -> &mut Interactivity`
            (DIV_INTERACTIVITY, &[0x48, 0x83, 0xec, 0x28, 0x48, 0x8b, 0x01, 0x48, 0x85, 0xc0, 0x74, 0x06]),
            // `RawVec::<Box<dyn Fn>>::grow_one` (size 0x10, align 8)
            (VEC_GROW_DYN_FN, &[0x48, 0x83, 0xec, 0x28, 0x48, 0x8b, 0x11, 0x48, 0xc7, 0x44, 0x24, 0x20]),
            // `Hitbox::is_hovered(&self, window: &Window) -> bool`
            (HITBOX_HOVERED, &[0x56, 0x48, 0x83, 0xec, 0x30, 0x48, 0x8b, 0x09, 0x83, 0xba, 0x20, 0x1d]),
            // `Interactivity::mouse_up_listeners` layout: +0x1b0 cap, +0x1b8 ptr, +0x1c0 len
            (0x0005_7225, &[0x48, 0x8b, 0x9e, 0xc0, 0x01, 0x00, 0x00, 0x48, 0x3b, 0x9e, 0xb0, 0x01, 0x00, 0x00]),
        ],
    }
}

struct IconClick {
    mount: IconMount,
    icon: HeaderIcon,
}

/// Rust's `drop_in_place::<Box<dyn Fn>>` runs `vtable[0](data)` and skips `__rust_dealloc`
/// when `vtable[1]` (size) is 0, so GPUI frees `IconClick` through our allocator only.
static MOUSE_UP_VT: LazyLock<gpui_abi::DynVt> = LazyLock::new(|| {
    gpui_abi::DynVt([
        drop_click as *const () as usize,
        0,
        1,
        on_mouse_up as *const () as usize,
        on_mouse_up as *const () as usize,
        on_mouse_up as *const () as usize,
    ])
});

unsafe extern "C" fn drop_click(data: *mut c_void) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !data.is_null() {
            drop(Box::from_raw(data.cast::<IconClick>()));
        }
    }));
}

/// Where the press was, in the window's pixels
#[cfg(windows)]
unsafe fn pressed_at(hwnd: isize, _event: *const u8) -> (i32, i32) {
    let mut pt = POINT::default();
    if hwnd != 0 && GetCursorPos(&mut pt).is_ok() && ScreenToClient(HWND(hwnd as _), &mut pt).as_bool() {
        (pt.x, pt.y)
    } else {
        (0, 0)
    }
}

/// The event says it, in the window's own measure
#[cfg(not(windows))]
unsafe fn pressed_at(window: *const c_void, event: *const u8) -> (i32, i32) {
    let [x, y] = event.cast::<[f32; 2]>().read_unaligned();
    let scale = crate::frame::window_size(window as usize).map_or(1.0, |s| s[2]);
    ((x * scale) as i32, (y * scale) as i32)
}

unsafe extern "C" fn on_mouse_up(
    data: *mut c_void,
    event: *const u8,
    phase: u8,
    hitbox: *const c_void,
    window: *mut c_void,
    _app: *mut c_void,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if data.is_null() || event.is_null() || hitbox.is_null() || window.is_null() {
            return;
        }
        // The button is at MouseUpEvent + 0x10
        if !is_click(phase, *event.add(0x10)) {
            return;
        }
        let hovered: unsafe extern "C" fn(*const c_void, *const c_void) -> bool =
            transmute(at(HITBOX_HOVERED));
        if !hovered(hitbox, window) {
            return;
        }
        let click = &*data.cast::<IconClick>();
        let hwnd = crate::pages::main_hwnd().unwrap_or(0);
        #[cfg(windows)]
        let (x, y) = pressed_at(hwnd, event);
        #[cfg(not(windows))]
        let (x, y) = pressed_at(window, event);
        let anchor = HeaderAnchor {
            window: hwnd as u64,
            left: (x - 16).max(0),
            top: (y - 16).max(0),
            right: (x + 16).max(0),
            bottom: (y + 16).max(0),
        };
        if matches!(services::mount_icon_pressed(click.mount.as_mount(), &click.icon, anchor), Some(Reply::Pass)) {
            crate::render::open_plugin_dialog(click.icon.id.clone());
        }
    }));
}

unsafe fn attach_mouse_up(div: &mut Div, mount: IconMount, icon: HeaderIcon) {
    listen(div, || Box::into_raw(Box::new(IconClick { mount, icon })) as usize)
}

unsafe fn listen(div: &mut Div, click: impl FnOnce() -> usize) {
    let interactivity_fn: unsafe extern "C" fn(*mut Div) -> *mut u8 = transmute(at(DIV_INTERACTIVITY));
    let grow_fn: unsafe extern "C" fn(*mut u8) = transmute(at(VEC_GROW_DYN_FN));
    let interactivity = interactivity_fn(div);
    if interactivity.is_null() {
        return;
    }
    let vec_ptr = interactivity.add(MOUSE_UP_VEC_OFF);
    let cap = vec_ptr.cast::<usize>().read();
    let len = vec_ptr.add(16).cast::<usize>().read();
    if len == cap {
        grow_fn(vec_ptr);
    }
    let buf = vec_ptr.add(8).cast::<*mut [usize; 2]>().read();
    if buf.is_null() {
        return;
    }
    let vt: *const gpui_abi::DynVt = &*MOUSE_UP_VT;
    buf.add(len).write([click(), vt as usize]);
    vec_ptr.add(16).cast::<usize>().write(len + 1);
}

thread_local! {
    static ICON_CACHE: RefCell<VecDeque<(String, UiImage, u32, Option<Arc<str>>)>> =
        const { RefCell::new(VecDeque::new()) };
}

fn icon_uri(icon: &HeaderIcon, argb: u32) -> Option<Arc<str>> {
    ICON_CACHE.with_borrow_mut(|cache| {
        if let Some((_, _, _, uri)) = cache.iter().find(|(id, img, c, _)| *id == icon.id && *img == icon.image && *c == argb) {
            return uri.clone();
        }
        let glyph = Glyph { image: icon.image.clone(), argb: Some(argb), fallback: None };
        let uri = Mark::glyph(&glyph, &icon.id).and_then(|m| Mark::png(&m.pixels)).map(Arc::from);
        if cache.len() >= 32 {
            cache.pop_front();
        }
        cache.push_back((icon.id.clone(), icon.image.clone(), argb, uri.clone()));
        uri
    })
}

/// GPUI's `flex_none()`: no growing, no shrinking, basis auto
unsafe fn flex_none(style: *mut u8) {
    style.add(0xf0).cast::<[u32; 2]>().write([1, 0.0_f32.to_bits()]);
    style.add(0xf8).cast::<[u32; 2]>().write([1, 0.0_f32.to_bits()]);
    style.add(0x238).cast::<u64>().write(0xffff_ffff);
}

/// As Phoenix's own toolbar and composer buttons: their icon centred, corners of 8 px
unsafe fn button_style(style: *mut u8) {
    flex_none(style);
    for corner in 0..4 {
        px(style, CORNER_RADII + 8 * corner, 8.0);
    }
    *style.add(0x275) = 0; // Position::Relative
    *style.add(0x277) = 1; // Display::Flex
    *style.add(0x279) = 4; // AlignItems::Center
    *style.add(0x27c) = 4; // JustifyContent::Center
    *style.add(0x27d) = 5; // CursorStyle::PointingHand
}

/// Appends up to 8 clickable 32x32 GPUI icon buttons (20x20 centered PNG `Img` + `MOUSE_UP_VT`)
/// into `parent` (`*mut Div`). Caller must ensure `interactivity_ready()` and `native_rows`
/// arena readiness (`Arena::get()`) hold.
pub(super) unsafe fn append_icon_buttons(
    parent: *mut Div,
    mount: IconMount,
    icons: Vec<HeaderIcon>,
) {
    if parent.is_null() || icons.is_empty() {
        return;
    }
    let argb = people::interactive_argb();
    let arena = Arena::get();
    for icon in icons.into_iter().take(8) {
        let Some(uri) = icon_uri(&icon, argb) else { continue };
        let mut btn = arena.cell(32.0, 32.0);
        button_style(arena.style_mut(&mut btn));

        let mut inner = arena.cell(20.0, 20.0);
        flex_none(arena.style_mut(&mut inner));
        arena.push_image((&mut inner as *mut Div).cast(), &uri);
        arena.child((&mut btn as *mut Div).cast(), &mut inner);

        attach_mouse_up(&mut btn, mount, icon);
        arena.child(parent.cast(), &mut btn);
    }
}

type PinsFn = unsafe extern "C" fn(*mut Div, *mut Div, *const c_void) -> *mut Div;

unsafe extern "C" fn detour(out: *mut Div, input: *mut Div, ctx: *const c_void) -> *mut Div {
    if available() && !input.is_null() {
        let _ = crate::cost::ui(crate::cost::Group::Views, || catch_unwind(AssertUnwindSafe(|| {
            if let Some(icons) = services::header_icons() {
                append_icon_buttons(input, IconMount::HeaderActions, icons);
            }
        })));
    }
    let orig: PinsFn = transmute(at(HEADER_PINS_FN));
    orig(out, input, ctx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_left_click_presses_a_button() {
        assert!(is_click(0, LEFT));
        assert!(!is_click(1, LEFT));
        // Back, forward, right, middle
        assert!([0, 1, 3, 4].iter().all(|b| !is_click(0, *b)));
    }

    #[test]
    fn a_button_has_round_corners_and_no_border() {
        let mut s = [0u8; 0x280];
        unsafe { button_style(s.as_mut_ptr()) };
        assert!(s[0x110..CORNER_RADII].iter().all(|b| *b == 0), "border widths");
        for corner in s[CORNER_RADII..CORNER_RADII + 32].chunks(8) {
            assert_eq!(corner, [[0; 4], 8.0_f32.to_le_bytes()].concat());
        }
        assert_eq!([s[0x275], s[0x277], s[0x279], s[0x27c], s[0x27d]], [0, 1, 4, 4, 5]);
    }

    #[test]
    fn header_vtable_has_zero_size_for_safe_cross_allocator_drop() {
        let vt = &*MOUSE_UP_VT;
        assert_eq!(vt.0[1], 0);
        assert_eq!(vt.0[2], 1);
        assert_ne!(vt.0[0], 0);
        assert_eq!(vt.0[3], vt.0[5]);
    }
    #[cfg(not(windows))]
    mod linux {
        use super::*;

        unsafe extern "C" fn mouse(div: *mut Div) -> *mut u8 {
            div.cast::<*mut u8>().read()
        }
        unsafe extern "C" fn grow(list: *mut u8) {
            let more: &'static mut [[usize; 2]; 4] = Box::leak(Box::new([[0; 2]; 4]));
            list.cast::<usize>().write(4);
            list.add(8).cast::<*mut [usize; 2]>().write(more.as_mut_ptr());
        }

        #[test]
        fn a_buttons_click_goes_in_the_elements_list() {
            super::super::super::stand_in(&[(DIV_INTERACTIVITY, mouse as *const () as usize), (VEC_GROW_DYN_FN, grow as *const () as usize)]);
            let mut element = [0usize; 0x100];
            let mut div: Div = unsafe { std::mem::zeroed() };
            unsafe {
                (&mut div as *mut Div).cast::<*mut usize>().write(element.as_mut_ptr());
                listen(&mut div, || 8);
                listen(&mut div, || 16);
            }
            let [room, list, n] = [0, 1, 2].map(|i| element[MOUSE_UP_VEC_OFF / 8 + i]);
            assert_eq!((room, n), (4, 2));
            let calls = (&*MOUSE_UP_VT as *const gpui_abi::DynVt) as usize;
            assert_eq!(unsafe { (list as *const [[usize; 2]; 2]).read() }, [[8, calls], [16, calls]]);
        }

        #[test]
        fn a_press_is_where_the_event_says() {
            let event = [12.6f32, 40.0, 0.0, 0.0];
            assert_eq!(unsafe { pressed_at(std::ptr::null(), event.as_ptr().cast()) }, (12, 40));
        }
    }
}
