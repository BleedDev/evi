"""Evi's rows open their page on the press, not when UI Automation notices Phoenix switched.

Phoenix's accessibility tree is slow to search right after a page switch (200-440 ms seen), and
Advanced borrows Phoenix's Experiments page, which draws a long list: it showed until Evi caught
up. A second thread keeps the four rows' rects; a press on one opens its page in Evi at once.
"""
import pathlib, sys

root = pathlib.Path(r"C:\Users\Public\evi-phoenix\evi_core")

def patch(path, a, b):
    p = root / path
    s = p.read_text(encoding="utf-8")
    if s.count(a) != 1:
        sys.exit("miss in " + path + ": " + a[:70])
    p.write_text(s.replace(a, b), encoding="utf-8")

# ---- uia.rs -------------------------------------------------------------------------------------
patch("src/uia.rs", r"""use std::sync::Mutex;
use std::time::Duration;
""", r"""use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
""")

patch("src/uia.rs", r"""pub fn open() -> Option<Open> {
    *OPEN.lock().unwrap()
}
""", r"""pub fn open() -> Option<Open> {
    *OPEN.lock().unwrap()
}

/// Settings is open in this window (0 when it isn't), for the sidebar thread
static SETTINGS_ON: AtomicIsize = AtomicIsize::new(0);
/// The content pane while settings is open, in client px (any page, Evi's or Phoenix's)
static LAST_PANE: Mutex<Option<(isize, RECT)>> = Mutex::new(None);
/// Evi's four sidebar rows while settings is open: (window, [(page, row in client px)])
static SIDEBAR: Mutex<Option<(isize, Vec<(&'static str, RECT)>)>> = Mutex::new(None);
/// A page a press on its row opened, until UI Automation sees Phoenix on it too
static PENDING: Mutex<Option<(&'static str, Instant)>> = Mutex::new(None);
/// How long a pressed row's page stands without UI Automation agreeing
const PENDING_FOR: Duration = Duration::from_millis(600);

/// A press in Phoenix's window (client px): on one of Evi's rows it opens that page right away, so
/// Phoenix's page underneath (Experiments, under Advanced) never shows while the tree catches up.
/// The press still goes on to Phoenix, which switches as usual.
pub fn press(hwnd: isize, x: i32, y: i32) -> bool {
    let page = match SIDEBAR.try_lock().ok().and_then(|g| g.clone()) {
        Some((h, rows)) if h == hwnd => rows.iter().find(|(_, r)| x >= r.left && x < r.right && y >= r.top && y < r.bottom).map(|r| r.0),
        _ => None,
    };
    let Some(page) = page else { return false };
    let Some((h, pane)) = LAST_PANE.try_lock().ok().and_then(|g| *g) else { return false };
    if h != hwnd {
        return false;
    }
    *PENDING.lock().unwrap() = Some((page, Instant::now()));
    let mut g = OPEN.lock().unwrap();
    let next = Some(Open { hwnd, page, pane });
    if *g == next {
        return false;
    }
    *g = next;
    drop(g);
    crate::log(&format!("pages: {page} pressed, open at once"));
    true
}
""")

# remember the pane on both paths of read()
patch("src/uia.rs", r"""                if name == c.name {
                    if let Ok(r) = c.pane.CurrentBoundingRectangle() {
                        return Ok((true, c.page.and_then(|page| open_at(hwnd, page, r))));""", r"""                if name == c.name {
                    if let Ok(r) = c.pane.CurrentBoundingRectangle() {
                        remember_pane(hwnd, r);
                        return Ok((true, c.page.and_then(|page| open_at(hwnd, page, r))));""")
patch("src/uia.rs", r"""        let r = pane.CurrentBoundingRectangle()?;
        cache.found = Some(Found { title, pane, name, page });""", r"""        let r = pane.CurrentBoundingRectangle()?;
        remember_pane(hwnd, r);
        cache.found = Some(Found { title, pane, name, page });""")

patch("src/uia.rs", r"""/// The open Evi page with its pane, given the pane's screen rect
unsafe fn open_at(""", r"""unsafe fn to_client(hwnd: HWND, r: RECT) -> RECT {
    let mut tl = POINT { x: r.left, y: r.top };
    let mut br = POINT { x: r.right, y: r.bottom };
    let _ = ScreenToClient(hwnd, &mut tl);
    let _ = ScreenToClient(hwnd, &mut br);
    RECT { left: tl.x, top: tl.y, right: br.x, bottom: br.y }
}

/// The pane at full size (mid open or close it's smaller, and a press would lay the page out wrong)
unsafe fn remember_pane(hwnd: HWND, r: RECT) {
    let c = to_client(hwnd, r);
    let mut g = LAST_PANE.lock().unwrap();
    let grew = g.map_or(true, |(h, p)| h != hwnd.0 as isize || (c.right - c.left) >= (p.right - p.left));
    if grew && c.right - c.left >= 100 && c.bottom - c.top >= 100 {
        *g = Some((hwnd.0 as isize, c));
    }
}

/// Finds Evi's rows in the sidebar, on its own thread: a search can take a few hundred ms right
/// after a page switch, and the thread that tells which page is open must never wait on it.
fn sidebar_thread() {
    std::thread::spawn(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(uia) = Uia::new() else { return };
        let req = match uia.a.CreateCacheRequest() {
            Ok(r) => r,
            Err(_) => return,
        };
        let _ = req.AddProperty(UIA_NamePropertyId);
        let _ = req.AddProperty(UIA_BoundingRectanglePropertyId);
        let mut names = Vec::new();
        for (label, _) in PAGES {
            if let Ok(c) = uia.a.CreatePropertyCondition(UIA_NamePropertyId, &VARIANT::from(BSTR::from(label))) {
                names.push(Some(c));
            }
        }
        let Ok(any) = uia.a.CreateOrConditionFromNativeArray(&names) else { return };
        // Where the rows were found last: searched first, as the whole settings window is big
        let mut scope: Option<IUIAutomationElement> = None;
        loop {
            let hwnd = SETTINGS_ON.load(Ordering::Relaxed);
            if hwnd == 0 {
                scope = None;
                *SIDEBAR.lock().unwrap() = None;
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            let h = HWND(hwnd as _);
            let pane = LAST_PANE.lock().unwrap().filter(|p| p.0 == hwnd).map(|p| p.1);
            let rows = (|| -> windows::core::Result<Vec<(&'static str, RECT)>> {
                let Some(pane) = pane else { return Ok(Vec::new()) };
                let search = |from: &IUIAutomationElement| -> windows::core::Result<Vec<(&'static str, RECT, IUIAutomationElement)>> {
                    let all = from.FindAllBuildCache(TreeScope_Descendants, &any, &req)?;
                    let mut out: Vec<(&'static str, RECT, IUIAutomationElement)> = Vec::new();
                    for i in 0..all.Length()? {
                        let e = all.GetElement(i)?;
                        let name = e.CachedName()?.to_string();
                        let Some(page) = PAGES.iter().find(|p| p.0 == name).map(|p| p.1) else { continue };
                        let r = to_client(h, e.CachedBoundingRectangle()?);
                        // Rows are left of the pane; the page's own text of the same name isn't
                        if r.right > pane.left + 2 || r.right <= r.left || r.bottom <= r.top {
                            continue;
                        }
                        // The biggest element of that name is the row (its text is inside it)
                        match out.iter_mut().find(|o| o.0 == page) {
                            Some(o) if (r.right - r.left) * (r.bottom - r.top) > (o.1.right - o.1.left) * (o.1.bottom - o.1.top) => *o = (page, r, e),
                            Some(_) => {}
                            None => out.push((page, r, e)),
                        }
                    }
                    Ok(out)
                };
                let mut found = match &scope {
                    Some(s) => search(s).unwrap_or_default(),
                    None => Vec::new(),
                };
                if found.len() < PAGES.len() {
                    let root = uia.a.ElementFromHandle(h)?;
                    let settings = root.FindFirst(TreeScope_Children, &uia.window)?;
                    found = search(&settings)?;
                    // Next time, only the list the rows are in
                    scope = found.first().and_then(|f| uia.walker.GetParentElement(&f.2).ok()).and_then(|p| uia.walker.GetParentElement(&p).ok());
                }
                // A row's own element may be just its label: widen it to the sidebar's width
                let left = found.iter().map(|f| f.1.left).min().unwrap_or(0);
                let right = found.iter().map(|f| f.1.right).max().unwrap_or(0).max(pane.left - 8);
                Ok(found.into_iter().map(|(p, r, _)| (p, RECT { left: left.min(r.left), top: r.top, right, bottom: r.bottom })).collect())
            })()
            .unwrap_or_default();
            *SIDEBAR.lock().unwrap() = (!rows.is_empty()).then_some((hwnd, rows));
            std::thread::sleep(Duration::from_millis(250));
        }
    });
}

/// The open Evi page with its pane, given the pane's screen rect
unsafe fn open_at(""")

patch("src/uia.rs", r"""pub fn start() {
    std::thread::spawn(|| unsafe {""", r"""pub fn start() {
    sidebar_thread();
    std::thread::spawn(|| unsafe {""")

# reconcile a pressed page with what the tree says
patch("src/uia.rs", r"""            let changed = {
                let mut g = OPEN.lock().unwrap();
                let changed = *g != now;""", r"""            SETTINGS_ON.store(if settings { window.map_or(0, |w| w.0 as isize) } else { 0 }, Ordering::Relaxed);
            if !settings {
                *LAST_PANE.lock().unwrap() = None;
            }
            // A pressed row's page stands until the tree shows Phoenix on it too (or a while passes)
            let now = {
                let mut p = PENDING.lock().unwrap();
                match *p {
                    Some((page, at)) if settings && at.elapsed() < PENDING_FOR && now.map_or(true, |o| o.page != page) => *OPEN.lock().unwrap(),
                    Some(_) => {
                        *p = None;
                        now
                    }
                    None => now,
                }
            };
            let changed = {
                let mut g = OPEN.lock().unwrap();
                let changed = *g != now;""")

# ---- render.rs: the press -----------------------------------------------------------------------
patch("src/render.rs", r"""    let pane = PANE.try_lock().ok().and_then(|g| *g);
    if pane.is_none() && (msg == WM_MOUSEMOVE || msg == MOUSE_LEFT) {""", r"""    let pane = PANE.try_lock().ok().and_then(|g| *g);
    // A press on one of Evi's sidebar rows: its page shows now, not when the tree catches up
    if msg == WM_LBUTTONDOWN && !MODAL.load(Ordering::Relaxed) {
        let (x, y) = lparam_point(lp);
        if crate::uia::press(hwnd.0 as isize, x, y) {
            wake();
        }
    }
    if pane.is_none() && (msg == WM_MOUSEMOVE || msg == MOUSE_LEFT) {""")
print("ok")
