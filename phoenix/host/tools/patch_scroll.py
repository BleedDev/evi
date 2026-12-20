r"""Chat marks move with the chat in the frame Phoenix moves its text (scroll.rs)."""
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
("""    /// A direction that doesn't scroll""", """    /// Answers in a row whose step didn't fit the one learned (3 and the new one is taken)
    misses: u8,
    /// A direction that doesn't scroll"""),
("""State { turns: Vec::new(), per_notch: None, edge: 0.0, base: None, loaded: false }""", """State { turns: Vec::new(), per_notch: None, misses: 0, edge: 0.0, base: None, loaded: false }"""),
("""                    let fits = s.per_notch.map_or(true, |p| (k - p).abs() <= p.abs() * 0.25);
                    if fits || s.per_notch.is_none() {""", """                    let fits = s.per_notch.map_or(true, |p| (k - p).abs() <= p.abs() * 0.25);
                    s.misses = if fits { 0 } else { s.misses + 1 };
                    if fits || s.misses >= 3 {
                        s.misses = 0;"""),
])

edit("lib.rs", [("mod render;\n", "mod render;\nmod scroll;\n")])

edit("comp.rs", [
("""static ORIG_REMOVE_ALL: AtomicUsize = AtomicUsize::new(0);""", """static ORIG_REMOVE_ALL: AtomicUsize = AtomicUsize::new(0);
static ORIG_PRESENT: AtomicUsize = AtomicUsize::new(0);
static ORIG_PRESENT1: AtomicUsize = AtomicUsize::new(0);
/// Evi's own swap chains (raw), so their Presents aren't counted as Phoenix's
static EVI_CHAINS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
static PRESENT_THREAD_LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// One of Phoenix's frames went out: counted for chat marks (scroll.rs), which redraw with it
unsafe fn phoenix_presented(this: *mut c_void) {
    if EVI_CHAINS.lock().unwrap().contains(&(this as usize)) {
        return;
    }
    crate::scroll::FRAMES.fetch_add(1, Ordering::SeqCst);
    if !PRESENT_THREAD_LOGGED.swap(true, Ordering::Relaxed) {
        log(&format!("composition: Phoenix presents on thread {}", windows::Win32::System::Threading::GetCurrentThreadId()));
    }
    if crate::scroll::moving() {
        crate::render::wake();
    }
}

unsafe extern "system" fn present(this: *mut c_void, sync: u32, flags: u32) -> HRESULT {
    let orig: unsafe extern "system" fn(*mut c_void, u32, u32) -> HRESULT = std::mem::transmute(ORIG_PRESENT.load(Ordering::SeqCst));
    // Counted before it goes out: Phoenix laid this frame out already, and input after it is the next one's
    phoenix_presented(this);
    orig(this, sync, flags)
}

unsafe extern "system" fn present1(this: *mut c_void, sync: u32, flags: u32, params: *const c_void) -> HRESULT {
    let orig: unsafe extern "system" fn(*mut c_void, u32, u32, *const c_void) -> HRESULT = std::mem::transmute(ORIG_PRESENT1.load(Ordering::SeqCst));
    phoenix_presented(this);
    orig(this, sync, flags, params)
}"""),
("""    let swapchain = factory.CreateSwapChainForComposition(&d3d, &desc, None).map_err(|e| e.to_string())?;
""", """    let swapchain = factory.CreateSwapChainForComposition(&d3d, &desc, None).map_err(|e| e.to_string())?;
    // Swap chains share a vtable: Phoenix's Presents come through here too (IDXGISwapChain::Present
    // is slot 8, IDXGISwapChain1::Present1 slot 22)
    EVI_CHAINS.lock().unwrap().push(swapchain.as_raw() as usize);
    hook_vtable(swapchain.as_raw(), 8, present as usize, &ORIG_PRESENT);
    hook_vtable(swapchain.as_raw(), 22, present1 as usize, &ORIG_PRESENT1);
"""),
])

edit("uia.rs", [
("""                (Some(w), false) => match uia.chat_marks(w, &mut chat, &kept) {
                    Ok((rows, clip)) if !rows.is_empty() => Some((w.0 as isize, rows, clip)),
                    Ok(_) => None,""", """                (Some(w), false) => match {
                    let f0 = crate::scroll::FRAMES.load(std::sync::atomic::Ordering::SeqCst);
                    let r = uia.chat_marks(w, &mut chat, &kept);
                    (r, f0, crate::scroll::FRAMES.load(std::sync::atomic::Ordering::SeqCst))
                } {
                    // A wheel turn came while reading: unclear if this shows it, keep the last answer
                    (Ok((rows, _)), f0, f1) if !rows.is_empty() && !crate::scroll::answer(f0, f1, &rows) => MARKS.lock().unwrap().clone(),
                    (Ok((rows, clip)), _, _) if !rows.is_empty() => Some((w.0 as isize, rows, clip)),
                    (Ok(_), _, _) => {
                        crate::scroll::clear();
                        None
                    }"""),
("""                    Err(_) => {
                        chat = Chat::default();
                        None
                    }
                },
                _ => None,
            };""", """                    (Err(_), _, _) => {
                        chat = Chat::default();
                        crate::scroll::clear();
                        None
                    }
                },
                _ => {
                    crate::scroll::clear();
                    None
                }
            };"""),
])

edit("render.rs", [
("""    if pane.is_none() && (msg == WM_MOUSEMOVE || msg == MOUSE_LEFT) {""", """    // A wheel turn over the chat while plugins mark messages in it: their marks move with it
    if pane.is_none() && msg == WM_MOUSEWHEEL && wp.0 & 0x000c == 0 {
        if let Some(clip) = uia::MARKS.try_lock().ok().and_then(|g| g.as_ref().filter(|m| m.0 == hwnd.0 as isize).map(|m| m.2)) {
            let mut p = POINT { x: lparam_point(lp).0, y: lparam_point(lp).1 };
            let _ = ScreenToClient(hwnd, &mut p);
            if p.x >= clip.left && p.x < clip.right && p.y >= clip.top && p.y < clip.bottom {
                crate::scroll::wheel(((wp.0 >> 16) & 0xffff) as i16);
            }
        }
    }
    if pane.is_none() && (msg == WM_MOUSEMOVE || msg == MOUSE_LEFT) {"""),
("""                if let Some((h, rows, clip)) = &marks {
                    let css = |r: &windows::Win32::Foundation::RECT| Rect::new(r.left as f32 / scale, r.top as f32 / scale, (r.right - r.left) as f32 / scale, (r.bottom - r.top) as f32 / scale);
                    let list: Vec<crate::plugins::ChatMessage> = rows
                        .iter()
                        .map(|m| {
                            hover_rows.push(m.row);""", """                if let Some((h, rows, clip)) = &marks {
                    // Where the chat has scrolled to on screen since UI Automation's answer
                    let dy = crate::scroll::shift();
                    let css = |r: &windows::Win32::Foundation::RECT| Rect::new(r.left as f32 / scale, (r.top + dy) as f32 / scale, (r.right - r.left) as f32 / scale, (r.bottom - r.top) as f32 / scale);
                    let list: Vec<crate::plugins::ChatMessage> = rows
                        .iter()
                        .map(|m| {
                            hover_rows.push(windows::Win32::Foundation::RECT { top: m.row.top + dy, bottom: m.row.bottom + dy, ..m.row });"""),
("""                    crate::plugins::draw_chat(&mut ui, &list, css(clip), mouse);""", """                    let clip = Rect::new(clip.left as f32 / scale, clip.top as f32 / scale, (clip.right - clip.left) as f32 / scale, (clip.bottom - clip.top) as f32 / scale);
                    crate::plugins::draw_chat(&mut ui, &list, clip, mouse);"""),
])
print("ok")
