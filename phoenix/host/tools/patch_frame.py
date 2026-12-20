"""The pane is the same on every settings page (measured: Voice & Video and Advanced both
(622,110)-(1652,1167)), so it's remembered from whatever page settings opens on, with the settings
window's rect, and the saved title-based offsets go. Open carries the window's rect so Evi can draw
Phoenix's two separator lines itself from its first frame."""
import pathlib, sys

p = pathlib.Path(r"C:\Users\Public\evi-phoenix\evi_core\src\uia.rs")
s = p.read_text(encoding="utf-8")

def rep(a, b):
    global s
    if s.count(a) != 1:
        sys.exit("miss: " + a[:70])
    s = s.replace(a, b)

def cut_between(a, b, keep_b=True):
    global s
    i = s.index(a)
    j = s.index(b, i)
    s = s[:i] + (s[j:] if keep_b else s[j + len(b):])

rep("""    /// The content pane, in the window's client pixels
    pub pane: RECT,
}""", """    /// The content pane, in the window's client pixels
    pub pane: RECT,
    /// The settings window around it, in client pixels
    pub frame: RECT,
}""")

rep("""/// The content pane of Evi's pages, in client px (Phoenix's own pages have a bigger one). Kept
/// after settings closes: it's the same next time, unless the window's size changed.
static LAST_PANE: Mutex<Option<(isize, RECT)>> = Mutex::new(None);""",
"""/// The settings content pane and window (client px): the same on every page, Phoenix's and Evi's,
/// so it's known from whatever page settings opens on. (window, pane, frame)
static LAST_PANE: Mutex<Option<(isize, RECT, RECT)>> = Mutex::new(None);""")
rep("""static PENDING: Mutex<Option<(&'static str, Instant, RECT)>> = Mutex::new(None);""",
    """static PENDING: Mutex<Option<(&'static str, Instant, RECT, RECT)>> = Mutex::new(None);""")

# the saved offsets go
cut_between("/// Where Evi's pane is, from things on every settings page", "/// How long a pressed row's page stands")
rep("""/// How long a pressed row's page stands""", """fn client_size(hwnd: HWND) -> (i32, i32) {
    let mut c = RECT::default();
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut c) };
    (c.right, c.bottom)
}

/// Evi's pane and the settings window (client px), as last seen at this window size
fn pane_now(hwnd: HWND) -> Option<(RECT, RECT)> {
    if *LAST_SIZE.lock().unwrap() != client_size(hwnd) {
        return None;
    }
    LAST_PANE.lock().unwrap().filter(|p| p.0 == hwnd.0 as isize).map(|p| (p.1, p.2))
}

/// How long a pressed row's page stands""")
rep("""    if let Some((h, pane)) = LAST_PANE.try_lock().ok().and_then(|g| *g) {""", """    if let Some((h, pane, _)) = LAST_PANE.try_lock().ok().and_then(|g| *g) {""")

# Found keeps the window's rect (read with every fresh search, so at most 10 reads old)
rep("""struct Found {
    settings: IUIAutomationElement,
    title: IUIAutomationElement,""", """struct Found {
    /// The settings window's rect (screen px) when it was found
    frame: RECT,
    title: IUIAutomationElement,""")
rep("""                    if let Ok(r) = c.pane.CurrentBoundingRectangle() {
                        if c.page.is_some() {
                            remember_pane(hwnd, r);
                        }
                        return Ok((true, c.page.and_then(|page| open_at(hwnd, page, r))));""", """                    if let Ok(r) = c.pane.CurrentBoundingRectangle() {
                        remember_pane(hwnd, r, c.frame);
                        return Ok((true, c.page.and_then(|page| open_at(hwnd, page, r, c.frame))));""")
rep("""        let r = pane.CurrentBoundingRectangle()?;
        if page.is_some() {
            remember_pane(hwnd, r);
        }
        if page.is_some() {
            measure(hwnd, &settings, &title, r);
        }
        cache.found = Some(Found { settings, title, pane, name, page });
        Ok((true, page.and_then(|page| open_at(hwnd, page, r))))""", """        let r = pane.CurrentBoundingRectangle()?;
        let frame = settings.CurrentBoundingRectangle()?;
        remember_pane(hwnd, r, frame);
        cache.found = Some(Found { frame, title, pane, name, page });
        Ok((true, page.and_then(|page| open_at(hwnd, page, r, frame))))""")

rep("""unsafe fn remember_pane(hwnd: HWND, r: RECT) {
    let c = to_client(hwnd, r);""", """unsafe fn remember_pane(hwnd: HWND, r: RECT, frame: RECT) {
    let c = to_client(hwnd, r);
    let f = to_client(hwnd, frame);""")
rep("""    let grew = *seen != size || g.map_or(true, |(h, p)| h != hwnd.0 as isize || (c.right - c.left) >= (p.right - p.left));
    if grew && c.right - c.left >= 100 && c.bottom - c.top >= 100 {
        *g = Some((hwnd.0 as isize, c));""", """    let grew = *seen != size || g.map_or(true, |(h, p, _)| h != hwnd.0 as isize || (c.right - c.left) >= (p.right - p.left));
    if grew && c.right - c.left >= 100 && c.bottom - c.top >= 100 {
        *g = Some((hwnd.0 as isize, c, f));""")

rep("""unsafe fn open_at(hwnd: HWND, page: &'static str, r: RECT) -> Option<Open> {
    if r.right - r.left < 100 || r.bottom - r.top < 100 {
        return None;
    }
    let mut tl = POINT { x: r.left, y: r.top };
    let mut br = POINT { x: r.right, y: r.bottom };
    let _ = ScreenToClient(hwnd, &mut tl);
    let _ = ScreenToClient(hwnd, &mut br);
    Some(Open { hwnd: hwnd.0 as isize, page, pane: RECT { left: tl.x, top: tl.y, right: br.x, bottom: br.y } })
}""", """unsafe fn open_at(hwnd: HWND, page: &'static str, r: RECT, frame: RECT) -> Option<Open> {
    if r.right - r.left < 100 || r.bottom - r.top < 100 {
        return None;
    }
    Some(Open { hwnd: hwnd.0 as isize, page, pane: to_client(hwnd, r), frame: to_client(hwnd, frame) })
}""")

rep("""    load_geo();
""", "")
rep("""                        match pane_now(HWND(h as _), cache.found.as_ref()) {
                            Some(pane) => {
                                *PENDING.lock().unwrap() = Some((page, Instant::now(), pane));""", """                        match pane_now(HWND(h as _)) {
                            Some((pane, frame)) => {
                                *PENDING.lock().unwrap() = Some((page, Instant::now(), pane, frame));""")
rep("""                    Some((page, at, pane)) if settings && at.elapsed() < PENDING_FOR && now.map_or(true, |o| o.page != page) => {
                        window.map(|w| Open { hwnd: w.0 as isize, page, pane })""", """                    Some((page, at, pane, frame)) if settings && at.elapsed() < PENDING_FOR && now.map_or(true, |o| o.page != page) => {
                        window.map(|w| Open { hwnd: w.0 as isize, page, pane, frame })""")

p.write_text(s, encoding="utf-8")
print("ok")
