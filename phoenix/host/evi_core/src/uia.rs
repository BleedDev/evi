//! Which Evi page is open in Phoenix's settings, and where its content pane is, read from
//! Phoenix's own accessibility tree (AccessKit, exposed through UI Automation) on a background
//! thread. Phoenix's UI thread never waits on this thread, and this thread never holds a lock the
//! UI thread wants, so reading the tree from inside Phoenix can't deadlock it.

pub(crate) mod controls;
pub(crate) mod header;
pub(crate) mod people;

use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{BSTR, VARIANT};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindow, GetWindowThreadProcessId, IsWindowVisible, GW_OWNER,
};

/// Evi's rows, as Phoenix titles their pages, and Evi's page ids.
/// Evi's file dialogs open now (`Dialog`): while one is, the Evi page stays drawn
static DIALOGS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Held while one of Evi's Windows file dialogs is open over Phoenix
pub struct Dialog;

impl Dialog {
    pub fn open() -> Dialog {
        DIALOGS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Dialog
    }
}

impl Drop for Dialog {
    fn drop(&mut self) {
        DIALOGS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

pub const PAGES: [(&str, &str); 5] =
    [("Plugins", "plugins"), ("Themes", "themes"), ("General", "general"), ("Advanced", "advanced"), ("Developers", "developers")];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Open {
    pub hwnd: isize,
    pub page: &'static str,
    /// The content pane, in the window's client pixels
    pub pane: RECT,
    /// The settings window around it, in client pixels
    pub frame: RECT,
}

pub static OPEN: Mutex<Option<Open>> = Mutex::new(None);
static ROWS_LOGS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// A message Message Logger marks, on screen, in client px
#[derive(Clone, Debug, PartialEq)]
pub struct ChatMark {
    pub id: String,
    pub row: RECT,
    /// The message text's box and its text, when it has text
    pub content: Option<(RECT, String)>,
}

/// Message Logger's marked messages on screen: (window, messages, the chat list's rect to clip to)
pub static MARKS: Mutex<Option<(isize, Vec<ChatMark>, RECT)>> = Mutex::new(None);

pub fn marks() -> Option<(isize, Vec<ChatMark>, RECT)> {
    MARKS.lock().unwrap().clone()
}

/// Which of Phoenix's frames MARKS was read from (written and read under MARKS' lock)
static MARKS_FRAME: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The marks and the frame they're for
pub fn marks_at() -> (Option<(isize, Vec<ChatMark>, RECT)>, u64) {
    let g = MARKS.lock().unwrap();
    (g.clone(), MARKS_FRAME.load(std::sync::atomic::Ordering::SeqCst))
}

/// When the marks were last read on Phoenix's thread (then the reader thread leaves the chat alone)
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

/// Request fresh row bounds for chat marks or a moving list.
pub fn chat_wanted() -> bool {
    WANT_FRAMES.load(std::sync::atomic::Ordering::Relaxed) || people::tracking()
}

/// Marks are on screen and read with each frame (Phoenix's thread: never waits on the lock)
pub fn marks_shown() -> bool {
    WANT_FRAMES.load(std::sync::atomic::Ordering::Relaxed) && MARKS.try_lock().map_or(true, |g| g.is_some())
}
pub static MAIN: Mutex<Option<isize>> = Mutex::new(None);

pub fn open() -> Option<Open> {
    *OPEN.lock().unwrap()
}

/// The settings content pane and window (client px): the same on every page, Phoenix's and Evi's,
/// so it's known from whatever page settings opens on. (window, pane, frame)
static LAST_PANE: Mutex<Option<(isize, RECT, RECT)>> = Mutex::new(None);
/// The window's client size LAST_PANE was seen at
static LAST_SIZE: Mutex<(i32, i32)> = Mutex::new((0, 0));
/// A press left of the pane while settings is open: (window, client x, y), for the reader to look at
static PRESSED: Mutex<Option<(isize, i32, i32)>> = Mutex::new(None);
pub(crate) fn wake_gestures() {
    PRESSED_CV.notify_one();
}

static PRESSED_CV: std::sync::Condvar = std::sync::Condvar::new();
/// Plugins mark chat messages and the chat is showing: read them after each of Phoenix's frames
static WANT_FRAMES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Phoenix presented a frame since the reader last looked
static FRAME_SEEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// One of Phoenix's frames went out (on Phoenix's thread: never waits)
pub fn frame() {
    people::laid_out();
    if WANT_FRAMES.load(std::sync::atomic::Ordering::Relaxed) {
        if let Ok(mut g) = LAST_FRAME.try_lock() {
            *g = Some(Instant::now());
        }
        FRAME_SEEN.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Ok(g) = PRESSED.try_lock() {
            drop(g);
        }
        PRESSED_CV.notify_one();
    }
}
/// Evi's rows in settings' sidebar, read while settings is open: (window, its client size, each
/// row's rect in client px and its page). A press on one opens its page right there on Phoenix's
/// thread, without asking UI Automation, which answers late while Phoenix is busy (up to 400 ms on
/// 2026-12-17, with Phoenix's own page underneath showing all that time)
static ROWS: Mutex<Option<(isize, (i32, i32), Vec<(RECT, &'static str)>)>> = Mutex::new(None);

/// Phoenix itself said it's showing one of its own pages (`phoenix_shows`): no Evi page until UI
/// Automation catches up, whatever its older reads say (it reads Phoenix's tree late)
static PHOENIX_OWN: Mutex<Option<Instant>> = Mutex::new(None);
/// Phoenix names each settings page it shows (lib.rs's header hook is in): Evi shows exactly that
/// page, when Phoenix switches, and never guesses from a press. A press goes down ~100 ms before
/// Phoenix switches (on the button coming up), sometimes onto another row: Evi's guess then showed
/// one page and Phoenix's word another (2026-12-20, the user clicking quickly)
static FOLLOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The page Phoenix last named while settings is open: Some(None) for one of its own pages
static PHOENIX_PAGE: Mutex<Option<Option<&'static str>>> = Mutex::new(None);

/// Phoenix's main window, once found
pub fn main_hwnd() -> Option<isize> {
    MAIN.try_lock().ok().and_then(|g| *g)
}

/// lib.rs: the header hook is in, so Phoenix's word decides which page shows
pub fn follow_phoenix() {
    FOLLOW.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// An Evi row pressed where it was known (page, when): Phoenix rebuilds the header of the page it's
/// leaving right after the press (~25 ms), then the new one's (~120 ms): the old page's word
/// doesn't bring it back meanwhile
static KNOWN_PRESS: Mutex<Option<(&'static str, Instant)>> = Mutex::new(None);
const PRESS_WAITS: Duration = Duration::from_millis(400);

/// How long Phoenix's word stands against UI Automation's reads
const PHOENIX_SAYS_FOR: Duration = Duration::from_millis(800);

/// Phoenix built settings' header for a page (lib.rs's hook, on its UI thread, before the frame
/// showing it): `row` is the Evi row's name for one of Evi's pages, None for one of Phoenix's. The
/// Evi page shows (or goes) at once, in the same frame as Phoenix's switch
pub fn phoenix_shows(row: Option<&'static str>) {
    let page = row.and_then(|r| PAGES.iter().find(|p| p.0 == r).map(|p| p.1));
    if FOLLOW.load(std::sync::atomic::Ordering::SeqCst) {
        *PHOENIX_PAGE.lock().unwrap() = Some(page);
        *PENDING.lock().unwrap() = None;
        let Some(h) = MAIN.try_lock().ok().and_then(|g| *g) else { return };
        let before = OPEN.lock().unwrap().clone();
        let now = page.and_then(|page| pane_now(HWND(h as _)).map(|(pane, frame)| Open { hwnd: h, page, pane, frame }));
        // (pane not known yet: the reader puts it up as soon as it reads the pane)
        if page.is_some() && now.is_none() {
            return;
        }
        if before.as_ref().map(|o| o.page) != page {
            *OPEN.lock().unwrap() = now;
            if page.is_none() {
                crate::comp::off_with_phoenix(h);
            }
            crate::log(&format!("pages: Phoenix shows {}", page.unwrap_or("one of its own pages")));
            crate::render::wake();
        }
        return;
    }
    {
        let mut k = KNOWN_PRESS.lock().unwrap();
        match *k {
            Some((p, _)) if page == Some(p) => *k = None,
            Some((p, t)) if t.elapsed() < PRESS_WAITS => {
                crate::log(&format!("pages: Phoenix named {} while {p} was pressed; {p} stays", page.unwrap_or("one of its own pages")));
                return;
            }
            Some(_) => *k = None,
            None => {}
        }
    }
    let Some(h) = MAIN.try_lock().ok().and_then(|g| *g) else { return };
    let before = OPEN.try_lock().ok().and_then(|g| *g);
    match page {
        Some(page) => {
            let Some((pane, frame)) = pane_now(HWND(h as _)) else { return };
            *PHOENIX_OWN.lock().unwrap() = None;
            *PENDING.lock().unwrap() = Some((page, Instant::now(), pane, frame));
            *OPEN.lock().unwrap() = Some(Open { hwnd: h, page, pane, frame });
        }
        None => {
            *PHOENIX_OWN.lock().unwrap() = Some(Instant::now());
            *PENDING.lock().unwrap() = None;
            *OPEN.lock().unwrap() = None;
        }
    }
    if before.map(|o| o.page) != page {
        crate::log(&format!("pages: Phoenix shows {}", page.unwrap_or("one of its own pages")));
        crate::render::wake();
    }
}

/// The sidebar scrolled (a wheel turn left of the pane): Evi's rows are read again
pub fn sidebar_wheel(hwnd: isize, x: i32, y: i32) {
    let mut p = POINT { x, y };
    let _ = unsafe { ScreenToClient(HWND(hwnd as _), &mut p) };
    if let Some((h, pane, _)) = LAST_PANE.try_lock().ok().and_then(|g| *g) {
        if h == hwnd && p.x < pane.left {
            if let Ok(mut g) = ROWS.try_lock() {
                *g = None;
            }
        }
    }
}

/// A page a press on its row opened (and its pane, client px), until UI Automation sees Phoenix on it too
static PENDING: Mutex<Option<(&'static str, Instant, RECT, RECT)>> = Mutex::new(None);

fn client_size(hwnd: HWND) -> (i32, i32) {
    let mut c = RECT::default();
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut c) };
    (c.right, c.bottom)
}

/// Evi's pane and the settings window (client px), as last seen at this window size
fn pane_now(hwnd: HWND) -> Option<(RECT, RECT)> {
    if *LAST_SIZE.lock().unwrap() != client_size(hwnd) {
        return None;
    }
    LAST_PANE.lock().unwrap().filter(|p| p.0 == hwnd.0 as isize).map(|p| (p.1, p.2))
}

/// Settings is open but its page title isn't in Phoenix's tree yet: which page shows is unknown
static UNTITLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// How long a pressed row's page stands without UI Automation agreeing (while the title is
/// missing, it stands until the title shows)
const PENDING_FOR: Duration = Duration::from_millis(600);

/// A press in Phoenix's window (client px), on its UI thread. Left of the settings pane it may be one
/// of Evi's sidebar rows: the reader thread asks what's under it at once, and opens that Evi page
/// without waiting to see Phoenix's title change (Advanced's page underneath, Experiments, showed
/// meanwhile). Nothing here waits: the press goes on to Phoenix as usual.
pub fn press(hwnd: isize, x: i32, _y: i32) {
    if FOLLOW.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    if let Some((h, pane, frame)) = LAST_PANE.try_lock().ok().and_then(|g| *g) {
        if h == hwnd && x >= pane.left {
            return;
        }
        // One of Evi's rows where it was last read: its page now
        let size = client_size(HWND(hwnd as _));
        let row = ROWS.try_lock().ok().and_then(|g| {
            g.as_ref().filter(|r| r.0 == hwnd && r.1 == size).and_then(|r| r.2.iter().find(|(rc, _)| x >= rc.left && x < rc.right && _y >= rc.top && _y < rc.bottom).map(|(_, p)| *p))
        });
        if let (Some(page), true) = (row, h == hwnd && *LAST_SIZE.lock().unwrap() == size) {
            *PHOENIX_OWN.lock().unwrap() = None;
            *KNOWN_PRESS.lock().unwrap() = Some((page, Instant::now()));
            *PENDING.lock().unwrap() = Some((page, Instant::now(), pane, frame));
            *OPEN.lock().unwrap() = Some(Open { hwnd, page, pane, frame });
            crate::render::wake();
            crate::log(&format!("pages: {page} pressed, open at once (its row was known)"));
            return;
        }
    }
    if let Ok(mut g) = PRESSED.try_lock() {
        *g = Some((hwnd, x, _y));
        PRESSED_CV.notify_one();
    }
}

fn main_window() -> Option<HWND> {
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> BOOL {
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let mut cls = [0u16; 64];
        let n = GetClassNameW(h, &mut cls);
        if pid == GetCurrentProcessId()
            && IsWindowVisible(h).as_bool()
            && GetWindow(h, GW_OWNER).map_or(true, |o| o.0.is_null())
            && String::from_utf16_lossy(&cls[..n.max(0) as usize]) == "Zed::Window"
        {
            *(lp.0 as *mut Option<HWND>) = Some(h);
            return false.into();
        }
        true.into()
    }
    let mut out = None;
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

struct Uia {
    a: IUIAutomation,
    title: IUIAutomationCondition,
    close: IUIAutomationCondition,
    window: IUIAutomationCondition,
    walker: IUIAutomationTreeWalker,
}

impl Uia {
    unsafe fn new() -> windows::core::Result<Uia> {
        let a: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
        let id = |s: &str| a.CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from(BSTR::from(s)));
        Ok(Uia {
            title: id("settings-page-title")?,
            close: id("user-settings-close")?,
            window: a.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_WindowControlTypeId.0))?,
            walker: a.RawViewWalker()?,
            a,
        })
    }

    /// (settings is open, the Evi page open in it). The elements found last time are asked first
    /// (two quick property reads); the tree is only searched again when they're gone.
    unsafe fn read(&self, hwnd: HWND, cache: &mut Cache) -> windows::core::Result<(bool, Option<Open>)> {
        cache.polls += 1;
        // Every 10th read searches afresh anyway, in case a remembered element outlives its page
        if cache.polls % 10 == 0 {
            cache.found = None;
        }
        if let Some(c) = cache.found.as_ref() {
            if let Ok(name) = c.title.CurrentName() {
                let name = name.to_string();
                if name == c.name {
                    if let Ok(r) = c.pane.CurrentBoundingRectangle() {
                        remember_pane(hwnd, r, c.frame);
                        return Ok((true, c.page.and_then(|page| open_at(hwnd, page, r, c.frame))));
                    }
                }
            }
            cache.found = None;
        }
        if cache.root.is_none() {
            cache.root = Some(self.a.ElementFromHandle(hwnd)?);
        }
        let root = cache.root.as_ref().unwrap();
        // Settings is a window inside Phoenix's: only it is searched, never the chat
        let settings = match root.FindFirst(TreeScope_Children, &self.window) {
            Ok(s) => s,
            Err(e) if e.code().0 as u32 == windows::Win32::UI::Accessibility::UIA_E_ELEMENTNOTAVAILABLE => {
                cache.root = None;
                return Err(e);
            }
            Err(_) => return Ok((false, None)),
        };
        // The pane (after the close button) first: it's known as soon as settings is, so a press on
        // one of Evi's rows opens its page at once. The page title comes later: right after
        // settings opens, Phoenix's tree had settings without its title for up to 4 s (2026-12-16),
        // and a press then waited all that time, with the borrowed staff page showing
        let Ok(close) = settings.FindFirst(TreeScope_Children, &self.close) else { return Ok((true, None)) };
        let pane = self.walker.GetNextSiblingElement(&close)?;
        let r = pane.CurrentBoundingRectangle()?;
        let frame = settings.CurrentBoundingRectangle()?;
        remember_pane(hwnd, r, frame);
        let Ok(title) = settings.FindFirst(TreeScope_Children, &self.title) else {
            UNTITLED.store(true, std::sync::atomic::Ordering::Relaxed);
            return Ok((true, None));
        };
        UNTITLED.store(false, std::sync::atomic::Ordering::Relaxed);
        let name = title.CurrentName()?.to_string();
        let page = PAGES.iter().find(|(n, _)| *n == name).map(|p| p.1);
        cache.found = Some(Found { frame, title, pane, name, page });
        Ok((true, page.and_then(|page| open_at(hwnd, page, r, frame))))
    }
}

/// The chat's message list, found once and asked again each look while it's alive
#[derive(Default)]
struct Chat {
    root: Option<IUIAutomationElement>,
    list: Option<IUIAutomationElement>,
}

impl Uia {
    /// Kept messages on screen: each one's row (client px) and when it was deleted, and the list's rect
    unsafe fn chat_marks(&self, hwnd: HWND, chat: &mut Chat, ids: &[String]) -> windows::core::Result<(Vec<ChatMark>, RECT, Vec<TrackedRow>)> {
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
        };
        let groups = self.a.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_GroupControlTypeId.0))?;
        if chat.list.is_none() {
            if chat.root.is_none() {
                chat.root = Some(self.a.ElementFromHandle(hwnd)?);
            }
            let all = chat.root.as_ref().unwrap().FindAllBuildCache(TreeScope_Descendants, &groups, &req)?;
            for i in 0..all.Length()? {
                let e = all.GetElement(i)?;
                if e.CachedAutomationId()?.to_string().starts_with("chat-messages-") {
                    // message group -> its list item -> the list
                    let item = self.walker.GetParentElement(&e)?;
                    chat.list = Some(self.walker.GetParentElement(&item)?);
                    break;
                }
            }
        }
        let Some(list) = chat.list.as_ref() else { return Ok((Vec::new(), RECT::default(), Vec::new())) };
        let clip = match list.CurrentBoundingRectangle() {
            Ok(r) => r,
            Err(e) => {
                chat.list = None;
                return Err(e);
            }
        };
        let all = list.FindAllBuildCache(TreeScope_Descendants, &groups, &req)?;
        let mut out = Vec::new();
        let mut els: Vec<TrackedRow> = Vec::new();
        let mut seen_any = false;
        for i in 0..all.Length()? {
            let e = all.GetElement(i)?;
            let id = e.CachedAutomationId()?.to_string();
            // A message's text group follows its row (it's inside it)
            if let Some(msg) = id.strip_prefix("message-content-") {
                if let Some(last) = out.last_mut().filter(|m: &&mut ChatMark| m.id == msg && m.content.is_none()) {
                    let text = e.CachedName()?.to_string();
                    last.content = Some((client(e.CachedBoundingRectangle()?), text.clone()));
                    if let Some(t) = els.last_mut() {
                        t.content = Some((e.clone(), text));
                    }
                }
                continue;
            }
            let Some(rest) = id.strip_prefix("chat-messages-") else { continue };
            seen_any = true;
            let Some(msg) = rest.rsplit('-').next() else { continue };
            if ids.iter().any(|k| k == msg) {
                out.push(ChatMark { id: msg.to_string(), row: client(e.CachedBoundingRectangle()?), content: None });
                els.push(TrackedRow { id: msg.to_string(), row: e.clone(), content: None });
            }
        }
        if !seen_any {
            // Another channel's list, or none: look again next time
            chat.list = None;
        }
        Ok((out, client(clip), els))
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

/// The finder: finds the chat list (a full search, ~10 ms) when there's none yet or the chat changed
/// channel, in the background so the per-frame reads never wait for it
fn start_finder() {
    std::thread::spawn(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(uia) = Uia::new() else { return };
        let mut chat = Chat::default();
        loop {
            let want = CHAT_WANT.lock().unwrap().clone();
            let have = TRACKED.lock().unwrap().as_ref().map(|t| t.0);
            match want.as_ref().map(|(h, ids)| (*h, ids)) {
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

/// The open chat's channel id and whether it's a DM, for plugins' `here`
static HERE: Mutex<Option<(String, Option<bool>)>> = Mutex::new(None);
/// The user panel's texts (display name, status, username: the account Phoenix shows), for `me`
/// when several are signed in
static ACCOUNT: Mutex<Vec<String>> = Mutex::new(Vec::new());
static HERE_STARTED: std::sync::Once = std::sync::Once::new();

/// The channel open in Phoenix's main window, and whether it's a DM (Home is selected in the server
/// rail; None when the rail wasn't read). None when no chat is open (or it has no messages). It's
/// read twice a second in the background, starting the first time a plugin asks; asking never waits.
pub fn here() -> Option<(String, Option<bool>)> {
    HERE_STARTED.call_once(start_here);
    HERE.lock().unwrap().clone()
}

/// The texts on Phoenix's user panel (who you're signed in as there), read with `here`
pub fn account_texts() -> Vec<String> {
    HERE_STARTED.call_once(start_here);
    ACCOUNT.lock().unwrap().clone()
}

// Unit tests must never start a background reader of a real window.
#[cfg(test)]
pub(crate) fn fixture_panel(name: Option<&str>, channel: Option<(&str, bool)>) {
    HERE_STARTED.call_once(|| {});
    *HERE.lock().unwrap() = channel.map(|(id, dm)| (id.to_owned(), Some(dm)));
    *ACCOUNT.lock().unwrap() = name.into_iter().map(str::to_owned).collect();
    crate::discord::refresh_panel();
}

fn update_account(names: Vec<String>) {
    // Settings can cover the panel. Keep the last account until we see another.
    if names.is_empty() {
        return;
    }
    let mut panel = ACCOUNT.lock().unwrap();
    if *panel != names {
        *panel = names;
        drop(panel);
        crate::discord::refresh_panel();
        people::invalidate();
    }
}

/// The channel id in a chat list's messages ("chat-messages-<channel>-<message>")
unsafe fn channel_in(list: &IUIAutomationElement, groups: &IUIAutomationCondition, req: &IUIAutomationCacheRequest) -> Option<String> {
    let all = list.FindAllBuildCache(TreeScope_Descendants, groups, req).ok()?;
    for i in 0..all.Length().ok()? {
        let id = all.GetElement(i).ok()?.CachedAutomationId().ok()?.to_string();
        if let Some(rest) = id.strip_prefix("chat-messages-") {
            let ch = rest.split('-').next().unwrap_or("");
            if !ch.is_empty() && ch.bytes().all(|b| b.is_ascii_digit()) {
                return Some(ch.to_string());
            }
        }
    }
    None
}

/// What the rail and user panel say: (Home selected, the account panel's texts)
struct Around {
    find: IUIAutomationCondition,
    any: IUIAutomationCondition,
    req: IUIAutomationCacheRequest,
}

impl Around {
    unsafe fn new(uia: &Uia) -> windows::core::Result<Around> {
        let home = uia.a.CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from(BSTR::from("rail-home")))?;
        let account = uia.a.CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from(BSTR::from("user-panel-account")))?;
        let find = uia.a.CreateOrCondition(&home, &account)?;
        let req = uia.a.CreateCacheRequest()?;
        req.AddProperty(UIA_AutomationIdPropertyId)?;
        req.AddProperty(UIA_NamePropertyId)?;
        req.AddProperty(UIA_SelectionItemIsSelectedPropertyId)?;
        Ok(Around { find, any: uia.a.CreateTrueCondition()?, req })
    }

    unsafe fn read(&self, root: &IUIAutomationElement) -> (Option<bool>, Vec<String>) {
        let (mut home, mut names) = (None, Vec::new());
        let Ok(all) = root.FindAllBuildCache(TreeScope_Descendants, &self.find, &self.req) else { return (home, names) };
        for i in 0..all.Length().unwrap_or(0) {
            let Ok(e) = all.GetElement(i) else { continue };
            match e.CachedAutomationId().map(|s| s.to_string()).unwrap_or_default().as_str() {
                "rail-home" => {
                    home = e.GetCachedPropertyValue(UIA_SelectionItemIsSelectedPropertyId).ok().and_then(|v| bool::try_from(&v).ok());
                }
                // The button's own name is a label ("Toggle account and status"); its texts are the account's
                "user-panel-account" => {
                    if let Ok(texts) = e.FindAllBuildCache(TreeScope_Descendants, &self.any, &self.req) {
                        for j in 0..texts.Length().unwrap_or(0) {
                            if let Some(t) = texts.GetElement(j).ok().and_then(|t| t.CachedName().ok()).map(|s| s.to_string()).filter(|s| !s.is_empty()) {
                                names.push(t);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        (home, names)
    }
}

fn start_here() {
    let _ = std::thread::Builder::new().name("evi here".into()).spawn(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(uia) = Uia::new() else { return };
        let Ok(groups) = uia.a.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_GroupControlTypeId.0)) else { return };
        let Ok(req) = uia.a.CreateCacheRequest() else { return };
        let _ = req.AddProperty(UIA_AutomationIdPropertyId);
        let Ok(around) = Around::new(&uia) else { return };
        let mut chat = Chat::default();
        let mut searched: Option<Instant> = None;
        let mut looked: Option<(Instant, Option<String>)> = None;
        let mut home = None;
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let window = if crate::plugins::any() { *MAIN.lock().unwrap() } else { None };
            let Some(h) = window else {
                *HERE.lock().unwrap() = None;
                looked = None;
                continue;
            };
            // The list found last time is asked first (a few ms); the window is only searched again
            // (~10 ms) when it's gone, at most every 2 s
            let mut now = chat.list.as_ref().and_then(|l| channel_in(l, &groups, &req));
            if now.is_none() && searched.map_or(true, |t| t.elapsed() >= Duration::from_secs(2)) {
                searched = Some(Instant::now());
                chat.list = None;
                if uia.chat_marks(HWND(h as _), &mut chat, &[]).is_err() {
                    chat = Chat::default();
                }
                now = chat.list.as_ref().and_then(|l| channel_in(l, &groups, &req));
            }
            // The rail and user panel (a search of the whole window): when the channel changes, else
            // every 10 s
            let stale = looked.as_ref().map_or(true, |(t, ch)| *ch != now || t.elapsed() >= Duration::from_secs(10));
            if stale {
                looked = Some((Instant::now(), now.clone()));
                if let Ok(root) = uia.a.ElementFromHandle(HWND(h as _)) {
                    let (sel, names) = around.read(&root);
                    home = sel;
                    update_account(names);
                }
            }
            *HERE.lock().unwrap() = now.map(|c| (c, home));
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

/// What the last search found: the settings page title, the content pane, and the title's text
struct Found {
    /// The settings window's rect (screen px) when it was found
    frame: RECT,
    title: IUIAutomationElement,
    pane: IUIAutomationElement,
    name: String,
    page: Option<&'static str>,
}

#[derive(Default)]
struct Cache {
    root: Option<IUIAutomationElement>,
    found: Option<Found>,
    polls: u32,
}

unsafe fn to_client(hwnd: HWND, r: RECT) -> RECT {
    let mut tl = POINT { x: r.left, y: r.top };
    let mut br = POINT { x: r.right, y: r.bottom };
    let _ = ScreenToClient(hwnd, &mut tl);
    let _ = ScreenToClient(hwnd, &mut br);
    RECT { left: tl.x, top: tl.y, right: br.x, bottom: br.y }
}

/// The pane at full size (mid open or close it's smaller, and a press would lay the page out wrong)
/// The pane as last read (client px), to tell a pane at rest from one mid-animation
static LAST_READ: Mutex<Option<(i32, i32, i32, i32)>> = Mutex::new(None);

unsafe fn remember_pane(hwnd: HWND, r: RECT, frame: RECT) {
    let c = to_client(hwnd, r);
    let f = to_client(hwnd, frame);
    let mut client = RECT::default();
    let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut client);
    let size = (client.right, client.bottom);
    // At rest the pane reads the same twice running; mid-animation it doesn't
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
    if take && w >= 100 && c.bottom - c.top >= 100 {
        *g = Some((hwnd.0 as isize, c, f));
        *seen = size;
    }
}

impl Uia {
    /// Which of Evi's rows is at a point (client px), if any: the element there or one of its
    /// parents named like an Evi row, left of the pane. One hit test, not a search.
    /// A press landed on a sidebar row (any: Phoenix's or Evi's), as UI Automation names it
    unsafe fn is_row(&self, hwnd: HWND, x: i32, y: i32) -> bool {
        let mut pt = POINT { x, y };
        let _ = windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut pt);
        self.a.ElementFromPoint(pt).is_ok_and(|e| e.CurrentName().is_ok_and(|n| !n.is_empty()))
    }

    /// Evi's rows in settings' sidebar (left of the pane), client px: each as wide as the sidebar
    /// column and as tall as the element with its name, a little more (its text may be a child)
    unsafe fn evi_rows(&self, hwnd: HWND) -> windows::core::Result<Vec<(RECT, &'static str)>> {
        let Some((_, pane, frame)) = *LAST_PANE.lock().unwrap() else { return Ok(Vec::new()) };
        let root = self.a.ElementFromHandle(hwnd)?;
        let settings = root.FindFirst(TreeScope_Children, &self.window)?;
        let name = |s: &str| self.a.CreatePropertyCondition(UIA_NamePropertyId, &VARIANT::from(BSTR::from(s)));
        let mut cond = name(PAGES[0].0)?;
        for p in &PAGES[1..] {
            cond = self.a.CreateOrCondition(&cond, &name(p.0)?)?;
        }
        let req = self.a.CreateCacheRequest()?;
        req.AddProperty(UIA_NamePropertyId)?;
        req.AddProperty(UIA_BoundingRectanglePropertyId)?;
        let all = settings.FindAllBuildCache(TreeScope_Descendants, &cond, &req)?;
        let mut out: Vec<(RECT, &'static str)> = Vec::new();
        for i in 0..all.Length()? {
            let e = all.GetElement(i)?;
            let n = e.CachedName()?.to_string();
            let Some(page) = PAGES.iter().find(|p| p.0 == n).map(|p| p.1) else { continue };
            let r = to_client(hwnd, e.CachedBoundingRectangle()?);
            // Left of the pane only (the page title has the same name), and something to press
            if r.right > pane.left + 2 || r.right - r.left < 8 || r.bottom - r.top < 8 {
                continue;
            }
            let pad = (r.bottom - r.top) / 4;
            let row = RECT { left: frame.left.max(0), top: r.top - pad, right: pane.left, bottom: r.bottom + pad };
            match out.iter_mut().find(|(_, p)| *p == page) {
                // The row and its text both named: the row's (the bigger) rect
                Some(x) if (x.0.bottom - x.0.top) < (row.bottom - row.top) => x.0 = row,
                Some(_) => {}
                None => out.push((row, page)),
            }
        }
        // Two pages' rows can't overlap: the padding is trimmed where they meet
        out.sort_by_key(|(r, _)| r.top);
        for i in 1..out.len() {
            if out[i].0.top < out[i - 1].0.bottom {
                let mid = (out[i].0.top + out[i - 1].0.bottom) / 2;
                out[i - 1].0.bottom = mid;
                out[i].0.top = mid;
            }
        }
        Ok(out)
    }

    unsafe fn message_at(&self, hwnd: HWND, x: i32, y: i32) -> Option<(u64, u64)> {
        let mut pt = POINT { x, y };
        if !windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut pt).as_bool()
            || windows::Win32::UI::WindowsAndMessaging::WindowFromPoint(pt) != hwnd {
            return None;
        }
        let mut e = self.a.ElementFromPoint(pt).ok()?;
        for _ in 0..12 {
            if e.CurrentProcessId().ok()? as u32 != GetCurrentProcessId() { return None; }
            let id = e.CurrentAutomationId().ok()?.to_string();
            if let Some(rest) = id.strip_prefix("chat-messages-") {
                let (channel, message) = rest.split_once('-')?;
                return Some((channel.parse::<std::num::NonZeroU64>().ok()?.get(), message.parse::<std::num::NonZeroU64>().ok()?.get()));
            }
            e = self.walker.GetParentElement(&e).ok()?;
        }
        None
    }

    unsafe fn row_at(&self, hwnd: HWND, x: i32, y: i32) -> Option<&'static str> {
        let mut pt = POINT { x, y };
        let _ = windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut pt);
        let mut e = self.a.ElementFromPoint(pt).ok()?;
        for _ in 0..4 {
            if let Ok(name) = e.CurrentName() {
                let name = name.to_string();
                if let Some(page) = PAGES.iter().find(|p| p.0 == name).map(|p| p.1) {
                    return Some(page);
                }
            }
            e = self.walker.GetParentElement(&e).ok()?;
        }
        None
    }
}

/// The open Evi page with its pane, given the pane's screen rect
unsafe fn open_at(hwnd: HWND, page: &'static str, r: RECT, frame: RECT) -> Option<Open> {
    if r.right - r.left < 100 || r.bottom - r.top < 100 {
        return None;
    }
    Some(Open { hwnd: hwnd.0 as isize, page, pane: to_client(hwnd, r), frame: to_client(hwnd, frame) })
}

impl Uia {
}

pub fn start() {
    std::thread::spawn(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let uia = match Uia::new() {
            Ok(u) => u,
            Err(e) => return crate::log(&format!("pages: UI Automation unavailable: {e}")),
        };
        // Plugins find messages on screen and the open channel through it
        crate::host::able("chat", true);
        crate::host::able("here", true);
        for feature in ["compose", "mute", "ext.composer", "ext.voice"] { crate::host::able(feature, true); }
        let mut window: Option<HWND> = None;
        let mut cache = Cache::default();
        let mut toolbar = header::Tracker::default();
        start_finder();
        people::start();
        let mut fast = FastChat::new(&uia).ok();
        let mut last_err = String::new();
        let (mut reads, mut spent, mut worst) = (0u32, 0f64, 0f64);
        let mut last_on_screen: Option<Instant> = None;
        // How long the last chat read took: the reader rests at least twice that before the next
        let mut last_chat_read = Duration::ZERO;
        loop {
            let loop_start = Instant::now();
            if window.is_none() {
                window = main_window();
                if let Some(w) = window {
                    crate::log(&format!("pages: reading Phoenix window {:#x}", w.0 as usize));
                }
                *MAIN.lock().unwrap() = window.map(|w| w.0 as isize);
            }
            let (settings, now) = match window {
                Some(w) => match {
                    let t = std::time::Instant::now();
                    let r = crate::cost::time(&crate::cost::PAGE_READS, || uia.read(w, &mut cache));
                    let ms = t.elapsed().as_secs_f64() * 1000.0;
                    reads += 1;
                    spent += ms;
                    worst = worst.max(ms);
                    if reads == 300 {
                        crate::log(&format!("pages: finding the page takes {:.2} ms on average, {:.2} ms at worst", spent / 300.0, worst));
                        (reads, spent, worst) = (0, 0.0, 0.0);
                    }
                    r
                } {
                    Ok(o) => o,
                    Err(e) => {
                        let msg = e.to_string();
                        if msg != last_err {
                            crate::log(&format!("pages: couldn't read Phoenix's settings: {msg}"));
                            last_err = msg;
                        }
                        window = None;
                        cache = Cache::default();
                        (false, None)
                    }
                },
                None => (false, None),
            };
            toolbar.update(&uia, window.filter(|_| !settings));
            let front = window.filter(|w| !settings && *w == windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow());
            let origin=front.zip(crate::discord::confirmed()).zip(HERE.lock().ok().and_then(|h|h.clone()));
            if crate::plugins::services::gestures::dispatch(front.map(|w| w.0 as isize), |x, y| uia.message_at(front?, x, y)) {
                if let Some(((window,account),(channel,_)))=origin { controls::channel_actions(&uia,window,account,&channel); }
            }
            // Phoenix's panels solid while settings is open (not while one of Evi's file dialogs
            // hides settings from the tree: it's still open under it)
            if DIALOGS.load(std::sync::atomic::Ordering::SeqCst) == 0 {
                crate::colours::settings_open(settings);
            }
            if let Some((h, x, y)) = PRESSED.lock().unwrap().take() {
                if settings && window.is_some_and(|w| w.0 as isize == h) {
                    if let Some(page) = uia.row_at(HWND(h as _), x, y) {
                        match pane_now(HWND(h as _)) {
                            Some((pane, frame)) => {
                                *PENDING.lock().unwrap() = Some((page, Instant::now(), pane, frame));
                                crate::log(&format!("pages: {page} pressed, open at once"));
                            }
                            None => crate::log(&format!("pages: {page} pressed, its pane isn't known yet")),
                        }
                    } else if uia.is_row(HWND(h as _), x, y) {
                        // One of Phoenix's own rows: its page, not the Evi page still waiting on the title
                        *PENDING.lock().unwrap() = None;
                    }
                }
            }
            // Evi's rows, read once each time settings opens (or the sidebar scrolls)
            if !settings {
                *ROWS.lock().unwrap() = None;
            } else if let Some(w) = window.filter(|_| ROWS.lock().unwrap().is_none()) {
                match uia.evi_rows(w) {
                    Ok(rows) if !rows.is_empty() => {
                        if ROWS_LOGS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 6 {
                            let list: Vec<String> = rows.iter().map(|(r, p)| format!("{p} {:?}", (r.left, r.top, r.right, r.bottom))).collect();
                            crate::log(&format!("pages: Evi's rows at {}", list.join(", ")));
                        }
                        *ROWS.lock().unwrap() = Some((w.0 as isize, client_size(w), rows));
                    }
                    _ => {}
                }
            }
            // A pressed row's page stands until the tree shows Phoenix on it too (or a while passes)
            let now = {
                let mut p = PENDING.lock().unwrap();
                match *p {
                    Some((page, at, pane, frame)) if settings && (at.elapsed() < PENDING_FOR || (now.is_none() && UNTITLED.load(std::sync::atomic::Ordering::Relaxed))) && now.map_or(true, |o| o.page != page) => {
                        window.map(|w| Open { hwnd: w.0 as isize, page, pane, frame })
                    }
                    Some(_) => {
                        *p = None;
                        now
                    }
                    None => now,
                }
            };
            // Phoenix said it's on one of its own pages: an older read of an Evi page doesn't bring it back
            let now = {
                let mut own = PHOENIX_OWN.lock().unwrap();
                match *own {
                    Some(t) if !settings => {
                        let _ = t;
                        *own = None;
                        now
                    }
                    Some(t) if t.elapsed() < PHOENIX_SAYS_FOR => None,
                    Some(_) => {
                        if now.is_some() {
                            crate::log("pages: UI Automation still sees an Evi page after Phoenix said it left it; showing it");
                        }
                        *own = None;
                        now
                    }
                    None => now,
                }
            };
            // Phoenix named the page it shows (header hook): that page, not UI Automation's late read
            let now = match (FOLLOW.load(std::sync::atomic::Ordering::SeqCst) && settings, *PHOENIX_PAGE.lock().unwrap()) {
                (true, Some(page)) => page.and_then(|page| window.and_then(|w| pane_now(w).map(|(pane, frame)| Open { hwnd: w.0 as isize, page, pane, frame }))),
                _ => now,
            };
            if !settings {
                *PHOENIX_PAGE.lock().unwrap() = None;
            }
            // One of Evi's file dialogs is open over Phoenix: the page it was opened from stays
            let now = if now.is_none() && DIALOGS.load(std::sync::atomic::Ordering::SeqCst) > 0 { OPEN.lock().unwrap().clone() } else { now };
            let changed = {
                let mut g = OPEN.lock().unwrap();
                let changed = *g != now;
                *g = now;
                changed
            };
            if changed {
                match &now {
                    Some(o) => crate::log(&format!("pages: {} is open, pane {:?}", o.page, (o.pane.left, o.pane.top, o.pane.right, o.pane.bottom))),
                    None => crate::log("pages: no Evi page open"),
                }
                crate::render::wake();
            }
            // Plugins: chat messages they asked to have found, while settings isn't covering it
            let kept = if crate::plugins::any() && !crate::off("marks") { crate::plugins::watched() } else { Vec::new() };
            crate::cost::time(&crate::cost::LISTS, || {
                crate::tint::set(&if crate::plugins::any() { crate::plugins::tinted() } else { Vec::new() });
                crate::label::set(if crate::plugins::any() { crate::plugins::labels() } else { Vec::new() });
                crate::label::set_notes(if crate::plugins::any() { crate::plugins::notes() } else { Vec::new() });
            });
            let mut read_at = crate::scroll::FRAMES.load(std::sync::atomic::Ordering::SeqCst);
            *CHAT_WANT.lock().unwrap() = match (window, kept.is_empty() || settings) {
                (Some(w), false) => Some((w.0 as isize, kept.clone())),
                _ => None,
            };
            // Phoenix is drawing: its thread reads the marks with each frame
            let ui_reads = false;
            let marks = match (window, kept.is_empty() || settings || ui_reads) {
                (Some(_), true) if ui_reads && !kept.is_empty() && !settings => MARKS.lock().unwrap().clone(),
                (Some(w), false) => match {
                    let f0 = crate::scroll::FRAMES.load(std::sync::atomic::Ordering::SeqCst);
                    let t = Instant::now();
                    let r = crate::cost::time(&crate::cost::CHAT_READS, || match fast.as_mut() {
                        Some(f) => fast_marks(w, &uia, f, &kept),
                        None => Ok((Vec::new(), RECT::default())),
                    });
                    last_chat_read = t.elapsed();
                    crate::scroll::diag_read(t.elapsed().as_secs_f32() * 1000.0);
                    read_at = crate::scroll::FRAMES.load(std::sync::atomic::Ordering::SeqCst);
                    (r, f0, read_at)
                } {
                    // A wheel turn came while reading: unclear if this shows it, keep the last answer
                    (Ok((rows, _)), f0, f1) if !rows.is_empty() && !crate::scroll::answer(f0, f1, &rows) => MARKS.lock().unwrap().clone(),
                    (Ok((rows, clip)), _, _) if !rows.is_empty() => Some((w.0 as isize, rows, clip)),
                    (Ok(_), _, _) => {
                        crate::scroll::clear();
                        None
                    }
                    (Err(_), _, _) => {
                        crate::scroll::clear();
                        None
                    }
                },
                _ => {
                    crate::scroll::clear();
                    None
                }
            };
            // A kept message on screen (or a moment ago, so scrolling past doesn't flap)
            if marks.is_some() {
                last_on_screen = Some(Instant::now());
            }
            let on_screen = last_on_screen.is_some_and(|t| t.elapsed() < Duration::from_secs(1));
            let marks_changed = {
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
            }
            // Quick while settings is open, so an Evi page covers Phoenix's page underneath at once,
            // and while kept messages may be on screen, so their marks follow the chat's scrolling
            // Chat marks: read again as soon as Phoenix shows another frame (it only draws when
            // something changed), so they're where the messages are in it
            // Only while one is on screen: following every frame costs Phoenix (its accessibility
            // tree built and read each frame, its frames waiting on Evi's marks), and plugins keep
            // messages from every channel, so the list is rarely empty. Otherwise a look every 100 ms
            // finds one scrolling into view.
            let chat_shown = window.is_some() && !settings && !kept.is_empty() && on_screen;
            WANT_FRAMES.store(chat_shown, std::sync::atomic::Ordering::SeqCst);
            // At least twice the last chat read's time passes between reads (16 ms to 250 ms), even
            // while Phoenix draws nonstop: Phoenix answers each read itself, and reads back to back
            // left it little time to draw (a dragged stream at 10 fps)
            let rest = if chat_shown { (last_chat_read * 2).clamp(Duration::from_millis(16), Duration::from_millis(250)) } else { Duration::ZERO };
            let g = PRESSED.lock().unwrap();
            if g.is_none() && !FRAME_SEEN.swap(false, std::sync::atomic::Ordering::SeqCst) {
                let _ = PRESSED_CV.wait_timeout(g, Duration::from_millis(if settings || chat_shown { 16 } else if !kept.is_empty() && !settings { 100 } else { 150 }).max(rest));
                FRAME_SEEN.store(false, std::sync::atomic::Ordering::SeqCst);
            } else if g.is_none() {
                drop(g);
                let spent = loop_start.elapsed();
                if spent < rest {
                    std::thread::sleep(rest - spent);
                }
            }
        }
    });
}
