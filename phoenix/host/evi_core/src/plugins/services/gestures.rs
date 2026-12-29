//! Match on the window thread, resolve a message on the UIA thread. Neither calls into DLLs under the queue lock.
use super::*;
use std::{sync::{atomic::{AtomicU64, Ordering}, Mutex, Weak}, time::{Duration, Instant}};
#[cfg(windows)]
use windows::Win32::{Foundation::{HWND, POINT}, Graphics::Gdi::ScreenToClient, UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*}};

#[derive(Clone, Copy)]
pub(crate) enum Gesture { Global(u64), Chord(u16, bool, bool, bool) }

/// F1's key code, as Windows numbers keys. Evi keeps shortcuts by these numbers
pub(super) const F1: u16 = 0x70;

pub(super) fn vk(key: &str) -> Option<u16> {
    let key = key.to_ascii_uppercase();
    match key.as_bytes() {
        [c] if c.is_ascii_alphanumeric() => Some(*c as u16),
        _ => {
            let number = key.strip_prefix('F')?.parse::<u16>().ok()?;
            (1..=24).contains(&number).then(|| F1 + number - 1)
        }
    }
}

pub(super) fn modifiers() -> Result<Value, Error> {
    let main = crate::pages::MAIN.lock().map_err(|_| Error::Refused)?.ok_or(Error::Refused)?;
    if main == 0 || crate::sys::foreground() != main { return Err(Error::Refused); }
    let (ctrl, alt, shift) = crate::sys::held_modifiers();
    Ok(json!({ "ctrl": ctrl, "alt": alt, "shift": shift }))
}

pub(super) fn supported(keys: &Shortcut) -> bool { keys.valid() && vk(&keys.key).is_some() }

impl Gesture {
    fn matches(self, r: &Resource) -> bool {
        match (self, r) {
            (Self::Chord(code, c, a, s), Resource::Shortcut { keys, global: false }) => {
                (keys.ctrl, keys.alt, keys.shift) == (c, a, s) && vk(&keys.key) == Some(code)
            }
            _ => false,
        }
    }
}

struct Pending {
    window: isize,
    at: Instant,
    gesture: Gesture,
    targets: Vec<(Weak<HostCtx>, NonZeroU64, Option<crate::plugins::people::Scope>)>,
}
static PENDING: Mutex<Vec<Pending>> = Mutex::new(Vec::new());

pub(super) fn global(owner: Weak<HostCtx>, key: NonZeroU64, token: u64) {
    let Ok(mut jobs) = PENDING.try_lock() else { return };
    if jobs.len() >= 16 { return; }
    jobs.push(Pending { window: 0, at: Instant::now(), gesture: Gesture::Global(token), targets: vec![(owner, key, None)] });
    drop(jobs);
    crate::pages::wake();
}

pub(super) fn queue(window: isize, gesture: Gesture) -> bool {
    let mut targets = Vec::new();
    if for_current_plugins(|l, state| {
        for (key, _, r) in state.registry.entries() {
            if gesture.matches(r) { targets.push((Arc::downgrade(&l.ctx), key, Some(state.scope))); }
        }
    }).is_none() || targets.is_empty() {
        return false;
    }
    let Ok(mut jobs) = PENDING.try_lock() else { return false };
    if jobs.len() >= 16 { return false; }
    jobs.push(Pending { window, at: Instant::now(), gesture, targets });
    true
}

/// Where the left button went down last, in the window
static WENT_DOWN: AtomicU64 = AtomicU64::new(u64::MAX);

/// Whether a click that ends here began here, so it isn't the end of a drag. Yes when no press was seen yet
pub(crate) fn went_down_by(x: i32, y: i32) -> bool {
    const NEAR: i32 = 14;
    let at = WENT_DOWN.load(Ordering::Acquire);
    at == u64::MAX || (x - (at >> 32) as i32).abs() <= NEAR && (y - at as i32).abs() <= NEAR
}

/// A window message on its way to Phoenix: a key press with Ctrl or Alt may be a plugin's shortcut
#[cfg(windows)]
pub(crate) unsafe fn observe(hwnd: HWND, msg: u32, key: usize, param: isize) {
    // Where Phoenix's bars can drag its window, presses come as the title bar's, in screen pixels
    let on_a_bar = matches!(msg, WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK);
    if on_a_bar || matches!(msg, WM_LBUTTONDOWN | WM_LBUTTONDBLCLK) {
        let mut at = POINT { x: param as i16 as i32, y: (param >> 16) as i16 as i32 };
        if !on_a_bar || ScreenToClient(hwnd, &mut at).as_bool() {
            WENT_DOWN.store((at.x as u32 as u64) << 32 | at.y as u32 as u64, Ordering::Release);
        }
    }
    if !matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN) || GetForegroundWindow() != hwnd {
        return;
    }
    let down = |key: VIRTUAL_KEY| GetKeyState(key.0 as i32) < 0;
    let (ctrl, alt, shift) = (down(VK_CONTROL), down(VK_MENU), down(VK_SHIFT));
    let gesture = match msg {
        // AltGr is Ctrl+Alt on Windows. Leave it for typing.
        WM_KEYDOWN | WM_SYSKEYDOWN if (ctrl || alt) && !down(VK_RMENU) && param & (1 << 30) == 0 => {
            Gesture::Chord(key as u16, ctrl, alt, shift)
        }
        _ => return,
    };
    if queue(hwnd.0 as isize, gesture) { crate::pages::wake(); }
}

/// Runs what plugins' shortcuts asked for (pages.rs's worker). `window`: Phoenix's, when it's in front
pub(crate) fn dispatch(window: Option<isize>) {
    let Ok(mut jobs) = PENDING.lock().map(|mut q| std::mem::take(&mut *q)) else { return };
    for job in jobs.drain(..) {
        let stale = job.at.elapsed() > Duration::from_millis(250);
        if (!matches!(job.gesture, Gesture::Global(_)) && Some(job.window) != window) || stale { continue; }
        let Some(plugins) = try_snapshot() else { continue };
        for (ctx, key, scope) in job.targets {
            let Some(l) = plugins.iter().find(|l| std::ptr::eq(ctx.as_ptr(), &*l.ctx)) else { continue };
            let tag = {
                let Ok(state) = l.ctx.people.lock() else { continue };
                if scope.is_some_and(|s| s != state.scope) || !state.current() { continue; }
                let found = state.registry.entries().find_map(|(id, tag, r)| {
                    let valid = match job.gesture {
                        Gesture::Global(token) => crate::lock(&l.ctx.hotkeys).active.as_ref().is_some_and(|b| b.key == id && b.token == token),
                        _ => job.gesture.matches(r),
                    };
                    (key == id && valid).then_some(tag)
                });
                found
            };
            let Some(tag) = tag else { continue };
            let Some((_call, vt)) = l.enter() else { continue };
            unsafe { send(vt, &Event::Shortcut { tag }) };
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn a_press_on_a_bar_that_drags_the_window_is_one() {
        use windows::{core::w, Win32::Graphics::Gdi::ClientToScreen};
        unsafe {
            let window = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), None, WS_POPUP, 200, 100, 400, 300, None, None, None, None).unwrap();
            let point = |p: POINT| (p.y as i16 as isize) << 16 | p.x as u16 as isize;
            observe(window, WM_LBUTTONDOWN, 0, point(POINT { x: 10, y: 20 }));
            assert!(went_down_by(12, 18) && !went_down_by(300, 40));
            let mut at = POINT { x: 300, y: 40 };
            assert!(ClientToScreen(window, &mut at).as_bool());
            observe(window, WM_NCLBUTTONDOWN, HTCAPTION as usize, point(at));
            assert!(went_down_by(300, 40) && !went_down_by(at.x, at.y));
            DestroyWindow(window).unwrap();
        }
    }

    #[test]
    fn exact_modifiers_only() {
        let keys = Shortcut { ctrl: true, alt: false, shift: true, key: "k".into() };
        let r = Resource::Shortcut { keys: keys.clone(), global: false };
        assert!(Gesture::Chord(75, true, false, true).matches(&r));
        assert!(!Gesture::Chord(75, true, false, false).matches(&r));
        assert!(!Gesture::Chord(75, true, false, true).matches(&Resource::Shortcut { keys, global: true }));
        assert_eq!(vk("F24"), Some(F1 + 23));
        for key in ["F0", "F25", "", "Hello"] { assert_eq!(vk(key), None); }
    }
}
