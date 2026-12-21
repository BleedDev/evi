//! Phoenix 2.0.101989, media viewer/view.rs. Only change *input* to the
//! existing zoom actions. Phoenix keeps cursor anchoring, fit/max, pan, media
//! checks and repaint. Never hold a viewer, cursor, App or image reference.
use super::*;
use evi_plugin::extensions::ui::ViewerZoom;
use std::sync::atomic::AtomicU32;

static READY: AtomicBool = AtomicBool::new(false);
static POLICY: AtomicU32 = AtomicU32::new(0);
const ZOOM: usize = 0x0549_74f0;
const TOGGLE: usize = 0x0548_7db6;
const WHEEL: usize = 0x0f3e_e776;
const MINUS: usize = 0x0f3e_ecc0;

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
        sites: vec![
            Site {
                at: 0x0546_f69d,
                target: ZOOM,
                adapter: click as *const (),
            },
            Site {
                at: 0x0547_0365,
                target: TOGGLE,
                adapter: toggle as *const (),
            },
            Site {
                at: 0x0547_0a70,
                target: WHEEL,
                adapter: wheel as *const (),
            },
            Site {
                at: 0x0549_1ec4,
                target: MINUS,
                adapter: minus as *const (),
            },
            Site {
                at: 0x0549_1f1d,
                target: ZOOM,
                adapter: keyboard as *const (),
            },
        ],
        data: DATA,
        evidence: &[
            (
                0x0546f677,
                &[
                    0x4c, 0x8d, 0x45, 0xa4, 0xf3, 0x41, 0xf, 0x11, 0x70, 4, 0xf3, 0x41, 0xf, 0x11, 0x78, 8, 0x41, 0xc7, 0, 1, 0, 0, 0,
                ],
            ),
            (
                0x0546f68e,
                &[
                    0xf3, 0xf, 0x10, 0xd, 0x62, 0xe3, 0xcd, 0xe, 0x4c, 0x8d, 0x4d, 0xb0, 0x48, 0x89, 0xf9,
                ],
            ),
            (
                0x05470354,
                &[
                    0x48, 0x8d, 0x55, 0xc4, 0xc7, 2, 0, 0, 0, 0, 0x4c, 0x8d, 0x45, 0xd0, 0x48, 0x89, 0xf9,
                ],
            ),
            (
                0x05487db6,
                &[
                    0x48, 0x83, 0xec, 0x38, 0x4d, 0x89, 0xc1, 0xf3, 0xf, 0x10, 0x81, 0x5c, 5, 0, 0, 0xf, 0x2e, 5, 0xd4, 0x17, 0x3d, 0xf,
                    0x76, 0x1f,
                ],
            ),
            (0x05487dda, &[0xf3, 0xf, 0x10, 0xd, 0xc2, 0x58, 0xc8, 0xe, 0xe8, 9, 0xf7, 0, 0]),
            (
                0x05487ded,
                &[
                    0xf3, 0xf, 0x10, 0xd, 3, 0x5c, 0xcc, 0xe, 0x49, 0x89, 0xd0, 0x48, 0x83, 0xc4, 0x38, 0xe9, 0xef, 0xf6, 0, 0,
                ],
            ),
            (
                0x05470a5b,
                &[
                    0xf3, 0xf, 0x10, 0x87, 0x5c, 5, 0, 0, 0x41, 0x80, 0x7d, 0, 0, 0x74, 0x51, 0xf3, 0x41, 0xf, 0x10, 0xc, 0x24,
                ],
            ),
            (
                0x05470aa0,
                &[
                    0x48, 0x8b, 0x45, 0, 0x4c, 0x8d, 0x45, 0x34, 0x4c, 0x8d, 0x4d, 8, 0x48, 0x89, 0xf9, 0xf, 0x28, 0xce, 0xff, 0x15, 0xe8,
                    6, 0xa5, 0x15,
                ],
            ),
            (
                0x0f3ee776,
                &[
                    0x48, 0x83, 0xec, 0x38, 0xf, 0x29, 0x74, 0x24, 0x20, 0xf, 0x28, 0xf0, 0xf3, 0xf, 0x59, 0xd, 0x46, 0xef, 0xd1, 4, 0xf,
                    0x28, 0xc1, 0xe8, 0x6e, 0xa9, 0x81, 4, 0xf3, 0xf, 0x59, 0xc6,
                ],
            ),
            (0x05491ebc, &[0xf3, 0xf, 0x10, 0x87, 0x5c, 5, 0, 0]),
            (
                0x0f3eecc0,
                &[
                    0xf3, 0xf, 0x10, 0xd, 0x40, 5, 0xf3, 9, 0xf3, 0xf, 0xc2, 0xc8, 1, 0xf3, 0xf, 0x5e, 5, 0xbf, 0xb, 0xe0, 4, 0xf3, 0xf,
                    0x5f, 5, 0x1b, 0xed, 0xd5, 4,
                ],
            ),
            (
                0x05491edb,
                &[
                    0xf3, 0xf, 0x10, 0x87, 0x5c, 5, 0, 0, 0xf3, 0xf, 0x10, 0x15, 0xa9, 0xd9, 0xd5, 0xe, 0xf3, 0xf, 0x59, 0xd0,
                ],
            ),
            (
                0x05491eff,
                &[0xf3, 0xf, 0x10, 5, 0xf1, 0xba, 0xcb, 0xe, 0xf, 0x55, 0xc8, 0xf, 0x56, 0xca],
            ),
            (0x05491f17, &[0x48, 0x89, 0xf9, 0x49, 0x89, 0xf1]),
            (0x05491f48, &[0xf3, 0xf, 0x10, 0xd, 0x54, 0xb7, 0xc7, 0xe, 0xeb, 0xc5]),
            (
                0x05497539,
                &[
                    0x4c, 0x89, 0xce, 0x4c, 0x89, 0xc3, 0xf, 0x28, 0xf1, 0x48, 0x89, 0xcf, 0xe8, 0xde, 0x5d, 4, 0, 0x80, 0xb8, 0xeb, 2, 0,
                    0, 1,
                ],
            ),
            (
                0x05497557,
                &[
                    0x48, 0x89, 0xf9, 0xe8, 0xde, 0x71, 4, 0, 0xf, 0x28, 0xc8, 0xf, 0x28, 0xc6, 0xe8, 0xfb, 0x72, 0xf5, 9,
                ],
            ),
            (
                0x0549758e,
                &[
                    0x83, 0x3b, 1, 0x45, 0xf, 0x57, 0xe4, 0x75, 0x2a, 0xf3, 0x44, 0xf, 0x10, 0x63, 4, 0xf3, 0x44, 0xf, 0x10, 0x5b, 8,
                ],
            ),
            (0x05497627, &[0xe8, 0xb7, 0x72, 0xf5, 9]),
            (
                0x05497698,
                &[0xf3, 0xf, 0x11, 0xb7, 0x5c, 5, 0, 0, 0xf, 0x2e, 0x35, 0xfd, 0x5f, 0xc7, 0xe],
            ),
            (0x054976f3, &[0xe8, 0x38, 0x1c, 0x49, 6]),
        ],
    }
}

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire) || cfg!(test) && crate::host::has("fixture_viewer_zoom")
}
fn pack(z: ViewerZoom) -> u32 {
    u32::from(z.first) | (u32::from(z.wheel) << 16) | (u32::from(z.inverted) << 31)
}
fn unpack(bits: u32) -> Option<ViewerZoom> {
    (bits != 0).then_some(ViewerZoom {
        first: bits as u16,
        wheel: ((bits >> 16) & 0x7fff) as u16,
        inverted: bits >> 31 != 0,
    })
}
pub(crate) fn configure(zoom: Option<ViewerZoom>) {
    POLICY.store(zoom.map_or(0, pack), Ordering::Release);
}
fn policy() -> Option<ViewerZoom> {
    if !READY.load(Ordering::Acquire) {
        return None;
    }
    unpack(POLICY.load(Ordering::Acquire))
}
fn first(z: ViewerZoom) -> f32 {
    f32::from(z.first) * 0.01
}
fn step_up(z: ViewerZoom, current: f32, requested: f32) -> f32 {
    if current <= 1.001 && requested == 2.5 {
        first(z)
    } else {
        requested
    }
}
fn step_down(z: ViewerZoom, current: f32) -> f32 {
    let floor = first(z);
    if current > floor + 0.01 {
        (current / 1.25).max(floor)
    } else {
        1.0
    }
}
fn delta(z: ViewerZoom, input: f32) -> f32 {
    let scaled = input * (f32::from(z.wheel) / 100.);
    if !scaled.is_finite() {
        return input;
    }
    if z.inverted {
        -scaled
    } else {
        scaled
    }
}

type SetZoom = unsafe extern "C" fn(*mut u8, f32, *const u8, *mut u8);
unsafe fn zoom() -> SetZoom {
    std::mem::transmute(base() + ZOOM)
}
unsafe fn current(viewer: *const u8) -> f32 {
    viewer.add(0x55c).cast::<f32>().read_unaligned()
}
unsafe extern "C" fn click(viewer: *mut u8, requested: f32, cursor: *const u8, cx: *mut u8) {
    let factor = policy().filter(|_| requested == 2.5).map_or(requested, first);
    zoom()(viewer, factor, cursor, cx);
}
unsafe extern "C" fn toggle(viewer: *mut u8, cursor: *const u8, cx: *mut u8) {
    if let Some(z) = policy() {
        if current(viewer) <= 1.001 {
            return zoom()(viewer, first(z), cursor, cx);
        }
    }
    let original: unsafe extern "C" fn(*mut u8, *const u8, *mut u8) = std::mem::transmute(base() + TOGGLE);
    original(viewer, cursor, cx);
}
unsafe extern "C" fn keyboard(viewer: *mut u8, requested: f32, cursor: *const u8, cx: *mut u8) {
    let factor = policy().map_or(requested, |z| step_up(z, current(viewer), requested));
    zoom()(viewer, factor, cursor, cx);
}
unsafe extern "C" fn minus(current: f32) -> f32 {
    if let Some(z) = policy().filter(|z| z.first != 250 && current.is_finite()) {
        return step_down(z, current);
    }
    let original: unsafe extern "C" fn(f32) -> f32 = std::mem::transmute(base() + MINUS);
    original(current)
}
unsafe extern "C" fn wheel(current: f32, input: f32) -> f32 {
    let original: unsafe extern "C" fn(f32, f32) -> f32 = std::mem::transmute(base() + WHEEL);
    original(current, policy().map_or(input, |z| delta(z, input)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn viewer_leaves_reset_and_followup_steps_to_phoenix() {
        assert_eq!(unpack(0), None);
        for factor in [110, 150, 200, 250, 300, 400, 800] {
            let z = ViewerZoom {
                first: factor,
                wheel: 50,
                inverted: true,
            };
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
    }
}
