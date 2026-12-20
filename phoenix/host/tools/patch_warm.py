"""Advanced's colours are read when Evi starts, not on its first frame; the pane follows resizes."""
import pathlib, sys

root = pathlib.Path(r"C:\Users\Public\evi-phoenix\evi_core")

def patch(path, a, b):
    p = root / path
    s = p.read_text(encoding="utf-8")
    if s.count(a) != 1:
        sys.exit("miss in " + path + ": " + a[:70])
    p.write_text(s.replace(a, b), encoding="utf-8")

patch("src/tabs/advanced.rs", "    fn adv_look(&mut self) -> Look {", r"""    /// Reads what Advanced's first frame would (Phoenix's colour themes), while nothing is on screen
    pub(crate) fn warm_advanced(&mut self) {
        self.adv_look();
    }

    fn adv_look(&mut self) -> Look {""")

patch("src/render.rs", "    let mut ui = Ui::new(painter, tokens);\n", """    let mut ui = Ui::new(painter, tokens);
    // Advanced's first frame read Phoenix's colour themes (80 ms): done now, before any page shows
    let t = Instant::now();
    ui.warm_advanced();
    crate::log(&format!("pages: Advanced's colours read in {} ms", t.elapsed().as_millis()));
""")

# the pane follows the window's size: a smaller pane in the same window is mid-animation, a new
# window size starts over
patch("src/uia.rs", r"""static LAST_PANE: Mutex<Option<(isize, RECT)>> = Mutex::new(None);""",
      r"""static LAST_PANE: Mutex<Option<(isize, RECT)>> = Mutex::new(None);
/// The window's client size LAST_PANE was seen at
static LAST_SIZE: Mutex<(i32, i32)> = Mutex::new((0, 0));""")
patch("src/uia.rs", r"""    let c = to_client(hwnd, r);
    let mut g = LAST_PANE.lock().unwrap();
    let grew = g.map_or(true, |(h, p)| h != hwnd.0 as isize || (c.right - c.left) >= (p.right - p.left));
    if grew && c.right - c.left >= 100 && c.bottom - c.top >= 100 {
        *g = Some((hwnd.0 as isize, c));
    }""", r"""    let c = to_client(hwnd, r);
    let mut client = RECT::default();
    let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut client);
    let size = (client.right, client.bottom);
    let mut seen = LAST_SIZE.lock().unwrap();
    let mut g = LAST_PANE.lock().unwrap();
    let grew = *seen != size || g.map_or(true, |(h, p)| h != hwnd.0 as isize || (c.right - c.left) >= (p.right - p.left));
    if grew && c.right - c.left >= 100 && c.bottom - c.top >= 100 {
        *g = Some((hwnd.0 as isize, c));
        *seen = size;
    }""")
print("ok")
