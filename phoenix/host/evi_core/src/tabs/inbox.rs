//! Inbox, drawn natively (see ui.rs for the widgets and how a frame works).
//!
//! Evi's InboxTab.tsx and renderer/inbox.ts: the account's notifications from evi.rest (GET
//! /me/notifications, for an Evi linked to one) and this install's own (settings.localNotifications,
//! which Evi on Discord adds as it watches the store), in one list, newest first.

use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::data;
use crate::net::Fetch;
use crate::paint::{Colour, Rect};
use crate::tabs::store::{api_forget, api_get, api_send, format_day, is_unlinked, local_day, now_ms, set_preview, time_ago, Kind, LINK_NOTE};
use crate::ui::{ts, Ui};

/// shared/notifications.ts MAX_NOTIFICATIONS
const MAX: usize = 100;
/// Notifications per page: up to 100 are kept, a long scroll on one
const PAGE_SIZE: usize = 15;
const PATH: &str = "/me/notifications";
const KINDS: [&str; 9] = ["review", "submission", "theme", "follow", "api", "wishlist", "fixed", "broken", "update"];

#[derive(Clone, PartialEq)]
pub(crate) enum Link {
    Plugin(String),
    Theme(String),
    Author,
    Url(String),
}

#[derive(Clone)]
pub(crate) struct Note {
    pub(crate) id: String,
    pub(crate) kind: &'static str,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) link: Option<Link>,
    pub(crate) at: f64,
    pub(crate) read: bool,
}

#[derive(Default)]
pub struct State {
    /// The answer `server` was parsed from
    src: Option<Arc<Value>>,
    /// The account's, while this Evi is linked; empty otherwise
    server: Vec<Note>,
    /// None until evi.rest has answered once
    linked: Option<bool>,
    error: Option<String>,
    /// evi.rest's answer to Mark all as read, from its thread
    answer: Arc<Mutex<Option<Value>>>,
    page: usize,
}

// ---- shared/notifications.ts ---------------------------------------------------------------------

fn text(v: Option<&Value>, max: usize) -> Option<String> {
    let s = v?.as_str()?;
    (s.encode_utf16().count() <= max && !s.chars().any(|c| matches!(c, '\0'..='\x08' | '\x0e'..='\x1f'))).then(|| s.to_string())
}

fn is_slug(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

fn parse_link(v: Option<&Value>) -> Option<Link> {
    let l = v?;
    let id = l.get("id").and_then(|v| v.as_str()).filter(|s| is_slug(s)).map(String::from);
    match l.get("kind")?.as_str()? {
        "plugin" => Some(Link::Plugin(id?)),
        "theme" => Some(Link::Theme(id?)),
        "author" => id.map(|_| Link::Author),
        "url" => {
            let u = l.get("url")?.as_str()?;
            let rest = u.strip_prefix("https://")?;
            (!rest.is_empty() && rest.len() <= 2000 && !rest.chars().any(char::is_whitespace)).then(|| Link::Url(u.to_string()))
        }
        _ => None,
    }
}

/// One notification from anywhere untrusted (evi.rest, settings), cleaned, or None
fn parse_note(n: &Value) -> Option<Note> {
    let id = text(n.get("id"), 64)?;
    let kind = KINDS.iter().find(|k| n.get("kind").and_then(|v| v.as_str()) == Some(k))?;
    let title = text(n.get("title"), 200)?;
    let body = text(n.get("body"), 1000)?;
    let at = n.get("at")?.as_f64().filter(|a| a.is_finite())?;
    // Drawn as HTML would: runs of spaces and line breaks are one space
    let (title, body) = (collapse(&title), collapse(&body));
    Some(Note { id, kind, title, body, link: parse_link(n.get("link")), at, read: n.get("read").and_then(|v| v.as_bool()) == Some(true) })
}

fn collapse(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn parse_notes(v: Option<&Value>) -> Vec<Note> {
    v.and_then(|v| v.as_array()).map(|a| a.iter().filter_map(parse_note).take(MAX).collect()).unwrap_or_default()
}

/// Server and local together, newest first, capped (the first of an id wins)
fn merge(lists: [Vec<Note>; 2]) -> Vec<Note> {
    let mut out: Vec<Note> = Vec::new();
    for list in lists {
        for n in list {
            if !out.iter().any(|o| o.id == n.id) {
                out.push(n);
            }
        }
    }
    out.sort_by(|a, b| b.at.total_cmp(&a.at));
    out.truncate(MAX);
    out
}

/// Which day a notification is from, for the list's headings
fn day_label(at: f64) -> String {
    let day = local_day(at);
    let now = now_ms();
    if day == local_day(now) {
        "Today".into()
    } else if day == local_day(now - 86_400_000.0) {
        "Yesterday".into()
    } else {
        format_day(day)
    }
}

pub(crate) fn kind_icon(kind: &str) -> &'static str {
    match kind {
        "review" => "star",
        "submission" => "puzzle",
        "theme" => "palette",
        "follow" => "people",
        "api" => "code",
        "wishlist" => "heart",
        "fixed" => "circleCheck",
        "broken" => "circleError",
        _ => "download",
    }
}

impl Ui {
    /// Lays the tab out from (x, y) in a column `w` wide; returns the bottom
    pub(crate) fn tab_inbox(&mut self, x: f32, y: f32, w: f32) -> f32 {
        set_preview(self.data.read_only);
        // Previews can be asked for the other states: EVI_INBOX_PREVIEW=failed, unlinked or empty
        let state = if self.data.read_only { std::env::var("EVI_INBOX_PREVIEW").ok() } else { None };
        let loading = self.inbox_fetch(state.as_deref());
        let local = if state.as_deref() == Some("empty") { Vec::new() } else { parse_notes(self.data.settings.get("localNotifications")) };
        let list = merge([self.tabs.inbox.server.clone(), local]);
        let unread = list.iter().filter(|n| !n.read).count();
        let mut cy = y;

        if self.tabs.inbox.linked == Some(false) {
            let (h, clicked) = self.notice(
                "inbox-link",
                "Link Evi to your Discord account to also get reviews of your plugins and news from authors you follow.",
                "Link your account",
                x,
                cy,
                w,
            );
            if clicked {
                self.store_point_to("general", 1, LINK_NOTE);
            }
            cy += h + 16.0;
        }

        // The toolbar: how many are unread, Mark all as read, Refresh
        let status = if loading && list.is_empty() {
            "Loading\u{2026}".to_string()
        } else if unread > 0 {
            format!("{unread} unread")
        } else {
            "You\u{2019}re all caught up".to_string()
        };
        let mark = "Mark all as read";
        let bw = self.button_w(mark, None);
        self.p.text(&status, x, cy + 8.0, w - bw - 8.0 - 32.0 - 8.0, &ts(14.0, 500, self.c.subtle, 18.0), false);
        if self.button("inbox-read-all", mark, None, x + w - 32.0 - 8.0 - bw, cy, false, unread == 0) {
            self.inbox_mark_all_read();
        }
        if self.icon_button("inbox-refresh", "refresh", x + w - 32.0, cy + 1.0) {
            api_forget(PATH);
            crate::render::wake();
        }
        cy += 34.0 + 16.0;

        if let Some(e) = self.tabs.inbox.error.clone() {
            self.icon("circleError", x, cy + 1.0, 14.0, self.c.critical);
            let (_, h) = self.p.text(&e, x + 18.0, cy, w - 18.0, &ts(12.0, 500, self.c.critical, 16.0), true);
            cy += h.max(16.0) + 16.0;
        }

        if !list.is_empty() {
            cy = self.inbox_list(&list, x, cy, w) + 16.0;
        } else if !loading {
            let (h, _) = self.empty_state(
                "bell",
                "Nothing here yet",
                "Heart plugins in the store to hear when they update. Reviews of your plugins and news from authors you follow show up here too.",
                None,
                x,
                cy,
                w,
            );
            cy += h + 16.0;
        }

        let on = self.data.flag("liveToasts", true);
        let (h, toggled) = self.store_switch_row("inbox-live-toasts", "Pop up new notifications", "They show in the corner for a few seconds as they arrive.", on, x, cy, w);
        if toggled && !self.data.read_only {
            self.data.set_flag("liveToasts", !on);
            self.data.save();
        }
        cy += h;
        self.store_toast();
        cy
    }

    /// Takes evi.rest's answers in; returns whether one is still on its way
    fn inbox_fetch(&mut self, preview: Option<&str>) -> bool {
        if let Some(v) = self.tabs.inbox.answer.lock().unwrap().take() {
            self.tabs.inbox.server = parse_notes(v.get("notifications"));
        }
        let answer = match preview {
            Some("failed") => Fetch::Failed("evi.rest didn’t answer".into()),
            Some("unlinked") => Fetch::Failed("Link this Evi to your Discord account first".into()),
            Some("empty") => Fetch::Ready(Arc::new(json!({ "notifications": [] }))),
            _ => api_get(PATH),
        };
        match answer {
            Fetch::Ready(v) => {
                if !self.tabs.inbox.src.as_ref().is_some_and(|s| Arc::ptr_eq(s, &v)) {
                    self.tabs.inbox.server = parse_notes(v.get("notifications"));
                    self.tabs.inbox.src = Some(v);
                    self.tabs.inbox.linked = Some(true);
                    self.tabs.inbox.error = None;
                }
                false
            }
            Fetch::Failed(e) => {
                let s = &mut self.tabs.inbox;
                s.src = None;
                s.server.clear();
                if is_unlinked(&e) {
                    s.linked = Some(false);
                    s.error = None;
                } else {
                    s.error = Some(e);
                }
                false
            }
            Fetch::Loading => true,
        }
    }

    /// Marks everything read, here and on evi.rest: shown read right away, evi.rest's answer replaces it
    fn inbox_mark_all_read(&mut self) {
        if self.data.read_only {
            return;
        }
        let local = self.data.settings.get("localNotifications").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        if local.iter().any(|n| n.get("read").and_then(|v| v.as_bool()) != Some(true)) {
            let marked: Vec<Value> = local
                .into_iter()
                .map(|mut n| {
                    if n.is_object() {
                        n["read"] = json!(true);
                    }
                    n
                })
                .collect();
            self.data.settings["localNotifications"] = Value::Array(marked);
            self.data.save();
        }
        if self.tabs.inbox.server.iter().any(|n| !n.read) {
            for n in &mut self.tabs.inbox.server {
                n.read = true;
            }
            let answer = self.tabs.inbox.answer.clone();
            api_send("POST", "/me/notifications/read", Some(json!({})), move |result| {
                if let Ok(v) = result {
                    *answer.lock().unwrap() = Some(v);
                    api_forget(PATH);
                }
            });
        }
    }

    /// Takes one of this install's own out of the list
    fn inbox_dismiss(&mut self, id: &str) {
        if self.data.read_only || !id.starts_with("local:") {
            return;
        }
        if let Some(list) = self.data.settings.get_mut("localNotifications").and_then(|v| v.as_array_mut()) {
            list.retain(|n| n.get("id").and_then(|v| v.as_str()) != Some(id));
            self.data.save();
        }
    }

    /// Goes to what a notification is about
    pub(crate) fn inbox_open(&mut self, link: &Link) {
        if matches!(link, Link::Plugin(_) | Link::Author) {
            self.go = Some(("plugins", None));
        }
        match link {
            Link::Plugin(id) => {
                self.store_show(Kind::Plugin, Some(id));
                self.tab.insert("plugins", 1);
            }
            // The inbox is on the Plugins page, and Phoenix switches its own pages
            Link::Theme(id) => {
                self.store_show(Kind::Theme, Some(id));
                self.store_point_to("themes", 1, "It\u{2019}s open on Evi\u{2019}s Themes page, under Store.");
            }
            Link::Author => {
                self.store_show(Kind::Plugin, None);
                self.tab.insert("plugins", 1);
            }
            Link::Url(u) => {
                if !self.data.read_only {
                    data::open_url(u);
                }
            }
        }
        crate::render::wake();
    }

    /// This page's notifications, grouped by day, then the pages; returns the bottom
    fn inbox_list(&mut self, list: &[Note], x: f32, y: f32, w: f32) -> f32 {
        let pages = list.len().div_ceil(PAGE_SIZE).max(1);
        let page = self.tabs.inbox.page.min(pages - 1);
        self.tabs.inbox.page = page;
        let items = &list[page * PAGE_SIZE..((page + 1) * PAGE_SIZE).min(list.len())];
        let mut cy = y;
        let mut last_day = String::new();
        let mut open = None;
        let mut dismiss = None;
        for (i, n) in items.iter().enumerate() {
            let day = day_label(n.at);
            if day != last_day {
                if i > 0 {
                    cy += 8.0;
                }
                let s = ts(12.0, 600, self.c.muted, 16.0);
                if cy + 16.0 >= self.view.y && cy <= self.view.bottom() {
                    self.p.text(&day.to_uppercase(), x, cy, w, &s, false);
                }
                cy += 16.0 + 8.0;
                last_day = day;
            } else {
                cy += 2.0;
            }
            let (h, clicked, dismissed) = self.inbox_row(n, x, cy, w);
            if clicked {
                open = n.link.clone();
            }
            if dismissed {
                dismiss = Some(n.id.clone());
            }
            cy += h;
        }
        if pages > 1 {
            cy += 8.0;
            if let Some(p) = self.pagination("inbox-pages", page, pages, x, cy, w) {
                self.tabs.inbox.page = p;
                if let Some(s) = self.scroll.get_mut("plugins/inbox") {
                    *s = (0.0, 0.0);
                }
            }
            cy += 32.0;
        }
        if let Some(link) = open {
            self.inbox_open(&link);
        }
        if let Some(id) = dismiss {
            self.inbox_dismiss(&id);
        }
        cy
    }

    /// One notification (dl-inbox-row): returns (height, opened, dismissed)
    fn inbox_row(&mut self, n: &Note, x: f32, y: f32, w: f32) -> (f32, bool, bool) {
        let local = n.id.starts_with("local:");
        let link_w = if local { w - 4.0 - 32.0 } else { w };
        let text_w = link_w - 24.0 - 32.0 - 12.0 - if n.read { 0.0 } else { 12.0 + 8.0 };
        let title_s = ts(14.0, if n.read { 500 } else { 600 }, self.c.strong, 18.0);
        let body_s = ts(14.0, 400, self.c.subtle, 18.0);
        let time_s = ts(12.0, 400, self.c.muted, 16.0);
        let th = self.p.layout(&n.title, &title_s, text_w, true).2;
        let bh = if n.body.is_empty() { 0.0 } else { 2.0 + self.p.layout(&n.body, &body_s, text_w, true).2 };
        let inner = (th + bh + 2.0 + 16.0).max(32.0);
        let h = 10.0 + inner + 10.0;
        // Rows off screen only take their room
        if y > self.view.bottom() || y + h < self.view.y {
            return (h, false, false);
        }
        let r = Rect::new(x, y, link_w, h);
        let resp = if n.link.is_some() { self.hit(r) } else { Default::default() };
        let hover = self.ease(&format!("inbox-row-{}:h", n.id), resp.hover as u8 as f32, 0.15);
        if hover > 0.0 {
            self.p.fill(r, 8.0, self.c.hover.alpha(hover));
        }
        let icon_c = match n.kind {
            "review" => Colour::hex("#f0b232"),
            "wishlist" => Colour::hex("#f23f78"),
            "fixed" => self.c.positive,
            "broken" => self.c.critical,
            "update" | "follow" => Colour::hex("#949cf7"),
            _ => self.c.interactive,
        };
        let a = if n.read { 0.7 } else { 1.0 };
        let ix = x + 12.0;
        self.p.circle(ix + 16.0, y + 10.0 + 16.0, 16.0, self.c.emphasis.alpha(self.c.emphasis.0[3] * a));
        self.icon(kind_icon(n.kind), ix + 8.0, y + 10.0 + 8.0, 16.0, icon_c.alpha(a));
        let tx = ix + 32.0 + 12.0;
        let mut ty = y + 10.0;
        self.p.text(&n.title, tx, ty, text_w, &title_s, true);
        ty += th;
        if !n.body.is_empty() {
            self.p.text(&n.body, tx, ty + 2.0, text_w, &body_s, true);
            ty += bh;
        }
        self.p.text(&time_ago(n.at), tx, ty + 2.0, text_w, &time_s, false);
        if !n.read {
            self.p.circle(x + link_w - 12.0 - 4.0, y + 10.0 + 12.0 + 4.0, 4.0, self.c.brand);
        }
        let dismissed = local && self.icon_button(&format!("inbox-dismiss-{}", n.id), "close", x + w - 32.0, y + (h - 32.0) / 2.0);
        (h, resp.clicked, dismissed)
    }
}
