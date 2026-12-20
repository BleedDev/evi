r"""Phoenix's open animation overshoots by a couple of px (pane 1290 wide, then 1288 at rest), and the
grow-only memory kept the overshoot: a pressed page opened 2 px too big and snapped ~0.15 s later, and
the render loop's "settled" size stayed too big too, so the page was drawn as if mid-animation. The
remembered pane now follows the pane at rest (read the same twice running), and a pane within 3 DIP of
the settled one is at rest."""
import pathlib, sys
u = pathlib.Path(r"C:\Users\Public\evi-phoenix\evi_core\src\uia.rs")
s = u.read_text(encoding="utf-8")
def rep(a, b):
    global s
    if s.count(a) != 1:
        sys.exit("miss: " + a[:70])
    s = s.replace(a, b)
rep("""    let mut seen = LAST_SIZE.lock().unwrap();
    let mut g = LAST_PANE.lock().unwrap();
    let grew = *seen != size || g.map_or(true, |(h, p, _)| h != hwnd.0 as isize || (c.right - c.left) >= (p.right - p.left));
    if grew && c.right - c.left >= 100 && c.bottom - c.top >= 100 {""", """    // At rest the pane reads the same twice running; mid-animation it doesn't
    let stable = {
        let mut last = LAST_READ.lock().unwrap();
        let same = *last == Some((c.left, c.top, c.right, c.bottom));
        *last = Some((c.left, c.top, c.right, c.bottom));
        same
    };
    let mut seen = LAST_SIZE.lock().unwrap();
    let mut g = LAST_PANE.lock().unwrap();
    // Bigger wins (Phoenix's settings scale in), and so does a pane at rest within a few px of the
    // one kept: the open animation overshoots by a px or two before it settles
    let w = c.right - c.left;
    let take = *seen != size || g.map_or(true, |(h, p, _)| h != hwnd.0 as isize || w > p.right - p.left || (stable && w >= p.right - p.left - 4));
    if take && w >= 100 && c.bottom - c.top >= 100 {""")
rep("""unsafe fn remember_pane(""", """/// The pane as last read (client px), to tell a pane at rest from one mid-animation
static LAST_READ: Mutex<Option<(i32, i32, i32, i32)>> = Mutex::new(None);

unsafe fn remember_pane(""")
u.write_text(s, encoding="utf-8")

r = pathlib.Path(r"C:\Users\Public\evi-phoenix\evi_core\src\render.rs")
s = r.read_text(encoding="utf-8")
rep("""                if steady.map_or(true, |(w, ws): (Rect, (u32, u32))| ws != size || pane.w > w.w + 0.5) {
                    steady = Some((pane, size));
                }""", """                // Within 3 DIP of it is at rest too (the open animation overshoots by a px or two, and
                // the pane Evi opens a pressed page at can be a read older than Phoenix's)
                if steady.map_or(true, |(w, ws): (Rect, (u32, u32))| ws != size || pane.w > w.w + 0.5 || pane.w >= w.w - 3.0) {
                    steady = Some((pane, size));
                }""")
r.write_text(s, encoding="utf-8")
print("ok")
