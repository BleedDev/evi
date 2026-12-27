//! Native GPUI composer button-strip injection (2.0.101989).
//!
//! Appends plugin `Mount::ComposerActions` icon buttons directly into Phoenix's right-side
//! composer button strip (`chat/composer.rs:1950`, `0x05f5_3d40`) right before `Div::child`
//! (`0x0cf3_e800` at site `0x05f5_411c`) attaches the strip to the composer bar `Div`.
//! Reuses `header::append_icon_buttons` (shared `Div` + `Img` + `MOUSE_UP_VT` + bounded PNG cache).
use super::{
    header::{append_icon_buttons, interactivity_ready, IconMount},
    *,
};
use crate::{native_rows::lists::Div, plugins::services};
use std::{
    mem::transmute,
    panic::{catch_unwind, AssertUnwindSafe},
};

static READY: AtomicBool = AtomicBool::new(false);

// Verified against Phoenix 2.0.101989 (BUILD = 0x12b9_0a00_ca39_6af2).
const COMPOSER_STRIP_ATTACH_SITE: usize = 0x05f5_411c;
const DIV_CHILD_FN: usize = 0x0cf3_e800;

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire)
        && interactivity_ready()
        && crate::native_rows::owns(evi_plugin::Place::DmList)
}

#[cfg(not(windows))]
#[path = "linux/composer_actions.rs"]
mod linux;
#[cfg(not(windows))]
pub(super) use linux::group;

#[cfg(windows)]
pub(super) fn group() -> Group {
    Group {
        name: "native_composer_actions",
        active: &READY,
        layout: Default::default(),
        uses: &[],
        sites: vec![Site::new(COMPOSER_STRIP_ATTACH_SITE, DIV_CHILD_FN, detour as *const ())],
        hook: None,
        data: &[],
        evidence: &[
            // `chat/composer.rs` calling `0x05f5_3d40` (composer button-strip builder) at `0x0618_8b2d`
            (0x0618_8b26, &[0x48, 0x8d, 0x95, 0xd0, 0x17, 0x00, 0x00, 0xe8, 0x0e, 0xb2, 0xdc, 0xff, 0x90]),
            // `chat/composer.rs:1950` (`0x05f5_3d40`) prologue
            (0x05f5_3d40, &[0x55, 0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0xa8, 0x02, 0x00, 0x00, 0x48, 0x8d, 0xac, 0x24, 0x80]),
            // `lea rdx, [rbp-0x58]; lea r8, [rbp+0x168]; mov rcx, rsi` right before `call Div::child`
            (0x05f5_410e, &[0x48, 0x8d, 0x55, 0xa8, 0x4c, 0x8d, 0x85, 0x68, 0x01, 0x00, 0x00, 0x48, 0x89, 0xf1]),
            // `nop; jmp +0xaa` immediately after `call Div::child`
            (COMPOSER_STRIP_ATTACH_SITE + 5, &[0x90, 0xe9, 0xaa, 0x00, 0x00, 0x00]),
            // `Div::child(out: *mut Div, parent: *mut Div, child: *mut Div) -> *mut Div` prologue
            (DIV_CHILD_FN, &[0x55, 0x56, 0x48, 0x83, 0xec, 0x78, 0x48, 0x8d, 0x6c, 0x24, 0x70, 0x48, 0xc7, 0x45, 0x00, 0xfe, 0xff, 0xff, 0xff, 0x48]),
        ],
    }
}

type DivChildFn = unsafe extern "C" fn(*mut Div, *mut Div, *mut Div) -> *mut Div;

unsafe extern "C" fn detour(out: *mut Div, parent: *mut Div, button_strip: *mut Div) -> *mut Div {
    if available() && !button_strip.is_null() {
        let _ = crate::cost::ui(crate::cost::Group::Views, || catch_unwind(AssertUnwindSafe(|| {
            if let Some(icons) = services::composer_icons() {
                append_icon_buttons(button_strip, IconMount::ComposerActions, icons);
            }
        })));
    }
    let orig: DivChildFn = transmute(at(DIV_CHILD_FN));
    orig(out, parent, button_strip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn group_structure() {
        let g = group();
        assert_eq!(g.name, "native_composer_actions");
        assert_eq!(g.sites.len(), 1);
        assert!(g.hook.is_none());
        assert!(!g.evidence.is_empty());
        assert!(!available());
    }
}
