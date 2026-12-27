//! What the Advanced tabs read from Linux and from Evi's log.

use super::{log_line, log_path, read_tail, Health, Measured, NativePatch, Patches, Ui};
use crate::host;

/// What `layer` is, for people: under the heading, and its row's name
pub(super) const LAYER: (&str, &str) = ("What Phoenix uses right now. Evi's pages are in a window of their own, whose picture is kept while Phoenix is open.", "The picture of Evi's window");

/// Where Evi's log is, for people
pub(super) const LOG_AT: &str = "in Evi\u{2019}s data folder";

/// Phoenix's program as the pages read it
pub(super) fn image() -> Option<&'static crate::scan::Image> {
    crate::render::image()
}

/// `VmRSS:  12345 kB` of /proc/self/status, in bytes
fn kilobytes(status: &str, key: &str) -> Option<u64> {
    let line = status.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))?;
    line.split_whitespace().next()?.parse::<u64>().ok()?.checked_mul(1024)
}

/// A process' or thread's name and its processor time in clock ticks, from its `stat`
fn stat(line: &str) -> Option<(&str, u64)> {
    // The name is in brackets and can have any character in it, brackets too
    let (name, rest) = line.split_once('(')?.1.rsplit_once(')')?;
    // From its state on: user time is the 12th, system time the 13th
    let mut times = rest.split_whitespace().skip(11).map(|n| n.parse::<u64>().ok());
    Some((name, times.next()??.checked_add(times.next()??)?))
}

pub(super) fn measure() -> Measured {
    let mut out = Measured::default();
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        let of = |key| kilobytes(&status, key).unwrap_or(0);
        (out.working, out.private, out.peak) = (of("VmRSS"), of("RssAnon"), of("VmHWM"));
    }
    let tick = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).ok().filter(|t| *t > 0).map_or(0, |t| 10_000_000 / t);
    if let Some((_, t)) = std::fs::read_to_string("/proc/self/stat").ok().as_deref().and_then(stat) {
        out.phoenix = t.saturating_mul(tick);
    }
    // A thread has the name of the one that started it, unless it's given its own: start/linux.rs' has
    // one that begins with "evi", and so have all that come from it
    for thread in std::fs::read_dir("/proc/self/task").into_iter().flatten().flatten() {
        let Ok(line) = std::fs::read_to_string(thread.path().join("stat")) else { continue };
        if let Some((_, t)) = stat(&line).filter(|s| s.0.starts_with("evi")) {
            out.evi = out.evi.saturating_add(t.saturating_mul(tick));
            out.evi_threads += 1;
        }
    }
    out
}

/// The picture of Evi's window, and the one it's drawn in
pub(super) fn layer() -> Option<u64> {
    Some(crate::render::picture_bytes() * 2).filter(|b| *b > 0)
}

/// How it's known that a hook went in: a plugin feature that works, or a line in the log
enum In {
    Feature(&'static str),
    Said(&'static str),
}

/// Evi's hooks in Phoenix that have a row of their own: (its name, how it's known to be in, what the log
/// says in front of why it isn't, what it reads or changes there)
const HOOKS: [(&str, In, &str, &str); 22] = [
    ("Evi settings section", In::Said("settings section ready"), "settings section skipped: ", "the list of pages in Discord\u{2019}s settings"),
    ("Discord\u{2019}s events", In::Feature("gateway"), "plugins: no gateway events: ", "the gateway\u{2019}s messages, as Phoenix unpacks them"),
    ("Changing Discord\u{2019}s events", In::Feature("rewrite"), "Phoenix: rewrite off (", "the text Phoenix reads an event from"),
    ("Sending Phoenix events", In::Feature("dispatch"), "plugins: can't send Phoenix events: ", "the queue Phoenix takes its events from"),
    ("Older messages", In::Said("history: Phoenix's loaded messages read at "), "history: plugins don't see loaded messages: ", "a channel\u{2019}s messages, as Phoenix loads them"),
    ("Badges on profiles", In::Feature("decorate_profiles"), "badges: Evi's badges aren't on profiles: ", "profiles, as Phoenix loads them"),
    ("Slash commands", In::Said("commands: Phoenix built-in catalogue ready "), "Phoenix: native_commands off (", "the list under the message box, and Enter"),
    ("Typing", In::Feature("native_typing"), "Phoenix: native_typing off (", "Phoenix\u{2019}s \u{201c}is typing\u{201d} request"),
    ("Open chat and account", In::Feature("here"), "Phoenix: native_history_ops off (", "which chat and which account Phoenix shows"),
    ("Drawing", In::Said("frame: drawing in GPUI's frame "), "pages: no drawing in GPUI's frame: ", "each frame, as Phoenix finishes it"),
    ("Coloured text", In::Feature("colour"), "pages: plugins' text isn't coloured: ", "lines of text, as they\u{2019}re drawn"),
    ("Tinted messages", In::Feature("tint"), "pages: deleted messages aren't tinted by Phoenix: ", "the tint behind a message"),
    ("Message labels", In::Feature("labels"), "pages: plugins' message labels aren't drawn by Phoenix: ", "the \u{201c}edited\u{201d} label and a message\u{2019}s text"),
    ("Right-click menus", In::Feature("menus"), "menus: Phoenix's menus aren't watched: ", "menus, as Phoenix opens them"),
    ("Lines under names", In::Feature("under_names"), "under names: ", "the list of direct messages"),
    ("Marks beside names", In::Feature("native_person_rows"), "Phoenix: native_person_rows off (", "the lists of friends and direct messages"),
    ("Top bar buttons", In::Feature("native_header_actions"), "Phoenix: native_header_actions off (", "the buttons above a chat"),
    ("Message box buttons", In::Feature("native_composer_actions"), "Phoenix: native_composer_actions off (", "the buttons beside the message box"),
    ("Plugins\u{2019} fonts", In::Feature("native_font_families"), "Phoenix: native_font_families off (", "which font Phoenix picks for its text"),
    ("Message sound", In::Feature("native_message_sound"), "Phoenix: native_message_sound off (", "the sound of a new message"),
    ("Picture zoom", In::Feature("native_viewer_zoom"), "Phoenix: native_viewer_zoom off (", "the picture viewer\u{2019}s zoom"),
    ("Image previews", In::Feature("native_blur"), "Phoenix: native_blur off (", "the blurry picture that shows while one loads"),
];

impl Ui {
    pub(super) fn adv_read_patches(&mut self, _recheck_theme: bool) -> Patches {
        let text = read_tail(&log_path(), 512 * 1024).unwrap_or_default();
        let lines: Vec<&str> = text.lines().filter_map(log_line).map(|(_, m)| m).collect();
        // This run of Phoenix: from Evi's last start
        let start = lines.iter().rposition(|m| m.starts_with("evi_core ") && m.ends_with(" loaded"));
        let session: &[&str] = start.map_or(&[], |s| &lines[s..]);
        // (Evi is in Phoenix, or this wouldn't be on screen)
        Patches { rows: rows(session, host::has), session: true }
    }
}

/// What the log of this run says went in, and what didn't
fn rows(session: &[&str], has: impl Fn(&str) -> bool) -> Vec<NativePatch> {
    let last = |p: &str| session.iter().rev().find_map(|m| m.strip_prefix(p));
    let mut rows: Vec<NativePatch> = Vec::new();
    let mut push = |name: &'static str, key: &'static str, what: String, health: Health, hint: Option<String>, detail: Option<String>, error: Option<String>| {
        rows.push(NativePatch { number: rows.len() + 1, name, key, what, health, hint, detail, error });
    };
    for (name, seen, failed, what) in HOOKS {
        let works = match seen {
            In::Feature(f) => has(f),
            In::Said(line) => last(line).is_some(),
        };
        // (some have their reason in brackets)
        let why = last(failed).map(|e| if failed.ends_with('(') { e.strip_suffix(')').unwrap_or(e) } else { e });
        let (health, hint, error) = match why {
            _ if works => (Health::Applied, None, None),
            Some(e) => (Health::Failed, Some("Phoenix changed the code Evi looks for. What needs it does without.".to_string()), Some(e.to_string())),
            None => (Health::NotApplied, None, None),
        };
        push(name, "hooks", what.into(), health, hint, None, error);
    }
    // Their lines all begin the same: the last word is in how this one ends
    let (health, hint, error) = match session.iter().rev().find_map(|m| m.strip_prefix("themes: ")?.strip_suffix("; themes don't apply")) {
        Some(e) => (Health::Failed, Some("Themes and Quick CSS don\u{2019}t change this Phoenix.".to_string()), Some(e.to_string())),
        None if last("themes: ").is_some() => (Health::Applied, None, None),
        None => (Health::NotApplied, None, None),
    };
    push("Theme", "rewrites", "themes/mana.json in Phoenix\u{2019}s memory, before it starts".into(), health, hint, None, error);
    let fonts = session.iter().rev().find_map(|m| m.strip_prefix("pages: ")?.strip_suffix(" of Discord's fonts loaded"));
    let (health, hint, error) = match last("pages: fonts: ") {
        Some(e) => (Health::Failed, Some("Evi\u{2019}s pages use another font instead.".to_string()), Some(e.to_string())),
        None => (Health::Applied, None, None),
    };
    push("Discord\u{2019}s fonts", "reads", "gg sans \u{b7} gg mono from Phoenix\u{2019}s program".into(), health, hint, fonts.map(|n| format!("{n} fonts")), error);
    // What start/linux.rs says isn't there yet
    for m in session {
        let Some((features, why)) = m.strip_prefix("plugins: no ").and_then(|m| m.split_once(" on Linux yet: ")) else { continue };
        let mut why = why.to_string();
        if let Some(first) = why.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        push("Not on Linux yet", "features", features.replace(", ", " \u{b7} "), Health::Off, Some(why + "."), None, None);
    }
    // What needs a look first, then what works, then what isn't there yet
    rows.sort_by_key(|r| match r.health {
        Health::Failed => 0,
        Health::NotApplied => 1,
        Health::Off => 3,
        _ => 2,
    });
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_linux_says_of_a_process() {
        let status = "Name:\tx\nVmHWM:\t  2048 kB\nVmRSS:\t    1024 kB\nRssAnon:\t 512 kB\n";
        assert_eq!(kilobytes(status, "VmRSS"), Some(1 << 20));
        assert_eq!(kilobytes(status, "RssFile"), None);
        assert_eq!(stat("7 (evi (x) y) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14"), Some(("evi (x) y", 23)));
        assert_eq!(stat("7 (evi) S 1 2"), None);
        assert_eq!(stat(""), None);
        let m = measure();
        assert!(m.working > 0 && m.peak >= m.working);
    }

    #[test]
    fn a_row_for_each_hook_and_for_what_isnt_here() {
        let log = ["evi_core 1 (x) loaded", "plugins: no chat, hide on Linux yet: Phoenix's drawing isn't followed", "Phoenix: native_typing off (3 candidates)", "settings section ready", "themes: not found; themes don't apply", "pages: 9 of Discord's fonts loaded"];
        let r = rows(&log, |f| f == "gateway");
        let find = |name: &str| r.iter().find(|r| r.name == name).unwrap();
        assert!(find("Typing").health == Health::Failed && find("Typing").error.as_deref() == Some("3 candidates"));
        assert!(find("Discord\u{2019}s events").health == Health::Applied && find("Evi settings section").health == Health::Applied);
        assert!(find("Theme").health == Health::Failed && find("Right-click menus").health == Health::NotApplied);
        assert!(find("Older messages").health == Health::NotApplied);
        assert_eq!(find("Discord\u{2019}s fonts").detail.as_deref(), Some("9 fonts"));
        let off = find("Not on Linux yet");
        assert_eq!((off.what.as_str(), off.hint.as_deref()), ("chat \u{b7} hide", Some("Phoenix's drawing isn't followed.")));
        assert!(r[..2].iter().all(|r| r.health == Health::Failed), "what needs a look comes first");
    }
}
