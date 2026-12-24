//! Native GPUI toolbar icon-button injection (2.0.101989).
//! Appends plugin `Mount::HeaderActions` buttons directly into Phoenix's channel
//! header `Div` before `tb-pins` is attached, and exposes the shared GPUI `Div` + `Img` +
//! `Interactivity` `mouse_up_listeners` builder reused by `composer_actions`.
use super::*;
use crate::{
    gpui_abi,
    native_rows::lists::{px, Arena, Div},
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

unsafe extern "C" fn on_mouse_up(
    data: *mut c_void,
    event: *const u8,
    phase: u8,
    hitbox: *const c_void,
    window: *mut c_void,
    _app: *mut c_void,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // DispatchPhase::Bubble == 0; MouseButton::Left == 0 at MouseUpEvent + 0x10.
        if phase != 0 || data.is_null() || event.is_null() || hitbox.is_null() || window.is_null() {
            return;
        }
        if *event.add(0x10) != 0 {
            return;
        }
        let hovered: unsafe extern "C" fn(*const c_void, *const c_void) -> bool =
            transmute(at(HITBOX_HOVERED));
        if !hovered(hitbox, window) {
            return;
        }
        let click = &*data.cast::<IconClick>();
        let hwnd = crate::pages::main_hwnd().unwrap_or(0);
        let mut pt = POINT::default();
        let (x, y) = if hwnd != 0
            && GetCursorPos(&mut pt).is_ok()
            && ScreenToClient(HWND(hwnd as _), &mut pt).as_bool()
        {
            (pt.x, pt.y)
        } else {
            (0, 0)
        };
        let anchor = HeaderAnchor {
            window: hwnd as u64,
            left: (x - 14).max(0),
            top: (y - 14).max(0),
            right: (x + 14).max(0),
            bottom: (y + 14).max(0),
        };
        if matches!(services::mount_icon_pressed(click.mount.as_mount(), &click.icon, anchor), Some(Reply::Pass)) {
            crate::render::open_plugin_dialog(click.icon.id.clone());
        }
    }));
}

unsafe fn attach_mouse_up(div: &mut Div, mount: IconMount, icon: HeaderIcon) {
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
    let boxed = Box::into_raw(Box::new(IconClick { mount, icon }));
    buf.add(len).write([boxed as usize, vt as usize]);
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

/// Appends up to 8 clickable 28x28 GPUI icon buttons (20x20 centered PNG `Img` + `MOUSE_UP_VT`)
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
        let mut btn = arena.cell(28.0, 28.0);
        let s = arena.style_mut(&mut btn);
        px(s, 0x1f8, 28.0);
        px(s, 0x230, 4.0);
        for edge in 0..4 {
            px(s, 0x110 + 8 * edge, 4.0);
        }
        // CursorStyle::PointingHand == 5
        *s.add(0x27d) = 5;

        let mut inner = arena.cell(20.0, 20.0);
        let is = arena.style_mut(&mut inner);
        *is.add(0x275) = 1; // Position::Absolute
        px(is, 0x1c8, 4.0); // top
        px(is, 0x1e0, 4.0); // left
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
    fn header_vtable_has_zero_size_for_safe_cross_allocator_drop() {
        let vt = &*MOUSE_UP_VT;
        assert_eq!(vt.0[1], 0);
        assert_eq!(vt.0[2], 1);
        assert_ne!(vt.0[0], 0);
        assert_eq!(vt.0[3], vt.0[5]);
    }
}
