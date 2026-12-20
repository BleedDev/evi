"""Replaces the sidebar thread (its searches of the whole settings window starved the page reader,
so no Evi page drew) with one hit test per press, asked on the page reader's own thread."""
import pathlib, re, sys

p = pathlib.Path(r"C:\Users\Public\evi-phoenix\evi_core\src\uia.rs")
s = p.read_text(encoding="utf-8")

def cut(start_marker, end_marker):
    global s
    a = s.index(start_marker)
    b = s.index(end_marker, a)
    s = s[:a] + s[b:]

def rep(a, b):
    global s
    if s.count(a) != 1:
        sys.exit("miss: " + a[:70])
    s = s.replace(a, b)

# statics: no SETTINGS_ON / SIDEBAR; a pressed point and a wake for the reader instead
rep("""/// Settings is open in this window (0 when it isn't), for the sidebar thread
static SETTINGS_ON: AtomicIsize = AtomicIsize::new(0);
""", "")
rep("""/// Evi's four sidebar rows while settings is open: (window, [(page, row in client px)])
static SIDEBAR: Mutex<Option<(isize, Vec<(&'static str, RECT)>)>> = Mutex::new(None);
""", """/// A press left of the pane while settings is open: (window, client x, y), for the reader to look at
static PRESSED: Mutex<Option<(isize, i32, i32)>> = Mutex::new(None);
static PRESSED_CV: std::sync::Condvar = std::sync::Condvar::new();
""")

# press(): only hands the point over (the UI thread never asks UI Automation anything)
a = s.index("/// A press in Phoenix's window (client px)")
b = s.index("\n}\n", a) + 3
s = s[:a] + """/// A press in Phoenix's window (client px), on its UI thread. Left of the settings pane it may be one
/// of Evi's sidebar rows: the reader thread asks what's under it at once, and opens that Evi page
/// without waiting to see Phoenix's title change (Advanced's page underneath, Experiments, showed
/// meanwhile). Nothing here waits: the press goes on to Phoenix as usual.
pub fn press(hwnd: isize, x: i32, _y: i32) {
    let Some((h, pane)) = LAST_PANE.try_lock().ok().and_then(|g| *g) else { return };
    if h != hwnd || x >= pane.left {
        return;
    }
    if let Ok(mut g) = PRESSED.try_lock() {
        *g = Some((hwnd, x, _y));
        PRESSED_CV.notify_one();
    }
}
""" + s[b:]

# the sidebar thread goes
cut("/// Finds Evi's rows in the sidebar, on its own thread", "/// The open Evi page with its pane, given the pane's screen rect")
rep("""    sidebar_thread();
    std::thread::spawn(|| unsafe {""", """    std::thread::spawn(|| unsafe {""")
rep("""            SETTINGS_ON.store(if settings { window.map_or(0, |w| w.0 as isize) } else { 0 }, Ordering::Relaxed);
""", "")

# hit test, in the reader: before deciding what's open
rep("""            if !settings {
                *LAST_PANE.lock().unwrap() = None;
            }""", """            if !settings {
                *LAST_PANE.lock().unwrap() = None;
            }
            if let Some((h, x, y)) = PRESSED.lock().unwrap().take() {
                if settings && window.is_some_and(|w| w.0 as isize == h) {
                    if let Some(page) = uia.row_at(HWND(h as _), x, y) {
                        *PENDING.lock().unwrap() = Some((page, Instant::now()));
                        crate::log(&format!("pages: {page} pressed, open at once"));
                    }
                }
            }""")

# a pressed page opens with the last pane
rep("""                    Some((page, at)) if settings && at.elapsed() < PENDING_FOR && now.map_or(true, |o| o.page != page) => *OPEN.lock().unwrap(),""",
    """                    Some((page, at)) if settings && at.elapsed() < PENDING_FOR && now.map_or(true, |o| o.page != page) => {
                        LAST_PANE.lock().unwrap().filter(|p| window.is_some_and(|w| w.0 as isize == p.0)).map(|(hwnd, pane)| Open { hwnd, page, pane })
                    }""")

# sleep -> wait, so a press is looked at at once
rep("""            std::thread::sleep(Duration::from_millis(if settings || !kept.is_empty() { 16 } else { 150 }));""",
    """            let g = PRESSED.lock().unwrap();
            if g.is_none() {
                let _ = PRESSED_CV.wait_timeout(g, Duration::from_millis(if settings || !kept.is_empty() { 16 } else { 150 }));
            }""")

# the hit test itself
rep("""/// The open Evi page with its pane, given the pane's screen rect""", """impl Uia {
    /// Which of Evi's rows is at a point (client px), if any: the element there or one of its
    /// parents named like an Evi row, left of the pane. One hit test, not a search.
    unsafe fn row_at(&self, hwnd: HWND, x: i32, y: i32) -> Option<&'static str> {
        let mut pt = POINT { x, y };
        let _ = windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut pt);
        let mut e = self.a.ElementFromPoint(pt).ok()?;
        for _ in 0..4 {
            if let Ok(name) = e.CurrentName() {
                let name = name.to_string();
                if let Some(page) = PAGES.iter().find(|p| p.0 == name).map(|p| p.1) {
                    return Some(page);
                }
            }
            e = self.walker.GetParentElement(&e).ok()?;
        }
        None
    }
}

/// The open Evi page with its pane, given the pane's screen rect""")

s = s.replace("use std::sync::atomic::{AtomicIsize, Ordering};\n", "")
p.write_text(s, encoding="utf-8")

r = pathlib.Path(r"C:\Users\Public\evi-phoenix\evi_core\src\render.rs")
t = r.read_text(encoding="utf-8")
old = """        if crate::uia::press(hwnd.0 as isize, x, y) {
            wake();
        }"""
if t.count(old) != 1:
    sys.exit("render miss")
r.write_text(t.replace(old, "        crate::uia::press(hwnd.0 as isize, x, y);"), encoding="utf-8")
print("ok")
