//! All of Phoenix's window drawn again.
//!
//! GPUI replays a view that didn't change from the frame before, so after Phoenix's colours were
//! rewritten the chat and the lists kept the old ones until something in them changed (2026-12-26: black
//! panels over a wallpaper). `Window::refresh` is what Phoenix calls itself when its theme changes:
//! the next frame is made without any of that.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

use crate::scan::Image;

/// All of `Window::refresh(window)`: nothing while the window is being drawn (its invalidator's phase),
/// else `window.refreshing = true` and the invalidator made dirty. As compiled so far (the second since
/// 2.0.102203), each with where the window's places of the invalidator and `refreshing` are written
const REFRESH: [(&str, usize, usize); 2] = [
    ("48 83 ec 28 48 89 c8 48 8b 89 ?? ?? 00 00 48 ba ff ff ff ff ff ff ff 7f 48 39 51 10 73 ?? 0f b6 51 70 80 c2 fd 80 fa fd 77 ?? c6 80 ?? ?? 00 00 01 b2 01 48 83 c4 28 e9", 10, 44),
    ("48 83 ec 28 48 8b 81 ?? ?? 00 00 48 ba ff ff ff ff ff ff ff 7f 48 39 50 10 73 ?? 0f b6 40 70 04 fd 3c fd 77 ?? c6 81 ?? ?? 00 00 01 48 81 c1 ?? ?? 00 00 b2 01 48 83 c4 28 e9", 7, 39),
];

static CALL: AtomicUsize = AtomicUsize::new(0);
/// `window.invalidator`'s place in the window
static INVALIDATOR: AtomicUsize = AtomicUsize::new(0);
static REFRESHING: AtomicUsize = AtomicUsize::new(0);
/// The main window's `Window`, and the HWND it was seen for
static WINDOW: AtomicUsize = AtomicUsize::new(0);
static HWND_OF: AtomicUsize = AtomicUsize::new(0);
static WANTED: AtomicBool = AtomicBool::new(false);
/// As `WANTED`, for what may wait its turn
static WANTED_SOON: AtomicBool = AtomicBool::new(false);
/// As `WANTED`, for `replay`
static WANTED_REPLAY: AtomicBool = AtomicBool::new(false);
/// When a frame was last made for that
static LAST: Mutex<Option<Instant>> = Mutex::new(None);
const APART: Duration = Duration::from_millis(500);
const TIMER: usize = 0x4576_6951;

/// The function, and the window's places of the invalidator and `refreshing`
pub fn find(img: &Image) -> Result<(usize, [usize; 2]), String> {
    let found: Vec<(usize, [usize; 2])> = REFRESH.iter().flat_map(|&(pat, a, b)| img.find_text_hex(pat).into_iter().map(move |f| (f, [a, b]))).collect();
    match found[..] {
        [(f, at)] if img.function_start(f) == Some(f) => Ok((f, at.map(|at| unsafe { std::ptr::read_unaligned((f + at) as *const u32) } as usize))),
        ref v => Err(format!("GPUI's Window::refresh: {} places", v.len())),
    }
}

pub fn install(img: &Image) -> Result<(), String> {
    let (call, [invalidator, refreshing]) = find(img)?;
    INVALIDATOR.store(invalidator, Ordering::Relaxed);
    REFRESHING.store(refreshing, Ordering::Relaxed);
    CALL.store(call, Ordering::Release);
    Ok(())
}

/// A frame `size` big (device px) is being made for this scene (Phoenix's UI thread)
pub fn seen(scene: *const u8, size: [f32; 2]) {
    let (Some(window), Some(hwnd)) = (crate::in_frame::window_of(scene as usize), crate::pages::main_hwnd()) else { return };
    if WINDOW.load(Ordering::Relaxed) == window && HWND_OF.load(Ordering::Relaxed) == hwnd as usize {
        return;
    }
    let (w, h) = crate::comp::client_size(hwnd);
    if (w as f32 - size[0]).abs() <= 1.0 && (h as f32 - size[1]).abs() <= 1.0 {
        WINDOW.store(window, Ordering::Relaxed);
        HWND_OF.store(hwnd as usize, Ordering::Relaxed);
    }
}

/// The main window's `Window`, once a frame of it was seen
pub fn main_window() -> Option<usize> {
    Some(WINDOW.load(Ordering::Relaxed)).filter(|w| *w != 0)
}

/// Whether `everything` does something in this Phoenix
pub fn ready() -> bool {
    CALL.load(Ordering::Acquire) != 0
}

/// The whole window with its next frame (any thread, never waits)
pub fn everything() {
    if CALL.load(Ordering::Acquire) != 0 {
        WANTED.store(true, Ordering::Release);
        crate::in_frame::send();
    }
}

/// As `everything`, at most twice a second for all plugins together: a plugin may change its buttons as
/// often as it likes, such as for a running clock
pub fn soon() {
    if CALL.load(Ordering::Acquire) != 0 {
        WANTED_SOON.store(true, Ordering::Release);
        crate::in_frame::send();
    }
}

/// A frame with nothing laid out or painted again, for what Evi changes in a finished one (`native_ui::motion`):
/// a tenth of the work of `everything`
pub fn replay() {
    if CALL.load(Ordering::Acquire) != 0 {
        WANTED_REPLAY.store(true, Ordering::Release);
        crate::in_frame::send();
    }
}

fn wait(last: Option<Instant>, now: Instant) -> Option<Duration> {
    last.and_then(|t| APART.checked_sub(now.duration_since(t))).filter(|d| !d.is_zero())
}

/// Evi's message arrived in Phoenix's main window (its UI thread)
pub unsafe fn answer(hwnd: HWND) {
    let (call, window) = (CALL.load(Ordering::Acquire), WINDOW.load(Ordering::Relaxed));
    if call == 0 || window == 0 || HWND_OF.load(Ordering::Relaxed) != hwnd.0 as usize {
        return;
    }
    let mut whole = WANTED.load(Ordering::Acquire);
    if !whole && WANTED_SOON.load(Ordering::Acquire) {
        match wait(*LAST.lock().unwrap_or_else(|e| e.into_inner()), Instant::now()) {
            Some(left) => _ = SetTimer(hwnd, TIMER, left.as_millis() as u32 + 1, Some(later)),
            None => whole = true,
        }
    }
    if !whole && !WANTED_REPLAY.load(Ordering::Acquire) {
        return;
    }
    // As the function itself does: `window.invalidator` (an Rc<RefCell>), whether it's free and the phase
    let invalidator = *((window + INVALIDATOR.load(Ordering::Relaxed)) as *const usize);
    let free = *((invalidator + 0x10) as *const usize) < 0x7fff_ffff_ffff_ffff;
    if !free || drawing(*((invalidator + 0x70) as *const u8)) {
        SetTimer(hwnd, TIMER, 15, Some(later));
        return;
    }
    let refresh = std::mem::transmute::<usize, unsafe extern "C" fn(usize)>(call);
    WANTED_REPLAY.store(false, Ordering::Release);
    if !whole {
        let refreshing = (window + REFRESHING.load(Ordering::Relaxed)) as *mut u8;
        let before = *refreshing;
        refresh(window);
        *refreshing = before;
        let _ = InvalidateRect(hwnd, None, false);
        return;
    }
    WANTED.store(false, Ordering::Release);
    if WANTED_SOON.swap(false, Ordering::AcqRel) {
        *LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }
    refresh(window);
    crate::native_ui::entries::made_again();
    let _ = InvalidateRect(hwnd, None, false);
}

/// Prepaint or paint (0: nothing, 3: focus). The function's own test: `phase - 3 > 0xfd`, in a byte
fn drawing(phase: u8) -> bool {
    phase.wrapping_sub(3) > 0xfd
}

unsafe extern "system" fn later(hwnd: HWND, _: u32, id: usize, _: u32) {
    let _ = KillTimer(hwnd, id);
    answer(hwnd);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugins_redraws_wait_their_turn() {
        let start = Instant::now();
        let after = |ms| wait(Some(start), start + Duration::from_millis(ms));
        assert_eq!((wait(None, start), after(500), after(900)), (None, None, None));
        assert_eq!(after(100), Some(Duration::from_millis(400)));
    }

    #[test]
    fn only_a_window_being_drawn_waits() {
        assert_eq!([0, 1, 2, 3].map(super::drawing), [false, true, true, false]);
    }
}
