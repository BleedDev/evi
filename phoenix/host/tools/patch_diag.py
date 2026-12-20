r"""One log line a second while the chat marks move: Phoenix frames seen, tree reads (and how long
they take), answers skipped, wheel turns, how long Phoenix's frames waited for Evi's marks and how
often that ran out, and the tree's lag behind the picture (always logged when measured)."""
import pathlib, sys
base = pathlib.Path(r"C:\Users\Public\evi-phoenix\evi_core\src")
def edit(name, pairs):
    p = base / name
    s = p.read_text(encoding="utf-8")
    for a, b in pairs:
        if s.count(a) != 1:
            sys.exit(f"{name} miss: " + a[:80])
        s = s.replace(a, b)
    p.write_text(s, encoding="utf-8")

edit("scroll.rs", [
("""/// The last of Phoenix's frames whose chat marks""", """/// What happened in the last second, for the log
#[derive(Default)]
struct Diag {
    since: Option<std::time::Instant>,
    frames: u32,
    reads: u32,
    skipped: u32,
    read_ms: f32,
    read_max: f32,
    turns: u32,
    waits: u32,
    late: u32,
    wait_ms: f32,
    wait_max: f32,
    drawn: u32,
}

static DIAG: Mutex<Option<Diag>> = Mutex::new(None);

fn diag(f: impl FnOnce(&mut Diag)) {
    let Ok(mut g) = DIAG.try_lock() else { return };
    let d = g.get_or_insert_with(Diag::default);
    f(d);
    let since = *d.since.get_or_insert_with(std::time::Instant::now);
    if since.elapsed().as_secs_f32() >= 1.0 {
        if d.turns > 0 || d.waits > 0 {
            crate::log(&format!(
                "scroll: 1 s: {} Phoenix frames, {} wheel turns, {} reads ({} skipped, {:.1} ms avg, {:.1} worst), {} marks frames drawn, {} frames waited ({:.1} ms avg, {:.1} worst, {} ran out)",
                d.frames,
                d.turns,
                d.reads,
                d.skipped,
                d.read_ms / d.reads.max(1) as f32,
                d.read_max,
                d.drawn,
                d.waits,
                d.wait_ms / d.waits.max(1) as f32,
                d.wait_max,
                d.late
            ));
        }
        *d = Diag { since: Some(std::time::Instant::now()), ..Default::default() };
    }
}

pub fn diag_frame() {
    diag(|d| d.frames += 1);
}

pub fn diag_read(ms: f32) {
    diag(|d| {
        d.reads += 1;
        d.read_ms += ms;
        d.read_max = d.read_max.max(ms);
    });
}

pub fn diag_drawn() {
    diag(|d| d.drawn += 1);
}

/// The last of Phoenix's frames whose chat marks"""),
("""    let ms = start.elapsed().as_secs_f32() * 1000.0;
    let mut st = WAITS.lock().unwrap();""", """    let ms = start.elapsed().as_secs_f32() * 1000.0;
    diag(|d| {
        d.waits += 1;
        d.wait_ms += ms;
        d.wait_max = d.wait_max.max(ms);
        d.late += late as u32;
    });
    let mut st = WAITS.lock().unwrap();"""),
("""    s.turns.push((at, n));""", """    s.turns.push((at, n));
    diag(|d| d.turns += 1);"""),
("""    if s.turns.iter().any(|&(n, _)| n >= f0 && n < f1) {
        return false;
    }""", """    if s.turns.iter().any(|&(n, _)| n >= f0 && n < f1) {
        diag(|d| d.skipped += 1);
        return false;
    }"""),
("""                if lag != s.lag {
                    crate::log(&format!("scroll: the tree shows a scroll {lag} frame(s) after Phoenix draws it"));
                    let _ = std::fs::write(saved(), format!("{lag}"));
                }""", """                crate::log(&format!("scroll: the tree shows a scroll {lag} frame(s) after Phoenix draws it (turn at frame {at}, seen at {f1})"));
                if lag != s.lag {
                    let _ = std::fs::write(saved(), format!("{lag}"));
                }"""),
])

edit("comp.rs", [
("""    let f = crate::scroll::FRAMES.fetch_add(1, Ordering::SeqCst) + 1;""", """    let f = crate::scroll::FRAMES.fetch_add(1, Ordering::SeqCst) + 1;
    crate::scroll::diag_frame();"""),
])

edit("uia.rs", [
("""                    let r = uia.chat_marks(w, &mut chat, &kept);""", """                    let t = Instant::now();
                    let r = uia.chat_marks(w, &mut chat, &kept);
                    crate::scroll::diag_read(t.elapsed().as_secs_f32() * 1000.0);"""),
])

edit("render.rs", [
("""        if marks.is_some() {
            crate::scroll::done(marks_frame);
        }""", """        if marks.is_some() {
            crate::scroll::done(marks_frame);
            crate::scroll::diag_drawn();
        }"""),
])
print("ok")
