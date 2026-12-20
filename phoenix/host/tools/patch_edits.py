import os
os.chdir(r'C:/Users/Public/evi-phoenix/evi_core/src')
p = 'logger.rs'
s = open(p, encoding='utf-8').read()


def rep(a, b):
    global s
    assert a in s, a[:80]
    s = s.replace(a, b, 1)


# ---- settings -----------------------------------------------------------------------------------
rep('''static IGNORE_OWN_DELETES: AtomicBool''', '''static KEEP_DELETED: AtomicBool = AtomicBool::new(true);
static LOG_EDITS: AtomicBool = AtomicBool::new(true);
static IGNORE_OWN_DELETES: AtomicBool''')
rep('''    IGNORE_OWN_DELETES.store(opt("ignoreOwnDeletes", true), Ordering::Relaxed);''', '''    KEEP_DELETED.store(opt("keepDeleted", true), Ordering::Relaxed);
    LOG_EDITS.store(opt("logEdits", true), Ordering::Relaxed);
    IGNORE_OWN_DELETES.store(opt("ignoreOwnDeletes", true), Ordering::Relaxed);''')
rep('''/// How many messages are kept; the chat watcher (uia.rs) only looks when there are some''',
    '''/// How many messages are marked (kept deleted or with edits); the chat watcher (uia.rs) only looks when there are some''')

# ---- state --------------------------------------------------------------------------------------
rep('''#[derive(Default)]
struct State {
    me: Option<String>,
    /// message id -> (author id, is a bot), for messages that arrived while Phoenix ran
    authors: HashMap<String, (String, bool)>,
    order: VecDeque<String>,
    kept: HashMap<String, Kept>,
}''', '''/// A message that arrived while Phoenix ran
struct Seen {
    author: String,
    bot: bool,
    /// What it says now (to keep as a previous version when it's edited)
    content: Option<String>,
    /// When that version was written, as Discord shows times
    at: String,
}

#[derive(Default)]
struct State {
    me: Option<String>,
    authors: HashMap<String, Seen>,
    order: VecDeque<String>,
    kept: HashMap<String, Kept>,
    /// message id -> its previous versions, oldest first: (when written, what it said)
    edits: HashMap<String, Vec<(String, String)>>,
}

impl State {
    fn recount(&self) {
        KEPT.store(self.kept.len() + self.edits.len(), Ordering::Relaxed);
    }
}

/// A message that arrived: who wrote it and what it says
fn record(id: String, author: String, bot: bool, content: Option<String>, at: String) {
    state(|s| {
        if s.authors.insert(id.clone(), Seen { author, bot, content, at }).is_none() {
            s.order.push_back(id);
        }
        while s.order.len() > AUTHORS_MAX {
            if let Some(old) = s.order.pop_front() {
                s.authors.remove(&old);
                if s.edits.remove(&old).is_some() {
                    s.recount();
                }
            }
        }
    });
}

/// An edit: what the message said before becomes a previous version. Only for messages seen
/// arriving, whose text is known.
fn edited(id: &str, content: String, at: Option<String>) {
    if !ENABLED.load(Ordering::Relaxed) || !LOG_EDITS.load(Ordering::Relaxed) {
        return;
    }
    state(|s| {
        let me = s.me.clone();
        let Some(seen) = s.authors.get_mut(id) else { return };
        let ignored = seen.bot && IGNORE_BOTS.load(Ordering::Relaxed) || me.as_deref() == Some(seen.author.as_str()) && IGNORE_SELF.load(Ordering::Relaxed);
        let Some(old) = seen.content.replace(content.clone()) else { return };
        if old == content {
            return;
        }
        let when = std::mem::replace(&mut seen.at, at.unwrap_or_else(now_label));
        if ignored {
            return;
        }
        let versions = s.edits.entry(id.to_string()).or_default();
        versions.push((when, old));
        if versions.len() > 20 {
            versions.remove(0);
        }
        s.recount();
        log(&format!("message logger: kept an edit of {id}"));
    });
}

/// The messages to mark in the chat: kept deleted ones and ones with previous versions
pub fn watched() -> Vec<String> {
    let g = STATE.lock().unwrap();
    g.as_ref().map_or(Vec::new(), |s| s.kept.keys().chain(s.edits.keys().filter(|k| !s.kept.contains_key(*k))).cloned().collect())
}

/// What Message Logger knows about a message
pub struct Entry {
    /// When it was deleted, if it was
    pub deleted: Option<String>,
    /// Its previous versions, oldest first: (when written, what it said)
    pub edits: Vec<(String, String)>,
}

pub fn entry(id: &str) -> Option<Entry> {
    let g = STATE.lock().unwrap();
    let s = g.as_ref()?;
    let deleted = s.kept.get(id).map(|k| k.at.clone());
    let edits = s.edits.get(id).cloned().unwrap_or_default();
    (deleted.is_some() || !edits.is_empty()).then_some(Entry { deleted, edits })
}''')

rep('''    state(|s| {
        let Some((author, bot)) = s.authors.get(id) else { return true };
        let mine = s.me.as_deref() == Some(author.as_str());
        !(mine && (IGNORE_OWN_DELETES.load(Ordering::Relaxed) || IGNORE_SELF.load(Ordering::Relaxed)) || *bot && IGNORE_BOTS.load(Ordering::Relaxed))
    })''', '''    if !KEEP_DELETED.load(Ordering::Relaxed) {
        return false;
    }
    state(|s| {
        let Some(seen) = s.authors.get(id) else { return true };
        let mine = s.me.as_deref() == Some(seen.author.as_str());
        !(mine && (IGNORE_OWN_DELETES.load(Ordering::Relaxed) || IGNORE_SELF.load(Ordering::Relaxed)) || seen.bot && IGNORE_BOTS.load(Ordering::Relaxed))
    })''')

rep('''        s.kept.insert(id.to_string(), Kept { channel: channel.to_string(), at });
        KEPT.store(s.kept.len(), Ordering::Relaxed);''', '''        s.kept.insert(id.to_string(), Kept { channel: channel.to_string(), at });
        s.recount();''')

# ---- diagnostics: no more payload dumps (they'd put messages in the log) -------------------------
rep('''/// How many unpacked chunks have been described in the log, to show the stream's shape
static DESCRIBED: AtomicUsize = AtomicUsize::new(0);

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn on_bytes(buf: &mut [u8]) {
    if DESCRIBED.fetch_add(1, Ordering::Relaxed) < 12 {
        log(&format!("message logger: unpacked {} bytes: {}", buf.len(), hex(&buf[..buf.len().min(40)])));
    }
    if find(&buf[..buf.len().min(128)], b"MESSAGE_DELETE").is_some() {
        log(&format!("message logger: a delete arrived ({} bytes): {}", buf.len(), hex(&buf[..buf.len().min(160)])));
    }
''', '''fn on_bytes(buf: &mut [u8]) {
''')

# ---- ETF ----------------------------------------------------------------------------------------
rep('''    if ![&b"MESSAGE_DELETE"[..], b"MESSAGE_CREATE", b"READY"]''', '''    if ![&b"MESSAGE_DELETE"[..], b"MESSAGE_CREATE", b"MESSAGE_UPDATE", b"READY"]''')
rep('''                let bot = author.and_then(|a| a.get("bot")).is_some_and(|b| b.truthy());
                state(|s| {
                    s.authors.insert(id.clone(), (by, bot));
                    s.order.push_back(id);
                    while s.order.len() > AUTHORS_MAX {
                        if let Some(old) = s.order.pop_front() {
                            s.authors.remove(&old);
                        }
                    }
                });
            }
        }''', '''                let bot = author.and_then(|a| a.get("bot")).is_some_and(|b| b.truthy());
                let content = d.get("content").and_then(|c| c.key()).map(String::from);
                let at = d.get("timestamp").and_then(|c| c.key()).map_or_else(now_label, time_label);
                record(id, by, bot, content, at);
            }
        }
        "MESSAGE_UPDATE" => {
            if let (Some(id), Some(content)) = (d.get("id").and_then(|i| i.id()), d.get("content").and_then(|c| c.key())) {
                edited(&id, content.to_string(), d.get("edited_timestamp").and_then(|c| c.key()).map(time_label));
            }
        }''')

# ---- JSON ---------------------------------------------------------------------------------------
rep('''                    if let (Some(id), Some(author)) = (id, author) {
                        state(|s| {
                            s.authors.insert(id.to_string(), (author.to_string(), bot));
                            s.order.push_back(id.to_string());
                            while s.order.len() > AUTHORS_MAX {
                                if let Some(old) = s.order.pop_front() {
                                    s.authors.remove(&old);
                                }
                            }
                        });
                    }
                }
            }''', '''                    if let (Some(id), Some(author)) = (id, author) {
                        let content = d.get("content").and_then(|v| v.as_str()).map(String::from);
                        let at = d.get("timestamp").and_then(|v| v.as_str()).map_or_else(now_label, time_label);
                        record(id.to_string(), author.to_string(), bot, content, at);
                    }
                }
            }
            b"MESSAGE_UPDATE" => {
                if let Some((d, _, _)) = payload_d(buf, name_end) {
                    if let (Some(id), Some(content)) = (d.get("id").and_then(|v| v.as_str()), d.get("content").and_then(|v| v.as_str())) {
                        edited(id, content.to_string(), d.get("edited_timestamp").and_then(|v| v.as_str()).map(time_label));
                    }
                }
            }''')

# ---- times --------------------------------------------------------------------------------------
rep('''/// The time now as Discord's English UI shows it: "1:05 AM"
fn now_label() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let h = t.wHour % 12;
    format!("{}:{:02} {}", if h == 0 { 12 } else { h }, t.wMinute, if t.wHour < 12 { "AM" } else { "PM" })
}''', '''/// Minutes past midnight as Discord's English UI shows them: "1:05 AM"
fn clock(minutes: i32) -> String {
    let m = minutes.rem_euclid(1440);
    let (h24, min) = (m / 60, m % 60);
    let h = h24 % 12;
    format!("{}:{:02} {}", if h == 0 { 12 } else { h }, min, if h24 < 12 { "AM" } else { "PM" })
}

/// The time now, as Discord shows it
fn now_label() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    clock(t.wHour as i32 * 60 + t.wMinute as i32)
}

/// A gateway timestamp ("2026-12-13T01:39:12.345000+00:00", UTC) in local time, as Discord shows it
fn time_label(iso: &str) -> String {
    let num = |r: std::ops::Range<usize>| iso.get(r).and_then(|v| v.parse::<i32>().ok());
    let (Some(h), Some(m)) = (num(11..13), num(14..16)) else { return now_label() };
    // Local minus UTC, now (only the clock time is shown, so the date part doesn't matter)
    let (l, u) = unsafe { (windows::Win32::System::SystemInformation::GetLocalTime(), windows::Win32::System::SystemInformation::GetSystemTime()) };
    let offset = (l.wHour as i32 * 60 + l.wMinute as i32) - (u.wHour as i32 * 60 + u.wMinute as i32);
    clock(h * 60 + m + offset)
}''')

# ---- drawing ------------------------------------------------------------------------------------
i = s.index('/// A kept message on screen')
j = s.index('#[cfg(test)]')
s = s[:i] + r'''/// A marked message on screen, in window CSS px
pub struct Mark {
    pub id: String,
    pub row: Rect,
    /// The message text's box (as wide as the message) and its text, when it has text
    pub content: Option<(Rect, String)>,
    /// When it was deleted, if it was
    pub deleted: Option<String>,
    /// Its previous versions, oldest first: (when written, what it said)
    pub edits: Vec<(String, String)>,
}

impl Ui {
    /// Marks messages in the chat like Evi's Message Logger: a deleted one is tinted with Discord's
    /// danger red at 8% with a red bar at its left and "Deleted 1:05 AM" after its text; an edited one
    /// shows its previous versions in a card while the mouse is over it. `clip` is the chat list;
    /// `mouse` is in window CSS px.
    pub fn logger_marks(&mut self, marks: &[Mark], clip: Rect, mouse: Option<(f32, f32)>, dt: f32) {
        self.dt = dt;
        self.animating = false;
        self.p.clip(clip);
        for m in marks.iter().filter(|m| m.deleted.is_some()) {
            self.p.fill(m.row, 0.0, self.c.danger.alpha(0.08));
            self.p.fill(Rect::new(m.row.x, m.row.y, 2.0, m.row.h), 0.0, self.c.danger);
            let label = format!("Deleted {}", m.deleted.as_deref().unwrap_or_default());
            let s = ts(12.0, 500, self.c.critical, 16.0);
            let w = self.p.measure(&label, &s).ceil();
            let (x, y) = self.logger_after_text(m, w);
            self.p.text(&label, x, y, w + 2.0, &s, false);
        }
        self.p.unclip();
        let hovered = mouse.filter(|&(x, y)| clip.contains(x, y)).and_then(|(x, y)| marks.iter().find(|m| !m.edits.is_empty() && m.row.contains(x, y)));
        for m in marks.iter().filter(|m| !m.edits.is_empty()) {
            let on = hovered.is_some_and(|h| h.id == m.id);
            let t = self.ease(&format!("ml:card:{}", m.id), on as u8 as f32, if on { 0.15 } else { 0.1 });
            if t > 0.001 {
                self.logger_card(m, clip, t);
            }
        }
    }

    /// Where "Deleted …" goes: right after the message's last line of text, as Discord places
    /// "(edited)" (the text is measured in Discord's own font, as Phoenix lays it out)
    fn logger_after_text(&self, m: &Mark, w: f32) -> (f32, f32) {
        if let Some((r, text)) = m.content.as_ref() {
            let text = text.trim_end();
            if !text.is_empty() {
                let body = ts(16.0, 400, self.c.default, 22.0);
                let (layout, _, _) = self.p.layout(text, &body, r.w, true);
                let n = text.encode_utf16().count() as u32;
                let (mut px, mut py) = (0f32, 0f32);
                let mut hm = windows::Win32::Graphics::DirectWrite::DWRITE_HIT_TEST_METRICS::default();
                unsafe {
                    let _ = layout.HitTestTextPosition(n.saturating_sub(1), true, &mut px, &mut py, &mut hm);
                }
                let mut x = r.x + px + 6.0;
                if !m.edits.is_empty() {
                    // After Phoenix's own "(edited)"
                    x += self.p.measure("(edited)", &ts(10.0, 400, self.c.muted, 16.0)) + 4.0;
                }
                return (x.min(r.right() - w), r.y + hm.top + 4.0);
            }
        }
        (m.row.right() - 16.0 - w, m.row.bottom() - 20.0)
    }

    /// The previous versions of an edited message, in a card above it (below when there's no room),
    /// scaling 95% -> 100% from the edge nearest the message and fading, like Discord's popouts
    fn logger_card(&mut self, m: &Mark, clip: Rect, t: f32) {
        use windows::Foundation::Numerics::Matrix3x2;
        let anchor = m.content.as_ref().map_or(m.row.x + 72.0, |(r, _)| r.x);
        let w = 440f32.min(clip.right() - anchor - 16.0).max(220.0);
        let pad = 12.0;
        let caption = ts(12.0, 500, self.c.muted, 16.0);
        let time_s = ts(12.0, 400, self.c.muted, 20.0);
        let body = ts(14.0, 400, self.c.default, 20.0);
        let versions: Vec<&(String, String)> = m.edits.iter().rev().take(5).rev().collect();
        let time_w = versions.iter().map(|(at, _)| self.p.measure(at, &time_s)).fold(0.0, f32::max).ceil() + 8.0;
        let text_w = (w - 2.0 * pad - time_w).max(40.0);
        let layouts: Vec<_> = versions.iter().map(|(_, c)| self.p.layout(c.trim_end(), &body, text_w, true)).collect();
        let h = pad + 16.0 + 6.0 + layouts.iter().map(|(_, _, lh)| lh.max(20.0)).sum::<f32>() + 4.0 * (layouts.len() as f32 - 1.0).max(0.0) + pad;
        let above = m.row.y - 4.0 - h >= clip.y + 4.0;
        let y = if above { m.row.y - 4.0 - h } else { m.row.bottom() + 4.0 };
        let x = anchor.min(clip.right() - w - 8.0).max(clip.x + 8.0);
        let r = Rect::new(x, y, w, h);
        let s = 0.95 + 0.05 * t;
        let (cx, cy) = (r.x + r.w / 2.0, if above { r.bottom() } else { r.y });
        self.p.set_transform(&Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: cx - s * cx, M32: cy - s * cy });
        unsafe {
            self.p.ctx.PushLayer(
                &windows::Win32::Graphics::Direct2D::D2D1_LAYER_PARAMETERS1 {
                    contentBounds: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F { left: r.x - 8.0, top: r.y - 8.0, right: r.right() + 8.0, bottom: r.bottom() + 16.0 },
                    opacity: t,
                    maskTransform: Matrix3x2::identity(),
                    ..Default::default()
                },
                None,
            );
        }
        // Discord's shadow-high, softly (as Evi's menus)
        for i in 0..6 {
            let f = i as f32;
            self.p.fill(Rect::new(r.x - f, r.y - f + 6.0, r.w + 2.0 * f, r.h + 2.0 * f), 8.0 + f, crate::paint::Colour([0.0, 0.0, 0.0, 0.05]));
        }
        self.p.fill(r, 8.0, self.c.popout);
        self.p.stroke(r, 8.0, 1.0, self.c.popout_border);
        self.p.text("Edited from", x + pad, y + pad, w - 2.0 * pad, &caption, false);
        let mut ty = y + pad + 16.0 + 6.0;
        for ((at, _), (layout, _, lh)) in versions.iter().zip(&layouts) {
            self.p.text(at, x + pad, ty, time_w, &time_s, false);
            self.p.draw_layout(layout, x + pad + time_w, ty, self.c.default);
            ty += lh.max(20.0) + 4.0;
        }
        unsafe { self.p.ctx.PopLayer() };
        self.p.set_transform(&Matrix3x2::identity());
    }
}

''' + s[j:]
open(p, 'w', encoding='utf-8').write(s)

# ---- uia.rs: message rows plus their text ---------------------------------------------------------
p = 'uia.rs'
s = open(p, encoding='utf-8').read()
rep('''/// Message Logger's kept messages on screen: (window, [(row in client px, when deleted)], the chat
/// list's rect to clip to)
pub static MARKS: Mutex<Option<(isize, Vec<(RECT, String)>, RECT)>> = Mutex::new(None);

pub fn marks() -> Option<(isize, Vec<(RECT, String)>, RECT)> {''', '''/// A message Message Logger marks, on screen, in client px
#[derive(Clone, Debug, PartialEq)]
pub struct ChatMark {
    pub id: String,
    pub row: RECT,
    /// The message text's box and its text, when it has text
    pub content: Option<(RECT, String)>,
}

/// Message Logger's marked messages on screen: (window, messages, the chat list's rect to clip to)
pub static MARKS: Mutex<Option<(isize, Vec<ChatMark>, RECT)>> = Mutex::new(None);

pub fn marks() -> Option<(isize, Vec<ChatMark>, RECT)> {''')
rep('''    unsafe fn chat_marks(&self, hwnd: HWND, chat: &mut Chat, kept: &[(String, String, String)]) -> windows::core::Result<(Vec<(RECT, String)>, RECT)> {
        let req = self.a.CreateCacheRequest()?;
        req.AddProperty(UIA_AutomationIdPropertyId)?;
        req.AddProperty(UIA_BoundingRectanglePropertyId)?;''', '''    unsafe fn chat_marks(&self, hwnd: HWND, chat: &mut Chat, ids: &[String]) -> windows::core::Result<(Vec<ChatMark>, RECT)> {
        let req = self.a.CreateCacheRequest()?;
        req.AddProperty(UIA_AutomationIdPropertyId)?;
        req.AddProperty(UIA_BoundingRectanglePropertyId)?;
        req.AddProperty(UIA_NamePropertyId)?;
        let client = |r: RECT| {
            let mut tl = POINT { x: r.left, y: r.top };
            let mut br = POINT { x: r.right, y: r.bottom };
            let _ = ScreenToClient(hwnd, &mut tl);
            let _ = ScreenToClient(hwnd, &mut br);
            RECT { left: tl.x, top: tl.y, right: br.x, bottom: br.y }
        };''')
rep('''            let id = e.CachedAutomationId()?.to_string();
            let Some(rest) = id.strip_prefix("chat-messages-") else { continue };
            seen_any = true;
            let Some(msg) = rest.rsplit('-').next() else { continue };
            if let Some((_, _, at)) = kept.iter().find(|(k, _, _)| k == msg) {
                let r = e.CachedBoundingRectangle()?;
                let mut tl = POINT { x: r.left, y: r.top };
                let mut br = POINT { x: r.right, y: r.bottom };
                let _ = ScreenToClient(hwnd, &mut tl);
                let _ = ScreenToClient(hwnd, &mut br);
                out.push((RECT { left: tl.x, top: tl.y, right: br.x, bottom: br.y }, at.clone()));
            }''', '''            let id = e.CachedAutomationId()?.to_string();
            // A message's text group follows its row (it's inside it)
            if let Some(msg) = id.strip_prefix("message-content-") {
                if let Some(last) = out.last_mut().filter(|m: &&mut ChatMark| m.id == msg && m.content.is_none()) {
                    last.content = Some((client(e.CachedBoundingRectangle()?), e.CachedName()?.to_string()));
                }
                continue;
            }
            let Some(rest) = id.strip_prefix("chat-messages-") else { continue };
            seen_any = true;
            let Some(msg) = rest.rsplit('-').next() else { continue };
            if ids.iter().any(|k| k == msg) {
                out.push(ChatMark { id: msg.to_string(), row: client(e.CachedBoundingRectangle()?), content: None });
            }''')
rep('''        let mut tl = POINT { x: clip.left, y: clip.top };
        let mut br = POINT { x: clip.right, y: clip.bottom };
        let _ = ScreenToClient(hwnd, &mut tl);
        let _ = ScreenToClient(hwnd, &mut br);
        Ok((out, RECT { left: tl.x, top: tl.y, right: br.x, bottom: br.y }))''', '''        Ok((out, client(clip)))''')
rep('''            // Message Logger: kept messages in the chat, while settings isn't covering it
            let kept = if crate::logger::KEPT.load(std::sync::atomic::Ordering::Relaxed) > 0 { crate::logger::kept() } else { Vec::new() };''', '''            // Message Logger: marked messages in the chat, while settings isn't covering it
            let kept = if crate::logger::KEPT.load(std::sync::atomic::Ordering::Relaxed) > 0 { crate::logger::watched() } else { Vec::new() };''')
open(p, 'w', encoding='utf-8').write(s)

# ---- render.rs: build the marks, the mouse for edit cards ----------------------------------------
p = 'render.rs'
s = open(p, encoding='utf-8').read()
rep('''                if let Some((h, rows, clip)) = &marks {
                    let css = |r: &windows::Win32::Foundation::RECT| Rect::new(r.left as f32 / scale, r.top as f32 / scale, (r.right - r.left) as f32 / scale, (r.bottom - r.top) as f32 / scale);
                    let list: Vec<crate::logger::Mark> = rows.iter().map(|(r, at)| crate::logger::Mark { row: css(r), at: at.clone() }).collect();
                    ui.logger_marks(&list, css(clip));
                    shown_on = Some(*h);
                }''', '''                let mut hover_rows = Vec::new();
                if let Some((h, rows, clip)) = &marks {
                    let css = |r: &windows::Win32::Foundation::RECT| Rect::new(r.left as f32 / scale, r.top as f32 / scale, (r.right - r.left) as f32 / scale, (r.bottom - r.top) as f32 / scale);
                    let list: Vec<crate::logger::Mark> = rows
                        .iter()
                        .filter_map(|m| {
                            let e = crate::logger::entry(&m.id)?;
                            if !e.edits.is_empty() {
                                hover_rows.push(m.row);
                            }
                            Some(crate::logger::Mark { id: m.id.clone(), row: css(&m.row), content: m.content.as_ref().map(|(r, t)| (css(r), t.clone())), deleted: e.deleted, edits: e.edits })
                        })
                        .collect();
                    // The mouse, for edited messages' cards (marks never take it: Phoenix keeps it)
                    let mut p = POINT::default();
                    let mouse = (GetCursorPos(&mut p).is_ok() && ScreenToClient(HWND(*h as _), &mut p).as_bool()).then(|| (p.x as f32 / scale, p.y as f32 / scale));
                    ui.logger_marks(&list, css(clip), mouse, dt);
                    shown_on = Some(*h);
                }
                *HOVER_ROWS.lock().unwrap() = hover_rows;''')
rep('''unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let orig: WNDPROC = std::mem::transmute(ORIG_PROC.load(Ordering::SeqCst));
    let pane = PANE.try_lock().ok().and_then(|g| *g);''', '''unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let orig: WNDPROC = std::mem::transmute(ORIG_PROC.load(Ordering::SeqCst));
    let pane = PANE.try_lock().ok().and_then(|g| *g);
    if pane.is_none() && (msg == WM_MOUSEMOVE || msg == MOUSE_LEFT) {
        // Over the chat: redraw when the mouse moves onto or off an edited message (its card)
        if let Ok(rows) = HOVER_ROWS.try_lock() {
            if !rows.is_empty() || HOVER_LAST.load(Ordering::Relaxed) >= 0 {
                let over = if msg == WM_MOUSEMOVE {
                    let (x, y) = lparam_point(lp);
                    rows.iter().position(|r| x >= r.left && x < r.right && y >= r.top && y < r.bottom).map_or(-1, |i| i as isize)
                } else {
                    -1
                };
                if msg == WM_MOUSEMOVE && !rows.is_empty() {
                    let mut tme = windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT>() as u32,
                        dwFlags: windows::Win32::UI::Input::KeyboardAndMouse::TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = windows::Win32::UI::Input::KeyboardAndMouse::TrackMouseEvent(&mut tme);
                }
                if HOVER_LAST.swap(over, Ordering::Relaxed) != over {
                    wake();
                }
            }
        }
    }''')
rep('''static HAND: AtomicBool = AtomicBool::new(false);''', '''static HAND: AtomicBool = AtomicBool::new(false);
/// Edited messages on screen (client px), and which one the mouse is over (-1 for none)
static HOVER_ROWS: Mutex<Vec<windows::Win32::Foundation::RECT>> = Mutex::new(Vec::new());
static HOVER_LAST: AtomicIsize = AtomicIsize::new(-1);''')
open(p, 'w', encoding='utf-8').write(s)
print('ok')
