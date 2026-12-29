//! Where Evi's page is in Phoenix's settings, and the worker that keeps an eye on Phoenix's window.

use std::sync::atomic::Ordering;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowThreadProcessId, IsWindow, IsWindowVisible, GW_OWNER,
};

use crate::lock;

use super::{main_hwnd, wake, ACCOUNT_CHANGED, MAIN, PAGES, WORKER};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Open {
    pub hwnd: isize,
    pub page: &'static str,
    /// The content pane, in the window's client pixels
    pub pane: RECT,
    /// The settings window around it, in client pixels
    pub frame: RECT,
}

pub static OPEN: Mutex<Option<Open>> = Mutex::new(None);
pub fn open() -> Option<Open> {
    *lock(&OPEN)
}

// ---- Settings --------------------------------------------------------------------------------------

/// When Phoenix last built settings' header, until settings is seen closed again
static SETTINGS_SAID: Mutex<Option<Instant>> = Mutex::new(None);
/// The page Phoenix last named while settings is open: Some(None) for one of its own pages
static PHOENIX_PAGE: Mutex<Option<Option<&'static str>>> = Mutex::new(None);

/// Where settings was last seen at rest: the same on every page, Phoenix's and Evi's
#[derive(Clone, Copy)]
struct Place {
    hwnd: isize,
    /// The window's client size it was seen at
    size: (i32, i32),
    pane: RECT,
    frame: RECT,
}
static PLACE: Mutex<Option<Place>> = Mutex::new(None);

/// The pane in Phoenix's settings window, in its layout's px (so times display scale and zoom):
/// right of the sidebar, under the title bar, inside the window's border. (2.0.101989: at 1.25 x 90%
/// a window at 492,81-2067,1459 has its pane at 778,137-2066,1458)
const PANE_LEFT: f32 = 254.0;
const PANE_TOP: f32 = 50.0;
const PANE_EDGE: f32 = 1.0;

/// (settings window, its pane) in whole client px, from the window's quad (x, y, w, h)
fn place(quad: [f32; 4], unit: f32) -> (RECT, RECT) {
    let [x, y, w, h] = quad;
    let px = |v: f32| v.round() as i32;
    let frame = RECT { left: px(x), top: px(y), right: px(x + w), bottom: px(y + h) };
    let pane = RECT {
        left: px(x + PANE_LEFT * unit),
        top: px(y + PANE_TOP * unit),
        right: px(x + w - PANE_EDGE * unit),
        bottom: px(y + h - PANE_EDGE * unit),
    };
    (frame, pane)
}

fn client_size(hwnd: isize) -> (i32, i32) {
    let mut c = RECT::default();
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetClientRect(HWND(hwnd as _), &mut c) };
    (c.right, c.bottom)
}

/// An Evi page where settings was last seen at this window size
fn open_page(hwnd: isize, page: &'static str) -> Option<Open> {
    let p = (*lock(&PLACE))?;
    (p.hwnd == hwnd && p.size == client_size(hwnd)).then_some(Open { hwnd, page, pane: p.pane, frame: p.frame })
}

/// The page a row of Evi's is for
pub fn of_row(row: Option<&str>) -> Option<&'static str> {
    row.and_then(|r| PAGES.iter().find(|p| p.0 == r).map(|p| p.1))
}

/// The pane as Phoenix laid it out for Evi's element, at a window size: exact, where the window's
/// background only says about where it is
static ELEMENT: Mutex<Option<((i32, i32), RECT)>> = Mutex::new(None);

/// Phoenix painted Evi's element here (client px; its UI thread, with every frame it's in). The same
/// while settings scales in or out: only its painting is scaled
pub fn element_at(pane: RECT) {
    let Some(h) = main_hwnd() else { return };
    let now = (client_size(h), pane);
    if std::mem::replace(&mut *lock(&ELEMENT), Some(now)) == Some(now) {
        return;
    }
    let mut moved = false;
    if let Some(p) = lock(&PLACE).as_mut().filter(|p| p.size == now.0) {
        p.pane = pane;
    }
    if let Some(o) = lock(&OPEN).as_mut() {
        moved = o.pane != pane;
        o.pane = pane;
    }
    if moved {
        crate::log(&format!("pages: Evi's element is at {:?}", (pane.left, pane.top, pane.right, pane.bottom)));
        crate::render::wake();
    }
}

/// Phoenix built settings' header for a page (lib.rs's hook, on its UI thread, before the frame
/// showing it): `row` is the Evi row's name for one of Evi's pages, None for one of Phoenix's. The
/// Evi page shows (or goes) at once, in the same frame as Phoenix's switch
pub fn phoenix_shows(row: Option<&'static str>) {
    let page = of_row(row);
    crate::in_frame::opens(page.unwrap_or(""));
    *lock(&SETTINGS_SAID) = Some(Instant::now());
    *lock(&PHOENIX_PAGE) = Some(page);
    crate::frame::settings_opening();
    wake();
    let Some(h) = main_hwnd() else { return };
    let now = page.and_then(|page| open_page(h, page));
    // (its place not known yet: `settings_at` puts it up from this same frame's quads)
    if page.is_some() && now.is_none() {
        return;
    }
    let before = std::mem::replace(&mut *lock(&OPEN), now);
    if before.map(|o| o.page) != page {
        if page.is_none() {
            crate::comp::off_with_phoenix(h);
        }
        crate::log(&format!("pages: Phoenix shows {}", page.unwrap_or("one of its own pages")));
        crate::render::wake();
    }
}

/// Settings at rest in the frame Phoenix is drawing (frame.rs, on its UI thread): its window's
/// quad in client px, at this display scale
pub fn settings_at(hwnd: isize, quad: [f32; 4], scale: f32) {
    let (frame, mut pane) = place(quad, scale * crate::paint::appearance().1);
    if let Some((size, exact)) = *lock(&ELEMENT) {
        // (the settings window can be of another size in the same window: then it's about to be said)
        let near = |a: i32, b: i32| (a - b).abs() <= 3;
        if size == client_size(hwnd) && near(exact.left, pane.left) && near(exact.top, pane.top) && near(exact.right, pane.right) && near(exact.bottom, pane.bottom) {
            pane = exact;
        }
    }
    if pane.right - pane.left < 100 || pane.bottom - pane.top < 100 {
        return;
    }
    let p = Place { hwnd, size: client_size(hwnd), pane, frame };
    *lock(&PLACE) = Some(p);
    if let Some(Some(page)) = *lock(&PHOENIX_PAGE) {
        *lock(&OPEN) = Some(Open { hwnd, page, pane, frame });
    }
    crate::log(&format!("pages: settings at {:?}, pane {:?}", (frame.left, frame.top, frame.right, frame.bottom), (pane.left, pane.top, pane.right, pane.bottom)));
    crate::render::wake();
}

/// How long settings has to be gone from Phoenix's frames before it counts as closed for good
const CLOSED_AFTER: Duration = Duration::from_secs(1);
/// ... and how long after its header was built its window has to be found
const APPEARS_WITHIN: Duration = Duration::from_secs(5);

/// Is settings open? Forgets the page once it's closed
fn settings_open() -> bool {
    let mut said = lock(&SETTINGS_SAID);
    let Some(t) = *said else { return false };
    let gone = crate::frame::settings_gone_for();
    let over = match gone {
        Some(g) => g >= CLOSED_AFTER && t.elapsed() >= CLOSED_AFTER,
        None => t.elapsed() >= APPEARS_WITHIN && !crate::frame::settings_drawn(),
    };
    if over {
        *said = None;
        *lock(&PHOENIX_PAGE) = None;
        *lock(&OPEN) = None;
        crate::frame::settings_closed();
        drop(said);
        crate::log("pages: settings closed");
        crate::render::wake();
        return false;
    }
    gone.is_none()
}

fn main_window() -> Option<isize> {
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> BOOL {
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let mut cls = [0u16; 64];
        let n = GetClassNameW(h, &mut cls);
        if pid == GetCurrentProcessId()
            && IsWindowVisible(h).as_bool()
            && GetWindow(h, GW_OWNER).map_or(true, |o| o.0.is_null())
            && String::from_utf16_lossy(&cls[..n.max(0) as usize]) == "Zed::Window"
        {
            *(lp.0 as *mut Option<isize>) = Some(h.0 as isize);
            return false.into();
        }
        true.into()
    }
    let mut out = None;
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

pub fn start() {
    crate::plugins::watch();
    let _ = std::thread::Builder::new().name("evi pages".into()).spawn(|| {
        let _ = WORKER.set(std::thread::current());
        let mut window: Option<isize> = None;
        loop {
            // One round that panics (lib.rs says so in the log) mustn't end every round after it
            let round = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| round(&mut window)));
            std::thread::park_timeout(round.unwrap_or(Duration::from_secs(5)));
        }
    });
}

/// What the worker does each time; returns how long until the next
fn round(window: &mut Option<isize>) -> Duration {
    if window.is_none_or(|w| !unsafe { IsWindow(HWND(w as _)) }.as_bool()) {
        *window = main_window();
        if let Some(w) = *window {
            crate::frame::new_window();
            crate::log(&format!("pages: Phoenix's window is {w:#x}"));
        }
        *lock(&MAIN) = *window;
    }
    if ACCOUNT_CHANGED.swap(false, Ordering::AcqRel) {
        crate::discord::refresh_panel();
    }
    let settings = settings_open();
    let front = window.filter(|w| !settings && *w == unsafe { GetForegroundWindow() }.0 as isize);
    crate::plugins::services::gestures::dispatch(front);
    // What plugins mark in the chat: Phoenix draws it (tint.rs, label.rs). A plugin's
    // `refresh` wakes this
    if crate::plugins::marks_due() {
        crate::plugins::hand_over_marks(false);
    }
    Duration::from_millis(if settings { 50 } else { 150 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pane_is_where_phoenix_had_it() {
        // As read from Phoenix 2.0.101989 at 1.25 x 90% in a 2560x1540 window
        let (frame, pane) = place([492.0, 81.0, 1575.0, 1378.0], 1.25 * 0.9);
        assert_eq!((frame.left, frame.top, frame.right, frame.bottom), (492, 81, 2067, 1459));
        assert_eq!((pane.left, pane.top, pane.right, pane.bottom), (778, 137, 2066, 1458));
    }
}
