//! Phoenix 2.0.101989, media viewer/view.rs: adjust zoom inputs without retaining viewer state.
//! On Linux (phoenix/views.rs) what sets the zoom is called directly by all that do, so Evi is in the
//! two it calls first: how far this viewer can be zoomed in (which tells it the zoom it's at), then
//! the zoom that's asked for, kept within that.
#[cfg(windows)]
use super::{at, offset, Check, Group, Layout, Site};
#[cfg(target_os = "linux")]
use crate::{phoenix::views, scan::Image};
use evi_plugin::extensions::ui::ViewerZoom;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
#[cfg(target_os = "linux")]
use std::{cell::Cell, sync::OnceLock};

static READY: AtomicBool = AtomicBool::new(false);
static POLICY: AtomicU32 = AtomicU32::new(0);
#[cfg(windows)]
const ZOOM: usize = 0x0549_74f0;
#[cfg(windows)]
const TOGGLE: usize = 0x0548_7db6;
#[cfg(windows)]
const WHEEL: usize = 0x0f3e_e776;
#[cfg(windows)]
const MINUS: usize = 0x0f3e_ecc0;

#[cfg(windows)]
pub(super) fn group() -> Group {
    const DATA: &[Check] = &[
        (0x1410_d6a4, &1f32.to_le_bytes()),
        (0x1414_d9f8, &2.5f32.to_le_bytes()),
        (0x141e_f894, &1.25f32.to_le_bytes()),
        (0x1485_95a0, &1.001f32.to_le_bytes()),
        (0x1931_f208, &2.51f32.to_le_bytes()),
    ];
    Group {
        name: "native_viewer_zoom",
        active: &READY,
        layout: Layout { moves: &[&[0x0547_0a5b, 0x0548_7dbd, 0x0549_1ebc, 0x0549_1edb, 0x0549_7698], &[0x0549_754a]], ..Default::default() },
        uses: &[],
        sites: vec![
            Site::new(0x0546_f69d, ZOOM, click as *const ()),
            Site::new(0x0547_0365, TOGGLE, toggle as *const ()),
            Site::new(0x0547_0a70, WHEEL, wheel as *const ()),
            Site::new(0x0549_1ec4, MINUS, minus as *const ()),
            Site::new(0x0549_1f1d, ZOOM, keyboard as *const ()),
        ],
        hook: None,
        data: DATA,
        evidence: &[
            (0x0546f677, &[0x4c, 0x8d, 0x45, 0xa4, 0xf3, 0x41, 0xf, 0x11, 0x70, 4, 0xf3, 0x41, 0xf, 0x11, 0x78, 8, 0x41, 0xc7, 0, 1, 0, 0, 0]),
            (0x0546f68e, &[0xf3, 0xf, 0x10, 0xd, 0x62, 0xe3, 0xcd, 0xe, 0x4c, 0x8d, 0x4d, 0xb0, 0x48, 0x89, 0xf9]),
            (0x05470354, &[0x48, 0x8d, 0x55, 0xc4, 0xc7, 2, 0, 0, 0, 0, 0x4c, 0x8d, 0x45, 0xd0, 0x48, 0x89, 0xf9]),
            (0x05487db6, &[0x48, 0x83, 0xec, 0x38, 0x4d, 0x89, 0xc1, 0xf3, 0xf, 0x10, 0x81, 0x5c, 5, 0, 0, 0xf, 0x2e, 5, 0xd4, 0x17, 0x3d, 0xf, 0x76, 0x1f]),
            (0x05487dda, &[0xf3, 0xf, 0x10, 0xd, 0xc2, 0x58, 0xc8, 0xe, 0xe8, 9, 0xf7, 0, 0]),
            (0x05487ded, &[0xf3, 0xf, 0x10, 0xd, 3, 0x5c, 0xcc, 0xe, 0x49, 0x89, 0xd0, 0x48, 0x83, 0xc4, 0x38, 0xe9, 0xef, 0xf6, 0, 0]),
            (0x05470a5b, &[0xf3, 0xf, 0x10, 0x87, 0x5c, 5, 0, 0, 0x41, 0x80, 0x7d, 0, 0, 0x74, 0x51, 0xf3, 0x41, 0xf, 0x10, 0xc, 0x24]),
            (0x05470aa0, &[0x48, 0x8b, 0x45, 0, 0x4c, 0x8d, 0x45, 0x34, 0x4c, 0x8d, 0x4d, 8, 0x48, 0x89, 0xf9, 0xf, 0x28, 0xce, 0xff, 0x15, 0xe8, 6, 0xa5, 0x15]),
            (0x0f3ee776, &[0x48, 0x83, 0xec, 0x38, 0xf, 0x29, 0x74, 0x24, 0x20, 0xf, 0x28, 0xf0, 0xf3, 0xf, 0x59, 0xd, 0x46, 0xef, 0xd1, 4, 0xf, 0x28, 0xc1, 0xe8, 0x6e, 0xa9, 0x81, 4, 0xf3, 0xf, 0x59, 0xc6]),
            (0x05491ebc, &[0xf3, 0xf, 0x10, 0x87, 0x5c, 5, 0, 0]),
            (0x0f3eecc0, &[0xf3, 0xf, 0x10, 0xd, 0x40, 5, 0xf3, 9, 0xf3, 0xf, 0xc2, 0xc8, 1, 0xf3, 0xf, 0x5e, 5, 0xbf, 0xb, 0xe0, 4, 0xf3, 0xf, 0x5f, 5, 0x1b, 0xed, 0xd5, 4]),
            (0x05491edb, &[0xf3, 0xf, 0x10, 0x87, 0x5c, 5, 0, 0, 0xf3, 0xf, 0x10, 0x15, 0xa9, 0xd9, 0xd5, 0xe, 0xf3, 0xf, 0x59, 0xd0]),
            (0x05491eff, &[0xf3, 0xf, 0x10, 5, 0xf1, 0xba, 0xcb, 0xe, 0xf, 0x55, 0xc8, 0xf, 0x56, 0xca]),
            (0x05491f17, &[0x48, 0x89, 0xf9, 0x49, 0x89, 0xf1]),
            (0x05491f48, &[0xf3, 0xf, 0x10, 0xd, 0x54, 0xb7, 0xc7, 0xe, 0xeb, 0xc5]),
            (0x05497539, &[0x4c, 0x89, 0xce, 0x4c, 0x89, 0xc3, 0xf, 0x28, 0xf1, 0x48, 0x89, 0xcf, 0xe8, 0xde, 0x5d, 4, 0, 0x80, 0xb8, 0xeb, 2, 0, 0, 1]),
            (0x05497557, &[0x48, 0x89, 0xf9, 0xe8, 0xde, 0x71, 4, 0, 0xf, 0x28, 0xc8, 0xf, 0x28, 0xc6, 0xe8, 0xfb, 0x72, 0xf5, 9]),
            (0x0549758e, &[0x83, 0x3b, 1, 0x45, 0xf, 0x57, 0xe4, 0x75, 0x2a, 0xf3, 0x44, 0xf, 0x10, 0x63, 4, 0xf3, 0x44, 0xf, 0x10, 0x5b, 8]),
            (0x05497627, &[0xe8, 0xb7, 0x72, 0xf5, 9]),
            (0x05497698, &[0xf3, 0xf, 0x11, 0xb7, 0x5c, 5, 0, 0, 0xf, 0x2e, 0x35, 0xfd, 0x5f, 0xc7, 0xe]),
            (0x054976f3, &[0xe8, 0x38, 0x1c, 0x49, 6]),
        ],
    }
}

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire) || cfg!(test) && crate::host::has("fixture_viewer_zoom")
}

fn pack(z: ViewerZoom) -> u32 {
    u32::from(z.first.clamp(100, 1600)) | (u32::from(z.wheel.clamp(1, 0x7fff)) << 16) | (u32::from(z.inverted) << 31)
}
fn unpack(bits: u32) -> Option<ViewerZoom> {
    (bits != 0).then_some(ViewerZoom { first: (bits as u16).max(100), wheel: (((bits >> 16) & 0x7fff) as u16).max(1), inverted: bits >> 31 != 0 })
}
pub(crate) fn configure(zoom: Option<ViewerZoom>) {
    POLICY.store(zoom.map_or(0, pack), Ordering::Release);
}
fn policy() -> Option<ViewerZoom> {
    READY.load(Ordering::Acquire).then(|| unpack(POLICY.load(Ordering::Acquire))).flatten()
}
fn first(z: ViewerZoom) -> f32 {
    f32::from(z.first) * 0.01
}
fn step_up(z: ViewerZoom, current: f32, requested: f32) -> f32 {
    if current <= 1.001 && requested == 2.5 { first(z) } else { requested }
}
fn step_down(z: ViewerZoom, current: f32) -> f32 {
    let floor = first(z);
    if current > floor + 0.01 { (current / 1.25).max(floor) } else { 1.0 }
}
fn delta(z: ViewerZoom, input: f32) -> f32 {
    let scaled = input * (f32::from(z.wheel) / 100.);
    if !scaled.is_finite() { input } else if z.inverted { -scaled } else { scaled }
}

#[cfg(windows)]
type SetZoom = unsafe extern "C" fn(*mut u8, f32, *const u8, *mut u8);
#[cfg(windows)]
unsafe fn zoom() -> SetZoom {
    std::mem::transmute(at(ZOOM))
}
#[cfg(windows)]
unsafe fn current(viewer: *const u8) -> f32 {
    if viewer.is_null() { 1.0 } else { viewer.add(offset(0x0547_0a5b, 0x55c) as usize).cast::<f32>().read_unaligned() }
}

#[cfg(windows)]
unsafe extern "C" fn click(viewer: *mut u8, requested: f32, cursor: *const u8, cx: *mut u8) {
    let factor = std::panic::catch_unwind(|| policy().filter(|_| requested == 2.5).map_or(requested, first)).unwrap_or(requested);
    zoom()(viewer, factor, cursor, cx);
}
#[cfg(windows)]
unsafe extern "C" fn toggle(viewer: *mut u8, cursor: *const u8, cx: *mut u8) {
    if let Ok(Some(factor)) = std::panic::catch_unwind(|| policy().filter(|_| !viewer.is_null() && current(viewer) <= 1.001).map(first)) {
        return zoom()(viewer, factor, cursor, cx);
    }
    let original: unsafe extern "C" fn(*mut u8, *const u8, *mut u8) = std::mem::transmute(at(TOGGLE));
    original(viewer, cursor, cx);
}
#[cfg(windows)]
unsafe extern "C" fn keyboard(viewer: *mut u8, requested: f32, cursor: *const u8, cx: *mut u8) {
    let factor = std::panic::catch_unwind(|| policy().map_or(requested, |z| step_up(z, current(viewer), requested))).unwrap_or(requested);
    zoom()(viewer, factor, cursor, cx);
}
unsafe extern "C" fn minus(current: f32) -> f32 {
    if let Ok(Some(next)) = std::panic::catch_unwind(|| policy().filter(|z| z.first != 250 && current.is_finite()).map(|z| step_down(z, current))) {
        return next;
    }
    #[cfg(windows)]
    let original: unsafe extern "C" fn(f32) -> f32 = std::mem::transmute(at(MINUS));
    #[cfg(target_os = "linux")]
    let Some(original) = HOOKS.minus.get() else { return current };
    original(current)
}
unsafe extern "C" fn wheel(current: f32, input: f32) -> f32 {
    #[cfg(windows)]
    let original: unsafe extern "C" fn(f32, f32) -> f32 = std::mem::transmute(at(WHEEL));
    #[cfg(target_os = "linux")]
    let Some(original) = HOOKS.wheel.get() else { return current };
    let adjusted = std::panic::catch_unwind(|| policy().map_or(input, |z| delta(z, input))).unwrap_or(input);
    original(current, adjusted)
}

#[cfg(target_os = "linux")]
struct Hooks {
    limit: OnceLock<unsafe extern "C" fn(*const u8) -> f32>,
    clamp: OnceLock<unsafe extern "C" fn(f32, f32) -> f32>,
    wheel: OnceLock<unsafe extern "C" fn(f32, f32) -> f32>,
    minus: OnceLock<unsafe extern "C" fn(f32) -> f32>,
    /// Where a viewer keeps its zoom
    zoom: OnceLock<usize>,
}
#[cfg(target_os = "linux")]
static HOOKS: Hooks = Hooks { limit: OnceLock::new(), clamp: OnceLock::new(), wheel: OnceLock::new(), minus: OnceLock::new(), zoom: OnceLock::new() };

#[cfg(target_os = "linux")]
thread_local! {
    /// The zoom of the viewer whose limit was asked for last, until a zoom is kept within one
    static AT: Cell<f32> = const { Cell::new(f32::NAN) };
}

#[cfg(target_os = "linux")]
pub(crate) unsafe fn install(img: &Image) -> Result<(), String> {
    put_in(img, views::viewer(img)?)
}

#[cfg(target_os = "linux")]
unsafe fn put_in(img: &Image, v: views::Viewer) -> Result<(), String> {
    // All or none: with some of them, zooming in would go by the plugin and zooming out not
    for f in [v.limit, v.clamp, v.wheel, v.minus] {
        img.only_pointer(f)?;
    }
    let _ = HOOKS.zoom.set(v.zoom);
    crate::hook::install(&HOOKS.limit, img, v.limit, limit as unsafe extern "C" fn(*const u8) -> f32)?;
    crate::hook::install(&HOOKS.clamp, img, v.clamp, clamp as unsafe extern "C" fn(f32, f32) -> f32)?;
    crate::hook::install(&HOOKS.wheel, img, v.wheel, wheel as unsafe extern "C" fn(f32, f32) -> f32)?;
    crate::hook::install(&HOOKS.minus, img, v.minus, minus as unsafe extern "C" fn(f32) -> f32)?;
    READY.store(true, Ordering::Release);
    Ok(())
}

#[cfg(target_os = "linux")]
unsafe extern "C" fn limit(viewer: *const u8) -> f32 {
    let Some(original) = HOOKS.limit.get() else { return 1.0 };
    let most = original(viewer);
    if let Some(zoom) = HOOKS.zoom.get().filter(|_| !viewer.is_null()) {
        let _ = AT.try_with(|at| at.set(viewer.add(*zoom).cast::<f32>().read_unaligned()));
    }
    most
}

/// A click, a key or a double click asks for 2.5 when the picture isn't zoomed in. A pinch asks here
/// too, for something in between
#[cfg(target_os = "linux")]
unsafe extern "C" fn clamp(requested: f32, most: f32) -> f32 {
    let Some(original) = HOOKS.clamp.get() else { return requested };
    let current = AT.try_with(|at| at.replace(f32::NAN)).unwrap_or(f32::NAN);
    let factor = std::panic::catch_unwind(|| policy().map_or(requested, |z| step_up(z, current, requested))).unwrap_or(requested);
    original(factor, most)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A viewer that zooms as Phoenix's does, calling the four through pointers
    #[cfg(target_os = "linux")]
    #[test]
    fn a_plugins_steps_reach_phoenixs_viewer() {
        #[repr(C)]
        struct Viewer {
            other: [f32; 3],
            zoom: f32,
        }
        #[inline(never)]
        unsafe extern "C" fn most(viewer: *const u8) -> f32 {
            std::hint::black_box(viewer);
            8.0
        }
        #[inline(never)]
        unsafe extern "C" fn within(requested: f32, most: f32) -> f32 {
            std::hint::black_box(requested).max(1.0).min(most)
        }
        #[inline(never)]
        unsafe extern "C" fn turned(current: f32, by: f32) -> f32 {
            std::hint::black_box(current) * (by * 0.01).exp()
        }
        #[inline(never)]
        unsafe extern "C" fn less(current: f32) -> f32 {
            if std::hint::black_box(current) > 2.51 { (current / 1.25).max(2.5) } else { 1.0 }
        }
        static LIMIT: [unsafe extern "C" fn(*const u8) -> f32; 1] = [most];
        static STEPS: [unsafe extern "C" fn(f32, f32) -> f32; 2] = [within, turned];
        static LESS: [unsafe extern "C" fn(f32) -> f32; 1] = [less];
        let through = |i: usize| unsafe { std::ptr::read_volatile(&STEPS[i]) };
        let limit = || unsafe { std::ptr::read_volatile(&LIMIT[0]) };
        let less_now = || unsafe { std::ptr::read_volatile(&LESS[0]) };

        let _env = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("evi-viewer-test-{}", std::process::id()));
        std::env::set_var(crate::sys::EVI_LOCAL_VAR, &root);
        let found = views::Viewer { limit: limit() as usize, clamp: through(0) as usize, wheel: through(1) as usize, minus: less_now() as usize, zoom: std::mem::offset_of!(Viewer, zoom) };
        unsafe { put_in(&Image::current().unwrap(), found) }.unwrap();
        assert!(available());

        let set = |v: &mut Viewer, requested: f32| unsafe {
            let most = limit()((&raw const *v).cast());
            v.zoom = through(0)(requested, most);
        };
        let mut v = Viewer { other: [0.0; 3], zoom: 1.0 };
        set(&mut v, 2.5);
        assert_eq!(v.zoom, 2.5, "no plugin");
        configure(Some(ViewerZoom { first: 150, wheel: 50, inverted: true }));
        v.zoom = 1.0;
        set(&mut v, 2.5);
        assert_eq!(v.zoom, 1.5, "a click");
        set(&mut v, 1.5 * 1.25);
        assert_eq!(v.zoom, 1.875, "the plus key");
        set(&mut v, 2.5);
        assert_eq!(v.zoom, 2.5, "already zoomed in");
        // A pinch, whose limit was asked for some other time
        assert_eq!(unsafe { through(0)(2.5, 8.0) }, 2.5);
        assert_eq!(unsafe { less_now()(1.75) }, 1.5);
        assert_eq!(unsafe { less_now()(1.5) }, 1.0);
        assert_eq!(unsafe { through(1)(2.0, 10.0) }, 2.0 * (-0.05f32).exp());
        configure(None);
        assert_eq!(unsafe { less_now()(3.0) }, 2.5);
        assert_eq!(unsafe { through(1)(2.0, 10.0) }, 2.0 * 0.1f32.exp());
        assert_eq!(v.other, [0.0; 3]);
        READY.store(false, Ordering::Release);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn viewer_leaves_reset_and_followup_steps_to_phoenix() {
        assert_eq!(unpack(0), None);
        for factor in [110, 150, 200, 250, 300, 400, 800] {
            let z = ViewerZoom { first: factor, wheel: 50, inverted: true };
            assert_eq!(unpack(pack(z)), Some(z));
            assert_eq!(step_up(z, 1., 2.5), first(z));
            assert_eq!(step_up(z, 2., 2.5), 2.5);
            assert_eq!(step_up(z, 3., 1.), 1.);
            assert_eq!(step_down(z, first(z)), 1.);
            assert_eq!(step_down(z, first(z) * 1.1), first(z));
            assert_eq!(delta(z, -0.4), 0.2);
            assert_eq!(delta(z, 0.4), -0.2);
        }
        assert_eq!(delta(ViewerZoom::default(), 0.32), 0.32);
        let clamped = unpack(pack(ViewerZoom { first: 0, wheel: 0xffff, inverted: false })).unwrap();
        assert_eq!((clamped.first, clamped.wheel, clamped.inverted), (100, 0x7fff, false));
        #[cfg(windows)]
        assert_eq!(unsafe { current(std::ptr::null()) }, 1.0);
    }
}
