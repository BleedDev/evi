//! Evi's pop-ups over Discord, as the desktop app has them (ui/Announcements.tsx, ui/LiveToasts.tsx,
//! renderer/pulls.ts), drawn on Evi's layer (render.rs) whether settings are open or not:
//!
//! - Announcements from Evi's team: top and centre, one at a time, until closed. evi.rest says
//!   `announcements` on its event stream when one is sent or withdrawn; Evi also asks every half hour
//!   for a connection that missed it. Each shows once: what was seen is `announcementsSeen` in
//!   settings, the desktop app's own list, so one seen there doesn't show again here.
//! - A plugin evi.rest turned off on Phoenix (pulls.rs): "{name} was turned off by Evi", once per pull,
//!   for a plugin that was switched on. Told pulls are `phoenixPullNotices` in settings.
//! - A plugin that began to hide parts of Discord from streams or recordings (cover.rs): "{name} hides
//!   parts of Discord", once per plugin. Told ones are `phoenixCoverNotices` in settings.
//! - New notifications in the account's inbox (tabs/inbox.rs), in the corner for six seconds as they
//!   arrive, with "Pop up new notifications" (`liveToasts`). What was there when Evi started is old
//!   news; a batch of more than three is one "N new notifications".
//!
//! Corner pop-ups wait while the mouse is on them or Discord isn't the window in front. Only the cards
//! take the mouse (render.rs), so the chat around them works as ever.

pub(crate) mod pills;
#[cfg_attr(not(windows), path = "notices/system/absent.rs")]
pub(crate) mod system;

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::{lock, log};
use crate::paint::{self, Colour, Rect};
use crate::tabs::inbox::{kind_icon, parse_notes, Link, Note};
use crate::ui::{ts, Input, Ui};
pub(crate) use pills::status;

/// Bumped on each `announcements` event (stream.rs) and when the stream (re)connects
pub static ANNOUNCEMENTS_CHANGED: AtomicU64 = AtomicU64::new(0);
/// Bumped on each `notifications` event (this install's account's inbox changed) and on (re)connect
pub static INBOX_CHANGED: AtomicU64 = AtomicU64::new(0);
static STARTED: AtomicBool = AtomicBool::new(false);
/// How often Evi asks when the event stream says nothing (it may be down)
const EVERY: Duration = Duration::from_secs(30 * 60);
/// shared/announcements.ts
const MAX_TITLE: usize = 120;
const MAX_BODY: usize = 600;
const MAX_SEEN: usize = 100;
/// Corner pop-ups on screen at once (more wait their turn), and the batch that becomes one summary
const VISIBLE: usize = 3;
const BATCH: usize = 3;
/// How long a corner pop-up stays (its clock only runs while you could be reading it)
const TOAST_FOR: f32 = 6.0;
/// Waiting longer than this for evi.rest's first inbox answer: everything after it is news
const PRIME_AFTER: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, PartialEq)]
pub struct Announcement {
    pub id: i64,
    pub title: String,
    pub body: String,
    /// https only
    pub link: Option<String>,
    pub at: f64,
}

fn clean(v: Option<&Value>) -> String {
    v.and_then(Value::as_str).unwrap_or("").chars().filter(|c| !matches!(*c as u32, 0..=8 | 0x0b | 0x0c | 0x0e..=0x1f | 0x7f)).collect::<String>().trim().to_string()
}

/// evi.rest's list (GET /v1/announcements), as shared/announcements.ts reads it: anything malformed
/// is left out
pub fn parse_announcements(v: &Value) -> Vec<Announcement> {
    let Some(list) = v.get("announcements").and_then(Value::as_array) else { return Vec::new() };
    list.iter()
        .take(200)
        .filter_map(|a| {
            let id = a.get("id")?.as_i64()?;
            let at = a.get("at")?.as_f64().filter(|x| x.is_finite())?;
            let (title, body, link) = (clean(a.get("title")), clean(a.get("body")), clean(a.get("link")));
            if title.is_empty() || title.encode_utf16().count() > MAX_TITLE || body.encode_utf16().count() > MAX_BODY {
                return None;
            }
            let ok_link = link.strip_prefix("https://").is_some_and(|rest| (1..=2000).contains(&rest.chars().count()) && !rest.chars().any(char::is_whitespace));
            if !link.is_empty() && !ok_link {
                return None;
            }
            Some(Announcement { id, title, body, link: ok_link.then_some(link), at })
        })
        .collect()
}

/// What evi.rest last said, from the fetching thread; None until it has answered
#[derive(Default)]
struct Feed {
    announcements: Option<Vec<Announcement>>,
    notes: Option<Vec<Note>>,
}

static FEED: Mutex<Feed> = Mutex::new(Feed { announcements: None, notes: None });
static FEED_GEN: AtomicU64 = AtomicU64::new(0);

fn fetch_announcements() {
    match crate::net::api_request("GET", "/announcements", None) {
        Ok(v) => {
            lock(&FEED).announcements = Some(parse_announcements(&v));
            FEED_GEN.fetch_add(1, Ordering::SeqCst);
            crate::render::wake();
        }
        Err(e) => log(&format!("notices: couldn't ask evi.rest for announcements: {e}")),
    }
}

fn fetch_inbox() {
    let notes = match crate::net::api_request("GET", "/me/notifications", None) {
        Ok(v) => parse_notes(v.get("notifications")),
        // Not linked to an account, or offline: what it had stays, and a first answer counts as
        // nothing new (everything after it is)
        Err(_) => match lock(&FEED).notes.clone() {
            Some(n) => n,
            None => Vec::new(),
        },
    };
    lock(&FEED).notes = Some(notes);
    FEED_GEN.fetch_add(1, Ordering::SeqCst);
    crate::render::wake();
}

/// Asks evi.rest now, then every half hour and on each event, on a thread of its own
pub fn start() {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        let (mut a_seen, mut i_seen) = (ANNOUNCEMENTS_CHANGED.load(Ordering::SeqCst), INBOX_CHANGED.load(Ordering::SeqCst));
        fetch_announcements();
        fetch_inbox();
        loop {
            let t = Instant::now();
            while t.elapsed() < EVERY && ANNOUNCEMENTS_CHANGED.load(Ordering::SeqCst) == a_seen && INBOX_CHANGED.load(Ordering::SeqCst) == i_seen {
                std::thread::sleep(Duration::from_secs(1));
            }
            let (a, i) = (ANNOUNCEMENTS_CHANGED.load(Ordering::SeqCst), INBOX_CHANGED.load(Ordering::SeqCst));
            let timed_out = a == a_seen && i == i_seen;
            if i != i_seen || timed_out {
                fetch_inbox();
            }
            if a != a_seen || timed_out {
                // Every running Evi hears it in the same instant: spread over five seconds
                if a != a_seen {
                    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
                    std::thread::sleep(Duration::from_millis((nanos % 5000) as u64));
                }
                fetch_announcements();
            }
            (a_seen, i_seen) = (a, i);
        }
    });
}

// ---- on Evi's drawing thread ------------------------------------------------------------------

/// What a corner pop-up does when clicked
#[derive(Clone)]
enum Open {
    Note(Link),
    Inbox,
    Plugins,
    Consent,
}

#[derive(Clone)]
struct Toast {
    key: String,
    kind: &'static str,
    from: String,
    title: String,
    body: String,
    open: Open,
    /// Shown since (None while waiting its turn)
    shown: Option<Instant>,
    /// Seconds left on its clock
    left: f32,
    closing: Option<Instant>,
    /// Where it is now (it slides as the ones below it go)
    y: Option<f32>,
}

impl Toast {
    fn new(key: String, kind: &'static str, from: String, title: String, body: String, open: Open) -> Toast {
        Toast { key, kind, from, title, body, open, shown: None, left: TOAST_FOR, closing: None, y: None }
    }
}

static PLUGIN_TOASTS: Mutex<VecDeque<Toast>> = Mutex::new(VecDeque::new());
static PLUGIN_CLEAR_GEN: AtomicU64 = AtomicU64::new(0);
static PLUGIN_CLEARED: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub(crate) fn clear_plugin(id: &str) {
    lock(&PLUGIN_TOASTS).retain(|t| t.from != id);
    pills::clear(Some(id));
    {
        let mut cleared = lock(&PLUGIN_CLEARED);
        if cleared.len() < 64 && !cleared.iter().any(|p| p == id) {
            cleared.push(id.to_owned());
        }
    }
    crate::render::wake();
}

pub(crate) fn clear_plugin_toasts() {
    lock(&PLUGIN_TOASTS).clear();
    pills::clear(None);
    PLUGIN_CLEAR_GEN.fetch_add(1, Ordering::Release);
    crate::render::wake();
}

pub(crate) fn plugin(id: &str, title: &str, body: &str, tone: &str, sticky: bool) -> bool {
    push_plugin(id, title, body, tone, sticky, Open::Plugins)
}

pub(crate) fn needs_consent(id: &str, name: &str) {
    push_plugin(id, &format!("{name} needs your consent"), "Open Plugins > Consent to allow it.", "", false, Open::Consent);
}

fn push_plugin(id: &str, title: &str, body: &str, tone: &str, sticky: bool, open: Open) -> bool {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    if title.trim().is_empty() || title.len() > 512 || body.len() > 2048 { return false; }
    let mut queue = lock(&PLUGIN_TOASTS);
    if queue.len() >= 16 || queue.iter().any(|t| t.from == id) { return false; }
    let key = format!("plugin:{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let kind = match tone { "success" => "fixed", "danger" | "error" | "failure" => "broken", _ => "update" };
    let mut toast = Toast::new(key, kind, id.into(), title.into(), body.into(), open);
    if sticky { toast.left = f32::INFINITY; }
    queue.push_back(toast);
    drop(queue);
    crate::render::wake();
    true
}

/// What plugins said while nothing showed it, taken: (title, body). None where the user wants no pop-ups
#[cfg(target_os = "linux")]
pub(crate) fn unseen() -> Vec<(String, String)> {
    let said: Vec<Toast> = PLUGIN_TOASTS.try_lock().map_or(Vec::new(), |mut q| q.drain(..).collect());
    if said.is_empty() {
        return Vec::new();
    }
    let data = crate::data::Data::load();
    let wanted = data.flag("liveToasts", true) && data.flag("phoenixPluginAlerts", true);
    said.into_iter().filter(|_| wanted).map(|t| (t.title, t.body)).collect()
}

struct Current {
    a: Announcement,
    shown: Instant,
    closing: Option<Instant>,
    /// Said in the log once it's drawn
    drawn: bool,
}

/// The pop-ups' state, kept in Ui
pub struct Shown {
    feed_gen: u64,
    pulls_gen: u64,
    covers_gen: u64,
    plugin_clear_gen: u64,
    current: Option<Current>,
    queue: Vec<Announcement>,
    toasts: Vec<Toast>,
    waiting: VecDeque<Toast>,
    last_chime: Option<Instant>,
    inbox_seen: HashSet<String>,
    primed: bool,
    since: Instant,
    batch: u64,
}

impl Default for Shown {
    fn default() -> Shown {
        Shown {
            feed_gen: 0,
            pulls_gen: u64::MAX,
            covers_gen: 0,
            plugin_clear_gen: 0,
            current: None,
            queue: Vec::new(),
            toasts: Vec::new(),
            waiting: VecDeque::new(),
            last_chime: None,
            inbox_seen: HashSet::new(),
            primed: false,
            since: Instant::now(),
            batch: 0,
        }
    }
}

fn ease_out(x: f32) -> f32 {
    1.0 - (1.0 - x.clamp(0.0, 1.0)).powi(3)
}

fn ease_in(x: f32) -> f32 {
    x.clamp(0.0, 1.0).powi(2)
}

/// Which of the plugins that hide something (without a stream too: true) you weren't told of yet, or
/// only of what they hide while you stream
fn covers_due(told: &mut serde_json::Map<String, Value>, hiding: Vec<(String, bool)>) -> Vec<(String, bool)> {
    let new = |(id, ever): &(String, bool)| told.get(id).is_none_or(|before| *ever && *before != json!(true));
    let due: Vec<_> = hiding.into_iter().filter(new).collect();
    told.extend(due.iter().map(|(id, ever)| (id.clone(), json!(ever))));
    due
}

impl Ui {
    /// Reads what evi.rest and pulls.rs said since the last frame into the queues
    pub(crate) fn notices_sync(&mut self) {
        let clear_gen = PLUGIN_CLEAR_GEN.load(Ordering::Acquire);
        if clear_gen != self.notices.plugin_clear_gen {
            self.notices.plugin_clear_gen = clear_gen;
            self.notices.waiting.retain(|t| !t.key.starts_with("plugin:"));
            self.notices.toasts.retain(|t| {
                let keep = !t.key.starts_with("plugin:");
                if !keep {
                    self.anim.remove(&format!("toast:{}:h", t.key));
                    self.anim.remove(&format!("toast:{}:x:h", t.key));
                }
                keep
            });
        }
        let cleared = std::mem::take(&mut *lock(&PLUGIN_CLEARED));
        if !cleared.is_empty() {
            self.notices
                .waiting
                .retain(|t| !(t.key.starts_with("plugin:") && cleared.iter().any(|id| id == &t.from)));
            self.notices.toasts.retain(|t| {
                let keep = !(t.key.starts_with("plugin:") && cleared.iter().any(|id| id == &t.from));
                if !keep {
                    self.anim.remove(&format!("toast:{}:h", t.key));
                    self.anim.remove(&format!("toast:{}:x:h", t.key));
                }
                keep
            });
        }
        {
            let mut queue = lock(&PLUGIN_TOASTS);
            let alerts = self.data.flag("liveToasts", true) && self.data.flag("phoenixPluginAlerts",true);
            let sticky = self.data.flag("phoenixPluginSticky",true);
            if !alerts {
                pills::clear(None);
                self.notices.waiting.retain(|t| !t.key.starts_with("plugin:"));
                self.notices.toasts.retain(|t| !t.key.starts_with("plugin:"));
            }
            if !sticky {
                for t in self.notices.toasts.iter_mut().chain(&mut self.notices.waiting) {
                    if t.key.starts_with("plugin:") { t.left = t.left.min(TOAST_FOR); }
                }
            }
            if alerts {
                for mut t in queue.drain(..) {
                    if !sticky { t.left = t.left.min(TOAST_FOR); }
                    let n = &mut self.notices;
                    if n.waiting.len() < 16 && !n.waiting.iter().chain(&n.toasts).any(|old| old.from == t.from) {
                        n.waiting.push_back(t);
                    }
                }
            } else { queue.clear(); }
        }
        let gen = FEED_GEN.load(Ordering::SeqCst);
        if gen != self.notices.feed_gen {
            self.notices.feed_gen = gen;
            let (list, notes) = {
                let f = lock(&FEED);
                (f.announcements.clone(), f.notes.clone())
            };
            if let Some(list) = list {
                self.sync_announcements(list);
            }
            if let Some(notes) = notes {
                self.sync_inbox(notes);
            }
        }
        if !self.notices.primed && self.notices.since.elapsed() >= PRIME_AFTER {
            self.notices.primed = true;
        }
        let pg = crate::pulls::GEN.load(Ordering::SeqCst);
        if pg != self.notices.pulls_gen {
            self.notices.pulls_gen = pg;
            self.sync_pulls();
        }
        let cg = crate::cover::GEN.load(Ordering::SeqCst);
        if cg != self.notices.covers_gen {
            self.notices.covers_gen = cg;
            self.sync_covers();
        }
    }

    /// Something to draw or about to be: Evi's layer stays up for it
    pub(crate) fn notices_busy(&self) -> bool {
        let n = &self.notices;
        n.current.is_some() || !n.toasts.is_empty() || !n.waiting.is_empty() || pills::any()
    }

    /// One is on screen (or leaving it)
    pub(crate) fn notices_visible(&self) -> bool {
        self.notices.current.is_some() || !self.notices.toasts.is_empty() || pills::any()
    }

    /// When a pop-up next needs a frame without any input (a corner one's clock running out)
    pub(crate) fn notices_wait(&self) -> Option<Duration> {
        let n = &self.notices;
        if !n.waiting.is_empty() && n.toasts.len() < VISIBLE {
            // Waiting for Discord to come to the front
            return Some(Duration::from_millis(500));
        }
        n.toasts.iter().filter(|t| t.closing.is_none()).map(|t| toast_wait(t.left)).chain(pills::wait()).min()
    }

    fn sync_announcements(&mut self, list: Vec<Announcement>) {
        let seen: HashSet<i64> = self.data.settings.get("announcementsSeen").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_i64).collect()).unwrap_or_default();
        let live: HashSet<i64> = list.iter().map(|a| a.id).collect();
        let n = &mut self.notices;
        let current_id = n.current.as_ref().map(|c| c.a.id);
        // Oldest first, so they read in the order they were sent
        let mut fresh: Vec<Announcement> = list.iter().rev().filter(|a| !seen.contains(&a.id) && Some(a.id) != current_id && !n.queue.iter().any(|q| q.id == a.id)).cloned().collect();
        n.queue.retain(|a| live.contains(&a.id));
        n.queue.append(&mut fresh);
        // Withdrawn while on screen: it leaves
        if let Some(c) = n.current.as_mut() {
            if !live.contains(&c.a.id) && c.closing.is_none() {
                log(&format!("notices: announcement {} was withdrawn", c.a.id));
                c.closing = Some(Instant::now());
            }
        }
        if n.current.is_none() && !n.queue.is_empty() {
            let a = n.queue.remove(0);
            log(&format!("notices: announcement {} from Evi's team", a.id));
            n.current = Some(Current { a, shown: Instant::now(), closing: None, drawn: false });
        }
    }

    fn sync_inbox(&mut self, notes: Vec<Note>) {
        let n = &mut self.notices;
        if !n.primed {
            n.primed = true;
            n.inbox_seen.extend(notes.iter().map(|x| x.id.clone()));
            return;
        }
        let fresh: Vec<Note> = notes.into_iter().filter(|x| !x.read && !n.inbox_seen.contains(&x.id)).collect();
        n.inbox_seen.extend(fresh.iter().map(|x| x.id.clone()));
        if fresh.is_empty() || !self.data.flag("liveToasts", true) {
            return;
        }
        log(&format!("notices: {} new in the inbox", fresh.len()));
        let n = &mut self.notices;
        if fresh.len() > BATCH {
            n.batch += 1;
            let title = format!("{} new notifications", fresh.len());
            n.waiting.push_back(Toast::new(format!("summary:{}", n.batch), "update", "Evi".into(), title, "Open your inbox to see them.".into(), Open::Inbox));
        } else {
            // Oldest first
            for x in fresh.into_iter().rev() {
                let from = format!("Evi \u{b7} {}", crate::util::time_ago(x.at));
                let open = x.link.clone().map_or(Open::Inbox, Open::Note);
                n.waiting.push_back(Toast::new(x.id.clone(), x.kind, from, x.title.clone(), x.body.clone(), open));
            }
        }
    }

    /// Plugins evi.rest turned off on Phoenix that were switched on: told once per pull
    fn sync_pulls(&mut self) {
        let memory: serde_json::Map<String, Value> = self.data.settings.get("phoenixPullNotices").and_then(Value::as_object).cloned().unwrap_or_default();
        let mut kept = serde_json::Map::new();
        let mut due = Vec::new();
        for p in crate::plugins::installed() {
            let Some(pull) = crate::pulls::pull_for(&p.id, &p.version) else { continue };
            let key = format!("{}@{}", p.id, pull.at);
            if let Some(at) = memory.get(&key) {
                kept.insert(key, at.clone());
                continue;
            }
            let on = self.data.settings.pointer(&format!("/plugins/{}/enabled", p.id)).and_then(Value::as_bool).unwrap_or(p.enabled_by_default);
            // Remembered even when it was off: turning it on later isn't news of a pull
            kept.insert(key.clone(), json!(crate::util::now_ms()));
            if on {
                let name = if p.name.is_empty() { p.id.clone() } else { p.name.clone() };
                due.push(Toast::new(format!("pull:{key}"), "broken", "Evi".into(), format!("{name} was turned off by Evi"), pull.reason.clone(), Open::Plugins));
            }
        }
        if Value::Object(kept.clone()) != Value::Object(memory) {
            self.data.save_key("phoenixPullNotices", Value::Object(kept));
        }
        for t in due {
            log(&format!("notices: told about {}", t.key));
            self.notices.waiting.push_back(t);
        }
    }

    fn sync_covers(&mut self) {
        let mut told: serde_json::Map<String, Value> = self.data.settings.get("phoenixCoverNotices").and_then(Value::as_object).cloned().unwrap_or_default();
        let due = covers_due(&mut told, crate::cover::hiding());
        if due.is_empty() {
            return;
        }
        self.data.save_key("phoenixCoverNotices", Value::Object(told));
        for (id, ever) in due {
            log(&format!("notices: told that {id} hides parts of Discord"));
            let title = format!("{} hides parts of Discord", crate::plugins::services::consent::name(&id));
            self.notices.waiting.push_back(Toast::new(format!("cover:{id}"), "update", "Evi".into(), title, crate::cover::effect(ever).into(), Open::Plugins));
        }
    }

    fn announcement_seen(&mut self, id: i64) {
        let mut list: Vec<i64> = vec![id];
        if let Some(a) = self.data.settings.get("announcementsSeen").and_then(Value::as_array) {
            list.extend(a.iter().filter_map(Value::as_i64).filter(|x| *x != id));
        }
        list.truncate(MAX_SEEN);
        self.data.save_key("announcementsSeen", json!(list));
    }

    /// Draws the pop-ups over everything (settings page or not) and returns where they take the mouse,
    /// in window DIP. `input` is the mouse over them; `front` is Phoenix being the window in front.
    pub(crate) fn notices(&mut self, window: Rect, input: &Input, front: bool) -> Vec<Rect> {
        let mut rects = Vec::new();
        if !self.notices_busy() {
            return rects;
        }
        self.mouse = input.mouse;
        self.press_at = input.press_at;
        self.pressed = input.pressed;
        self.released = input.released;
        self.down = input.down;
        self.hand = false;
        let now = Instant::now();
        if let Some(r) = self.draw_announcement(window, now) {
            rects.push(r);
        }
        rects.extend(self.draw_toasts(window, now, front));
        self.draw_pill(window, now);
        rects
    }

    fn push_card(&self, r: Rect, opacity: f32, dx: f32, dy: f32, s: f32) {
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        self.p.set_transform(&paint::then(&paint::scaled(s, cx, cy), &[1.0, 0.0, 0.0, 1.0, dx, dy]));
        self.p.push_layer(Rect::new(r.x - 16.0, r.y - 16.0, r.w + 32.0, r.h + 40.0), opacity);
    }

    fn pop_card(&self) {
        self.p.pop_layer();
        self.p.set_transform(&paint::IDENTITY);
    }

    /// A card as Discord's popouts are: its background, border and a soft shadow under it
    fn card(&self, r: Rect) {
        for (spread, a) in [(12.0, 0.04), (6.0, 0.06), (2.0, 0.08)] {
            self.p.fill(Rect::new(r.x - spread / 2.0, r.y + spread / 2.0, r.w + spread, r.h + spread / 2.0), 8.0 + spread / 2.0, Colour([0.0, 0.0, 0.0, a]));
        }
        self.p.fill(r, 8.0, self.c.popout);
        self.p.stroke(r, 8.0, 1.0, self.c.popout_border);
    }

    /// The announcement: drops in from the top, lifts away when closed (ui/Announcements.tsx)
    fn draw_announcement(&mut self, window: Rect, now: Instant) -> Option<Rect> {
        let c = self.notices.current.as_ref()?;
        let (a, shown, closing) = (c.a.clone(), c.shown, c.closing);
        if let Some(t) = closing {
            if now - t >= Duration::from_millis(180) {
                self.announcement_seen(a.id);
                let n = &mut self.notices;
                n.current = (!n.queue.is_empty()).then(|| Current { a: n.queue.remove(0), shown: now, closing: None, drawn: false });
                self.animating = true;
                return None;
            }
        }
        let w = 520.0_f32.min(window.w - 32.0);
        let x = (window.x + (window.w - w) / 2.0).round();
        // Under Phoenix's title bar (32 CSS px, measured on 2.0.101989), 16 below it as the desktop app has it under Discord's
        let y = window.y + 32.0 + 16.0;
        if let Some(c) = self.notices.current.as_mut().filter(|c| !c.drawn) {
            c.drawn = true;
            log(&format!("notices: announcement {} on screen ({}x{} CSS px)", a.id, window.w.round(), window.h.round()));
        }
        let link_w = if a.link.is_some() { self.button_w("Learn more", None) } else { 0.0 };
        let text_x = x + 12.0 + 32.0 + 12.0;
        let right = 8.0 + 32.0 + if a.link.is_some() { 12.0 + link_w } else { 0.0 } + 12.0;
        let text_w = (x + w - right - text_x).max(80.0);
        let from_s = ts(12.0, 500, self.c.muted, 16.0);
        let title_s = ts(14.0, 600, self.c.strong, 18.0);
        let body_s = ts(14.0, 400, self.c.subtle, 18.0);
        let th = self.p.layout(&a.title, &title_s, text_w, true).2;
        let bh = if a.body.is_empty() { 0.0 } else { 2.0 + self.p.layout(&a.body, &body_s, text_w, true).2 };
        let h = (12.0 + 16.0 + 2.0 + th + bh + 12.0).max(56.0);
        let r = Rect::new(x, y, w, h);
        let (opacity, dy, s) = match closing {
            Some(t) => {
                let p = ease_in((now - t).as_secs_f32() / 0.18);
                (1.0 - p, -8.0 * p, 1.0 - 0.02 * p)
            }
            None => {
                let p = ease_out((now - shown).as_secs_f32() / 0.32);
                (p, -16.0 * (1.0 - p), 0.97 + 0.03 * p)
            }
        };
        if opacity < 1.0 || closing.is_some() {
            self.animating = true;
        }
        self.push_card(r, opacity, 0.0, dy, s);
        self.card(r);
        let icon_c = self.c.brand;
        self.p.circle(x + 12.0 + 16.0, y + 12.0 + 16.0, 16.0, icon_c.alpha(0.18));
        self.icon("bell", x + 12.0 + 7.0, y + 12.0 + 7.0, 18.0, icon_c);
        let mut ty = y + 12.0;
        self.p.text("From Evi\u{2019}s team", text_x, ty, text_w, &from_s, false);
        ty += 18.0;
        self.p.text(&a.title, text_x, ty, text_w, &title_s, true);
        ty += th;
        if !a.body.is_empty() {
            self.p.text(&a.body, text_x, ty + 2.0, text_w, &body_s, true);
        }
        let live = closing.is_none();
        let mut close = false;
        if let Some(link) = &a.link {
            let bx = x + w - 8.0 - 32.0 - 12.0 - link_w;
            if self.button("announcement-link", "Learn more", None, bx, y + (h - 34.0) / 2.0, true, !live) {
                crate::data::open_url(link);
                log(&format!("notices: announcement {} opened its link", a.id));
                close = true;
            }
        }
        if self.icon_button("announcement-close", "close", x + w - 8.0 - 32.0, y + 12.0 - 4.0) && live {
            log(&format!("notices: announcement {} closed", a.id));
            close = true;
        }
        self.pop_card();
        if close {
            if let Some(c) = self.notices.current.as_mut() {
                c.closing = Some(now);
            }
            self.animating = true;
        }
        live.then_some(r)
    }

    /// The corner pop-ups, newest at the bottom: slide in from the side, out the same way
    fn draw_toasts(&mut self, window: Rect, now: Instant, front: bool) -> Vec<Rect> {
        let mut rects = Vec::new();
        // In the background they wait: nobody would see them go
        if front {
            while self.notices.toasts.len() < VISIBLE {
                let Some(mut t) = self.notices.waiting.pop_front() else { break };
                if t.key.starts_with("plugin:") && !self.data.read_only && self.data.flag("phoenixPluginChime", false)
                    && self.notices.last_chime.is_none_or(|last| now.duration_since(last) >= Duration::from_secs(5))
                    && crate::plugins::services::sounds::play(&t.from) {
                    self.notices.last_chime = Some(now);
                }
                t.shown = Some(now);
                self.notices.toasts.push(t);
            }
        }
        // Gone once their exit has played
        self.notices.toasts.retain(|t| {
            let keep = t.closing.is_none_or(|c| now - c < Duration::from_millis(160));
            if !keep {
                self.anim.remove(&format!("toast:{}:h", t.key));
                self.anim.remove(&format!("toast:{}:x:h", t.key));
            }
            keep
        });
        let w = 360.0_f32.min(window.w - 32.0);
        let x = window.right() - 16.0 - w;
        let from_s = ts(12.0, 500, self.c.muted, 16.0);
        let title_s = ts(14.0, 600, self.c.strong, 18.0);
        let body_s = ts(14.0, 400, self.c.subtle, 18.0);
        let text_x = x + 12.0 + 32.0 + 12.0;
        let text_w = (x + w - 8.0 - 32.0 - 4.0 - text_x).max(80.0);
        let mut bottom = window.bottom() - 16.0;
        let mut acted: Option<(usize, bool)> = None;
        let dt = self.dt;
        let count = self.notices.toasts.len();
        for i in (0..count).rev() {
            let t = self.notices.toasts[i].clone();
            let th = self.p.layout(&t.title, &title_s, text_w, true).2.min(36.0);
            let bh = if t.body.is_empty() { 0.0 } else { 2.0 + self.p.layout(&t.body, &body_s, text_w, true).2.min(54.0) };
            let h = (12.0 + 16.0 + 2.0 + th + bh + 12.0).max(56.0);
            let target = bottom - h;
            bottom = target - 8.0;
            let cur = t.y.unwrap_or(target);
            let y = self.approach(cur, target, 0.2);
            self.notices.toasts[i].y = Some(y);
            let r = Rect::new(x, y, w, h);
            let hovered = t.closing.is_none() && self.mouse.is_some_and(|(mx, my)| r.contains(mx, my));
            let shown = t.shown.unwrap_or(now);
            let (opacity, dx, s) = match t.closing {
                Some(c) => {
                    let p = ease_in((now - c).as_secs_f32() / 0.16);
                    (1.0 - p, 16.0 * p, 1.0 - 0.02 * p)
                }
                None => {
                    let p = ease_out((now - shown).as_secs_f32() / 0.32);
                    (p, 32.0 * (1.0 - p), 0.96 + 0.04 * p)
                }
            };
            if opacity < 1.0 || t.closing.is_some() {
                self.animating = true;
            }
            // Its clock runs while it's in front of you and not pointed at
            if t.closing.is_none() && front && !hovered {
                let left = t.left - dt;
                self.notices.toasts[i].left = left;
                if left <= 0.0 {
                    self.notices.toasts[i].closing = Some(now);
                    self.animating = true;
                }
            }
            self.push_card(r, opacity, dx, 0.0, s);
            self.card(r);
            let live = t.closing.is_none();
            let main = if live { self.hit(Rect::new(x, y, w - 8.0 - 32.0 - 4.0, h)) } else { Default::default() };
            let hover = self.ease(&format!("toast:{}:h", t.key), main.hover as u8 as f32, 0.15);
            if hover > 0.0 {
                self.p.fill(Rect::new(x + 1.0, y + 1.0, w - 2.0, h - 2.0), 7.0, self.c.hover.alpha(hover * 0.6));
            }
            let icon_c = match t.kind {
                "review" => Colour::hex("#f0b232"),
                "wishlist" => Colour::hex("#f23f78"),
                "fixed" => self.c.positive,
                "broken" => self.c.critical,
                "update" | "follow" => Colour::hex("#949cf7"),
                _ => self.c.interactive,
            };
            self.p.circle(x + 12.0 + 16.0, y + 12.0 + 16.0, 16.0, self.c.emphasis);
            self.icon(if t.key.starts_with("summary:") { "bell" } else { kind_icon(t.kind) }, x + 12.0 + 8.0, y + 12.0 + 8.0, 16.0, icon_c);
            let mut ty = y + 12.0;
            self.p.text(&t.from, text_x, ty, text_w, &from_s, false);
            ty += 18.0;
            self.p.text_lines(&t.title, text_x, ty, text_w, &title_s, 2);
            ty += th;
            if !t.body.is_empty() {
                self.p.text_lines(&t.body, text_x, ty + 2.0, text_w, &body_s, 3);
            }
            let closed = self.icon_button(&format!("toast:{}:x", t.key), "close", x + w - 8.0 - 32.0, y + 8.0);
            self.pop_card();
            if live {
                if closed {
                    acted = Some((i, false));
                } else if main.clicked {
                    acted = Some((i, true));
                }
                rects.push(r);
            }
        }
        if let Some((i, open)) = acted {
            let t = self.notices.toasts[i].clone();
            log(&format!("notices: {} {}", t.key, if open { "opened" } else { "closed" }));
            self.notices.toasts[i].closing = Some(now);
            self.animating = true;
            if open {
                if !matches!(t.open, Open::Note(_)) {
                    self.go = Some(("plugins", None));
                }
                match t.open {
                    Open::Note(link) => self.inbox_open(&link),
                    Open::Inbox => {
                        self.show_plugins_tab("inbox");
                    }
                    Open::Plugins => {
                        self.show_plugins_tab("installed");
                    }
                    Open::Consent => self.show_plugins_tab("consent"),
                }
            }
        }
        rects
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plugin_that_hides_something_is_told_of_once_and_again_when_it_hides_more() {
        let mut told = serde_json::Map::new();
        let of = |id: &str, ever| vec![(id.to_string(), ever)];
        assert_eq!(covers_due(&mut told, of("a", false)), of("a", false));
        assert!(covers_due(&mut told, of("a", false)).is_empty() && covers_due(&mut told, vec![]).is_empty());
        assert_eq!(covers_due(&mut told, of("a", true)), of("a", true), "without a stream too now");
        assert!(covers_due(&mut told, of("a", false)).is_empty() && covers_due(&mut told, of("a", true)).is_empty());
        assert_eq!(covers_due(&mut told, of("b", true)), of("b", true));
    }

    #[test]
    fn parses_announcements() {
        let v = json!({ "announcements": [
            { "id": 3, "title": " Hi\u{7} ", "body": "b", "at": 5.0 },
            { "id": 2, "title": "Link", "body": "", "link": "https://evi.rest/x", "at": 4.0 },
            { "id": 1, "title": "Bad link", "body": "", "link": "http://x", "at": 3.0 },
            { "id": 0, "title": "", "body": "no title", "at": 2.0 },
            { "id": 9, "title": "No time", "body": "" },
            { "id": 8, "title": "x".repeat(121), "body": "", "at": 1.0 },
        ] });
        let list = parse_announcements(&v);
        assert_eq!(list.iter().map(|a| a.id).collect::<Vec<_>>(), vec![3, 2]);
        assert_eq!(list[0].title, "Hi");
        assert_eq!(list[1].link.as_deref(), Some("https://evi.rest/x"));
    }
}

impl Ui {
    /// For previews (preview.rs "toast"): Discord's status toast, by tab a plain, a green and a red one
    pub fn preview_status(&mut self, tab: usize) {
        self.data.read_only = true;
        let (text, tone) = [("Robin is online, playing Celeste", "info"), ("Online alerts on for Robin", "success"), ("Robin removed you as a friend, and that is a long line", "failure")][tab.min(2)];
        pills::preview(text, tone);
    }

    /// For previews (preview.rs "notices"): an announcement with a link and two corner pop-ups,
    /// already in
    pub fn preview_notices(&mut self) {
        let ago = Instant::now() - Duration::from_secs(1);
        self.data.read_only = true;
        self.notices.current = Some(Current {
            a: Announcement {
                id: 1,
                title: "Evi for Phoenix is out".into(),
                body: "Evi now runs on Discord's new Phoenix app, with your plugins, themes and badges.".into(),
                link: Some("https://evi.rest".into()),
                at: 0.0,
            },
            shown: ago,
            closing: None,
            drawn: true,
        });
        let mut pull = Toast::new("pull:x".into(), "broken", "Evi".into(), "Message Logger was turned off by Evi".into(), "It stopped deleted messages from showing on the newest Phoenix build. A fix is on its way.".into(), Open::Plugins);
        pull.shown = Some(ago);
        let mut review = Toast::new("n1".into(), "review", "Evi \u{b7} just now".into(), "New review on Last Seen".into(), "5 stars: \u{201c}Finally works on Phoenix\u{201d}".into(), Open::Inbox);
        review.shown = Some(ago);
        self.notices.toasts = vec![pull, review];
        self.notices.pulls_gen = crate::pulls::GEN.load(Ordering::SeqCst);
        self.notices.feed_gen = FEED_GEN.load(Ordering::SeqCst);
    }
}

fn toast_wait(left: f32) -> Duration {
    // Sticky toasts live forever. Windows timers don't.
    Duration::from_secs_f32((left.max(0.0) + 0.01).min(0.5))
}

#[test]
fn sticky_toast_has_a_finite_wait() {
    assert_eq!(toast_wait(f32::INFINITY), Duration::from_millis(500));
    assert!(toast_wait(0.1) < Duration::from_millis(120));
}
