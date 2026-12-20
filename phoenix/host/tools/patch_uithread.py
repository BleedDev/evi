r"""Phoenix answers UI Automation on its own thread, so a frame waiting for Evi's read deadlocked until
the timeout (15-27 ms stalls, felt as Discord lagging). No more waiting: the marks are read on
Phoenix's thread at each EndDraw (its frame is laid out and its tree sent, so the read is that frame's
and answers at once), then Evi draws without holding Phoenix. The reader thread only reads the chat
when Phoenix isn't drawing."""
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
("""    // Marks on screen: this frame goes out with Evi's marks for it, not before them
    if crate::uia::marks_shown() {
        crate::scroll::wait_drawn(f);
    }
}""", """    let _ = f;
}"""),
("""/// Phoenix finished drawing a frame into a surface; it shows once committed. The marks for this
/// frame are made ready before it goes on (see scroll::wait_drawn).
unsafe extern "system" fn end_draw(this: *mut c_void) -> HRESULT {
    let vt = *(this as *const usize);
    let orig = END_DRAW_ORIGS.lock().unwrap().iter().find(|e| e.0 == vt).map_or(0, |e| e.1);
    let orig: NoArgFn = std::mem::transmute(orig);
    phoenix_presented(this);
    orig(this)
}""", """/// Phoenix finished drawing a frame into a surface; it shows once committed. The chat marks are read
/// here, on Phoenix's thread (its tree for this frame is out), and Evi draws them without holding it.
unsafe extern "system" fn end_draw(this: *mut c_void) -> HRESULT {
    let vt = *(this as *const usize);
    let orig = END_DRAW_ORIGS.lock().unwrap().iter().find(|e| e.0 == vt).map_or(0, |e| e.1);
    let orig: NoArgFn = std::mem::transmute(orig);
    phoenix_presented(this);
    crate::uia::read_on_phoenix_thread();
    orig(this)
}"""),
])

edit("uia.rs", [
("""/// Plugins mark chat messages and the chat is showing (Phoenix's thread: never waits)""", """/// When the marks were last read on Phoenix's thread (then the reader thread leaves the chat alone)
static UI_READ: Mutex<Option<Instant>> = Mutex::new(None);

thread_local! {
    /// UI Automation for reads on Phoenix's thread (made there on first use)
    static UI_UIA: std::cell::RefCell<Option<(Uia, FastChat)>> = const { std::cell::RefCell::new(None) };
}

/// On Phoenix's thread as a frame finishes: the marked messages where they are in this frame. Phoenix
/// answers UI Automation on this thread, so read here it answers at once (from another thread it
/// would answer only between frames). Never blocks on Evi's threads (try_lock throughout).
pub fn read_on_phoenix_thread() {
    if !chat_wanted() {
        return;
    }
    let Some((h, kept)) = CHAT_WANT.try_lock().ok().and_then(|g| g.clone()) else { return };
    UI_UIA.with(|cell| unsafe {
        let Ok(mut slot) = cell.try_borrow_mut() else { return };
        if slot.is_none() {
            let Ok(u) = Uia::new() else { return };
            let Ok(f) = FastChat::new(&u) else { return };
            *slot = Some((u, f));
        }
        let (uia, fast) = slot.as_mut().unwrap();
        let f = crate::scroll::FRAMES.load(std::sync::atomic::Ordering::SeqCst);
        let t = Instant::now();
        let Ok((rows, clip)) = fast_marks(HWND(h as _), uia, fast, &kept) else { return };
        crate::scroll::diag_read(t.elapsed().as_secs_f32() * 1000.0);
        let marks = if rows.is_empty() {
            crate::scroll::clear();
            None
        } else if crate::scroll::answer(f, f, &rows) {
            Some((h, rows, clip))
        } else {
            return;
        };
        if let Ok(mut g) = UI_READ.try_lock() {
            *g = Some(Instant::now());
        }
        let Ok(mut g) = MARKS.try_lock() else { return };
        let changed = *g != marks;
        *g = marks;
        MARKS_FRAME.store(f, std::sync::atomic::Ordering::SeqCst);
        drop(g);
        if changed {
            crate::render::wake();
        }
    });
}

/// Plugins mark chat messages and the chat is showing (Phoenix's thread: never waits)"""),
("""            let marks = match (window, kept.is_empty() || settings) {
                (Some(w), false) => match {""", """            // Phoenix is drawing: its thread reads the marks with each frame
            let ui_reads = UI_READ.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_millis(250));
            let marks = match (window, kept.is_empty() || settings || ui_reads) {
                (Some(_), true) if ui_reads && !kept.is_empty() && !settings => MARKS.lock().unwrap().clone(),
                (Some(w), false) => match {"""),
])

edit("render.rs", [
("""        // Present right away (not on the next vblank): Phoenix's frame may be waiting for this one
        let hr = layer.swapchain.Present(if marks.is_some() { 0 } else { 1 }, DXGI_PRESENT(0));""",
 """        // Present right away (not on the next vblank), to make the same composition as Phoenix's frame
        let hr = layer.swapchain.Present(if marks.is_some() { 0 } else { 1 }, DXGI_PRESENT(0));"""),
])
print("ok")
