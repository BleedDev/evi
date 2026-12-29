//! What plugins mark in the chat now: messages to tint, labels after a message's text, notes under it.
//! Written when plugins say so (plugins.rs), read on Phoenix's UI thread for every message row it builds,
//! which never waits for it: tint.rs and label.rs (Windows), rows.rs (Linux).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};

use crate::log;

/// Message ids to tint, sorted
static TINTED: RwLock<Vec<u64>> = RwLock::new(Vec::new());
/// Rows Phoenix asked about, and how many were tinted (for the log)
static ASKED: AtomicU64 = AtomicU64::new(0);
static HITS: AtomicU64 = AtomicU64::new(0);

/// A message's label: its text (None keeps Phoenix's "(edited)") and tooltip, as strings Evi never frees
pub(crate) type Label = (Option<&'static str>, &'static str);
static LABELS: RwLock<Vec<(u64, Label)>> = RwLock::new(Vec::new());

/// One line under a message: (text, tooltip, formatted)
pub(crate) type NoteLine = (&'static str, &'static str, bool);
/// Message id -> its notes, in order
static NOTES: RwLock<Vec<(u64, Vec<NoteLine>)>> = RwLock::new(Vec::new());

/// The most lines one old version of a message is broken into: Phoenix goes through them every time it
/// draws the message
pub(crate) const MOST_LINES: usize = 200;

/// For the log every 5 minutes (cost.rs): rows Phoenix asked about since, and how many were tinted
pub fn summary() -> Option<String> {
    let (asked, hits) = (ASKED.swap(0, Ordering::Relaxed), HITS.swap(0, Ordering::Relaxed));
    (asked > 0).then(|| format!("Phoenix asked about {asked} chat rows, {hits} tinted ({} ids)", TINTED.read().map_or(0, |v| v.len())))
}

/// The messages plugins want tinted now (ids as text)
pub fn set_tinted(ids: &[String]) {
    let mut v: Vec<u64> = ids.iter().filter_map(|s| s.parse().ok()).collect();
    v.sort_unstable();
    v.dedup();
    if let Ok(g) = TINTED.read() {
        if *g == v {
            return;
        }
    }
    if let Ok(mut g) = TINTED.write() {
        *g = v;
    }
}

/// Asked once for each message row Phoenix builds (never blocks it)
pub(crate) fn is_tinted(id: u64) -> bool {
    ASKED.fetch_add(1, Ordering::Relaxed);
    let hit = TINTED.try_read().is_ok_and(|g| g.binary_search(&id).is_ok());
    if hit {
        HITS.fetch_add(1, Ordering::Relaxed);
    }
    hit
}

/// The most texts kept for good, and their bytes together. An old version of a message can be
/// thousands of bytes, so this is room for a long session's.
const MOST_KEPT: usize = 65_536;
const MOST_KEPT_BYTES: usize = 32 << 20;
/// Shown in place of a text there's no room for
pub(crate) const NO_ROOM: &str = "…";

/// Texts that are never freed, up to a limit
#[derive(Default)]
struct Kept {
    seen: HashSet<&'static str>,
    bytes: usize,
}

impl Kept {
    /// `s`, kept for good. None if it isn't kept yet and there's no room for it.
    fn intern(&mut self, s: &str, most: usize, most_bytes: usize) -> Option<&'static str> {
        if let Some(&k) = self.seen.get(s) {
            return Some(k);
        }
        if self.seen.len() >= most || s.len() > most_bytes.saturating_sub(self.bytes) {
            return None;
        }
        let k: &'static str = Box::leak(s.to_string().into_boxed_str());
        self.bytes += k.len();
        self.seen.insert(k);
        Some(k)
    }
}

/// `s`, kept for good: Phoenix may hold on to a static str, so none is ever freed. None once there's
/// no room for more.
pub(crate) fn intern(s: &str) -> Option<&'static str> {
    static KEPT: Mutex<Option<Kept>> = Mutex::new(None);
    static FULL: AtomicBool = AtomicBool::new(false);
    let kept = KEPT.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Kept::default).intern(s, MOST_KEPT, MOST_KEPT_BYTES);
    if kept.is_none() && !FULL.swap(true, Ordering::Relaxed) {
        log("labels: no room to keep more texts; new ones show as \"…\"");
    }
    kept
}

/// The labels plugins want now: (message id, text, tooltip)
pub fn set_labels(labels: Vec<(u64, String, String)>) {
    let mut by_id: HashMap<u64, (String, String)> = HashMap::new();
    for (id, text, tip) in labels {
        if text.trim().is_empty() && tip.trim().is_empty() {
            continue;
        }
        // A label with text wins over a tooltip-only one for the same message
        if !by_id.get(&id).is_some_and(|(t, _)| !t.trim().is_empty()) {
            by_id.insert(id, (text, tip));
        }
    }
    let mut v: Vec<(u64, Label)> = by_id
        .into_iter()
        .filter_map(|(id, (t, tip))| {
            let (t, tip) = (t.trim(), tip.trim_end());
            let text = (!t.is_empty()).then(|| intern(t).unwrap_or(NO_ROOM));
            let tip = if tip.trim().is_empty() { text } else { intern(tip).or(text) };
            Some((id, (text, tip?)))
        })
        .collect();
    v.sort_unstable_by_key(|e| e.0);
    if LABELS.read().is_ok_and(|g| *g == v) {
        return;
    }
    if let Ok(mut g) = LABELS.write() {
        *g = v;
    }
}

/// This message's label (never blocks)
pub(crate) fn label(id: u64) -> Option<Label> {
    let g = LABELS.try_read().ok()?;
    let i = g.binary_search_by_key(&id, |e| e.0).ok()?;
    Some(g[i].1)
}

/// A note's text as it's shown. A plain note is one line. A formatted one (an old version's text)
/// keeps its lines and their indentation, without blank lines around them; past MOST_LINES the last
/// one goes on with the rest.
pub(crate) fn note_text(text: &str, formatted: bool) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    if !formatted {
        return text.replace(['\n', '\t'], " ").trim().to_string();
    }
    let text = text.replace('\t', "    ");
    let lines: Vec<&str> = text.split('\n').map(str::trim_end).collect();
    let Some(first) = lines.iter().position(|l| !l.is_empty()) else { return String::new() };
    let last = lines.iter().rposition(|l| !l.is_empty()).unwrap_or(first);
    let lines = &lines[first..=last];
    if lines.len() <= MOST_LINES {
        return lines.join("\n");
    }
    let (kept, rest) = lines.split_at(MOST_LINES - 1);
    let rest: Vec<&str> = rest.iter().map(|l| l.trim_start()).filter(|l| !l.is_empty()).collect();
    format!("{}\n{}", kept.join("\n"), rest.join(" "))
}

/// The notes plugins want now: (message id, text, tooltip, formatted), each message's in order
pub fn set_notes(notes: Vec<(u64, String, String, bool)>) {
    let mut v: Vec<(u64, Vec<NoteLine>)> = Vec::new();
    for (id, text, tip, formatted) in notes {
        let text = note_text(&text, formatted);
        if text.is_empty() {
            continue;
        }
        let tip = tip.trim_end();
        let text = intern(&text).unwrap_or(NO_ROOM);
        let tip = if tip.trim().is_empty() { text } else { intern(tip).unwrap_or(text) };
        let entry = (text, tip, formatted);
        match v.last_mut() {
            Some((last, lines)) if *last == id => lines.push(entry),
            _ => v.push((id, vec![entry])),
        }
    }
    v.sort_by_key(|e| e.0);
    if NOTES.read().is_ok_and(|g| *g == v) {
        return;
    }
    let summary: Vec<String> = v.iter().take(6).map(|(id, l)| format!("{id}: {} lines", l.len())).collect();
    log(&format!("notes: plugins want lines under {} messages {summary:?}", v.len()));
    if let Ok(mut g) = NOTES.write() {
        *g = v;
    }
}

/// This message's notes (never blocks)
pub(crate) fn notes(id: u64) -> Option<Vec<NoteLine>> {
    let g = NOTES.try_read().ok()?;
    let i = g.binary_search_by_key(&id, |e| e.0).ok()?;
    Some(g[i].1.clone())
}

pub(crate) fn has_notes(id: u64) -> bool {
    NOTES.try_read().is_ok_and(|g| g.binary_search_by_key(&id, |e| e.0).is_ok())
}

/// One line of a message's notes, as it's shown
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Shown {
    /// A small line on its own
    Caption(&'static str),
    /// An old version's text without a time
    Body(&'static str),
    /// When an old version was written, what that says on hover (itself, if nothing else), and what
    /// the version said
    Version { at: &'static str, tip: &'static str, body: &'static str },
    /// A line with something else on hover: Phoenix's marker, which has the tooltip
    Marker(&'static str, &'static str),
}

/// A plain note followed by a formatted one is that version's time and its text; any other note is
/// a line of its own
pub(crate) fn shown(lines: &[NoteLine]) -> Vec<Shown> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let (text, tip, formatted) = lines[i];
        i += 1;
        out.push(match lines.get(i) {
            Some(&(body, _, true)) if !formatted => {
                i += 1;
                Shown::Version { at: text, tip, body }
            }
            _ if tip != text => Shown::Marker(text, tip),
            _ if formatted => Shown::Body(text),
            _ => Shown::Caption(text),
        });
    }
    out
}

/// A line as one of Phoenix's markers, which is a single line: its text and its tooltip
pub(crate) fn as_marker(line: Shown) -> (String, &'static str) {
    match line {
        Shown::Caption(t) | Shown::Body(t) => (t.replace('\n', " "), t),
        Shown::Marker(t, tip) => (t.replace('\n', " "), tip),
        Shown::Version { at, tip, body } => (format!("{at}\u{a0}\u{a0}{}", body.replace('\n', " ")), tip),
    }
}

/// Notes as Phoenix's markers, a line and its tooltip each
#[cfg(any(test, not(windows)))]
pub(crate) fn drawn(lines: &[NoteLine]) -> Vec<(&'static str, &'static str)> {
    shown(lines).into_iter().map(as_marker).map(|(text, tip)| (intern(&text).unwrap_or(NO_ROOM), tip)).collect()
}

/// Two Rust Strings (cap, ptr, len) as Phoenix reads them in an "(edited)" marker's pair: the tooltip,
/// then what screen readers say. Phoenix clones them (it only reads their pointer and length), so
/// nothing Evi owns is ever freed by it.
pub(crate) fn pair(tip: &str, says: &str) -> [usize; 6] {
    [tip.len(), tip.as_ptr() as usize, tip.len(), says.len(), says.as_ptr() as usize, says.len()]
}

/// A SmolStr of `s`: inline (length byte, then the bytes) up to 23 bytes, else static (tag 24)
pub(crate) fn smol(s: &'static str) -> [u8; 24] {
    let mut out = [0u8; 24];
    if s.len() < 24 {
        out[0] = s.len() as u8;
        out[1..1 + s.len()].copy_from_slice(s.as_bytes());
    } else {
        out[0] = 0x18;
        out[8..16].copy_from_slice(&(s.as_ptr() as usize).to_le_bytes());
        out[16..24].copy_from_slice(&s.len().to_le_bytes());
    }
    out
}

/// Tests that set marks hold this
#[cfg(test)]
pub(crate) static TESTS: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_texts_are_shared_and_limited() {
        let mut kept = super::Kept::default();
        let a = kept.intern("one", 3, 10).unwrap();
        // The same text is the same str, kept once
        assert!(std::ptr::eq(a, kept.intern(&String::from("one"), 3, 10).unwrap()));
        assert_eq!((kept.seen.len(), kept.bytes), (1, 3));
        // Too many bytes together, then as many as fit
        assert_eq!(kept.intern("12345678", 3, 10), None);
        assert_eq!((kept.seen.len(), kept.bytes), (1, 3));
        assert_eq!(kept.intern("1234567", 3, 10), Some("1234567"));
        assert_eq!(kept.intern("x", 3, 10), None);
        // Too many texts, however short
        assert_eq!(kept.intern("", 3, 10), Some(""));
        for i in 0..100 {
            assert_eq!(kept.intern(&format!("more {i}"), 3, usize::MAX), None);
        }
        assert_eq!((kept.seen.len(), kept.bytes), (3, 10));
        // What's kept is still found when it's full
        assert!(std::ptr::eq(a, kept.intern("one", 3, 10).unwrap()));
    }

    /// Writes the cave for a made-up layout to %TEMP%/evi_label_cave.bin (checked by disassembly)
    #[test]
    fn smol_inline_and_static() {
        let s = smol("Deleted 6:17 AM");
        assert_eq!(s[0], 15);
        assert_eq!(&s[1..16], b"Deleted 6:17 AM");
        let long: &'static str = "Deleted Saturday, December 13";
        assert_eq!(smol(long)[0], 0x18);
    }

    #[test]
    fn a_version_is_its_time_and_text_on_one_line() {
        let lines = [("# formatted", "f", true), ("1:05 AM", "Sunday", false), ("first try", "", true), ("alone", "tip", false)];
        assert_eq!(drawn(&lines), [("# formatted", "f"), ("1:05 AM\u{a0}\u{a0}first try", "Sunday"), ("alone", "tip")]);
        assert_eq!(drawn(&[("last", "l", false)]), [("last", "l")]);
        assert!(drawn(&[]).is_empty());
    }

    #[test]
    fn marks_are_found_by_message() {
        let _one = TESTS.lock().unwrap_or_else(|e| e.into_inner());
        set_tinted(&["9".into(), "7".into(), "9".into(), "x".into()]);
        assert!(is_tinted(7) && is_tinted(9) && !is_tinted(8));
        set_labels(vec![(9, "".into(), "a tooltip".into()), (9, " Deleted ".into(), "".into()), (3, " ".into(), "".into()), (4, "".into(), "tip".into())]);
        assert_eq!(label(9), Some((Some("Deleted"), "Deleted")));
        assert_eq!((label(4), label(3)), (Some((None, "tip")), None));
        set_notes(vec![(9, "one\ntwo".into(), "".into(), false), (9, "three".into(), "t".into(), true), (5, "  ".into(), "".into(), false)]);
        assert_eq!(notes(9), Some(vec![("one two", "one two", false), ("three", "t", true)]));
        assert!(has_notes(9) && !has_notes(5));
        set_tinted(&[]);
        set_labels(vec![]);
        set_notes(vec![]);
    }
}
