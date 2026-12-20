"""Phoenix redraws its sidebar edge and header line ~0.2 s after a page switch; an Evi page now shows
on the press, so it draws those two lines itself for its first 0.6 s (border-muted, made opaque over
the sidebar and the pane, as Phoenix composites them: measured (24,24,26) and (28,28,31))."""
import pathlib, sys

r = pathlib.Path(r"C:\Users\Public\evi-phoenix\evi_core\src\render.rs")
s = r.read_text(encoding="utf-8")

def rep(a, b):
    global s
    if s.count(a) != 1:
        sys.exit("miss: " + a[:70])
    s = s.replace(a, b)

rep("""    // The last pane scale seen (1 at rest), to tell a close (shrinking) from an open (growing)
    let mut last_s = 1.0f32;
""", """    // The last pane scale seen (1 at rest), to tell a close (shrinking) from an open (growing)
    let mut last_s = 1.0f32;
    // Phoenix's two separator lines, drawn by Evi for a page's first moments (see LINES_FOR)
    let mut lines_page: Option<&'static str> = None;
    let mut lines_until: Option<Instant> = None;
""")

rep("""            let wait = if closing.as_ref().is_some_and(|c| c.start.elapsed().as_secs_f32() < CLOSE) { Duration::ZERO } else { ui.next_frame().unwrap_or(Duration::from_secs(3600)) };""",
"""            let mut wait = if closing.as_ref().is_some_and(|c| c.start.elapsed().as_secs_f32() < CLOSE) { Duration::ZERO } else { ui.next_frame().unwrap_or(Duration::from_secs(3600)) };
            // One more frame when Evi's copies of the lines go, so they don't linger
            if let Some(t) = lines_until {
                wait = wait.min(t.saturating_duration_since(Instant::now()) + Duration::from_millis(1));
            }""")

rep("""        if open.is_none() {
            last_s = 1.0;
        }""", """        if open.is_none() {
            last_s = 1.0;
            lines_page = None;
        }
        if lines_until.is_some_and(|t| now >= t + Duration::from_millis(1)) {
            lines_until = None;
        }""")

rep("""                ui.frame(o.page, if moving { lay } else { pane }, window, &input, dt);""", """                if !moving {
                    if lines_page != Some(o.page) {
                        lines_page = Some(o.page);
                        lines_until = Some(now + LINES_FOR);
                    }
                    if lines_until.is_some_and(|t| now < t) {
                        draw_lines(&mut ui, &o, scale);
                    }
                }
                ui.frame(o.page, if moving { lay } else { pane }, window, &input, dt);""")

rep("""/// How long Phoenix takes to close its settings""", """/// How long after an Evi page opens Evi draws Phoenix's separator lines itself. Phoenix redraws its
/// own ~0.2 s after a page switch; an Evi page shows on the press, so without these they'd pop in.
const LINES_FOR: Duration = Duration::from_millis(600);

/// The sidebar's edge and the line under the page title, 1 px each, just outside the pane: Phoenix's
/// border-muted over the sidebar and over the pane, made opaque so they look the same over Phoenix's
/// own once those are back
unsafe fn draw_lines(ui: &mut Ui, o: &crate::uia::Open, scale: f32) {
    let c = &ui.c;
    let solid = |line: Colour, under: Colour| Colour([line.0[0], line.0[1], line.0[2], 1.0]).mix(Colour([under.0[0], under.0[1], under.0[2], 1.0]), line.0[3]);
    let edge = solid(c.border_group, c.sidebar);
    let under_title = solid(c.border_group, c.pane);
    let px = 1.0 / scale;
    let (p, f) = (o.pane, o.frame);
    // The window's border, as on its right side, is left alone at the top
    let top = f.top + (f.right - p.right).max(0);
    if f.bottom > top {
        ui.p.fill(Rect::new((p.left - 1) as f32 / scale, top as f32 / scale, px, (f.bottom - top) as f32 / scale), 0.0, edge);
    }
    ui.p.fill(Rect::new(p.left as f32 / scale, (p.top - 1) as f32 / scale, (p.right - p.left) as f32 / scale, px), 0.0, under_title);
}

/// How long Phoenix takes to close its settings""")
r.write_text(s, encoding="utf-8")

u = pathlib.Path(r"C:\Users\Public\evi-phoenix\evi_core\src\ui.rs")
t = u.read_text(encoding="utf-8")
a = """            pane: t.get("background-base-low"),\n"""
if t.count(a) != 1:
    sys.exit("ui miss")
t = t.replace(a, a + """            sidebar: t.get("background-base-lowest"),\n""")
b = "pub(crate) struct Dl {"
if t.count(b) != 1:
    sys.exit("Dl miss")
u.write_text(t, encoding="utf-8")
print("ok")
