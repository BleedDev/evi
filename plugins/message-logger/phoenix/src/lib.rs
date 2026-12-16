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
//! Phoenix draws it all as the message's own text, with its own markdown, so it scrolls with the
//! message and nothing depends on where Phoenix keeps its drawing code. A deleted message's lines
//! and its "Deleted" line end with `evi_plugin::RED`, so GPUI draws them red, as on desktop. Phoenix keeps the lines in
//! its copy too, so they're still there after a restart, and read back from it then. A deleted
//! message's row is tinted red too (`Plugin::tinted`). Your own messages' edits aren't written
//! into them (Discord would get the previous versions back if you edited one again).

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use evi_plugin::*;
use serde_json::Value;

const AUTHORS_MAX: usize = 50_000;
/// Messages kept whole (a delete is shown by sending Phoenix the message again)
const RAW_MAX: usize = 5_000;
/// Bulk-deleted messages waiting for a gateway message to go in
const PENDING_MAX: usize = 1_000;

/// A message that arrived while Phoenix ran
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
}

struct Options {
    keep_deleted: AtomicBool,
    log_edits: AtomicBool,
    ignore_own_deletes: AtomicBool,
    ignore_self: AtomicBool,
    ignore_bots: AtomicBool,
}

pub struct MessageLogger {
    evi: Evi,
    state: Mutex<State>,
    o: Options,
}

impl Plugin for MessageLogger {
    const EVENTS: &'static str = "READY,MESSAGE_CREATE,MESSAGE_UPDATE,MESSAGE_DELETE,MESSAGE_DELETE_BULK,TYPING_START";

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
            },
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

    /// Deleted messages: Phoenix tints their rows red itself (so the tint scrolls with them)
    fn tinted(&self) -> Vec<String> {
        self.state.lock().unwrap().deleted.keys().cloned().collect()
    }

    /// A deleted message: "Deleted 1:05 AM" after its text, where Phoenix puts "(edited)", the full
    /// date on hover, and its text red
    fn labels(&self) -> Vec<Label> {
        let g = self.state.lock().unwrap();
        g.deleted
            .iter()
            .filter(|(id, _)| !g.rewritten.contains(*id))
            .map(|(id, (at, long))| Label { id: id.clone(), text: format!("Deleted {at}"), tooltip: format!("Deleted {long}") })
            .collect()
    }

    /// An edited message's previous versions, under its text
    fn notes(&self) -> Vec<Note> {
        // Phoenix shows them in the message's own text (`lines`) where it can take a new one
        if self.evi.has(Feature::Rewrite) {
            return Vec::new();
        }
        let g = self.state.lock().unwrap();
        g.edits.iter().flat_map(|(id, versions)| history(id, versions)).collect()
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
    let unmarked = [RED, OLD_RED].iter().fold(content.to_string(), |c, m| c.replace(&format!(" {m}"), "").replace(m, ""));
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
    /// What goes under a message's text: its previous versions (not in your own messages: Discord
    /// would get them back if you edited it again), and "Deleted" with the time it was deleted
    fn lines(&self, id: &str, deleted: Option<&str>) -> String {
        if !self.evi.has(Feature::Rewrite) {
            return String::new();
        }
        let g = self.state.lock().unwrap();
        let mine = g.seen.get(id).is_some_and(|s| g.me.as_deref() == Some(s.author.as_str()));
        let versions = if mine { &[][..] } else { g.edits.get(id).map_or(&[][..], |v| v.as_slice()) };
        subtext(versions, deleted)
    }

    /// The message `d` with its lines (`lines`) after its text; None when there are none
    fn with_lines(&self, id: &str, mut d: Value, deleted: Option<&str>) -> Option<Value> {
        let extra = self.lines(id, deleted);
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
        d["content"] = Value::String(format!("{body}{gap}{extra}").trim_start_matches('\n').to_string());
        Some(d)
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
        if rewritten {
            g.rewritten.insert(id.to_string());
        }
        drop(g);
        self.evi.refresh();
    }
}

export!(MessageLogger);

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
        // Shown in the text, so no labels or notes for them
        assert!(p.watched().is_empty());
        let t = p.tinted();
        assert!(t.contains(&"901".into()) && t.contains(&"333".into()) && !t.contains(&"900".into()));
        let l = p.labels();
        assert!(!l.iter().any(|l| l.id == "901" || l.id == "950"), "{l:?}");
        assert!(l.iter().any(|l| l.id == "333" && l.text == "Deleted 1:05 AM" && l.tooltip.starts_with("Deleted ") && l.tooltip.contains(", 20")), "{l:?}");
        assert!(p.notes().is_empty());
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
