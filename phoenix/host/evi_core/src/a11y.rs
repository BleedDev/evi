//! Phoenix's accessibility tree, sent every frame while plugins mark chat messages.
//!
//! Phoenix (its GPUI, `window/a11y/discord_a11y_throttle.rs`) builds the accessibility tree each
//! frame but holds sending it back while frames come quickly (under 60 ms apart, as when the chat
//! scrolls) and the last one went out under 150 ms ago. Chat marks are placed from that tree, so
//! with the throttle they trailed the text by up to 150 ms while scrolling. The throttle asks one
//! function each frame whether to hold back; while marks are wanted Evi answers "send now", so the
//! tree for each frame goes out in that frame (and Evi reads it at the frame's EndDraw). Its own
//! bookkeeping still runs; everywhere else Phoenix throttles as it does.

use std::ffi::c_void;

use retour::GenericDetour;

use crate::log;
use crate::scan::Image;

/// The start of Phoenix 2.0.101321's "hold back this frame's tree?" check (RVA 0x9d8dd60), called
/// once per frame from the window's draw: (throttle state, now: Instant (secs, nanos), urgent) -> hold
const THROTTLE: [u8; 48] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x48, 0x44, 0x89, 0xcb, 0x44, 0x89, 0xc7, 0x49, 0x89,
    0xd6, 0x48, 0x89, 0xce, 0x48, 0x89, 0x54, 0x24, 0x38, 0x44, 0x89, 0x44, 0x24, 0x40, 0x4c, 0x8b, 0x29, 0x48, 0x8b, 0x41, 0x08, 0x48, 0x89, 0x44,
];

type ThrottleFn = unsafe extern "C" fn(*mut c_void, u64, u32, u32) -> u8;
static mut HOOK: Option<GenericDetour<ThrottleFn>> = None;

/// Finds everything `install` patches, changing nothing (for checking a Phoenix build)
pub unsafe fn check(img: &Image) -> Result<usize, String> {
    img.find_text_pattern(&THROTTLE).ok_or_else(|| "Phoenix's accessibility throttle wasn't found".to_string())
}

pub unsafe fn install(img: &Image) -> Result<(), String> {
    let f = check(img)?;
    let d = GenericDetour::<ThrottleFn>::new(std::mem::transmute::<usize, ThrottleFn>(f), throttle_hook).map_err(|e| format!("hook: {e}"))?;
    d.enable().map_err(|e| e.to_string())?;
    HOOK = Some(d);
    log(&format!("pages: Phoenix's accessibility tree goes out every frame while the chat has marks ({:#x})", f - img.base));
    Ok(())
}

unsafe extern "C" fn throttle_hook(state: *mut c_void, secs: u64, nanos: u32, urgent: u32) -> u8 {
    #[allow(static_mut_refs)]
    let hold = HOOK.as_ref().unwrap().call(state, secs, nanos, urgent);
    if hold != 0 && crate::uia::chat_wanted() {
        return 0;
    }
    hold
}
