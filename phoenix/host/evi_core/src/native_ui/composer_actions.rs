//! Plugins' buttons by the message box (`Mount::ComposerActions`).
//!
//! chat/composer.rs asks the app's list of composer buttons for each of its six places in turn
//! (gift, GIF, sticker, emoji, apps, send) and hands what they drew to their row in one call. Ours go
//! into that row just before, so they stand left of the gift, as a desktop plugin's do.
//! The buttons themselves are the header's (`header::append_icon_buttons`).
use super::{
    header::{append_icon_buttons, interactivity_ready, IconMount},
    *,
};
use crate::{native_rows::lists::Div, plugins::services};
use std::{
    ffi::c_void,
    mem::transmute,
    panic::{catch_unwind, AssertUnwindSafe},
};

static READY: AtomicBool = AtomicBool::new(false);

const BUTTON_ROW_SITE: usize = 0x0618_a34c;
const DIV_CHILDREN_FN: usize = 0x0b1e_5170;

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
        sites: vec![Site::new(BUTTON_ROW_SITE, DIV_CHILDREN_FN, detour as *const ())],
        hook: None,
        data: &[],
        evidence: &[
            // The list the buttons are gathered in starts empty, and the six places are gone through
            (0x0618_7848, &[0x48, 0x8d, 0x85, 0xa8, 0x29, 0, 0, 0x48, 0x89, 0x38, 0x48, 0xc7, 0x40, 8, 8, 0, 0, 0, 0x48, 0x89, 0x78, 0x10]),
            (0x0618_7877, &[0x48, 0x83, 0xff, 6]),
            // That list (`Vec<AnyElement>`) moved to where the third argument points
            (0x0618_a313, &[0x48, 0x8b, 0x85, 0xb8, 0x29, 0, 0, 0x4c, 0x8d, 0x85, 0xd0, 0x17, 0, 0, 0x49, 0x89, 0x40, 0x10, 0x0f, 0x10, 0x85, 0xa8, 0x29, 0, 0, 0x41, 0x0f, 0x29, 0]),
            // out and the row
            (0x0618_a33e, &[0x48, 0x8d, 0x8d, 0x40, 0x1f, 0, 0, 0x48, 0x8d, 0x95, 0x60, 0x0f, 0, 0]),
            // `Div::children(out, row, Vec<AnyElement>)`: added to the row's own children at +0x40
            (DIV_CHILDREN_FN, &[0x55, 0x56, 0x48, 0x83, 0xec, 0x58, 0x48, 0x8d, 0x6c, 0x24, 0x50]),
            (0x0b1e_5183, &[0x48, 0x89, 0xce, 0x49, 0x8b, 0, 0x49, 0x8b, 0x48, 8, 0x4d, 0x8b, 0x40, 0x10, 0x49, 0xc1, 0xe0, 5]),
            (0x0b1e_51ac, &[0x48, 0x8d, 0x4a, 0x40, 0x48, 0x8d, 0x55, 0xd8]),
        ],
    }
}

type DivChildrenFn = unsafe extern "C" fn(*mut Div, *mut Div, *mut c_void) -> *mut Div;

unsafe extern "C" fn detour(out: *mut Div, row: *mut Div, buttons: *mut c_void) -> *mut Div {
    if available() && !row.is_null() {
        let _ = crate::cost::ui(crate::cost::Group::Views, || catch_unwind(AssertUnwindSafe(|| {
            if let Some(icons) = services::composer_icons() {
                append_icon_buttons(row, IconMount::ComposerActions, icons);
            }
        })));
    }
    let orig: DivChildrenFn = transmute(at(DIV_CHILDREN_FN));
    orig(out, row, buttons)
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
