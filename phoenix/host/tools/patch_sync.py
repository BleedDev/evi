r"""Zero delay for chat marks: Phoenix's Commit (its frame going out) waits, up to 12 ms and only while
marks are on screen, for Evi to read where the messages are in that frame and present its marks, so
both reach the screen in the same composition."""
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
("""/// How many frames Phoenix has presented (all its windows)
pub static FRAMES: AtomicU64 = AtomicU64::new(0);""", """/// How many frames Phoenix has presented (all its windows)
pub static FRAMES: AtomicU64 = AtomicU64::new(0);

/// The last of Phoenix's frames whose chat marks Evi has on screen (or found it has none to change)
static DONE: Mutex<u64> = Mutex::new(0);
static DONE_CV: std::sync::Condvar = std::sync::Condvar::new();

/// Evi's marks for Phoenix's frame `f` are presented (or need no change)
pub fn done(f: u64) {
    let mut g = DONE.lock().unwrap();
    if f > *g {
        *g = f;
    }
    drop(g);
    DONE_CV.notify_all();
}

/// On Phoenix's thread, before its frame `f` goes out: wait (at most 12 ms) for Evi's marks for it
pub fn wait_drawn(f: u64) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(12);
    let mut g = DONE.lock().unwrap();
    while *g < f {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            break;
        }
        g = DONE_CV.wait_timeout(g, left).unwrap().0;
    }
}"""),
])

edit("comp.rs", [
("""    crate::scroll::FRAMES.fetch_add(1, Ordering::SeqCst);
    if !PRESENT_THREAD_LOGGED""", """    let f = crate::scroll::FRAMES.fetch_add(1, Ordering::SeqCst) + 1;
    if !PRESENT_THREAD_LOGGED"""),
("""    crate::uia::frame();
    if crate::scroll::ahead() {
        crate::render::wake();
    }
}""", """    crate::uia::frame();
    if crate::scroll::ahead() {
        crate::render::wake();
    }
    // Marks on screen: this frame goes out with Evi's marks for it, not before them
    if crate::uia::marks_shown() {
        crate::scroll::wait_drawn(f);
    }
}"""),
])

edit("uia.rs", [
("""pub fn marks() -> Option<(isize, Vec<ChatMark>, RECT)> {
    MARKS.lock().unwrap().clone()
}""", """pub fn marks() -> Option<(isize, Vec<ChatMark>, RECT)> {
    MARKS.lock().unwrap().clone()
}

/// Which of Phoenix's frames MARKS was read from (written and read under MARKS' lock)
static MARKS_FRAME: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The marks and the frame they're for
pub fn marks_at() -> (Option<(isize, Vec<ChatMark>, RECT)>, u64) {
    let g = MARKS.lock().unwrap();
    (g.clone(), MARKS_FRAME.load(std::sync::atomic::Ordering::SeqCst))
}

/// Marks are on screen and read with each frame (Phoenix's thread: never waits on the lock)
pub fn marks_shown() -> bool {
    WANT_FRAMES.load(std::sync::atomic::Ordering::Relaxed) && MARKS.try_lock().map_or(true, |g| g.is_some())
}"""),
("""            let kept = if crate::plugins::any() { crate::plugins::watched() } else { Vec::new() };
            let marks = match (window, kept.is_empty() || settings) {
                (Some(w), false) => match {
                    let f0 = crate::scroll::FRAMES.load(std::sync::atomic::Ordering::SeqCst);
                    let r = uia.chat_marks(w, &mut chat, &kept);
                    (r, f0, crate::scroll::FRAMES.load(std::sync::atomic::Ordering::SeqCst))
                } {""", """            let kept = if crate::plugins::any() { crate::plugins::watched() } else { Vec::new() };
            let mut read_at = crate::scroll::FRAMES.load(std::sync::atomic::Ordering::SeqCst);
            let marks = match (window, kept.is_empty() || settings) {
                (Some(w), false) => match {
                    let f0 = crate::scroll::FRAMES.load(std::sync::atomic::Ordering::SeqCst);
                    let r = uia.chat_marks(w, &mut chat, &kept);
                    read_at = crate::scroll::FRAMES.load(std::sync::atomic::Ordering::SeqCst);
                    (r, f0, read_at)
                } {"""),
("""            let marks_changed = {
                let mut g = MARKS.lock().unwrap();
                let changed = *g != marks;
                *g = marks;
                changed
            };
            if marks_changed {
                crate::render::wake();
            }""", """            let marks_changed = {
                let mut g = MARKS.lock().unwrap();
                let changed = *g != marks;
                *g = marks;
                MARKS_FRAME.store(read_at, std::sync::atomic::Ordering::SeqCst);
                changed
            };
            if marks_changed {
                // Evi's frame tells Phoenix's waiting one when its marks are out
                crate::render::wake();
            } else {
                crate::scroll::done(read_at);
            }"""),
])

edit("render.rs", [
("""        let marks = if open.is_none() { uia::marks() } else { None };""", """        let (marks, marks_frame) = if open.is_none() { uia::marks_at() } else { (None, 0) };"""),
("""        let hr = layer.swapchain.Present(1, DXGI_PRESENT(0));""", """        // Present right away (not on the next vblank): Phoenix's frame may be waiting for this one
        let hr = layer.swapchain.Present(if marks.is_some() { 0 } else { 1 }, DXGI_PRESENT(0));
        if marks.is_some() {
            crate::scroll::done(marks_frame);
        }"""),
])
print("ok")
