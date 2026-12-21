//! 2.0.101989 GPUI text_system.rs:690,701 and uncached Windows text paths.
//! Replace an inline family on a temporary borrowed Font *before* resolution.
//! GPUI clones the descriptor on cache insertion, including its own feature
//! and fallback Arcs. Never modify a live key or the original SmolStr.
use super::*;
use std::{mem::MaybeUninit, ptr, sync::RwLock};
const LOCAL: usize = 0x0cf8_0d90;
const SHARED: usize = 0x0cf7_74a0;
static READY: AtomicBool = AtomicBool::new(false);
static ACTIVE: AtomicBool = AtomicBool::new(false);
type Families = [[u8; 24]; 2];
static CURRENT: RwLock<Option<Families>> = RwLock::new(None);

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire) || cfg!(test) && crate::host::has("fixture_phoenix_fonts")
}
pub(super) fn group() -> Group {
    let mut sites = vec![];
    for at in [
        0x00ebb7e4, 0x05da350b, 0x0a14c571, 0x0a43760b, 0x0a6990c6, 0x0a8b81f8, 0x0aa5bcd2, 0x0aa5be0b, 0x0aac06b4, 0x0aac07b7, 0x0b0aee0d,
        0x0b0b4d9d, 0x0b3af12c, 0x0b3e271e, 0x0b3f1706, 0x0b728fad, 0x0b7290f3, 0x0ce76272, 0x0ce770ac, 0x0cf4c905, 0x0cf822aa, 0x0e27b211,
        0x0fb747ca,
    ] {
        sites.push(Site {
            at,
            target: LOCAL,
            adapter: local as *const (),
        });
    }
    // Exclude LOCAL's own cache miss. It must use exactly the family it hashed.
    for at in [
        0x074beee2, 0x07c1f6f4, 0x0afa879d, 0x0b3a1130, 0x0b3b2b96, 0x0cf76f35, 0x0de556e0, 0x0e75563c, 0x0e7be650, 0x0e7be9cf,
    ] {
        sites.push(Site {
            at,
            target: SHARED,
            adapter: shared as *const (),
        });
    }
    Group {
        name: "native_font_families",
        active: &READY,
        sites,
        data: &[
            (0x1412_b7c8, b"gg sans"),
            (0x1759_f41b, b"gg sans mono"),
            (0x1759_df40, b"Source Code Pro"),
        ],
        evidence: &[
            (
                0x0cf80de0,
                &[
                    0x48, 0x89, 0xd6, 0x49, 0x89, 0xcc, 0x48, 0xc7, 0x81, 0x68, 1, 0, 0, 0xff, 0xff, 0xff, 0xff,
                ],
            ),
            (0x0cf80e25, &[0x48, 0x89, 0xf2, 0xe8, 3, 0xc6, 0xfb, 0xff]),
            (
                0x0cf80e8b,
                &[
                    0x4c, 0x6b, 0xe0, 0x38, 0x4b, 0x8d, 0x14, 0x26, 0x48, 0x83, 0xc2, 0xc8, 0x48, 0x89, 0xf1, 0xe8, 0x41, 0xf5, 5, 0,
                ],
            ),
            (0x0cf80fa2, &[0x4d, 1, 0xe6, 0x49, 0x8b, 0x5e, 0xf8]),
            (0x0cf80fe8, &[0x48, 0x89, 0xf2, 0xe8, 0xb0, 0x64, 0xff, 0xff]),
            (
                0x0cf81028,
                &[
                    0x80, 0x3e, 0x19, 0xf, 0x84, 0xc4, 0, 0, 0, 0x48, 0x8b, 0x46, 0x10, 0x48, 0x89, 0x45, 0xe0, 0xf3, 0xf, 0x6f, 6, 0x66,
                    0xf, 0x7f, 0x45, 0xd0,
                ],
            ),
            (
                0x0cf81042,
                &[
                    0x48, 0x8b, 0x46, 0x18, 0xf0, 0x48, 0xff, 0, 0xf, 0x8e, 0x95, 0, 0, 0, 0x48, 0x8b, 0x4e, 0x20, 0x48, 0x85, 0xc9, 0x74,
                    0xa, 0xf0, 0x48, 0xff, 1, 0xf, 0x8e, 0x82, 0, 0, 0, 0x66, 0xf, 0x6e, 0x46, 0x28, 0xf, 0xb6, 0x56, 0x2c,
                ],
            ),
            (
                0x0cf8108c,
                &[
                    0x48, 0x8d, 0x4d, 0xd0, 0x4c, 0x8d, 0x45, 0xa0, 0x48, 0x89, 0xfa, 0x49, 0x89, 0xd9, 0xe8, 0x11, 0xaa, 0x95, 0xfe,
                ],
            ),
            (0x0cf810ac, &[0x48, 0x89, 0xd8]),
            (0x0cf774cd, &[0x48, 0x89, 0xd6, 0x49, 0x89, 0xcc, 0x48, 0x8b, 0x41, 0x20]),
            (0x0cf77512, &[0x48, 0x89, 0xf2, 0xe8, 0x16, 0x5f, 0xfc, 0xff]),
            (0x0cf7757c, &[0x48, 0x89, 0xf1, 0xe8, 0x5c, 0x8e, 6, 0]),
            (
                0x0cf775e6,
                &[0x48, 0x8d, 0x4d, 0xb0, 0x4c, 0x89, 0xe2, 0x49, 0x89, 0xf0, 0xe8, 0x1b, 0xf, 0, 0],
            ),
            (0x0cf775ff, &[0x48, 0x8b, 0x45, 0xb8]),
            (0x0cf77621, &[0x49, 0x8b, 0x45, 0xf8]),
            (
                0x0cf3d44b,
                &[
                    0x41, 0xf, 0xb6, 0x3e, 0x48, 0x8d, 0x57, 0xe9, 0x31, 0xc0, 0x48, 0x83, 0xff, 0x18, 0x48, 0xf, 0x43, 0xc2,
                ],
            ),
            (0x0cf3d46b, &[0x4d, 0x8b, 0x5e, 8, 0x49, 0x8b, 0x7e, 0x10]),
            (0x0cf3d4a6, &[0x4d, 0x8d, 0x5e, 1]),
            (
                0x0b389eb6,
                &[
                    0x48, 0x8d, 0x15, 0x5e, 0x55, 0x21, 0xc, 0x48, 0x8d, 0x4d, 0xe8, 0x41, 0xb8, 0xc, 0, 0, 0, 0xe8, 0x97, 0xb7, 0x95, 2,
                ],
            ),
            (
                0x0b389ed3,
                &[
                    0x48, 0x8b, 0x4d, 0xf8, 0x48, 0x89, 0x4e, 0x10, 0xf, 0x10, 0x45, 0xe8, 0xf, 0x11, 6, 0x48, 0x89, 0x46, 0x18, 0x48,
                    0xc7, 0x46, 0x20, 0, 0, 0, 0, 0xc7, 0x46, 0x28, 0, 0, 0xc8, 0x43, 0xc6, 0x46, 0x2c, 0,
                ],
            ),
            (
                0x0dce5560,
                &[
                    0x48, 0x83, 0xff, 0x18, 0x73, 0x41, 0xf, 0x57, 0xc0, 0x48, 0x8d, 0x5c, 0x24, 0x30, 0xf, 0x29, 3, 0x48, 0xc7, 0x43, 0xf,
                    0, 0, 0, 0,
                ],
            ),
            (
                0x0dce5593,
                &[
                    0x48, 0x8b, 0x43, 0xf, 0x48, 0x89, 0x46, 0x10, 0xf, 0x28, 3, 0xf, 0x11, 0x46, 1, 0x40, 0x88, 0x3e,
                ],
            ),
        ],
    }
}

fn inline(name: &str) -> Option<[u8; 24]> {
    if name.trim().is_empty() || name.len() > 23 || name.contains(char::is_control) {
        return None;
    }
    let mut out = [0; 24];
    out[0] = name.len() as u8;
    out[1..=name.len()].copy_from_slice(name.as_bytes());
    Some(out)
}
pub(crate) fn pair(main: &str, mono: &str) -> Option<Families> {
    Some([inline(main)?, inline(mono)?])
}
pub(crate) fn configure(families: Option<Families>) {
    let Ok(mut slot) = CURRENT.write() else { return };
    if *slot == families {
        return;
    }
    *slot = families;
    ACTIVE.store(families.is_some(), Ordering::Release);
    drop(slot);
    if READY.load(Ordering::Acquire) {
        crate::colours::repaint();
    }
}

#[repr(C, align(8))]
struct Font {
    family: [u8; 24],
    style: [MaybeUninit<u8>; 24],
}
unsafe fn substitute(src: *const u8, pair: Families) -> Option<Font> {
    if src.is_null() {
        return None;
    }
    // These three short built-in names use inline or static storage. Leave
    // heap values and unrecognized variants alone, including fallback lists.
    let (text, len) = match *src {
        n @ (7 | 12 | 15) => (src.add(1), n as usize),
        0x18 => (
            src.add(8).cast::<*const u8>().read_unaligned(),
            src.add(16).cast::<usize>().read_unaligned(),
        ),
        _ => return None,
    };
    if text.is_null() || !matches!(len, 7 | 12 | 15) {
        return None;
    }
    let family = match std::slice::from_raw_parts(text, len) {
        b"gg sans" => pair[0],
        b"gg sans mono" | b"Source Code Pro" => pair[1],
        _ => return None,
    };
    let mut font = Font {
        family,
        style: [MaybeUninit::uninit(); 24],
    };
    // Feature and fallback handles, weight, style. Don't read tail padding.
    ptr::copy_nonoverlapping(src.add(24).cast(), font.style.as_mut_ptr(), 21);
    Some(font)
}
unsafe fn resolve(target: usize, system: *mut u8, src: *const u8) -> usize {
    let original: unsafe extern "C" fn(*mut u8, *const u8) -> usize = std::mem::transmute(base() + target);
    if !READY.load(Ordering::Acquire) || !ACTIVE.load(Ordering::Acquire) {
        return original(system, src);
    }
    let pair = CURRENT.try_read().ok().and_then(|s| *s);
    let font = pair.and_then(|families| substitute(src, families));
    original(system, font.as_ref().map_or(src, |f| ptr::from_ref(f).cast()))
}
unsafe extern "C" fn local(system: *mut u8, font: *const u8) -> usize {
    resolve(LOCAL, system, font)
}
unsafe extern "C" fn shared(system: *mut u8, font: *const u8) -> usize {
    resolve(SHARED, system, font)
}

#[test]
fn only_default_families_change_and_style_bytes_stay_owned_by_phoenix() {
    let fonts = pair("Segoe UI", "Consolas").unwrap();
    for (name, slot) in [("gg sans", 0), ("gg sans mono", 1), ("Source Code Pro", 1)] {
        let mut src = [0x53u8; 48];
        src[..24].copy_from_slice(&inline(name).unwrap());
        let old = src;
        let copy = unsafe { substitute(src.as_ptr(), fonts) }.unwrap();
        assert_eq!(copy.family, fonts[slot]);
        assert!(copy.style[..21].iter().all(|b| unsafe { b.assume_init() } == 0x53));
        assert_eq!(src, old);
        src[0] = 0x18;
        unsafe {
            src.as_mut_ptr().add(8).cast::<*const u8>().write_unaligned(name.as_ptr());
        }
        src[16..24].copy_from_slice(&name.len().to_ne_bytes());
        assert_eq!(unsafe { substitute(src.as_ptr(), fonts) }.unwrap().family, fonts[slot]);
    }
    for name in ["Segoe UI Emoji", "Segoe MDL2 Assets", "ABC Ginto Nord", "gg sansX", "Noto Sans"] {
        let mut src = [0; 48];
        src[..24].copy_from_slice(&inline(name).unwrap());
        assert!(unsafe { substitute(src.as_ptr(), fonts) }.is_none());
    }
    for name in ["", " ", "a\0b", "世界世界世界世界"] {
        assert!(inline(name).is_none());
    }
    assert!(inline("12345678901234567890123").is_some());
}
