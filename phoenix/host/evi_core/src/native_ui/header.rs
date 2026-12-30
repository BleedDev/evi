//! Native GPUI toolbar icon-button injection (2.0.101989).
//! Appends plugin `Mount::HeaderActions` buttons directly into Phoenix's channel
//! header `Div` before `tb-pins` is attached, and exposes the shared GPUI `Div` + `Img` +
//! `Interactivity` `mouse_up_listeners` builder reused by `composer_actions`.
use super::*;
use crate::{
    gpui_abi,
    native_rows::lists::{fill, px, Arena, Div},
    plugins::{
        people,
        services::{self, Face, HeaderIcon},
    },
};
use evi_plugin::extensions::{
    ui::{Badge, Mount, Paint},
    HeaderAnchor,
};
use std::{
    ffi::c_void,
    mem::transmute,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::LazyLock,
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
pub(super) const DIV_INTERACTIVITY: usize = 0x0cfe_a780;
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

struct Click(Box<dyn Fn(HeaderAnchor)>);

/// Rust's `drop_in_place::<Box<dyn Fn>>` runs `vtable[0](data)` and skips `__rust_dealloc`
/// when `vtable[1]` (size) is 0, so GPUI frees `Click` through our allocator only.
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
            drop(Box::from_raw(data.cast::<Click>()));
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
        let click = &*data.cast::<Click>();
        let hwnd = crate::pages::main_hwnd().unwrap_or(0);
        #[cfg(windows)]
        let (x, y) = pressed_at(hwnd, event);
        #[cfg(not(windows))]
        let (x, y) = pressed_at(window, event);
        if !services::gestures::went_down_by(x, y) {
            return;
        }
        let anchor = HeaderAnchor {
            window: hwnd as u64,
            left: (x - 16).max(0),
            top: (y - 16).max(0),
            right: (x + 16).max(0),
            bottom: (y + 16).max(0),
        };
        (click.0)(anchor);
    }));
}

/// What a Div listens to and how it looks, for as long as the Div stays where it is
pub(super) unsafe fn interactivity(div: &mut Div) -> *mut u8 {
    let interactivity: unsafe extern "C" fn(*mut Div) -> *mut u8 = transmute(at(DIV_INTERACTIVITY));
    interactivity(div)
}

pub(super) unsafe fn attach_mouse_up(div: &mut Div, press: Box<dyn Fn(HeaderAnchor)>) {
    let grow_fn: unsafe extern "C" fn(*mut u8) = transmute(at(VEC_GROW_DYN_FN));
    let interactivity = interactivity(div);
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
    let boxed = Box::into_raw(Box::new(Click(press)));
    buf.add(len).write([boxed as usize, vt as usize]);
    vec_ptr.add(16).cast::<usize>().write(len + 1);
}

/// Logical pixels
const SIDE: f32 = 32.0;
const ICON: f32 = 20.0;
const CORNER: f32 = 8.0;
/// How opaque Discord's own are while they can't be pressed
const DISABLED: f32 = 0.6;

/// GPUI's `flex_none()`: no growing, no shrinking, basis auto
pub(super) unsafe fn flex_none(style: *mut u8) {
    style.add(0xf0).cast::<[u32; 2]>().write([1, 0.0_f32.to_bits()]);
    style.add(0xf8).cast::<[u32; 2]>().write([1, 0.0_f32.to_bits()]);
    style.add(0x238).cast::<u64>().write(0xffff_ffff);
}

/// Its icon centred
unsafe fn button_style(style: *mut u8, corner: f32) {
    flex_none(style);
    rail::corners(style, corner);
    *style.add(0x275) = 0; // Position::Relative
    *style.add(0x277) = 1; // Display::Flex
    *style.add(0x279) = 4; // AlignItems::Center
    *style.add(0x27c) = 4; // JustifyContent::Center
}

/// The looks of Discord's own buttons in a bar, from its kit/toolbar.rs and chat/composer_buttons.rs
struct Bar {
    ink: (&'static str, u32),
    lit: (&'static str, u32),
    selected: (&'static str, u32),
    /// Under the mouse and while selected
    back: Option<(&'static str, u32)>,
    tip: u8,
    names: [&'static str; MOST],
}

const MOST: usize = 8;

const TOOLBAR: Bar = Bar {
    ink: ("icon-muted", 0xff94_959c),
    lit: ("icon-subtle", 0xffb5_bac1),
    selected: ("icon-strong", 0xfffb_fbfb),
    back: None,
    tip: rail::BELOW,
    names: ["evi-toolbar-0", "evi-toolbar-1", "evi-toolbar-2", "evi-toolbar-3", "evi-toolbar-4", "evi-toolbar-5", "evi-toolbar-6", "evi-toolbar-7"],
};

const MESSAGE_BOX: Bar = Bar {
    ink: ("interactive-text-default", 0xffb5_bac1),
    lit: ("interactive-text-active", 0xfffb_fbfb),
    selected: ("interactive-text-active", 0xfffb_fbfb),
    back: Some(("interactive-background-selected", 0x3397_979f)),
    tip: rail::ABOVE,
    names: ["evi-composer-0", "evi-composer-1", "evi-composer-2", "evi-composer-3", "evi-composer-4", "evi-composer-5", "evi-composer-6", "evi-composer-7"],
};

/// Straight ARGB, at rest and under the mouse
#[derive(Debug, PartialEq)]
struct Colours {
    ink: [u32; 2],
    back: [u32; 2],
}

fn colours(bar: &Bar, face: &Face, selected: bool, argb: impl Fn(&Paint) -> u32) -> Colours {
    let token = |(name, or): (&str, u32)| argb(&Paint::token(name.to_string(), or));
    let own = |paints: &[Option<Paint>; 2], [rest, lit]: [u32; 2]| {
        let [own_rest, own_lit] = paints.each_ref().map(|p| p.as_ref().map(&argb));
        [own_rest.unwrap_or(rest), own_lit.unwrap_or(lit)]
    };
    let back = bar.back.map_or(0, token);
    let [ink, back] = [own(&face.ink, [token(bar.ink), token(bar.lit)]), own(&face.back, [0, back])];
    match (face.disabled, selected) {
        (true, _) => Colours { ink: [ink[0]; 2], back: [back[0]; 2] },
        (_, true) => {
            let ink = if face.ink[1].is_some() { ink[1] } else { token(bar.selected) };
            Colours { ink: [ink; 2], back: [back[1]; 2] }
        }
        _ => Colours { ink, back },
    }
}

/// Appends up to `MOST` buttons into `parent` (`*mut Div`). Caller must ensure `interactivity_ready()` and
/// `native_rows` arena readiness (`Arena::get()`) hold.
pub(super) unsafe fn append_icon_buttons(
    parent: *mut Div,
    mount: IconMount,
    icons: Vec<HeaderIcon>,
) {
    if parent.is_null() || icons.is_empty() {
        return;
    }
    let bar = match mount {
        IconMount::HeaderActions => &TOOLBAR,
        IconMount::ComposerActions => &MESSAGE_BOX,
    };
    let arena = Arena::get();
    let lights_up = rail::lights_up();
    let zoom = if lights_up { rail::zoom() } else { 1.0 };
    let (side, picture) = (SIDE * zoom, ICON * zoom);
    for (icon, name) in icons.into_iter().zip(bar.names) {
        let face = icon.face.clone();
        let corner = face.radius.unwrap_or(CORNER).min(SIDE / 2.0) * zoom;
        let c = colours(bar, &face, face.selected || motion::has_window(&icon.id), people::paint_argb);
        let art = |argb| motion::art(&icon.image, icon.owner(), argb, picture);
        let Some(resting) = art(c.ink[0]) else { continue };
        let lit = if lights_up { art(c.ink[1]) } else { None };

        let mut square = arena.cell(side, side);
        let s = arena.style_mut(&mut square);
        button_style(s, corner);
        if c.back[0] != 0 {
            fill(s, mounts::hsla(c.back[0]));
        }
        let mut btn = arena.cell(side, side);
        let s = arena.style_mut(&mut btn);
        button_style(s, corner);
        if face.disabled {
            rail::opacity(s, DISABLED);
        } else {
            *s.add(0x27d) = 5; // CursorStyle::PointingHand
        }
        let tipped = lit.is_some();
        if let Some(lit) = lit {
            let pictures = [resting, lit];
            let mut square = rail::hovering(square, name, c.back[1], |s| rail::corners(s, corner));
            rail::swapped(&arena, &mut square, &pictures, name, side, picture);
            arena.child((&mut btn as *mut Div).cast(), &mut square);
            pictures.iter().for_each(|art| art.follow(&arena, &mut btn));
        } else {
            arena.child((&mut square as *mut Div).cast(), &mut resting.icon(&arena));
            arena.child((&mut btn as *mut Div).cast(), &mut square);
            resting.follow(&arena, &mut btn);
        }
        if let Some(badge) = face.badge {
            arena.child((&mut btn as *mut Div).cast(), &mut badge_on(&arena, badge, zoom));
        }

        if !face.disabled {
            attach_mouse_up(&mut btn, Box::new(move |anchor| services::press_icon(mount.as_mount(), icon.clone(), anchor)));
        }
        match face.label.filter(|_| tipped) {
            Some(label) => arena.push_any(&mut *parent, &mut rail::tipped(btn, name, &label, bar.tip)),
            None => arena.child(parent.cast(), &mut btn),
        }
    }
}

fn count_text(n: u32) -> String {
    if n > 99 { "99+".into() } else { n.to_string() }
}

/// In the lower right corner. A dot where Evi can't write there
unsafe fn badge_on(arena: &Arena, badge: Badge, zoom: f32) -> Div {
    let text = match badge {
        Badge::Count(n) if mounts::can_draw() => Some(count_text(n)),
        _ => None,
    };
    let high = if text.is_some() { 16.0 } else { 8.0 } * zoom;
    let wide = text.as_ref().map_or(high, |t| high + (t.len() as f32 - 1.0) * 6.0 * zoom);
    let mut pill = arena.cell(wide, high);
    let s = arena.style_mut(&mut pill);
    button_style(s, high / 2.0);
    *s.add(0x275) = 1; // Position::Absolute
    let inset = if text.is_some() { 0.0 } else { 4.0 * zoom };
    px(s, 0x1d0, inset);
    px(s, 0x1d8, inset);
    fill(s, mounts::hsla(people::paint_argb(&Paint::token("badge-notification-background", 0xffda_3e44))));
    if let Some(text) = text {
        let white = people::paint_argb(&Paint::token("badge-notification-text", 0xffff_ffff));
        arena.child((&mut pill as *mut Div).cast(), &mut mounts::text(arena, &text, mounts::BODY_XS_SEMIBOLD, white));
    }
    pill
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
    use crate::native_rows::lists::CORNER_RADII;

    fn seen(bar: &Bar, face: &Face, selected: bool) -> Colours {
        colours(bar, face, selected, |p| match p {
            Paint::Argb(argb) => *argb,
            Paint::Token { or, .. } => { let Paint::Argb(argb) = **or else { panic!() }; argb }
            _ => panic!(),
        })
    }

    #[test]
    fn an_icon_looks_as_discords_own_in_its_bar() {
        let plain = Face::default();
        assert_eq!(seen(&TOOLBAR, &plain, false), Colours { ink: [TOOLBAR.ink.1, TOOLBAR.lit.1], back: [0, 0] });
        assert_eq!(seen(&TOOLBAR, &plain, true), Colours { ink: [TOOLBAR.selected.1; 2], back: [0, 0] });
        let back = MESSAGE_BOX.back.unwrap().1;
        assert_eq!(seen(&MESSAGE_BOX, &plain, false), Colours { ink: [MESSAGE_BOX.ink.1, MESSAGE_BOX.lit.1], back: [0, back] });
        assert_eq!(seen(&MESSAGE_BOX, &plain, true).back, [back; 2]);
        assert_eq!(seen(&MESSAGE_BOX, &Face { disabled: true, ..plain }, true), Colours { ink: [MESSAGE_BOX.ink.1; 2], back: [0, 0] });
    }

    #[test]
    fn a_design_of_its_own_goes_over_discords() {
        let green = || Some(Paint::from(0xff23_a55a));
        let own = Face { ink: [green(), green()], back: [None, Some(Paint::from(0))], ..Face::default() };
        assert_eq!(seen(&MESSAGE_BOX, &own, false), Colours { ink: [0xff23_a55a; 2], back: [0, 0] });
        let lit = Face { ink: [None, green()], ..Face::default() };
        assert_eq!(seen(&TOOLBAR, &lit, false).ink, [TOOLBAR.ink.1, 0xff23_a55a]);
        assert_eq!(seen(&TOOLBAR, &lit, true).ink, [0xff23_a55a; 2]);
        assert_eq!([1, 99, 100].map(count_text), ["1", "99", "99+"]);
    }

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
        unsafe { button_style(s.as_mut_ptr(), 8.0) };
        assert!(s[0x110..CORNER_RADII].iter().all(|b| *b == 0), "border widths");
        for corner in s[CORNER_RADII..CORNER_RADII + 32].chunks(8) {
            assert_eq!(corner, [[0; 4], 8.0_f32.to_le_bytes()].concat());
        }
        assert_eq!([s[0x275], s[0x277], s[0x279], s[0x27c]], [0, 1, 4, 4]);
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
                attach_mouse_up(&mut div, Box::new(|_| {}));
                attach_mouse_up(&mut div, Box::new(|_| {}));
            }
            let [room, list, n] = [0, 1, 2].map(|i| element[MOUSE_UP_VEC_OFF / 8 + i]);
            assert_eq!((room, n), (4, 2));
            let calls = (&*MOUSE_UP_VT as *const gpui_abi::DynVt) as usize;
            assert_eq!(unsafe { (list as *const [[usize; 2]; 2]).read() }.map(|l| l[1]), [calls; 2]);
        }

        #[test]
        fn a_press_is_where_the_event_says() {
            let event = [12.6f32, 40.0, 0.0, 0.0];
            assert_eq!(unsafe { pressed_at(std::ptr::null(), event.as_ptr().cast()) }, (12, 40));
        }
    }
}
