//! Message Logger for Evi on Phoenix. Deleted messages stay in the chat, marked as deleted; edited
//! ones keep what they said before.
//!
//! - `READY` tells who you are, and `MESSAGE_CREATE` who wrote each new message and what it says,
//!   for the ignore options and for edits. A message that didn't arrive while Evi ran (older
//!   history, or from before Evi started) is read from Phoenix's own copy (`Evi::message`) when
//!   it's edited or deleted, so those get the same.
//! - A kept `MESSAGE_DELETE` becomes a `MESSAGE_UPDATE` of the message (so Phoenix keeps it) whose
//!   text ends with a subtext line, "-# Deleted 1:05 AM" (`Evi::replace_event`).
//! - `MESSAGE_DELETE_BULK`: each kept message's id is overwritten with zeros in place, so Phoenix
//!   deletes none of them, and each gets its "Deleted" line too. Phoenix takes one event per
//!   gateway message, so the first goes in place of the bulk delete and the rest in place of the
//!   typing indicators that come next (someone's dots may miss a few seconds).
//! - `MESSAGE_UPDATE` with new text: what it said before becomes a previous version, and Phoenix
//!   gets the new text with the previous versions under it, in a quote of subtext lines ("Edited
//!   from", then each version's time and text), as desktop's Message Logger shows them. Phoenix's
//!   own "(edited)" is left off those: it would go after the last line, under the versions.
//!
//! - `LOAD_MESSAGES_SUCCESS` (Evi hands on the history Phoenix loads from Discord when a channel
//!   opens): Discord's answer leaves deleted messages out, and Phoenix would drop the kept ones
//!   then, so they go back in, with their "Deleted" line (those not older than the oldest loaded);
//!   edited ones get their previous versions under the text again. Evis older than 0.1.1 don't
//!   send it.
//!
//! Phoenix draws it all as the message's own text, with its own markdown, so it scrolls with the
//! message and nothing depends on where Phoenix keeps its drawing code. A deleted message's lines
//! and its "Deleted" line end with `evi_plugin::RED`, so GPUI draws them red, as on desktop. Phoenix keeps the lines in
//! its copy too, so they're still there after a restart, and read back from it then. A deleted
//! message's row is tinted red too (`Plugin::tinted`). Your own messages' edits aren't written
//! into them (Discord would get the previous versions back if you edited one again).

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use evi_plugin::*;
use serde_json::Value;

const AUTHORS_MAX: usize = 50_000;
/// Messages kept whole (a delete is shown by sending Phoenix the message again)
const RAW_MAX: usize = 5_000;
/// Bulk-deleted messages waiting for a gateway message to go in
const PENDING_MAX: usize = 1_000;
/// Logged messages Phoenix is asked to mark (tint, label, notes) at once: Evi reads them all again
/// whenever one changes
const MARKS_MAX: usize = 500;
/// Kept pictures, videos and files, on this PC in all (the oldest go first)
const FILES_MAX: u64 = 500 << 20;
/// Files other than pictures are kept up to this size, as on desktop
const FILE_MAX: u64 = 5 << 20;
/// Pictures are kept as a smaller copy, at most this wide or tall
const PICTURE_MAX: u64 = 1600;

/// A message that arrived while Phoenix ran
struct Seen {
    author: String,
    bot: bool,
    /// What it says now (to keep as a previous version when it's edited)
    content: Option<String>,
    /// When that version was written, as Discord shows times
    at: String,
}

impl State {
    /// A message you wrote
    fn mine(&self, id: &str) -> bool {
        self.seen.get(id).is_some_and(|s| self.me.as_deref() == Some(s.author.as_str()))
    }

    /// A message was logged, or loaded again: it's marked, and past MARKS_MAX the one longest ago
    /// no longer is. What's logged about that one stays, and it's marked again once its channel's
    /// messages are loaded
    fn mark(&mut self, id: &str) {
        self.marked.retain(|i| i != id);
        self.marked.push_back(id.to_string());
        if self.marked.len() > MARKS_MAX {
            self.marked.pop_front();
        }
    }
}

#[derive(Default)]
struct State {
    me: Option<String>,
    seen: HashMap<String, Seen>,
    order: VecDeque<String>,
    /// message id -> when it was deleted: (time, full date)
    deleted: HashMap<String, (String, String)>,
    /// message id -> previous versions, oldest first: (when written, what it said)
    edits: HashMap<String, Vec<(String, String)>>,
    /// message id -> the message as Discord last sent it (`d`), for the newest RAW_MAX
    raw: HashMap<String, String>,
    raw_order: VecDeque<String>,
    /// Deleted messages Phoenix shows with their "Deleted" line (no label needed)
    rewritten: std::collections::HashSet<String>,
    /// Bulk-deleted messages with their "Deleted" line (`d`), for the next typing indicators
    pending: VecDeque<Value>,
    /// channel id -> its logged messages (deleted or edited), oldest first, for the limit
    logged: HashMap<String, VecDeque<String>>,
    /// The logged messages Phoenix is asked to mark, last logged or loaded last, at most MARKS_MAX
    marked: VecDeque<String>,
}

/// Kept copies of attachments: (file name, bytes), oldest first; saved as "files" so the oldest
/// still go first after a restart
#[derive(Default)]
struct Files {
    kept: VecDeque<(String, u64)>,
    loaded: bool,
}

struct Options {
    keep_deleted: AtomicBool,
    log_edits: AtomicBool,
    ignore_own_deletes: AtomicBool,
    ignore_self: AtomicBool,
    ignore_bots: AtomicBool,
    save_media: AtomicBool,
    /// Messages logged per channel
    limit: AtomicUsize,
}

pub struct MessageLogger {
    evi: Evi,
    state: Mutex<State>,
    o: Options,
    files: Arc<Mutex<Files>>,
}

impl Plugin for MessageLogger {
    const EVENTS: &'static str = "READY,MESSAGE_CREATE,MESSAGE_UPDATE,MESSAGE_DELETE,MESSAGE_DELETE_BULK,TYPING_START,LOAD_MESSAGES_SUCCESS";
    /// Attachments, for keeping a copy (Discord's own copies go when the message is deleted)
    const HOSTS: &'static str = "cdn.discordapp.com,media.discordapp.net";

    fn new(evi: Evi) -> Self {
        MessageLogger {
            evi,
            state: Mutex::new(State::default()),
            o: Options {
                keep_deleted: AtomicBool::new(true),
                log_edits: AtomicBool::new(true),
                ignore_own_deletes: AtomicBool::new(true),
                ignore_self: AtomicBool::new(false),
                ignore_bots: AtomicBool::new(false),
                save_media: AtomicBool::new(true),
                limit: AtomicUsize::new(50),
            },
            files: Arc::new(Mutex::new(Files::default())),
        }
    }

    fn settings(&self, json: &str) {
        let v: Value = serde_json::from_str(json).unwrap_or(Value::Null);
        let opt = |k: &str, d: bool| v.get(k).and_then(|x| x.as_bool()).unwrap_or(d);
        self.o.keep_deleted.store(opt("keepDeleted", true), Ordering::Relaxed);
        self.o.log_edits.store(opt("logEdits", true), Ordering::Relaxed);
        self.o.ignore_own_deletes.store(opt("ignoreOwnDeletes", true), Ordering::Relaxed);
        self.o.ignore_self.store(opt("ignoreSelf", false), Ordering::Relaxed);
        self.o.ignore_bots.store(opt("ignoreBots", false), Ordering::Relaxed);
        self.o.save_media.store(opt("saveMedia", true), Ordering::Relaxed);
        let limit = v.get("limit").and_then(|x| x.as_u64()).unwrap_or(50).clamp(10, 200) as usize;
        let was = self.o.limit.swap(limit, Ordering::Relaxed);
        if limit < was {
            self.trim_all();
        }
    }

    fn gateway(&self, event: &str, buf: &mut [u8]) {
        let Some((d, start, end)) = payload_d(buf) else { return };
        let s = |v: &Value, k: &str| v.get(k).and_then(|x| x.as_str()).map(String::from);
        let channel = s(&d, "channel_id").unwrap_or_default();
        let raw = std::str::from_utf8(&buf[start..end]).ok().map(String::from);
        match event {
            "READY" => {
                let me = d.pointer("/user/id").and_then(|v| v.as_str()).map(String::from);
                self.state.lock().unwrap().me = me;
            }
            "MESSAGE_CREATE" => {
                if let (Some(id), Some(author)) = (s(&d, "id"), d.pointer("/author/id").and_then(|v| v.as_str())) {
                    let bot = d.pointer("/author/bot").and_then(|v| v.as_bool()).unwrap_or(false);
                    let at = s(&d, "timestamp").map_or_else(|| self.evi.now_label(), |t| self.evi.time_label(&t));
                    self.record(id.clone(), author.to_string(), bot, s(&d, "content"), at);
                    if let Some(raw) = raw {
                        self.keep_raw(id, raw);
                    }
                    self.save_media(&channel, &d);
                }
            }
            "MESSAGE_UPDATE" => {
                if let (Some(id), Some(content)) = (s(&d, "id"), s(&d, "content")) {
                    // What it said before, from Phoenix's copy when it didn't arrive while Evi ran
                    if self.o.log_edits.load(Ordering::Relaxed) {
                        self.learn(&id, &channel);
                    }
                    self.edited(&id, content, s(&d, "edited_timestamp").map(|t| self.evi.time_label(&t)));
                    if let Some(raw) = raw {
                        self.keep_raw(id.clone(), raw);
                    }
                    let logged = self.state.lock().unwrap().edits.contains_key(&id);
                    if logged {
                        self.logged(&channel, &id);
                    }
                    // Its previous versions under its text, every time Discord sends its text again
                    if let Some(m) = self.with_lines(&id, d, None) {
                        self.send(buf, &m);
                    }
                }
            }
            "MESSAGE_DELETE" => {
                let id = s(&d, "id").filter(|_| self.o.keep_deleted.load(Ordering::Relaxed));
                // Phoenix's copy first, so the options know who wrote it
                let message = id.as_ref().and_then(|id| self.learn(id, &channel));
                if let Some(id) = id.filter(|id| self.keep(id)) {
                    let (at, long) = (self.evi.now_label(), self.evi.now_long_label());
                    // The message again, with "Deleted 1:05 AM" under its text
                    let shown = message.and_then(|m| self.with_lines(&id, m, Some(&at))).is_some_and(|m| self.send(buf, &m));
                    if !shown {
                        hide_top_level_id(&mut buf[start..end]);
                    }
                    self.remember(&id, at, long, shown);
                    self.logged(&channel, &id);
                }
            }
            "MESSAGE_DELETE_BULK" => {
                let ids: Vec<String> = d.get("ids").and_then(|v| v.as_array()).map_or(Vec::new(), |a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect());
                let (at, long) = (self.evi.now_label(), self.evi.now_long_label());
                let mut shown = Vec::new();
                let mut all_kept = true;
                for id in &ids {
                    let message = if self.o.keep_deleted.load(Ordering::Relaxed) { self.learn(id, &channel) } else { None };
                    let quoted = format!("\"{id}\"");
                    match find(&buf[start..end], quoted.as_bytes()).filter(|_| self.keep(id)) {
                        Some(p) => {
                            zero(&mut buf[start + p + 1..start + p + 1 + id.len()]);
                            let ready = message.and_then(|m| self.with_lines(id, m, Some(&at)));
                            self.remember(id, at.clone(), long.clone(), ready.is_some());
                            self.logged(&channel, id);
                            shown.extend(ready);
                        }
                        None => all_kept = false,
                    }
                }
                // One event per gateway message: the first in place of this one when it deletes
                // nothing else, the rest in place of the next typing indicators
                let mut rest = shown.into_iter();
                if all_kept {
                    if let Some(first) = rest.next() {
                        if !self.send(buf, &first) {
                            self.state.lock().unwrap().pending.push_back(first);
                        }
                    }
                }
                let mut g = self.state.lock().unwrap();
                g.pending.extend(rest);
                while g.pending.len() > PENDING_MAX {
                    g.pending.pop_front();
                }
            }
            "LOAD_MESSAGES_SUCCESS" => {
                if let Some(d) = self.loaded(&channel, d) {
                    let json = format!(r#"{{"t":"LOAD_MESSAGES_SUCCESS","s":null,"op":0,"d":{d}}}"#);
                    self.evi.replace_event(&json);
                }
            }
            "TYPING_START" => {
                let next = self.state.lock().unwrap().pending.pop_front();
                if let Some(m) = next {
                    if !self.send(buf, &m) {
                        self.state.lock().unwrap().pending.push_front(m);
                    }
                }
            }
            _ => {}
        }
    }

    /// The desktop copy's settings, with the same keys (Evi keeps them in one place for both)
    fn options(&self) -> Vec<Opt> {
        vec![
            Opt::switch("keepDeleted", "Keep deleted messages", "Deleted messages stay in the chat, tinted red and marked Deleted.", true),
            Opt::switch("logEdits", "Keep edit history", "Edited messages show what they said before, under the message.", true),
            Opt::switch("ignoreOwnDeletes", "Ignore my own deletes", "Messages you delete yourself disappear as usual.", true),
            Opt::switch("ignoreSelf", "Ignore my own messages", "Never log your messages, whoever deletes or edits them.", false),
            Opt::switch("ignoreBots", "Ignore bots", "Don't log messages from bots and apps.", false),
            Opt::switch(
                "saveMedia",
                "Keep deleted pictures, videos and files",
                "Saves the attachments in the channel you're looking at as they arrive (pictures as a smaller copy, other files up to 5 MB, on this PC), so a deleted message still shows them.",
                true,
            ),
            Opt::number("limit", "Messages logged per channel", "Past this, the oldest are forgotten, and deleted ones among them disappear for real.", 50, 10, 200, 10),
        ]
    }

    /// How much is logged, and a button to forget it
    fn panel(&self) -> Vec<Row> {
        let (deleted, edited) = self.counts();
        vec![Row {
            id: "clear".into(),
            title: "Logged right now".into(),
            text: format!("{deleted} deleted, {edited} edited since Discord started."),
            button: Some("Clear logged messages".into()),
            danger: true,
            enabled: deleted + edited > 0,
        }]
    }

    fn pressed(&self, id: &str) {
        if id == "clear" {
            let (deleted, edited) = self.clear();
            self.evi.log(&format!("cleared {deleted} deleted, {edited} edited"));
        }
    }

    /// "Clear Logged Messages" on a channel, thread, group DM, DM or server with logged messages
    fn menu(&self, target: &MenuTarget) -> Vec<MenuItem> {
        let ids = self.logged_in(&self.menu_channels(target));
        if ids.is_empty() {
            return Vec::new();
        }
        let (deleted, edited) = {
            let g = self.state.lock().unwrap();
            let deleted = ids.iter().filter(|i| g.deleted.contains_key(*i)).count();
            (deleted, ids.len() - deleted)
        };
        vec![MenuItem::new("clear-channels", "Clear Logged Messages").subtext(&count_label(deleted, edited)).danger()]
    }

    fn menu_pressed(&self, id: &str, target: &MenuTarget) {
        if id != "clear-channels" {
            return;
        }
        let ids = self.logged_in(&self.menu_channels(target));
        self.purge(&ids);
        let mut g = self.state.lock().unwrap();
        for id in &ids {
            g.deleted.remove(id);
            g.edits.remove(id);
            g.rewritten.remove(id);
        }
        drop(g);
        self.evi.log(&format!("cleared {} logged messages from a menu", ids.len()));
        self.evi.refresh();
    }

    /// Deleted messages: Phoenix tints their rows red itself (so the tint scrolls with them)
    fn tinted(&self) -> Vec<String> {
        let g = self.state.lock().unwrap();
        g.marked.iter().filter(|id| g.deleted.contains_key(*id)).cloned().collect()
    }

    /// A deleted message: "Deleted 1:05 AM" after its text, where Phoenix puts "(edited)", the full
    /// date on hover, and its text red
    fn labels(&self) -> Vec<Label> {
        let g = self.state.lock().unwrap();
        g.marked
            .iter()
            .filter(|id| !g.rewritten.contains(*id))
            .filter_map(|id| Some((id, g.deleted.get(id)?)))
            .map(|(id, (at, long))| Label { id: id.clone(), text: format!("Deleted {at}"), tooltip: format!("Deleted {long}") })
            .collect()
    }

    /// An edited message's previous versions, under its text. Where Phoenix can take a new text
    /// (`lines`) they're in the message's own text. Your own messages until they're deleted get
    /// them there only after `HIDE` (Phoenix fills the edit box with a message's text, and keeps
    /// what follows the marker out of it); without that, here, drawn by Phoenix under the text
    fn notes(&self) -> Vec<Note> {
        let rewrite = self.evi.has(Feature::Rewrite);
        let hide = self.evi.has(Feature::Hide);
        let g = self.state.lock().unwrap();
        g.marked
            .iter()
            .filter_map(|id| Some((id, g.edits.get(id)?)))
            .filter(|(id, _)| !rewrite || !hide && g.mine(id) && !g.deleted.contains_key(*id))
            .flat_map(|(id, versions)| history(id, versions))
            .collect()
    }
}

/// Previous versions shown under a message (the newest)
const VERSIONS_MAX: usize = 5;
/// Longest previous version Phoenix is asked to draw (Discord's own limit is 4000)
const TEXT_MAX: usize = 4000;

/// "Edited from", then the previous versions, oldest first, each its time then its text, drawn
/// as Phoenix draws a message's text (formatting, emoji, links), as on desktop
fn history(id: &str, versions: &[(String, String)]) -> Vec<Note> {
    let shown = &versions[versions.len().saturating_sub(VERSIONS_MAX)..];
    let caption = if versions.len() > shown.len() { format!("Edited from (last {VERSIONS_MAX})") } else { "Edited from".to_string() };
    let tip = match versions.len() {
        1 => "This message was edited once. What it said before:".to_string(),
        n => format!("This message was edited {n} times. What it said before:"),
    };
    let note = |text: String, tooltip: String, formatted: bool| Note { id: id.to_string(), text, tooltip, formatted };
    let mut out = vec![note(caption, tip, false)];
    for (at, text) in shown {
        let text: String = text.trim().chars().take(TEXT_MAX).collect();
        out.push(note(at.clone(), format!("What it said until {at}"), false));
        out.push(if text.is_empty() { note("(no text)".into(), String::new(), false) } else { note(text, String::new(), true) });
    }
    out
}

/// A previous version on one subtext line: its line breaks as spaces, no code blocks (a ``` would
/// swallow what follows), at most 300 characters
fn one_line(text: &str) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ").replace('`', "\\`");
    let mut out: String = flat.chars().take(300).collect();
    if flat.chars().count() > 300 {
        out.push('\u{2026}');
    }
    if out.is_empty() {
        "(no text)".into()
    } else {
        out
    }
}

/// A message's text as Discord has it, its previous versions and when it was deleted, from text
/// Message Logger wrote (`subtext`), as Phoenix keeps it in its copy
fn split_ours(content: &str) -> (String, Vec<(String, String)>, Option<String>) {
    // RED, and the marker Message Logger 1.3.0 used (Phoenix keeps it in what it saved)
    let unmarked = [RED, OLD_RED, HIDE].iter().fold(content.to_string(), |c, m| c.replace(&format!(" {m}"), "").replace(m, ""));
    let mut text = unmarked.as_str();
    let mut deleted = None;
    let is_time = |t: &str| (t.ends_with(" AM") || t.ends_with(" PM")) && t.len() <= 8 && t.contains(':');
    for lead in ["\n-# Deleted ", "-# Deleted "] {
        let at = if lead.starts_with('\n') { text.rfind(lead) } else { text.starts_with(lead).then_some(0) };
        if let Some(p) = at.filter(|&p| is_time(&text[p + lead.len()..])) {
            deleted = Some(text[p + lead.len()..].to_string());
            text = &text[..p];
            break;
        }
    }
    let mut versions = Vec::new();
    // (caption, each version's line start): what 1.3.1 writes, then what 1.3.0 wrote
    for (head, line) in [(EDITED_HEAD, EDITED_LINE), ("-# Edited from:", "-# ")] {
        let at = if text.starts_with(head) { Some(0) } else { text.rfind(&format!("\n{head}")).map(|p| p + 1) };
        let Some(p) = at else { continue };
        let mut rest = text[p + head.len()..].split('\n');
        // the caption's line ends with it
        if rest.next() != Some("") {
            continue;
        }
        let parsed: Option<Vec<(String, String)>> = rest
            .map(|l| {
                let (at, said) = l.strip_prefix(line)?.split_once(" \u{00b7} ")?;
                Some((at.to_string(), if said == "(no text)" { String::new() } else { said.replace("\\`", "`") }))
            })
            .collect();
        if let Some(v) = parsed.filter(|v| !v.is_empty()) {
            versions = v;
            text = text[..p].strip_suffix('\n').unwrap_or(&text[..p]);
            // and the blank line written between a quote and the versions
            if let Some(t) = text.strip_suffix('\n').filter(|t| t.rsplit('\n').next().is_some_and(|l| l.starts_with('>'))) {
                text = t;
            }
            break;
        }
    }
    (text.to_string(), versions, deleted)
}

/// The red marker before 1.3.1 (Phoenix drops it before drawing, so it never coloured anything)
const OLD_RED: &str = "\u{2063}\u{2064}";

/// A deleted message's text, each line red (`RED` after it; not blank lines, which end paragraphs,
/// or code fences, whose language would change)
fn mark_red(text: &str) -> String {
    text.split('\n')
        .map(|l| if l.trim().is_empty() || l.trim_start().starts_with("```") { l.to_string() } else { format!("{l} {RED}") })
        .collect::<Vec<_>>()
        .join("\n")
}

/// How the previous versions start: a quote (Phoenix draws a bar down its left, as desktop's
/// Message Logger does) of subtext lines, the caption first
const EDITED_HEAD: &str = "> -# Edited from";
/// Each previous version's line in it
const EDITED_LINE: &str = "> -# ";

/// Text after a message's own: the previous versions in a quote, then the deleted line
fn subtext(versions: &[(String, String)], deleted: Option<&str>) -> String {
    let shown = &versions[versions.len().saturating_sub(VERSIONS_MAX)..];
    let mut out = String::new();
    if !shown.is_empty() {
        out.push('\n');
        out.push_str(EDITED_HEAD);
        for (at, text) in shown {
            out.push_str(&format!("\n{EDITED_LINE}{at} \u{00b7} {}", one_line(text)));
        }
    }
    if let Some(at) = deleted {
        out.push_str(&format!("\n-# Deleted {at}"));
    }
    out
}

impl MessageLogger {
    /// (deleted, edited) messages logged since Phoenix started
    fn counts(&self) -> (usize, usize) {
        let g = self.state.lock().unwrap();
        (g.deleted.len(), g.edits.keys().filter(|id| !g.deleted.contains_key(*id)).count())
    }

    /// Clears everything logged: deleted messages go for real and edited ones lose their previous
    /// versions (`purge`); returns how many there were
    fn clear(&self) -> (usize, usize) {
        let counts = self.counts();
        let ids: Vec<String> = {
            let g = self.state.lock().unwrap();
            g.deleted.keys().chain(g.edits.keys()).cloned().collect()
        };
        self.purge(&ids);
        let mut g = self.state.lock().unwrap();
        g.deleted.clear();
        g.edits.clear();
        g.rewritten.clear();
        g.pending.clear();
        g.logged.clear();
        g.marked.clear();
        drop(g);
        self.evi.refresh();
        counts
    }

    /// Logged messages gone for real, as without Message Logger: Phoenix gets Discord's delete for a
    /// deleted one and the message as Discord has it now for an edited one (its previous versions
    /// leave its text), and Message Logger forgets them and their kept attachments
    fn purge(&self, ids: &[String]) {
        let dispatch = self.evi.has(Feature::Dispatch);
        let mut events = Vec::new();
        let mut files = Vec::new();
        {
            let mut g = self.state.lock().unwrap();
            for id in ids {
                let raw = g.raw.get(id).and_then(|r| serde_json::from_str::<Value>(r).ok());
                let mine = g.mine(id);
                let deleted = g.deleted.remove(id).is_some();
                let edited = g.edits.remove(id).is_some();
                let rewritten = g.rewritten.remove(id);
                if deleted {
                    if let Some(m) = raw.as_ref() {
                        files.extend(attachment_files(m));
                    }
                }
                if !dispatch {
                    continue;
                }
                if deleted {
                    // Its channel: from the message, or from the channel it was logged in
                    let channel = raw.as_ref().and_then(|m| m.get("channel_id").and_then(Value::as_str).map(String::from)).or_else(|| g.logged.iter().find(|(_, l)| l.contains(id)).map(|(c, _)| c.clone()));
                    let Some(channel) = channel else { continue };
                    let mut d = serde_json::json!({ "id": id, "channel_id": channel });
                    if let Some(guild) = raw.as_ref().and_then(|m| m.get("guild_id")).filter(|g| g.is_string()) {
                        d["guild_id"] = guild.clone();
                    }
                    events.push(serde_json::json!({ "t": "MESSAGE_DELETE", "d": d }));
                    continue;
                }
                let Some(m) = raw else { continue };
                if edited && (rewritten || !mine || self.evi.has(Feature::Hide)) {
                    events.push(serde_json::json!({ "t": "MESSAGE_UPDATE", "d": m }));
                }
            }
            for list in g.logged.values_mut() {
                list.retain(|i| !ids.contains(i));
            }
            g.marked.retain(|i| !ids.contains(i));
        }
        for e in events {
            self.evi.dispatch(&e.to_string());
        }
        for f in files {
            self.forget_file(&f);
        }
    }

    /// A message was logged in a channel: past the limit, the channel's oldest go for real
    fn logged(&self, channel: &str, id: &str) {
        if channel.is_empty() {
            return;
        }
        let limit = self.o.limit.load(Ordering::Relaxed);
        let over: Vec<String> = {
            let mut g = self.state.lock().unwrap();
            let list = g.logged.entry(channel.to_string()).or_default();
            if !list.iter().any(|i| i == id) {
                list.push_back(id.to_string());
            }
            let n = list.len().saturating_sub(limit);
            list.drain(..n).collect()
        };
        if !over.is_empty() {
            self.purge(&over);
            self.evi.refresh();
        }
    }

    /// The channels a menu's target covers: its channel, or a server's channels with logged messages
    fn menu_channels(&self, target: &MenuTarget) -> Vec<String> {
        match target.kind {
            MenuKind::Channel | MenuKind::User => target.channel.iter().cloned().collect(),
            MenuKind::Guild => {
                let Some(guild) = target.guild.as_deref() else { return Vec::new() };
                let g = self.state.lock().unwrap();
                g.logged
                    .iter()
                    .filter(|(_, ids)| ids.iter().any(|i| g.raw.get(i).and_then(|r| serde_json::from_str::<Value>(r).ok()).is_some_and(|m| m.get("guild_id").and_then(Value::as_str) == Some(guild))))
                    .map(|(c, _)| c.clone())
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    /// Deleted or edited messages logged in these channels
    fn logged_in(&self, channels: &[String]) -> Vec<String> {
        let g = self.state.lock().unwrap();
        channels
            .iter()
            .filter_map(|c| g.logged.get(c))
            .flatten()
            .filter(|i| g.deleted.contains_key(*i) || g.edits.contains_key(*i))
            .cloned()
            .collect()
    }

    /// The limit went down: every channel's oldest past it go
    fn trim_all(&self) {
        let limit = self.o.limit.load(Ordering::Relaxed);
        let over: Vec<String> = {
            let mut g = self.state.lock().unwrap();
            g.logged
                .values_mut()
                .flat_map(|l| {
                    let n = l.len().saturating_sub(limit);
                    l.drain(..n).collect::<Vec<_>>()
                })
                .collect()
        };
        if !over.is_empty() {
            self.purge(&over);
            self.evi.refresh();
        }
    }

    /// Keeps a copy of a new message's attachments, in the channel you're looking at (as desktop
    /// does): pictures as a smaller copy, other files up to 5 MB
    fn save_media(&self, channel: &str, d: &Value) {
        if !self.o.save_media.load(Ordering::Relaxed) || !self.evi.has(Feature::Files) || !self.evi.has(Feature::Fetch) {
            return;
        }
        let Some(list) = d.get("attachments").and_then(|a| a.as_array()).filter(|a| !a.is_empty()) else { return };
        if self.evi.here().map(|h| h.channel).as_deref() != Some(channel) {
            return;
        }
        for a in list {
            let Some((name, url)) = download_of(a) else { continue };
            let (evi, files) = (self.evi, self.files.clone());
            self.evi.fetch(Request::get(url), move |r| {
                let Ok(r) = r else { return };
                if !r.ok() || r.body.is_empty() || !evi.keep_file(&name, &r.body) {
                    return;
                }
                let mut f = files.lock().unwrap();
                load_files(&evi, &mut f);
                f.kept.retain(|k| k.0 != name);
                f.kept.push_back((name, r.body.len() as u64));
                let mut total: u64 = f.kept.iter().map(|k| k.1).sum();
                while total > FILES_MAX {
                    let Some((old, size)) = f.kept.pop_front() else { break };
                    evi.forget_file(&old);
                    total -= size;
                }
                save_files(&evi, &f);
            });
        }
    }

    /// A deleted message's attachments that have no copy (it came before Evi started, or in
    /// another channel): kept now, while Discord's link still works, and the message, `d` as
    /// Phoenix has it, is sent again pointing at the copies
    fn rescue_media(&self, d: &Value) {
        if !self.o.save_media.load(Ordering::Relaxed) || !self.evi.has(Feature::Files) || !self.evi.has(Feature::Fetch) {
            return;
        }
        let Some(list) = d.get("attachments").and_then(|a| a.as_array()).filter(|l| !l.is_empty()) else { return };
        let missing: Vec<(String, String)> = list.iter().filter_map(download_of).filter(|(name, _)| self.evi.file_url(name).is_none()).collect();
        if missing.is_empty() {
            return;
        }
        for (name, url) in missing {
            let (evi, files) = (self.evi, self.files.clone());
            self.evi.fetch(Request::get(url), move |r| {
                let r = match r {
                    Ok(r) => r,
                    Err(e) => return evi.log(&format!("a deleted message's attachment wasn't downloaded: {e}")),
                };
                if !r.ok() || r.body.is_empty() || !evi.keep_file(&name, &r.body) {
                    return evi.log(&format!("a deleted message's attachment wasn't kept: status {}, {} bytes", r.status, r.body.len()));
                }
                evi.log(&format!("a deleted message's attachment was kept ({} bytes)", r.body.len()));
                {
                    let mut f = files.lock().unwrap();
                    load_files(&evi, &mut f);
                    f.kept.retain(|k| k.0 != name);
                    f.kept.push_back((name.clone(), r.body.len() as u64));
                    save_files(&evi, &f);
                }
            });
        }
    }

    fn forget_file(&self, name: &str) {
        if !self.evi.forget_file(name) {
            return;
        }
        let mut f = self.files.lock().unwrap();
        load_files(&self.evi, &mut f);
        f.kept.retain(|k| k.0 != name);
        save_files(&self.evi, &f);
    }

    /// What goes under a message's text: its previous versions (in your own messages, until
    /// they're deleted, only where Phoenix keeps them out of the edit box: see `hidden`; else
    /// they're notes, see `notes`), and "Deleted" with the time it was deleted
    fn lines(&self, id: &str, deleted: Option<&str>) -> String {
        if !self.evi.has(Feature::Rewrite) {
            return String::new();
        }
        let g = self.state.lock().unwrap();
        let versions = if g.mine(id) && deleted.is_none() && !self.evi.has(Feature::Hide) { &[][..] } else { g.edits.get(id).map_or(&[][..], |v| v.as_slice()) };
        subtext(versions, deleted)
    }

    /// The message `d` with its lines (`lines`) after its text; None when there are none
    fn with_lines(&self, id: &str, mut d: Value, deleted: Option<&str>) -> Option<Value> {
        let extra = self.lines(id, deleted);
        // Your own message you can still edit: what's added goes after HIDE, out of the edit box
        let hidden = deleted.is_none() && self.state.lock().unwrap().mine(id);

        let content = d.get("content")?.as_str()?.to_string();
        if extra.is_empty() {
            return None;
        }
        // Deleted: its text and the "Deleted" line (the last) red, where GPUI can colour it
        let (body, extra) = if deleted.is_some() && self.evi.has(Feature::Colour) {
            (mark_red(content.trim_end()), format!("{extra} {RED}"))
        } else {
            (content.trim_end().to_string(), extra)
        };
        // Its own last line a quote: a blank line, or the versions would join that quote
        let gap = if extra.starts_with(&format!("\n{EDITED_HEAD}")) && body.rsplit('\n').next().is_some_and(|l| l.starts_with('>')) { "\n" } else { "" };
        // Phoenix's "(edited)" goes after the last line, under the versions: they say it already
        if extra.contains(&format!("\n{EDITED_HEAD}")) {
            d["edited_timestamp"] = Value::Null;
        }
        let hide = if hidden { HIDE } else { "" };
        d["content"] = Value::String(format!("{body}{hide}{gap}{extra}").trim_start_matches('\n').to_string());
        if deleted.is_some() {
            // Copies are kept, but messages keep Discord's links: Phoenix drops attachment links
            // that aren't Discord's without fetching them (live test 2026-12-17), so pointing at
            // the copy hid the picture at once. The copies wait for a hook on Phoenix's media fetch
            self.rescue_media(&d);
        }
        Some(d)
    }

    /// A channel's history as Phoenix loaded it from Discord (`d`: its `channel_id` and `messages`,
    /// newest first), with the kept deleted messages Discord left out back in it and edited ones'
    /// previous versions under their text; None when nothing changes
    fn loaded(&self, channel: &str, mut d: Value) -> Option<Value> {
        let num = |m: &Value| m.get("id").and_then(|v| v.as_str()).and_then(|id| id.parse::<u64>().ok()).unwrap_or(0);
        let list = d.get_mut("messages")?.as_array_mut()?;
        let oldest = list.iter().map(num).filter(|&n| n > 0).min()?;
        {
            // About to be on screen: marked again, however long ago they were logged
            let mut g = self.state.lock().unwrap();
            let loaded = list.iter().rev().filter_map(|m| m.get("id").and_then(|v| v.as_str()).map(String::from));
            let ids: Vec<String> = g.logged.get(channel).into_iter().flatten().cloned().chain(loaded).collect();
            for id in ids {
                if g.deleted.contains_key(&id) || g.edits.contains_key(&id) {
                    g.mark(&id);
                }
            }
        }
        let mut changed = false;
        if self.o.log_edits.load(Ordering::Relaxed) {
            for m in list.iter_mut() {
                let Some(id) = m.get("id").and_then(|v| v.as_str()).map(String::from) else { continue };
                let deleted = self.state.lock().unwrap().deleted.contains_key(&id);
                if deleted || !self.state.lock().unwrap().edits.contains_key(&id) {
                    continue;
                }
                if let Some(n) = self.with_lines(&id, m.clone(), None) {
                    *m = n;
                    changed = true;
                }
            }
        }
        if self.o.keep_deleted.load(Ordering::Relaxed) {
            let have: std::collections::HashSet<String> = list.iter().filter_map(|m| m.get("id").and_then(|v| v.as_str()).map(String::from)).collect();
            let kept: Vec<(String, String)> = {
                let g = self.state.lock().unwrap();
                g.logged.get(channel).into_iter().flatten().filter_map(|id| g.deleted.get(id).map(|(at, _)| (id.clone(), at.clone()))).collect()
            };
            let mut back = 0;
            for (id, at) in kept {
                if have.contains(&id) || id.parse::<u64>().map_or(true, |n| n < oldest) {
                    continue;
                }
                let Some(m) = self.learn(&id, channel).and_then(|m| self.with_lines(&id, m, Some(&at))) else { continue };
                list.push(m);
                back += 1;
            }
            if back > 0 {
                list.sort_by_key(|m| std::cmp::Reverse(num(m)));
                self.evi.log(&format!("{back} deleted messages kept in a channel's loaded history"));
                changed = true;
            }
        }
        changed.then_some(d)
    }

    /// Phoenix gets the message `d` as a MESSAGE_UPDATE in place of the gateway message in `buf`
    /// (with its sequence number); false when it can't take it
    fn send(&self, buf: &[u8], d: &Value) -> bool {
        let seq = serde_json::from_slice::<Value>(buf).ok().and_then(|v| v.get("s").cloned()).unwrap_or(Value::Null);
        // The event's name first, as Discord sends it (Evi and plugins read it from the start)
        let json = format!(r#"{{"t":"MESSAGE_UPDATE","s":{seq},"op":0,"d":{d}}}"#);
        self.evi.replace_event(&json)
    }

    /// A message as Discord has it: as it last arrived, or Phoenix's copy when it didn't arrive
    /// while Evi ran (who wrote it and what it said are noted, as for a new one, and lines Message
    /// Logger wrote into Phoenix's copy are read back)
    fn learn(&self, id: &str, channel: &str) -> Option<Value> {
        let raw = self.state.lock().unwrap().raw.get(id).cloned();
        if let Some(m) = raw.and_then(|r| serde_json::from_str::<Value>(&r).ok()) {
            return Some(m);
        }
        let mut m: Value = serde_json::from_str(&self.evi.message(channel, id)?).ok()?;
        let (text, versions, deleted) = split_ours(m.get("content")?.as_str()?);
        m["content"] = Value::String(text.clone());
        let author = m.pointer("/author/id").and_then(|v| v.as_str())?.to_string();
        let bot = m.pointer("/author/bot").and_then(|v| v.as_bool()).unwrap_or(false);
        let when = m.get("edited_timestamp").and_then(|v| v.as_str()).or_else(|| m.get("timestamp").and_then(|v| v.as_str())).map_or_else(|| self.evi.now_label(), |t| self.evi.time_label(t));
        if !self.state.lock().unwrap().seen.contains_key(id) {
            self.record(id.to_string(), author, bot, Some(text), when);
        }
        let mut g = self.state.lock().unwrap();
        if !versions.is_empty() || deleted.is_some() {
            g.mark(id);
        }
        if !versions.is_empty() {
            g.edits.entry(id.to_string()).or_insert(versions);
        }
        if let Some(at) = deleted {
            g.deleted.entry(id.to_string()).or_insert_with(|| (at.clone(), format!("Deleted {at}")));
            g.rewritten.insert(id.to_string());
        }
        drop(g);
        self.keep_raw(id.to_string(), m.to_string());
        Some(m)
    }

    /// The message as Discord sent it, for showing it again when it's deleted
    fn keep_raw(&self, id: String, raw: String) {
        let mut g = self.state.lock().unwrap();
        if g.raw.insert(id.clone(), raw).is_none() {
            g.raw_order.push_back(id);
        }
        while g.raw_order.len() > RAW_MAX {
            if let Some(old) = g.raw_order.pop_front() {
                g.raw.remove(&old);
            }
        }
    }

    fn record(&self, id: String, author: String, bot: bool, content: Option<String>, at: String) {
        let mut g = self.state.lock().unwrap();
        if g.seen.insert(id.clone(), Seen { author, bot, content, at }).is_none() {
            g.order.push_back(id);
        }
        while g.order.len() > AUTHORS_MAX {
            if let Some(old) = g.order.pop_front() {
                g.seen.remove(&old);
                g.edits.remove(&old);
            }
        }
    }

    /// An edit: what it said before becomes a previous version (only for messages seen arriving,
    /// whose text is known)
    fn edited(&self, id: &str, content: String, at: Option<String>) {
        if !self.o.log_edits.load(Ordering::Relaxed) {
            return;
        }
        let mut g = self.state.lock().unwrap();
        let me = g.me.clone();
        let Some(seen) = g.seen.get_mut(id) else { return };
        let ignored = seen.bot && self.o.ignore_bots.load(Ordering::Relaxed) || me.as_deref() == Some(seen.author.as_str()) && self.o.ignore_self.load(Ordering::Relaxed);
        let Some(old) = seen.content.replace(content.clone()) else { return };
        if old == content {
            return;
        }
        let when = std::mem::replace(&mut seen.at, at.unwrap_or_else(|| self.evi.now_label()));
        if ignored {
            return;
        }
        let versions = g.edits.entry(id.to_string()).or_default();
        versions.push((when, old));
        if versions.len() > 20 {
            versions.remove(0);
        }
        g.mark(id);
        drop(g);
        self.evi.refresh();
    }

    /// Whether a deleted message is kept, by the options
    fn keep(&self, id: &str) -> bool {
        if !self.o.keep_deleted.load(Ordering::Relaxed) {
            return false;
        }
        let g = self.state.lock().unwrap();
        let Some(seen) = g.seen.get(id) else { return true };
        let mine = g.me.as_deref() == Some(seen.author.as_str());
        !(mine && (self.o.ignore_own_deletes.load(Ordering::Relaxed) || self.o.ignore_self.load(Ordering::Relaxed)) || seen.bot && self.o.ignore_bots.load(Ordering::Relaxed))
    }

    fn remember(&self, id: &str, at: String, long: String, rewritten: bool) {
        let mut g = self.state.lock().unwrap();
        g.deleted.insert(id.to_string(), (at, long));
        g.mark(id);
        if rewritten {
            g.rewritten.insert(id.to_string());
        }
        drop(g);
        self.evi.refresh();
    }
}

export!(MessageLogger);

// ---- kept attachments ---------------------------------------------------------------------------

/// "3 deleted, 1 edited", leaving out what's 0 (as on desktop)
fn count_label(deleted: usize, edited: usize) -> String {
    let mut parts = Vec::new();
    if deleted > 0 {
        parts.push(format!("{deleted} deleted"));
    }
    if edited > 0 {
        parts.push(format!("{edited} edited"));
    }
    parts.join(", ")
}

/// An attachment's kept copy's name: its id and its extension
fn file_name(a: &Value) -> Option<String> {
    let id = a.get("id")?.as_str()?;
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let ext: String = a
        .get("filename")
        .and_then(|f| f.as_str())
        .and_then(|f| f.rsplit_once('.'))
        .map(|(_, e)| e.to_ascii_lowercase())
        .filter(|e| !e.is_empty() && e.len() <= 8 && e.bytes().all(|b| b.is_ascii_alphanumeric()))
        .unwrap_or_else(|| "bin".into());
    Some(format!("{id}.{ext}"))
}

fn is_picture(a: &Value) -> bool {
    let kind = a.get("content_type").and_then(|c| c.as_str()).unwrap_or("");
    kind.starts_with("image/") || kind.is_empty() && a.get("width").is_some_and(|w| w.is_u64()) && a.get("duration_secs").is_none()
}

/// What to download for an attachment: (kept name, URL). Pictures through Discord's media proxy at
/// most PICTURE_MAX wide or tall; other files up to FILE_MAX, as they are
fn download_of(a: &Value) -> Option<(String, String)> {
    let name = file_name(a)?;
    if is_picture(a) {
        let proxy = a.get("proxy_url")?.as_str()?;
        let (w, h) = (a.get("width").and_then(|v| v.as_u64()).unwrap_or(0), a.get("height").and_then(|v| v.as_u64()).unwrap_or(0));
        let url = if w > PICTURE_MAX || h > PICTURE_MAX {
            let k = PICTURE_MAX as f64 / w.max(h) as f64;
            let sep = if proxy.contains('?') { '&' } else { '?' };
            format!("{proxy}{sep}width={}&height={}", ((w as f64 * k).round() as u64).max(1), ((h as f64 * k).round() as u64).max(1))
        } else {
            proxy.to_string()
        };
        return Some((name, url));
    }
    if a.get("size").and_then(|s| s.as_u64()).is_none_or(|s| s > FILE_MAX) {
        return None;
    }
    Some((name, a.get("url")?.as_str()?.to_string()))
}

/// Every kept copy's name a message could have
fn attachment_files(m: &Value) -> Vec<String> {
    m.get("attachments").and_then(|a| a.as_array()).map_or(Vec::new(), |l| l.iter().filter_map(file_name).collect())
}

fn load_files(evi: &Evi, f: &mut Files) {
    if f.loaded {
        return;
    }
    f.loaded = true;
    if let Some(s) = evi.load("files") {
        f.kept = s.lines().filter_map(|l| l.split_once(' ')).filter_map(|(n, b)| Some((n.to_string(), b.parse().ok()?))).collect();
    }
}

fn save_files(evi: &Evi, f: &Files) {
    let s: String = f.kept.iter().map(|(n, b)| format!("{n} {b}\n")).collect();
    evi.save("files", &s);
}

// ---- payloads -----------------------------------------------------------------------------------

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// The payload's `d`: (value, start, end)
fn payload_d(buf: &[u8]) -> Option<(Value, usize, usize)> {
    let k = find(buf, b"\"d\":")? + 4;
    let mut it = serde_json::Deserializer::from_slice(buf.get(k..)?).into_iter::<Value>();
    let v = it.next()?.ok()?;
    Some((v, k, k + it.byte_offset()))
}

fn zero(digits: &mut [u8]) {
    for b in digits.iter_mut().filter(|b| b.is_ascii_digit()) {
        *b = b'0';
    }
}

/// Zeros the value of `d`'s own `"id"` (not `channel_id` or `guild_id`)
fn hide_top_level_id(d: &mut [u8]) {
    let mut i = 0;
    while let Some(k) = find(&d[i..], b"\"id\":\"") {
        let at = i + k;
        if at > 0 && (d[at - 1] == b'{' || d[at - 1] == b',') {
            let v = at + 6;
            if let Some(len) = d[v..].iter().position(|&b| b == b'"') {
                zero(&mut d[v..v + len]);
            }
            return;
        }
        i = at + 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin() -> MessageLogger {
        MessageLogger::new(Evi::for_tests())
    }

    fn run(p: &MessageLogger, s: &str) -> String {
        let mut b = s.as_bytes().to_vec();
        let t = s.split('"').nth(3).unwrap().to_string();
        p.gateway(&t, &mut b);
        String::from_utf8(b).unwrap()
    }

    /// What Phoenix gets: the replacement when there is one, else the event as changed in place
    fn sent(p: &MessageLogger, s: &str) -> String {
        let _ = Evi::replaced_for_tests();
        let out = run(p, s);
        Evi::replaced_for_tests().unwrap_or(out)
    }

    /// A message's text as sent, without the red markers (checked in `deleted_text_is_red`)
    fn content(json: &str) -> String {
        let v: Value = serde_json::from_str(json).unwrap();
        v["d"]["content"].as_str().unwrap().replace(&format!(" {RED}"), "")
    }

    #[test]
    fn deleted_text_is_red() {
        let p = plugin();
        p.settings("{}");
        run(&p, r#"{"t":"READY","s":1,"op":0,"d":{"user":{"id":"111"},"guilds":[]}}"#);
        run(&p, r#"{"t":"MESSAGE_CREATE","s":2,"op":0,"d":{"id":"801","channel_id":"80","author":{"id":"222"},"content":"see https://x.com/a\n\n```rs\nlet a = 1;\n```"}}"#);
        let out = sent(&p, r#"{"t":"MESSAGE_DELETE","s":3,"op":0,"d":{"id":"801","channel_id":"80"}}"#);
        let v: Value = serde_json::from_str(&out).unwrap();
        let r = format!(" {RED}");
        assert_eq!(v["d"]["content"].as_str().unwrap(), format!("see https://x.com/a{r}\n\n```rs\nlet a = 1;{r}\n```\n-# Deleted 1:05 AM{r}"));
        // Read back from Phoenix's copy: the markers go, the rest is as before
        assert_eq!(split_ours(v["d"]["content"].as_str().unwrap()), ("see https://x.com/a\n\n```rs\nlet a = 1;\n```".to_string(), vec![], Some("1:05 AM".to_string())));
        // Edits aren't red
        run(&p, r#"{"t":"MESSAGE_CREATE","s":4,"op":0,"d":{"id":"802","channel_id":"80","author":{"id":"222"},"content":"a"}}"#);
        let out = sent(&p, r#"{"t":"MESSAGE_UPDATE","s":5,"op":0,"d":{"id":"802","channel_id":"80","content":"b"}}"#);
        assert!(!out.contains(RED));
    }

    /// Phoenix is asked to mark the newest MARKS_MAX; the rest stay logged, and are marked again
    /// when their channel is opened
    #[test]
    fn marks_are_capped_and_history_isnt() {
        let p = plugin();
        run(&p, r#"{"t":"READY","s":1,"op":0,"d":{"user":{"id":"111"},"guilds":[]}}"#);
        let total = MARKS_MAX + 40;
        for i in 0..total {
            let (id, channel) = (10_000 + i, 300 + i / 40);
            run(&p, &format!(r#"{{"t":"MESSAGE_CREATE","s":2,"op":0,"d":{{"id":"{id}","channel_id":"{channel}","author":{{"id":"222"}},"content":"x"}}}}"#));
            sent(&p, &format!(r#"{{"t":"MESSAGE_DELETE","s":3,"op":0,"d":{{"id":"{id}","channel_id":"{channel}"}}}}"#));
        }
        let t = p.tinted();
        assert_eq!(t.len(), MARKS_MAX);
        assert!(!t.contains(&"10039".to_string()) && t.contains(&"10040".to_string()) && t.contains(&(10_000 + total - 1).to_string()));
        assert_eq!(p.counts().0, total, "all still logged");
        // The first channel again: its 40 are marked, the longest ago of the others aren't
        let out = sent(&p, r#"{"t":"LOAD_MESSAGES_SUCCESS","s":null,"op":0,"d":{"channel_id":"300","messages":[{"id":"9000","channel_id":"300","author":{"id":"222"},"content":"old"}]}}"#);
        assert_eq!(out.matches("Deleted").count(), 40);
        let t = p.tinted();
        assert_eq!(t.len(), MARKS_MAX);
        assert!((10_000..10_040).all(|i| t.contains(&i.to_string())) && !t.contains(&"10040".to_string()));
        p.pressed("clear");
        assert!(p.tinted().is_empty() && p.state.lock().unwrap().marked.is_empty());
    }

    /// Opening the channel again: Discord's history leaves the deleted message out, and it goes
    /// back in (newest first) with its "Deleted" line; an older one, before the oldest loaded, doesn't
    #[test]
    fn deleted_stays_when_history_loads() {
        let p = plugin();
        run(&p, r#"{"t":"MESSAGE_CREATE","s":2,"op":0,"d":{"id":"1005","channel_id":"95","author":{"id":"222"},"content":"gone soon"}}"#);
        run(&p, r#"{"t":"MESSAGE_CREATE","s":3,"op":0,"d":{"id":"1001","channel_id":"95","author":{"id":"222"},"content":"old"}}"#);
        sent(&p, r#"{"t":"MESSAGE_DELETE","s":4,"op":0,"d":{"id":"1005","channel_id":"95"}}"#);
        sent(&p, r#"{"t":"MESSAGE_DELETE","s":5,"op":0,"d":{"id":"1001","channel_id":"95"}}"#);
        let load = r#"{"t":"LOAD_MESSAGES_SUCCESS","s":null,"op":0,"d":{"channel_id":"95","messages":[{"id":"1006","channel_id":"95","author":{"id":"222"},"content":"new"},{"id":"1003","channel_id":"95","author":{"id":"222"},"content":"mid"}]}}"#;
        let out: Value = serde_json::from_str(&sent(&p, load)).unwrap();
        let ids: Vec<&str> = out["d"]["messages"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["1006", "1005", "1003"]);
        assert!(out["d"]["messages"][1]["content"].as_str().unwrap().contains("Deleted"));
        // Nothing of ours in it: as Discord sent it
        let other = r#"{"t":"LOAD_MESSAGES_SUCCESS","s":null,"op":0,"d":{"channel_id":"96","messages":[{"id":"2","channel_id":"96","author":{"id":"222"},"content":"x"}]}}"#;
        assert_eq!(sent(&p, other), other);
    }

    /// Your own edits: the history under the message (notes), its text left as it is so the edit
    /// box gets only what you wrote; once deleted, in the text with the "Deleted" line
    #[test]
    fn own_edits_are_notes_until_deleted() {
        let p = plugin();
        p.settings("{}");
        run(&p, r#"{"t":"READY","s":1,"op":0,"d":{"user":{"id":"111"},"guilds":[]}}"#);
        run(&p, r#"{"t":"MESSAGE_CREATE","s":2,"op":0,"d":{"id":"701","channel_id":"70","author":{"id":"111"},"content":"see you at 8"}}"#);
        let edit = r#"{"t":"MESSAGE_UPDATE","s":3,"op":0,"d":{"id":"701","channel_id":"70","author":{"id":"111"},"content":"see you at 9"}}"#;
        assert_eq!(content(&sent(&p, edit)), "see you at 9");
        let notes = p.notes();
        assert_eq!(notes.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), ["Edited from", "1:05 AM", "see you at 8"]);
        assert!(notes.iter().all(|n| n.id == "701") && notes[2].formatted);
        // Someone else's: in the text, no notes
        run(&p, r#"{"t":"MESSAGE_CREATE","s":4,"op":0,"d":{"id":"702","channel_id":"70","author":{"id":"222"},"content":"a"}}"#);
        sent(&p, r#"{"t":"MESSAGE_UPDATE","s":5,"op":0,"d":{"id":"702","channel_id":"70","author":{"id":"222"},"content":"b"}}"#);
        assert!(p.notes().iter().all(|n| n.id == "701"));
        // Your own, deleted (with ignoreOwnDeletes off): the history moves into the text
        p.settings(r#"{"ignoreOwnDeletes":false}"#);
        let out = sent(&p, r#"{"t":"MESSAGE_DELETE","s":6,"op":0,"d":{"id":"701","channel_id":"70"}}"#);
        assert_eq!(content(&out), "see you at 9\n> -# Edited from\n> -# 1:05 AM \u{00b7} see you at 8\n-# Deleted 1:05 AM");
        assert!(p.notes().is_empty());
    }

    /// Clear: Phoenix gets Discord's delete for a deleted message and the message as it is for an
    /// edited one; the limit does the same to a channel's oldest
    #[test]
    fn clear_and_limit_go_for_real() {
        let p = plugin();
        p.settings(r#"{"limit":10}"#);
        run(&p, r#"{"t":"READY","s":1,"op":0,"d":{"user":{"id":"111"},"guilds":[]}}"#);
        run(&p, r#"{"t":"MESSAGE_CREATE","s":2,"op":0,"d":{"id":"851","channel_id":"85","guild_id":"9","author":{"id":"222"},"content":"a"}}"#);
        run(&p, r#"{"t":"MESSAGE_CREATE","s":3,"op":0,"d":{"id":"852","channel_id":"85","guild_id":"9","author":{"id":"222"},"content":"b"}}"#);
        sent(&p, r#"{"t":"MESSAGE_UPDATE","s":4,"op":0,"d":{"id":"851","channel_id":"85","guild_id":"9","author":{"id":"222"},"content":"a2"}}"#);
        sent(&p, r#"{"t":"MESSAGE_DELETE","s":5,"op":0,"d":{"id":"852","channel_id":"85","guild_id":"9"}}"#);
        let _ = Evi::dispatched_for_tests();
        p.pressed("clear");
        let out = Evi::dispatched_for_tests();
        assert_eq!(out.len(), 2, "{out:?}");
        assert!(out.contains(&r#"{"d":{"channel_id":"85","guild_id":"9","id":"852"},"t":"MESSAGE_DELETE"}"#.to_string()), "{out:?}");
        let upd: Value = serde_json::from_str(out.iter().find(|e| e.contains("MESSAGE_UPDATE")).unwrap()).unwrap();
        assert_eq!((upd["t"].as_str(), upd["d"]["id"].as_str(), upd["d"]["content"].as_str()), (Some("MESSAGE_UPDATE"), Some("851"), Some("a2")));
        // 11 deletes in one channel with a limit of 10: the first goes for real
        for i in 0..11 {
            run(&p, &format!(r#"{{"t":"MESSAGE_CREATE","s":2,"op":0,"d":{{"id":"86{i:02}","channel_id":"86","author":{{"id":"222"}},"content":"x"}}}}"#));
            sent(&p, &format!(r#"{{"t":"MESSAGE_DELETE","s":3,"op":0,"d":{{"id":"86{i:02}","channel_id":"86"}}}}"#));
        }
        assert_eq!(Evi::dispatched_for_tests(), vec![r#"{"d":{"channel_id":"86","id":"8600"},"t":"MESSAGE_DELETE"}"#.to_string()]);
        assert_eq!(p.tinted().len(), 10);
    }

    /// A deleted message's attachments point at their kept copies; pictures are downloaded smaller
    #[test]
    fn kept_media() {
        let big = serde_json::json!({"id":"5551","filename":"cat.PNG","content_type":"image/png","width":4000,"height":2000,"proxy_url":"https://media.discordapp.net/attachments/1/5551/cat.PNG?ex=1&is=2&hm=3&","url":"https://cdn.discordapp.com/attachments/1/5551/cat.PNG?ex=1"});
        assert_eq!(download_of(&big), Some(("5551.png".into(), "https://media.discordapp.net/attachments/1/5551/cat.PNG?ex=1&is=2&hm=3&&width=1600&height=800".into())));
        let zip = serde_json::json!({"id":"5552","filename":"a.zip","size":9_000_000,"url":"https://cdn.discordapp.com/x"});
        assert_eq!(download_of(&zip), None);
        let p = plugin();
        p.settings("{}");
        assert!(p.evi.keep_file("5553.mp4", b"video"));
        run(&p, r#"{"t":"MESSAGE_CREATE","s":2,"op":0,"d":{"id":"871","channel_id":"87","author":{"id":"222"},"content":"look","attachments":[{"id":"5553","filename":"clip.mp4","content_type":"video/mp4","url":"https://cdn.discordapp.com/attachments/87/5553/clip.mp4","proxy_url":"https://media.discordapp.net/attachments/87/5553/clip.mp4"}]}}"#);
        let out = sent(&p, r#"{"t":"MESSAGE_DELETE","s":3,"op":0,"d":{"id":"871","channel_id":"87"}}"#);
        let v: Value = serde_json::from_str(&out).unwrap();
        // Discord's links stay: Phoenix won't load others for attachments
        assert_eq!(v["d"]["attachments"][0]["url"], "https://cdn.discordapp.com/attachments/87/5553/clip.mp4");
        assert_eq!(v["d"]["attachments"][0]["id"], "5553");
        // Cleared: the copy goes too
        p.pressed("clear");
        assert_eq!(p.evi.file_url("5553.mp4"), None);
    }

    /// "Clear Logged Messages" shows on channels with logged messages and clears only those
    #[test]
    fn menu_clears_a_channel() {
        let p = plugin();
        p.settings("{}");
        run(&p, r#"{"t":"READY","s":1,"op":0,"d":{"user":{"id":"111"},"guilds":[]}}"#);
        run(&p, r#"{"t":"MESSAGE_CREATE","s":2,"op":0,"d":{"id":"901","channel_id":"90","author":{"id":"222"},"content":"a"}}"#);
        run(&p, r#"{"t":"MESSAGE_CREATE","s":3,"op":0,"d":{"id":"911","channel_id":"91","author":{"id":"222"},"content":"b"}}"#);
        sent(&p, r#"{"t":"MESSAGE_DELETE","s":4,"op":0,"d":{"id":"901","channel_id":"90"}}"#);
        sent(&p, r#"{"t":"MESSAGE_DELETE","s":5,"op":0,"d":{"id":"911","channel_id":"91"}}"#);
        let on = |c: &str| MenuTarget { kind: MenuKind::Channel, channel: Some(c.into()), ..Default::default() };
        assert_eq!(p.menu(&on("92")), Vec::new());
        let items = p.menu(&on("90"));
        assert_eq!(items.len(), 1);
        assert!(items[0].danger);
        assert_eq!(items[0].subtext.as_deref(), Some("1 deleted"));
        assert_eq!(count_label(3, 1), "3 deleted, 1 edited");
        assert_eq!(count_label(0, 2), "2 edited");
        p.menu_pressed(&items[0].id, &on("90"));
        assert!(p.menu(&on("90")).is_empty());
        assert_eq!(p.menu(&on("91")).len(), 1);
        assert!(p.tinted().contains(&"911".to_string()) && !p.tinted().contains(&"901".to_string()));
    }

    /// Its settings and the "Logged right now" row; Clear forgets what's logged
    #[test]
    fn settings_and_clear() {
        let p = plugin();
        p.settings("{}");
        let keys: Vec<String> = p.options().into_iter().map(|o| o.key).collect();
        assert_eq!(keys, ["keepDeleted", "logEdits", "ignoreOwnDeletes", "ignoreSelf", "ignoreBots", "saveMedia", "limit"]);
        assert!(!p.panel()[0].enabled);
        run(&p, r#"{"t":"READY","s":1,"op":0,"d":{"user":{"id":"111"},"guilds":[]}}"#);
        run(&p, r#"{"t":"MESSAGE_CREATE","s":2,"op":0,"d":{"id":"751","channel_id":"75","author":{"id":"222"},"content":"a"}}"#);
        run(&p, r#"{"t":"MESSAGE_CREATE","s":3,"op":0,"d":{"id":"752","channel_id":"75","author":{"id":"222"},"content":"b"}}"#);
        sent(&p, r#"{"t":"MESSAGE_UPDATE","s":4,"op":0,"d":{"id":"751","channel_id":"75","content":"a2"}}"#);
        sent(&p, r#"{"t":"MESSAGE_DELETE","s":5,"op":0,"d":{"id":"752","channel_id":"75"}}"#);
        let row = &p.panel()[0];
        assert_eq!((row.text.as_str(), row.enabled, row.danger), ("1 deleted, 1 edited since Discord started.", true, true));
        p.pressed("clear");
        assert_eq!(p.panel()[0].text, "0 deleted, 0 edited since Discord started.");
        assert!(p.tinted().is_empty() && p.labels().is_empty() && p.notes().is_empty());
    }

    #[test]
    fn keeps_deletes_and_edits() {
        let p = plugin();
        p.settings("{}");
        run(&p, r#"{"t":"READY","s":1,"op":0,"d":{"v":10,"user":{"id":"111","username":"me"},"guilds":[]}}"#);
        run(&p, r#"{"t":"MESSAGE_CREATE","s":2,"op":0,"d":{"id":"900","channel_id":"5","author":{"id":"111"},"content":"mine"}}"#);
        run(&p, r#"{"t":"MESSAGE_CREATE","s":3,"op":0,"d":{"id":"901","channel_id":"5","guild_id":"7","author":{"id":"222"},"content":"helo","timestamp":"2026-12-13T01:39:12.345000+00:00","edited_timestamp":null}}"#);
        // A deleted message comes back as itself, with a line under its text
        let out = sent(&p, r#"{"t":"MESSAGE_DELETE","s":4,"op":0,"d":{"id":"901","channel_id":"5","guild_id":"7"}}"#);
        assert!(out.starts_with(r#"{"t":"MESSAGE_UPDATE","s":4,"op":0,"d":{"#), "{out}");
        assert_eq!(content(&out), "helo\n-# Deleted 1:05 AM");
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!((v["d"]["id"].as_str(), v["d"]["author"]["id"].as_str(), v["d"]["edited_timestamp"].is_null()), (Some("901"), Some("222"), true));
        // Yours: deleted as usual
        let mine = r#"{"t":"MESSAGE_DELETE","s":5,"op":0,"d":{"guild_id":"7","id":"900","channel_id":"5"}}"#;
        assert_eq!(sent(&p, mine), mine);
        // Messages from before Evi started (text unknown) and bulk deletes: kept by hiding the id
        assert_eq!(sent(&p, r#"{"t":"MESSAGE_DELETE","s":6,"op":0,"d":{"id":"333","channel_id":"5"}}"#), r#"{"t":"MESSAGE_DELETE","s":6,"op":0,"d":{"id":"000","channel_id":"5"}}"#);
        let out = sent(&p, r#"{"t":"MESSAGE_DELETE_BULK","s":7,"op":0,"d":{"ids":["31","32"],"channel_id":"5"}}"#);
        assert!(out.contains(r#""ids":["00","00"]"#), "{out}");
        // Edits: the new text, then what it said before
        run(&p, r#"{"t":"MESSAGE_CREATE","s":8,"op":0,"d":{"id":"950","channel_id":"5","author":{"id":"222"},"content":"see you at 8"}}"#);
        let out = sent(&p, r#"{"t":"MESSAGE_UPDATE","s":9,"op":0,"d":{"id":"950","channel_id":"5","content":"see you at 9","edited_timestamp":"2026-12-13T01:40:00+00:00"}}"#);
        assert_eq!(content(&out), "see you at 9\n> -# Edited from\n> -# 1:05 AM \u{00b7} see you at 8");
        // Discord sending it again (an embed loaded): the lines stay
        let out = sent(&p, r#"{"t":"MESSAGE_UPDATE","s":10,"op":0,"d":{"id":"950","channel_id":"5","content":"see you at 9","embeds":[]}}"#);
        assert_eq!(content(&out), "see you at 9\n> -# Edited from\n> -# 1:05 AM \u{00b7} see you at 8");
        // Deleted after an edit: both
        let out = sent(&p, r#"{"t":"MESSAGE_DELETE","s":11,"op":0,"d":{"id":"950","channel_id":"5"}}"#);
        assert_eq!(content(&out), "see you at 9\n> -# Edited from\n> -# 1:05 AM \u{00b7} see you at 8\n-# Deleted 1:05 AM");
        // Your own edits aren't written into your message
        let out = sent(&p, r#"{"t":"MESSAGE_UPDATE","s":12,"op":0,"d":{"id":"900","channel_id":"5","content":"mine2"}}"#);
        assert_eq!(content(&out), "mine2");
        // Shown in the text, so no labels for them; your own edit is a note (see own_edits_are_notes_until_deleted)
        assert!(p.watched().is_empty());
        let t = p.tinted();
        assert!(t.contains(&"901".into()) && t.contains(&"333".into()) && !t.contains(&"900".into()));
        let l = p.labels();
        assert!(!l.iter().any(|l| l.id == "901" || l.id == "950"), "{l:?}");
        assert!(l.iter().any(|l| l.id == "333" && l.text == "Deleted 1:05 AM" && l.tooltip.starts_with("Deleted ") && l.tooltip.contains(", 20")), "{l:?}");
        assert!(p.notes().iter().all(|n| n.id == "900"));
        assert_eq!(p.state.lock().unwrap().edits["950"].iter().map(|(_, c)| c.as_str()).collect::<Vec<_>>(), ["see you at 8"]);
        // Off: nothing kept
        p.settings(r#"{"keepDeleted":false}"#);
        let s = r#"{"t":"MESSAGE_DELETE","s":13,"op":0,"d":{"id":"777","channel_id":"5"}}"#;
        assert_eq!(sent(&p, s), s);
        assert_eq!(Evi::clock(13 * 60 + 5), "1:05 PM");
        // 2026-12-13 06:17 is a Sunday
        assert_eq!(Evi::long_date(1_797_142_620 / 60), "Sunday, December 13, 2026 6:17 AM");
    }

    #[test]
    fn history_and_bulk_deletes() {
        let p = plugin();
        p.settings("{}");
        run(&p, r#"{"t":"READY","s":1,"op":0,"d":{"user":{"id":"111"},"guilds":[]}}"#);
        let msg = |id: &str, author: &str, content: &str| {
            format!(r#"{{"id":"{id}","channel_id":"60","author":{{"id":"{author}"}},"content":{},"timestamp":"2026-12-01T10:00:00+00:00","edited_timestamp":null}}"#, serde_json::to_string(content).unwrap())
        };
        // From older history (never seen arriving): Phoenix has them
        Evi::put_message_for_tests("60", "601", &msg("601", "222", "old news"));
        Evi::put_message_for_tests("60", "602", &msg("602", "111", "my old one"));
        Evi::put_message_for_tests("60", "603", &msg("603", "222", "typo hre"));
        // One Message Logger wrote its lines into before a restart
        Evi::put_message_for_tests("60", "604", &msg("604", "222", "v3\n-# Edited from:\n-# 9:00 AM \u{00b7} v1 \\`x\\`\n-# 9:30 AM \u{00b7} v2"));
        for id in 611..616 {
            Evi::put_message_for_tests("60", &id.to_string(), &msg(&id.to_string(), "222", &format!("spam {id}")));
        }

        let out = sent(&p, r#"{"t":"MESSAGE_DELETE","s":2,"op":0,"d":{"id":"601","channel_id":"60"}}"#);
        assert!(out.starts_with(r#"{"t":"MESSAGE_UPDATE","s":2,"op":0,"d":{"#), "{out}");
        assert_eq!(content(&out), "old news\n-# Deleted 1:05 AM");
        // Yours, from history: deleted as usual
        let mine = r#"{"t":"MESSAGE_DELETE","s":3,"op":0,"d":{"id":"602","channel_id":"60"}}"#;
        assert_eq!(sent(&p, mine), mine);
        // Edited: what it said before comes from Phoenix's copy
        let out = sent(&p, r#"{"t":"MESSAGE_UPDATE","s":4,"op":0,"d":{"id":"603","channel_id":"60","author":{"id":"222"},"content":"typo here","edited_timestamp":"2026-12-13T01:40:00+00:00"}}"#);
        assert_eq!(content(&out), "typo here\n> -# Edited from\n> -# 10:00 AM \u{00b7} typo hre");
        // Lines from before a restart are read back, not doubled
        let out = sent(&p, r#"{"t":"MESSAGE_UPDATE","s":5,"op":0,"d":{"id":"604","channel_id":"60","author":{"id":"222"},"content":"v4"}}"#);
        assert_eq!(content(&out), "v4\n> -# Edited from\n> -# 9:00 AM \u{00b7} v1 \\`x\\`\n> -# 9:30 AM \u{00b7} v2\n> -# 10:00 AM \u{00b7} v3");

        // Bulk, all kept: the first in place of the bulk delete, the rest in place of typing
        let out = sent(&p, r#"{"t":"MESSAGE_DELETE_BULK","s":6,"op":0,"d":{"ids":["611","612","613"],"channel_id":"60","guild_id":"7"}}"#);
        assert_eq!(content(&out), "spam 611\n-# Deleted 1:05 AM");
        let typing = r#"{"t":"TYPING_START","s":7,"op":0,"d":{"channel_id":"60","user_id":"222","timestamp":1}}"#;
        let out = sent(&p, typing);
        assert!(out.starts_with(r#"{"t":"MESSAGE_UPDATE","s":7,"op":0,"#), "{out}");
        assert_eq!(content(&out), "spam 612\n-# Deleted 1:05 AM");
        assert_eq!(content(&sent(&p, typing)), "spam 613\n-# Deleted 1:05 AM");
        assert_eq!(sent(&p, typing), typing);
        // With one of yours in it: the bulk delete stays for yours, the others' ids hidden
        let out = sent(&p, r#"{"t":"MESSAGE_DELETE_BULK","s":8,"op":0,"d":{"ids":["614","602","615"],"channel_id":"60"}}"#);
        assert_eq!(out, r#"{"t":"MESSAGE_DELETE_BULK","s":8,"op":0,"d":{"ids":["000","602","000"],"channel_id":"60"}}"#);
        assert_eq!(content(&sent(&p, typing)), "spam 614\n-# Deleted 1:05 AM");
        assert_eq!(content(&sent(&p, typing)), "spam 615\n-# Deleted 1:05 AM");
        assert_eq!(sent(&p, typing), typing);
        let t = p.tinted();
        for id in ["601", "611", "612", "613", "614", "615"] {
            assert!(t.contains(&id.to_string()), "{id}");
        }
        assert!(!t.contains(&"602".to_string()));
        assert!(p.labels().is_empty(), "{:?}", p.labels());
        // Known nowhere (Phoenix had dropped it too): its id hidden in place, as before
        let q = r#"{"t":"MESSAGE_DELETE","s":9,"op":0,"d":{"id":"777","channel_id":"60"}}"#;
        assert_eq!(sent(&p, q), r#"{"t":"MESSAGE_DELETE","s":9,"op":0,"d":{"id":"000","channel_id":"60"}}"#);
    }

    #[test]
    fn reads_back_its_own_lines() {
        assert_eq!(split_ours("-# Deleted 2:00 PM"), (String::new(), vec![], Some("2:00 PM".into())));
        assert_eq!(split_ours("a\n-# Deleted soon"), ("a\n-# Deleted soon".into(), vec![], None));
        assert_eq!(split_ours("-# Edited from:\n-# 1:00 AM \u{b7} (no text)\n-# Deleted 1:05 AM"), (String::new(), vec![("1:00 AM".into(), String::new())], Some("1:05 AM".into())));
        assert_eq!(split_ours("x\n-# Edited from: me"), ("x\n-# Edited from: me".into(), vec![], None));
        let v = vec![("9:00 AM".to_string(), "a `b`\nc".to_string())];
        let (text, back, del) = split_ours(&format!("hi{}", subtext(&v, Some("1:05 AM"))));
        assert_eq!((text.as_str(), back, del.as_deref()), ("hi", vec![("9:00 AM".to_string(), "a `b` c".to_string())], Some("1:05 AM")));
    }

    #[test]
    fn reads_both_ways_versions_were_written() {
        let new = "v2\n> -# Edited from\n> -# 9:00 AM \u{b7} v1\n-# Deleted 9:05 AM";
        assert_eq!(split_ours(new), ("v2".into(), vec![("9:00 AM".into(), "v1".into())], Some("9:05 AM".into())));
        let quoted = "> said\n\n> -# Edited from\n> -# 9:00 AM \u{b7} v1";
        assert_eq!(split_ours(quoted), ("> said".into(), vec![("9:00 AM".into(), "v1".into())], None));
        assert_eq!(split_ours("x\n> -# Edited from me"), ("x\n> -# Edited from me".into(), vec![], None));
        let p = plugin();
        run(&p, r#"{"t":"MESSAGE_CREATE","s":1,"op":0,"d":{"id":"970","channel_id":"5","author":{"id":"222"},"content":"> said\nok"}}"#);
        let out = sent(&p, r#"{"t":"MESSAGE_UPDATE","s":2,"op":0,"d":{"id":"970","channel_id":"5","content":"> said","edited_timestamp":"2026-12-13T01:40:00+00:00"}}"#);
        let v: Value = serde_json::from_str(&out).unwrap();
        assert!(v["d"]["edited_timestamp"].is_null(), "{out}");
        assert_eq!(content(&out), "> said\n\n> -# Edited from\n> -# 1:05 AM \u{b7} > said ok");
    }

    #[test]
    fn previous_versions_stay_on_their_lines() {
        assert_eq!(one_line("a\n\n```rust\nx\n```  b"), "a \\`\\`\\`rust x \\`\\`\\` b");
        assert_eq!(one_line("  "), "(no text)");
        assert_eq!(one_line(&"x".repeat(400)).chars().count(), 301);
        let many: Vec<(String, String)> = (0..8).map(|i| (format!("{i}:00 AM"), format!("v{i}"))).collect();
        let s = subtext(&many, None);
        assert_eq!(s.matches("\n> -# ").count(), 1 + VERSIONS_MAX);
        assert!(s.ends_with("7:00 AM \u{00b7} v7") && !s.contains("v2"));
    }
}
