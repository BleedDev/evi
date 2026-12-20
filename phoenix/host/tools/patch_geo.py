"""A pressed Evi row opens at once even before any Evi page was seen this launch: Evi's pane is
worked out from the page title and the settings window (on every page, Phoenix's too), by offsets
measured once on an Evi page and saved."""
import pathlib, sys

p = pathlib.Path(r"C:\Users\Public\evi-phoenix\evi_core\src\uia.rs")
s = p.read_text(encoding="utf-8")

def rep(a, b):
    global s
    if s.count(a) != 1:
        sys.exit("miss: " + a[:70])
    s = s.replace(a, b)

rep("""struct Found {
    title: IUIAutomationElement,""", """struct Found {
    settings: IUIAutomationElement,
    title: IUIAutomationElement,""")
rep("""        cache.found = Some(Found { title, pane, name, page });""", """        if page.is_some() {
            measure(hwnd, &settings, &title, r);
        }
        cache.found = Some(Found { settings, title, pane, name, page });""")

rep("""/// A page a press on its row opened, until UI Automation sees Phoenix on it too
static PENDING: Mutex<Option<(&'static str, Instant)>> = Mutex::new(None);""",
"""/// A page a press on its row opened (and its pane, client px), until UI Automation sees Phoenix on it too
static PENDING: Mutex<Option<(&'static str, Instant, RECT)>> = Mutex::new(None);

/// Where Evi's pane is, from things on every settings page: its left and top from the page title's
/// left and bottom, its right and bottom from the settings window's. In px at 96 dpi, with the
/// Phoenix zoom they were measured at. Saved, so a launch knows it before any Evi page opens.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Geo {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    zoom: f32,
}

static GEO: Mutex<Option<Geo>> = Mutex::new(None);
/// The window size the offsets were last measured at this launch (measured once per size)
static GEO_SIZE: Mutex<(i32, i32)> = Mutex::new((0, 0));

fn geo_path() -> std::path::PathBuf {
    crate::data::dir().join("phoenix-pane.json")
}

fn load_geo() {
    let Some(v) = std::fs::read_to_string(geo_path()).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()) else { return };
    let f = |k: &str| v.get(k).and_then(|x| x.as_f64()).map(|x| x as f32);
    if let (Some(left), Some(top), Some(right), Some(bottom), Some(zoom)) = (f("left"), f("top"), f("right"), f("bottom"), f("zoom")) {
        *GEO.lock().unwrap() = Some(Geo { left, top, right, bottom, zoom });
    }
}

unsafe fn dpi_scale(hwnd: HWND) -> f32 {
    let d = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd);
    if d == 0 { 1.0 } else { d as f32 / 96.0 }
}

fn client_size(hwnd: HWND) -> (i32, i32) {
    let mut c = RECT::default();
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut c) };
    (c.right, c.bottom)
}

/// On an Evi page: the pane's offsets from the title and the settings window (once per window size)
unsafe fn measure(hwnd: HWND, settings: &IUIAutomationElement, title: &IUIAutomationElement, pane: RECT) {
    let size = client_size(hwnd);
    if *GEO_SIZE.lock().unwrap() == size {
        return;
    }
    let (Ok(w), Ok(t)) = (settings.CurrentBoundingRectangle(), title.CurrentBoundingRectangle()) else { return };
    // Mid open the window is scaled: only a pane at its settled size is measured
    if pane.right - pane.left < 100 || (w.right - w.left) < size.0 / 3 {
        return;
    }
    let k = dpi_scale(hwnd);
    let geo = Geo {
        left: (pane.left - t.left) as f32 / k,
        top: (pane.top - t.bottom) as f32 / k,
        right: (w.right - pane.right) as f32 / k,
        bottom: (w.bottom - pane.bottom) as f32 / k,
        zoom: crate::paint::appearance().1,
    };
    *GEO_SIZE.lock().unwrap() = size;
    let mut g = GEO.lock().unwrap();
    if g.map_or(true, |o| (o.left - geo.left).abs() > 0.5 || (o.top - geo.top).abs() > 0.5 || (o.right - geo.right).abs() > 0.5 || (o.bottom - geo.bottom).abs() > 0.5 || o.zoom != geo.zoom) {
        *g = Some(geo);
        let text = serde_json::json!({ "left": geo.left, "top": geo.top, "right": geo.right, "bottom": geo.bottom, "zoom": geo.zoom }).to_string();
        let path = geo_path();
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
        crate::log(&format!("pages: Evi's pane is {geo:?} from the title and settings window"));
    }
}

/// Evi's pane (client px) while another page is open: from the last Evi pane in this window size,
/// else worked out from the title and the settings window
unsafe fn pane_now(hwnd: HWND, found: Option<&Found>) -> Option<RECT> {
    let size = client_size(hwnd);
    if *LAST_SIZE.lock().unwrap() == size {
        if let Some((h, r)) = *LAST_PANE.lock().unwrap() {
            if h == hwnd.0 as isize {
                return Some(r);
            }
        }
    }
    let geo = (*GEO.lock().unwrap())?;
    if geo.zoom != crate::paint::appearance().1 {
        return None;
    }
    let f = found?;
    let (w, t) = (f.settings.CurrentBoundingRectangle().ok()?, f.title.CurrentBoundingRectangle().ok()?);
    let k = dpi_scale(hwnd);
    let r = RECT {
        left: t.left + (geo.left * k).round() as i32,
        top: t.bottom + (geo.top * k).round() as i32,
        right: w.right - (geo.right * k).round() as i32,
        bottom: w.bottom - (geo.bottom * k).round() as i32,
    };
    let c = to_client(hwnd, r);
    (c.right - c.left >= 100 && c.bottom - c.top >= 100).then_some(c)
}""")

rep("""                    if let Some(page) = uia.row_at(HWND(h as _), x, y) {
                        *PENDING.lock().unwrap() = Some((page, Instant::now()));
                        crate::log(&format!("pages: {page} pressed, open at once"));
                    }""", """                    if let Some(page) = uia.row_at(HWND(h as _), x, y) {
                        match pane_now(HWND(h as _), cache.found.as_ref()) {
                            Some(pane) => {
                                *PENDING.lock().unwrap() = Some((page, Instant::now(), pane));
                                crate::log(&format!("pages: {page} pressed, open at once"));
                            }
                            None => crate::log(&format!("pages: {page} pressed, its pane isn't known yet")),
                        }
                    }""")

rep("""                    Some((page, at)) if settings && at.elapsed() < PENDING_FOR && now.map_or(true, |o| o.page != page) => {
                        LAST_PANE.lock().unwrap().filter(|p| window.is_some_and(|w| w.0 as isize == p.0)).map(|(hwnd, pane)| Open { hwnd, page, pane })
                    }""", """                    Some((page, at, pane)) if settings && at.elapsed() < PENDING_FOR && now.map_or(true, |o| o.page != page) => {
                        window.map(|w| Open { hwnd: w.0 as isize, page, pane })
                    }""")

# press(): any press left of where the pane is (or, before one is known, any press while settings is open)
rep("""pub fn press(hwnd: isize, x: i32, _y: i32) {
    let Some((h, pane)) = LAST_PANE.try_lock().ok().and_then(|g| *g) else { return };
    if h != hwnd || x >= pane.left {
        return;
    }""", """pub fn press(hwnd: isize, x: i32, _y: i32) {
    if let Some((h, pane)) = LAST_PANE.try_lock().ok().and_then(|g| *g) {
        if h == hwnd && x >= pane.left {
            return;
        }
    }""")

rep("""pub fn start() {
    std::thread::spawn(|| unsafe {""", """pub fn start() {
    load_geo();
    std::thread::spawn(|| unsafe {""")

p.write_text(s, encoding="utf-8")
print("ok")
