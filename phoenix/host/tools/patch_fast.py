r"""Measured (2026-12-13): Phoenix presents no swap chain; it draws into two composition surfaces, so
no frame was ever seen and the marks fell back to a 100 ms timer; and a full search of the chat list
takes ~10 ms. Now:
- Phoenix's frames are its surfaces' EndDraw (hooked per vtable), and its frame waits there for the
  marks, as before at Present.
- A finder thread does the full search (new marked messages coming into view) and keeps the elements;
  on each frame only those elements' rects are read (well under a ms)."""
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
("""            } else if CONTENT_LOGGED.fetch_add(1, Ordering::Relaxed) < 4 {
                let surface = unk.cast::<IDCompositionSurface>().is_ok();
                log(&format!("composition: Phoenix sets a visual's content {:#x} (composition surface {surface})", content as usize));
            }""", """            } else {
                // Composition surfaces (what Phoenix draws into): EndDraw is a frame done
                if let Ok(s) = unk.cast::<IDCompositionSurface>() {
                    hook_end_draw(s.as_raw());
                }
                if let Ok(s) = unk.cast::<IDCompositionVirtualSurface>() {
                    hook_end_draw(s.as_raw());
                }
            }"""),
("""/// Composition device vtables whose Commit is hooked: (vtable, original Commit)""", """/// Composition surface vtables whose EndDraw is hooked: (vtable, original EndDraw)
static END_DRAW_ORIGS: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

/// Phoenix finished drawing a frame into a surface; it shows once committed. The marks for this
/// frame are made ready before it goes on (see scroll::wait_drawn).
unsafe extern "system" fn end_draw(this: *mut c_void) -> HRESULT {
    let vt = *(this as *const usize);
    let orig = END_DRAW_ORIGS.lock().unwrap().iter().find(|e| e.0 == vt).map_or(0, |e| e.1);
    let orig: NoArgFn = std::mem::transmute(orig);
    phoenix_presented(this);
    orig(this)
}

/// IDCompositionSurface::EndDraw is slot 4 (after IUnknown and BeginDraw)
unsafe fn hook_end_draw(iface: *mut c_void) {
    let vtable = *(iface as *const *mut usize);
    let mut g = END_DRAW_ORIGS.lock().unwrap();
    if g.iter().any(|e| e.0 == vtable as usize) {
        return;
    }
    match swap_ptr(vtable.add(4), end_draw as usize) {
        Ok(o) => {
            g.push((vtable as usize, o));
            log(&format!("composition: watching Phoenix's frames (surface class {:#x})", vtable as usize));
        }
        Err(e) => log(&format!("composition: can't hook EndDraw: {e}")),
    }
}

/// Composition device vtables whose Commit is hooked: (vtable, original Commit)"""),
])

edit("uia.rs", [
# chat_marks also returns the elements
("""    unsafe fn chat_marks(&self, hwnd: HWND, chat: &mut Chat, ids: &[String]) -> windows::core::Result<(Vec<ChatMark>, RECT)> {""",
 """    unsafe fn chat_marks(&self, hwnd: HWND, chat: &mut Chat, ids: &[String]) -> windows::core::Result<(Vec<ChatMark>, RECT, Vec<TrackedRow>)> {"""),
("""        let mut out = Vec::new();
        let mut seen_any = false;""", """        let mut out = Vec::new();
        let mut els: Vec<TrackedRow> = Vec::new();
        let mut seen_any = false;"""),
("""                if let Some(last) = out.last_mut().filter(|m: &&mut ChatMark| m.id == msg && m.content.is_none()) {
                    last.content = Some((client(e.CachedBoundingRectangle()?), e.CachedName()?.to_string()));
                }""", """                if let Some(last) = out.last_mut().filter(|m: &&mut ChatMark| m.id == msg && m.content.is_none()) {
                    let text = e.CachedName()?.to_string();
                    last.content = Some((client(e.CachedBoundingRectangle()?), text.clone()));
                    if let Some(t) = els.last_mut() {
                        t.content = Some((e.clone(), text));
                    }
                }"""),
("""                out.push(ChatMark { id: msg.to_string(), row: client(e.CachedBoundingRectangle()?), content: None });""",
 """                out.push(ChatMark { id: msg.to_string(), row: client(e.CachedBoundingRectangle()?), content: None });
                els.push(TrackedRow { id: msg.to_string(), row: e.clone(), content: None });"""),
("""        Ok((out, client(clip)))
    }
}""", """        Ok((out, client(clip), els))
    }
}

/// A marked message's elements, kept by the finder so each frame only reads their rects
struct TrackedRow {
    id: String,
    row: IUIAutomationElement,
    content: Option<(IUIAutomationElement, String)>,
}

/// What the finder last found: (window, the chat list, marked messages on screen)
struct Tracked(isize, IUIAutomationElement, Vec<TrackedRow>);
// UI Automation's client objects are free-threaded (both threads are in the MTA)
unsafe impl Send for Tracked {}

static TRACKED: Mutex<Option<Tracked>> = Mutex::new(None);
/// What the finder should look for: (window, message ids plugins keep), None when the chat is covered
static CHAT_WANT: Mutex<Option<(isize, Vec<String>)>> = Mutex::new(None);
/// When Phoenix last showed a frame with marks wanted (the finder looks often while things move)
static LAST_FRAME: Mutex<Option<Instant>> = Mutex::new(None);

/// The finder: searches the chat list for marked messages (new ones scrolling into view) in the
/// background, ~10 ms a search, so the per-frame reads never wait for it
fn start_finder() {
    std::thread::spawn(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(uia) = Uia::new() else { return };
        let mut chat = Chat::default();
        loop {
            let want = CHAT_WANT.lock().unwrap().clone();
            let busy = LAST_FRAME.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_millis(400));
            match want {
                Some((h, ids)) => match uia.chat_marks(HWND(h as _), &mut chat, &ids) {
                    Ok((_, _, rows)) => match chat.list.clone() {
                        Some(list) => *TRACKED.lock().unwrap() = Some(Tracked(h, list, rows)),
                        None => *TRACKED.lock().unwrap() = None,
                    },
                    Err(_) => {
                        chat = Chat::default();
                        *TRACKED.lock().unwrap() = None;
                    }
                },
                None => *TRACKED.lock().unwrap() = None,
            }
            std::thread::sleep(Duration::from_millis(if busy { 4 } else { 50 }));
        }
    });
}

/// The marked messages where they are now: only the kept elements' rects (fast; no search)
unsafe fn fast_marks(hwnd: HWND) -> windows::core::Result<(Vec<ChatMark>, RECT)> {
    let client = |r: RECT| {
        let mut tl = POINT { x: r.left, y: r.top };
        let mut br = POINT { x: r.right, y: r.bottom };
        let _ = ScreenToClient(hwnd, &mut tl);
        let _ = ScreenToClient(hwnd, &mut br);
        RECT { left: tl.x, top: tl.y, right: br.x, bottom: br.y }
    };
    let g = TRACKED.lock().unwrap();
    let Some(t) = g.as_ref().filter(|t| t.0 == hwnd.0 as isize) else { return Ok((Vec::new(), RECT::default())) };
    let clip = client(t.1.CurrentBoundingRectangle()?);
    let mut out = Vec::new();
    for r in &t.2 {
        // Gone from the tree (scrolled away): the finder drops it
        let Ok(row) = r.row.CurrentBoundingRectangle() else { continue };
        if row.right <= row.left || row.bottom <= row.top {
            continue;
        }
        let content = r.content.as_ref().and_then(|(e, text)| e.CurrentBoundingRectangle().ok().map(|c| (client(c), text.clone())));
        out.push(ChatMark { id: r.id.clone(), row: client(row), content });
    }
    Ok((out, clip))
}"""),
# the main loop reads the kept elements, and tells the finder what to look for
("""                    let t = Instant::now();
                    let r = uia.chat_marks(w, &mut chat, &kept);""", """                    let t = Instant::now();
                    let r = fast_marks(w);"""),
("""            let marks = match (window, kept.is_empty() || settings) {""", """            *CHAT_WANT.lock().unwrap() = match (window, kept.is_empty() || settings) {
                (Some(w), false) => Some((w.0 as isize, kept.clone())),
                _ => None,
            };
            let marks = match (window, kept.is_empty() || settings) {"""),
("""                    (Err(_), _, _) => {
                        chat = Chat::default();
                        crate::scroll::clear();
                        None
                    }""", """                    (Err(_), _, _) => {
                        crate::scroll::clear();
                        None
                    }"""),
("""        let mut chat = Chat::default();
        let mut last_err = String::new();""", """        start_finder();
        let mut last_err = String::new();"""),
("""pub fn frame() {
    if WANT_FRAMES.load(std::sync::atomic::Ordering::Relaxed) {""", """pub fn frame() {
    if WANT_FRAMES.load(std::sync::atomic::Ordering::Relaxed) {
        if let Ok(mut g) = LAST_FRAME.try_lock() {
            *g = Some(Instant::now());
        }"""),
("""if settings || (chat_shown && crate::scroll::FRAMES.load(std::sync::atomic::Ordering::Relaxed) == 0) { 16 } else if chat_shown { 100 } else { 150 }""",
 """if settings || chat_shown { 16 } else { 150 }"""),
])
print("ok")
