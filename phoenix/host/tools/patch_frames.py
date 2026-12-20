r"""The chat marks reader runs right after each of Phoenix's frames (not on a 16 ms timer), and Evi
draws ahead of the tree only when it trails Phoenix's picture (scroll.rs)."""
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

edit("comp.rs", [
("""    if crate::scroll::moving() {
        crate::render::wake();
    }""", """    // The chat marks are read from this frame's tree, and drawn ahead of it if it trails
    crate::uia::frame();
    if crate::scroll::ahead() {
        crate::render::wake();
    }"""),
])

edit("uia.rs", [
("""static PRESSED_CV: std::sync::Condvar = std::sync::Condvar::new();""", """static PRESSED_CV: std::sync::Condvar = std::sync::Condvar::new();
/// Plugins mark chat messages and the chat is showing: read them after each of Phoenix's frames
static WANT_FRAMES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Phoenix presented a frame since the reader last looked
static FRAME_SEEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// One of Phoenix's frames went out (on Phoenix's thread: never waits)
pub fn frame() {
    if WANT_FRAMES.load(std::sync::atomic::Ordering::Relaxed) {
        FRAME_SEEN.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Ok(g) = PRESSED.try_lock() {
            drop(g);
        }
        PRESSED_CV.notify_one();
    }
}"""),
("""            let g = PRESSED.lock().unwrap();
            if g.is_none() {
                let _ = PRESSED_CV.wait_timeout(g, Duration::from_millis(if settings || !kept.is_empty() { 16 } else { 150 }));
            }""", """            // Chat marks: read again as soon as Phoenix shows another frame (it only draws when
            // something changed), so they're where the messages are in it
            let chat_shown = window.is_some() && !settings && !kept.is_empty();
            WANT_FRAMES.store(chat_shown, std::sync::atomic::Ordering::SeqCst);
            let g = PRESSED.lock().unwrap();
            if g.is_none() && !FRAME_SEEN.swap(false, std::sync::atomic::Ordering::SeqCst) {
                let _ = PRESSED_CV.wait_timeout(g, Duration::from_millis(if settings { 16 } else if chat_shown { 100 } else { 150 }));
                FRAME_SEEN.store(false, std::sync::atomic::Ordering::SeqCst);
            }"""),
])

edit("render.rs", [
("""                    let dy = crate::scroll::shift();""", """                    let dy = crate::scroll::shift(scale);"""),
])
print("ok")
