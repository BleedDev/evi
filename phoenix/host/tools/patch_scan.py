r"""Each frame reads the chat list's items and their message groups in one batched call (ids and rows
of every message on screen), so a marked message has its mark in the frame it scrolls in. A marked
message's text box is looked up once, then only its rect is read. The finder only (re)finds the
list (first time, other channel)."""
import pathlib, sys
p = pathlib.Path(r"C:\Users\Public\evi-phoenix\evi_core\src\uia.rs")
s = p.read_text(encoding="utf-8")
a = s.index("/// The finder: searches the chat list for marked messages")
b = s.index("/// What the last search found: the settings page title")
s = s[:a] + r'''/// The finder: finds the chat list (a full search, ~10 ms) when there's none yet or the chat changed
/// channel, in the background so the per-frame reads never wait for it
fn start_finder() {
    std::thread::spawn(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(uia) = Uia::new() else { return };
        let mut chat = Chat::default();
        loop {
            let want = CHAT_WANT.lock().unwrap().clone();
            let have = TRACKED.lock().unwrap().as_ref().map(|t| t.0);
            match want {
                Some((h, ids)) if have != Some(h) => {
                    chat.list = None;
                    match uia.chat_marks(HWND(h as _), &mut chat, &ids) {
                        Ok(_) => {
                            if let Some(list) = chat.list.clone() {
                                *TRACKED.lock().unwrap() = Some(Tracked(h, list, Vec::new()));
                                crate::render::wake();
                            }
                        }
                        Err(_) => chat = Chat::default(),
                    }
                }
                Some(_) => {}
                None => *TRACKED.lock().unwrap() = None,
            }
            let looking = want.is_some() && TRACKED.lock().unwrap().is_none();
            std::thread::sleep(Duration::from_millis(if looking { 8 } else { 30 }));
        }
    });
}

/// What the per-frame read needs (made once)
struct FastChat {
    /// Each item with its children (the message group carries the message's id and row)
    items: IUIAutomationCacheRequest,
    all: IUIAutomationCondition,
    text: IUIAutomationCacheRequest,
    /// Marked messages' text boxes: id -> (element, text)
    content: std::collections::HashMap<String, (IUIAutomationElement, String)>,
}

impl FastChat {
    unsafe fn new(uia: &Uia) -> windows::core::Result<FastChat> {
        let items = uia.a.CreateCacheRequest()?;
        items.AddProperty(UIA_AutomationIdPropertyId)?;
        items.AddProperty(UIA_BoundingRectanglePropertyId)?;
        items.SetTreeScope(TreeScope(TreeScope_Element.0 | TreeScope_Children.0))?;
        let text = uia.a.CreateCacheRequest()?;
        text.AddProperty(UIA_NamePropertyId)?;
        Ok(FastChat { items, all: uia.a.CreateTrueCondition()?, text, content: Default::default() })
    }
}

/// The marked messages on screen now, from one batched read of the list's items (no search): every
/// message's id and row, so one that just scrolled in is there in this frame
unsafe fn fast_marks(hwnd: HWND, uia: &Uia, fast: &mut FastChat, kept: &[String]) -> windows::core::Result<(Vec<ChatMark>, RECT)> {
    let client = |r: RECT| {
        let mut tl = POINT { x: r.left, y: r.top };
        let mut br = POINT { x: r.right, y: r.bottom };
        let _ = ScreenToClient(hwnd, &mut tl);
        let _ = ScreenToClient(hwnd, &mut br);
        RECT { left: tl.x, top: tl.y, right: br.x, bottom: br.y }
    };
    let Some(list) = TRACKED.lock().unwrap().as_ref().filter(|t| t.0 == hwnd.0 as isize).map(|t| t.1.clone()) else {
        return Ok((Vec::new(), RECT::default()));
    };
    let stale = || *TRACKED.lock().unwrap() = None;
    let clip = match list.CurrentBoundingRectangle() {
        Ok(r) => client(r),
        Err(e) => {
            stale();
            return Err(e);
        }
    };
    let items = list.FindAllBuildCache(TreeScope_Children, &fast.all, &fast.items)?;
    let mut out = Vec::new();
    let mut seen_any = false;
    for i in 0..items.Length()? {
        let Ok(kids) = items.GetElement(i)?.GetCachedChildren() else { continue };
        for j in 0..kids.Length()? {
            let k = kids.GetElement(j)?;
            let id = k.CachedAutomationId()?.to_string();
            let Some(rest) = id.strip_prefix("chat-messages-") else { continue };
            seen_any = true;
            let Some(msg) = rest.rsplit('-').next() else { continue };
            if !kept.iter().any(|x| x == msg) {
                continue;
            }
            let row = k.CachedBoundingRectangle()?;
            if row.right <= row.left || row.bottom <= row.top {
                continue;
            }
            // Its text box: found once (inside the row), then only its rect is read
            let mut content = None;
            for _ in 0..2 {
                if !fast.content.contains_key(msg) {
                    let cond = uia.a.CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from(BSTR::from(format!("message-content-{msg}"))))?;
                    if let Ok(e) = k.FindFirstBuildCache(TreeScope_Descendants, &cond, &fast.text) {
                        let text = e.CachedName().map(|n| n.to_string()).unwrap_or_default();
                        fast.content.insert(msg.to_string(), (e, text));
                    } else {
                        break;
                    }
                }
                let (e, text) = &fast.content[msg];
                match e.CurrentBoundingRectangle() {
                    Ok(r) => {
                        content = Some((client(r), text.clone()));
                        break;
                    }
                    // Phoenix made it again (an edit, a re-render): look it up again
                    Err(_) => {
                        fast.content.remove(msg);
                    }
                }
            }
            out.push(ChatMark { id: msg.to_string(), row: client(row), content });
        }
    }
    if !seen_any {
        // Another channel's list, or none: the finder looks again
        stale();
    }
    if fast.content.len() > 256 {
        fast.content.retain(|id, _| out.iter().any(|m| m.id == *id));
    }
    Ok((out, clip))
}

''' + s[b:]

def rep(x, y):
    global s
    if s.count(x) != 1:
        sys.exit("miss: " + x[:70])
    s = s.replace(x, y)
rep("""                    let r = fast_marks(w);""", """                    let r = match fast.as_mut() {
                        Some(f) => fast_marks(w, &uia, f, &kept),
                        None => Ok((Vec::new(), RECT::default())),
                    };""")
rep("""        start_finder();
        let mut last_err = String::new();""", """        start_finder();
        let mut fast = FastChat::new(&uia).ok();
        let mut last_err = String::new();""")
p.write_text(s, encoding="utf-8")
print("ok")
