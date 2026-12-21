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
const MOUSE_UP_BUTTON_OFF: usize = 0x10;
const DISPATCH_PHASE_BUBBLE: u8 = 0;
// Phoenix 2.0.101989 niche-packs `MouseButton::Navigate(Back | Forward)` at 0 | 1,
// so `Left = 2`, `Right = 3`, `Middle = 4` (`WM_LBUTTONUP` @ 0x0f09_20fe passes `dl = 2`).
const MOUSE_BUTTON_LEFT: u8 = 2;

fn should_dispatch_mouse_up(phase: u8, button: u8) -> bool {
    phase == DISPATCH_PHASE_BUBBLE && button == MOUSE_BUTTON_LEFT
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

const STYLE_FLEX_GROW_OFF: usize = 0x0f0;
const STYLE_FLEX_SHRINK_OFF: usize = 0x0f8;
const STYLE_CORNER_RADII_OFF: usize = 0x130;
const STYLE_MARGIN_LEFT_OFF: usize = 0x230;
const STYLE_FLEX_BASIS_OFF: usize = 0x238;
const STYLE_POSITION_OFF: usize = 0x275;
const STYLE_DISPLAY_OFF: usize = 0x277;
const STYLE_ALIGN_ITEMS_OFF: usize = 0x279;
const STYLE_JUSTIFY_CONTENT_OFF: usize = 0x27c;
const STYLE_CURSOR_OFF: usize = 0x27d;

#[derive(Clone, Copy, Debug, PartialEq)]
struct IconMetrics {
    button_px: f32,
    icon_px: f32,
    radius_px: f32,
    margin_left_px: f32,
}

impl IconMount {
    fn as_mount(self) -> Mount {
        match self {
            Self::HeaderActions => Mount::HeaderActions,
            Self::ComposerActions => Mount::ComposerActions,
        }
    }

    /// Phoenix 2.0.101989 native button metrics:
    /// - Header toolbar (`0x096849cb`, called by `tb-bell`, `tb-threads`, etc.):
    ///   `size(32px)`, `flex_none()`, `flex()`, `items_center()`, `justify_center()`,
    ///   `rounded(8px)`, `relative()`, inner icon `size(20px)`. Parent toolbar sets `gap(8px)`.
    /// - Composer strip (`composer_buttons.rs:196,220,285`, `composer.rs:1290..3170`):
    ///   same `size(32px)`, `flex()`, `items_center()`, `justify_center()`, `rounded(8px)`,
    ///   `relative()`, inner icon `size(20px)`. Parent strip packs buttons with `gap(0)`.
    fn metrics(self) -> IconMetrics {
        match self {
            Self::HeaderActions | Self::ComposerActions => IconMetrics {
                button_px: 32.0,
                icon_px: 20.0,
                radius_px: 8.0,
                margin_left_px: 0.0,
            },
        }
    }
}

pub(super) fn group() -> Group {
    Group {
        name: "native_header_actions",
        active: &READY,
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
            // `WM_LBUTTONUP` passes `dl = 2` (`MouseButton::Left`) into `handle_mouse_up`
            (0x0f09_20f3, &[0x48, 0x8b, 0x85, 0xc8, 0x6b, 0x00, 0x00, 0x48, 0x8d, 0x48, 0x10, 0xb2, 0x02, 0x4d, 0x89, 0xf0, 0xe8, 0x38, 0x17]),
            // `handle_mouse_up` stores `MouseButton` (`r13b`) at `MouseUpEvent + 0x10`
            (0x0f07_39b4, &[0x48, 0x89, 0x45, 0xb8, 0x44, 0x88, 0x6d, 0xc0, 0x44, 0x89, 0x75, 0xc1]),
            // Bubble dispatch loop passes `r9d = 0` (`DispatchPhase::Bubble`)
            (0x0b96_849c, &[0x45, 0x31, 0xc9, 0xff, 0x15, 0xfb, 0x8c, 0x55, 0x0f]),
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
        if data.is_null() || event.is_null() || hitbox.is_null() || window.is_null() {
            return;
        }
        if !should_dispatch_mouse_up(phase, *event.add(MOUSE_UP_BUTTON_OFF)) {
            return;
        }
        let click = &*data.cast::<IconClick>();
        let hovered: unsafe extern "C" fn(*const c_void, *const c_void) -> bool =
            transmute(base() + HITBOX_HOVERED);
        if !hovered(hitbox, window) {
            crate::log(&format!("header: {:?} click {} ignored (not hovered)", click.mount, click.icon.id));
            return;
        }
        let hwnd = crate::uia::main_hwnd().unwrap_or(0);
        let mut pt = POINT::default();
        let (x, y) = if hwnd != 0
            && GetCursorPos(&mut pt).is_ok()
            && ScreenToClient(HWND(hwnd as _), &mut pt).as_bool()
        {
            (pt.x, pt.y)
        } else {
            (0, 0)
        };
        let half = (click.mount.metrics().button_px * 0.5) as i32;
        let anchor = HeaderAnchor {
            window: hwnd as u64,
            left: (x - half).max(0),
            top: (y - half).max(0),
            right: (x + half).max(0),
            bottom: (y + half).max(0),
        };
        let reply = services::mount_icon_pressed(click.mount.as_mount(), &click.icon, anchor);
        crate::log(&format!("header: {:?} click {} -> {:?}", click.mount, click.icon.id, reply.is_some()));
        if matches!(reply, Some(Reply::Pass)) {
            crate::render::open_plugin_dialog(click.icon.id.clone());
        }
    }));
}

unsafe fn attach_mouse_up(img_base: usize, div: &mut Div, mount: IconMount, icon: HeaderIcon) {
    let interactivity_fn: unsafe extern "C" fn(*mut Div) -> *mut u8 = transmute(img_base + DIV_INTERACTIVITY);
    let grow_fn: unsafe extern "C" fn(*mut u8) = transmute(img_base + VEC_GROW_DYN_FN);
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

/// Matches Phoenix GPUI `flex_none()` (`0x0b0d08a0`):
/// `flex_grow: Some(0.0)`, `flex_shrink: Some(0.0)`, `flex_basis: Some(Auto)`.
unsafe fn apply_flex_none(style: *mut u8) {
    style.add(STYLE_FLEX_GROW_OFF).cast::<[u32; 2]>().write([1, 0.0_f32.to_bits()]);
    style.add(STYLE_FLEX_SHRINK_OFF).cast::<[u32; 2]>().write([1, 0.0_f32.to_bits()]);
    style.add(STYLE_FLEX_BASIS_OFF).cast::<u64>().write(0xffff_ffff);
}

/// Applies Phoenix 2.0.101989 native toolbar/composer button styling (`0x096849cb` / `0x02f94780`)
/// to a `Div`'s `StyleRefinement`. Leaves `border_widths` (`0x110..0x12f`) untouched so the inner
/// icon is never pushed down/right by a spurious border.
unsafe fn apply_button_style(style: *mut u8, metrics: IconMetrics) {
    apply_flex_none(style);
    for corner in 0..4 {
        px(style, STYLE_CORNER_RADII_OFF + 8 * corner, metrics.radius_px);
    }
    if metrics.margin_left_px != 0.0 {
        px(style, STYLE_MARGIN_LEFT_OFF, metrics.margin_left_px);
    }
    *style.add(STYLE_POSITION_OFF) = 0; // Position::Relative (0x0e3283f1)
    *style.add(STYLE_DISPLAY_OFF) = 1; // Display::Flex (0x0b0d0810)
    *style.add(STYLE_ALIGN_ITEMS_OFF) = 4; // AlignItems::Center (0x0b0d07b0)
    *style.add(STYLE_JUSTIFY_CONTENT_OFF) = 4; // JustifyContent::Center (0x0b0d07e0)
    *style.add(STYLE_CURSOR_OFF) = 5; // CursorStyle::PointingHand
}

/// Appends up to 8 clickable 32x32 GPUI icon buttons (centered 20x20 PNG `Img` + `MOUSE_UP_VT`)
/// into `parent` (`*mut Div`). Caller must ensure `interactivity_ready()` and `native_rows`
/// arena readiness (`Arena::at(img_base)`) hold.
pub(super) unsafe fn append_icon_buttons(
    img_base: usize,
    parent: *mut Div,
    mount: IconMount,
    icons: Vec<HeaderIcon>,
) {
    if parent.is_null() || icons.is_empty() {
        return;
    }
    let metrics = mount.metrics();
    let argb = people::interactive_argb();
    let arena = Arena::at(img_base);
    for icon in icons.into_iter().take(8) {
        let Some(uri) = icon_uri(&icon, argb) else { continue };
        let mut btn = arena.cell(metrics.button_px, metrics.button_px);
        let s = arena.style_mut(&mut btn);
        apply_button_style(s, metrics);

        let mut inner = arena.cell(metrics.icon_px, metrics.icon_px);
        let is = arena.style_mut(&mut inner);
        apply_flex_none(is);
        arena.push_image((&mut inner as *mut Div).cast(), &uri);
        arena.child((&mut btn as *mut Div).cast(), &mut inner);

        attach_mouse_up(img_base, &mut btn, mount, icon);
        arena.child(parent.cast(), &mut btn);
    }
}

type PinsFn = unsafe extern "C" fn(*mut Div, *mut Div, *const c_void) -> *mut Div;

unsafe extern "C" fn detour(out: *mut Div, input: *mut Div, ctx: *const c_void) -> *mut Div {
    let img_base = base();
    if available() && !input.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            if let Some(icons) = services::header_icons() {
                append_icon_buttons(img_base, input, IconMount::HeaderActions, icons);
            }
        }));
    }
    let orig: PinsFn = transmute(img_base + HEADER_PINS_FN);
    orig(out, input, ctx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_up_filter_accepts_only_bubble_left_click() {
        assert!(should_dispatch_mouse_up(DISPATCH_PHASE_BUBBLE, MOUSE_BUTTON_LEFT));
        assert!(should_dispatch_mouse_up(0, 2));
        // Capture phase must be ignored.
        assert!(!should_dispatch_mouse_up(1, MOUSE_BUTTON_LEFT));
        // Navigate(Back=0, Forward=1), Right=3, Middle=4 must be ignored.
        for btn in [0u8, 1, 3, 4] {
            assert!(!should_dispatch_mouse_up(DISPATCH_PHASE_BUBBLE, btn), "button {btn}");
        }
    }

    #[test]
    fn header_vtable_has_zero_size_for_safe_cross_allocator_drop() {
        let vt = &*MOUSE_UP_VT;
        assert_eq!(vt.0[1], 0);
        assert_eq!(vt.0[2], 1);
        assert_ne!(vt.0[0], 0);
        assert_eq!(vt.0[3], vt.0[5]);
    }

    #[test]
    fn button_metrics_and_style_match_phoenix_toolbar_and_composer() {
        for mount in [IconMount::HeaderActions, IconMount::ComposerActions] {
            let m = mount.metrics();
            assert_eq!(m.button_px, 32.0);
            assert_eq!(m.icon_px, 20.0);
            assert_eq!(m.radius_px, 8.0);
            assert_eq!(m.margin_left_px, 0.0);

            let mut buf = [0u8; 0x280];
            unsafe { apply_button_style(buf.as_mut_ptr(), m) };

            let read_u32 = |off: usize| u32::from_le_bytes(buf[off..off + 4].try_into().unwrap());
            let read_u64 = |off: usize| u64::from_le_bytes(buf[off..off + 8].try_into().unwrap());
            let read_f32 = |off: usize| f32::from_bits(read_u32(off));

            // flex_none()
            assert_eq!(read_u32(STYLE_FLEX_GROW_OFF), 1);
            assert_eq!(read_f32(STYLE_FLEX_GROW_OFF + 4), 0.0);
            assert_eq!(read_u32(STYLE_FLEX_SHRINK_OFF), 1);
            assert_eq!(read_f32(STYLE_FLEX_SHRINK_OFF + 4), 0.0);
            assert_eq!(read_u64(STYLE_FLEX_BASIS_OFF), 0xffff_ffff);

            // border_widths (0x110..0x130) MUST stay untouched!
            assert!(buf[0x110..0x130].iter().all(|&b| b == 0));

            // corner_radii (0x130..0x150) == 8.0px on all four corners
            for corner in 0..4 {
                let off = STYLE_CORNER_RADII_OFF + 8 * corner;
                assert_eq!(read_u32(off), 0);
                assert_eq!(read_f32(off + 4), 8.0);
            }

            // margin_left (0x230..0x238) stays zero (parent toolbar provides gap(8px); composer is flush)
            assert!(buf[STYLE_MARGIN_LEFT_OFF..STYLE_MARGIN_LEFT_OFF + 8].iter().all(|&b| b == 0));

            // relative().flex().items_center().justify_center().cursor_pointer()
            assert_eq!(buf[STYLE_POSITION_OFF], 0);
            assert_eq!(buf[STYLE_DISPLAY_OFF], 1);
            assert_eq!(buf[STYLE_ALIGN_ITEMS_OFF], 4);
            assert_eq!(buf[STYLE_JUSTIFY_CONTENT_OFF], 4);
            assert_eq!(buf[STYLE_CURSOR_OFF], 5);
        }

        // Inner icon wrapper is centered by parent flex container, not Position::Absolute.
        let mut inner = [0u8; 0x280];
        unsafe { apply_flex_none(inner.as_mut_ptr()) };
        assert_eq!(inner[STYLE_POSITION_OFF], 0);
        assert!(inner[0x1c8..0x1e8].iter().all(|&b| b == 0));
    }
}
