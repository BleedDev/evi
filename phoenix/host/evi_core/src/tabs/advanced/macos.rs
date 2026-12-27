//! What the Advanced tabs read from the Mac and from Evi's log.

use super::{log_line, log_path, read_tail, Health, Measured, NativePatch, Patches, Ui};
use crate::host;

/// What `layer` is, for people: under the heading, and its row's name
pub(super) const LAYER: (&str, &str) = ("What Phoenix uses right now. Evi's pages are in a window of their own, whose picture is kept while Phoenix is open.", "The picture of Evi's window");

/// Where Evi's log is, for people
pub(super) const LOG_AT: &str = "in Evi\u{2019}s folder";

/// Phoenix's program as the pages read it
pub(super) fn image() -> Option<&'static crate::scan::Image> {
    crate::render::image()
}

/// (Evi's own part of the processor time isn't told apart here yet)
pub(super) fn measure() -> Measured {
    let mut out = Measured::default();
    let mut r: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    if unsafe { libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V2, (&raw mut r).cast()) } == 0 {
        (out.working, out.private) = (r.ri_resident_size, r.ri_phys_footprint);
    }
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) } == 0 {
        // (bytes here, on Linux it's KB)
        out.peak = u.ru_maxrss as u64;
        let all = |t: libc::timeval| t.tv_sec as u64 * 10_000_000 + t.tv_usec as u64 * 10;
        out.phoenix = all(u.ru_utime) + all(u.ru_stime);
    }
    out
}

/// The picture of Evi's window, and the one it's drawn in
pub(super) fn layer() -> Option<u64> {
    Some(crate::render::picture_bytes() * 2).filter(|b| *b > 0)
}

/// (its name, the plugin feature it brings, what the log says in front of why it isn't in, what it reads
/// or changes there)
const HOOKS: [(&str, &str, &str, &str); 4] = [
    ("Discord\u{2019}s events", "gateway", "plugins: no gateway events: ", "the gateway\u{2019}s messages, as Phoenix unpacks them"),
    ("Changing Discord\u{2019}s events", "rewrite", "Phoenix: rewrite off (", "the text Phoenix reads an event from"),
    ("Sending Phoenix events", "dispatch", "plugins: can't send Phoenix events: ", "the queue Phoenix takes its events from"),
    ("Typing", "native_typing", "Phoenix: native_typing off (", "Phoenix\u{2019}s \u{201c}is typing\u{201d} request"),
];

impl Ui {
    pub(super) fn adv_read_patches(&mut self, _recheck_theme: bool) -> Patches {
        let text = read_tail(&log_path(), 512 * 1024).unwrap_or_default();
        let lines: Vec<&str> = text.lines().filter_map(log_line).map(|(_, m)| m).collect();
        // This run of Phoenix: from Evi's last start
        let start = lines.iter().rposition(|m| m.starts_with("evi_core ") && m.ends_with(" loaded"));
        Patches { rows: rows(start.map_or(&[], |s| &lines[s..]), host::has), session: true }
    }
}

/// What the log of this run says went in, and what didn't
fn rows(session: &[&str], has: impl Fn(&str) -> bool) -> Vec<NativePatch> {
    let last = |p: &str| session.iter().rev().find_map(|m| m.strip_prefix(p));
    let mut rows: Vec<NativePatch> = Vec::new();
    let mut push = |name: &'static str, key: &'static str, what: String, health: Health, hint: Option<String>, error: Option<String>| {
        rows.push(NativePatch { number: rows.len() + 1, name, key, what, health, hint, detail: None, error });
    };
    for (name, feature, failed, what) in HOOKS {
        let why = last(failed).map(|e| if failed.ends_with('(') { e.strip_suffix(')').unwrap_or(e) } else { e });
        let (health, hint, error) = match why {
            _ if has(feature) => (Health::Applied, None, None),
            Some(e) => (Health::Failed, Some("Phoenix changed the code Evi looks for. What needs it does without.".to_string()), Some(e.to_string())),
            None => (Health::NotApplied, None, None),
        };
        push(name, "hooks", what.into(), health, hint, error);
    }
    let (health, hint, error) = match session.iter().rev().find_map(|m| m.strip_prefix("themes: ")?.strip_suffix("; themes don't apply")) {
        Some(e) => (Health::Failed, Some("Themes and Quick CSS don\u{2019}t change this Phoenix.".to_string()), Some(e.to_string())),
        None if last("themes: ").is_some() => (Health::Applied, None, None),
        None => (Health::NotApplied, None, None),
    };
    push("Theme", "rewrites", "Phoenix\u{2019}s colours in its memory".into(), health, hint, error);
    // What start/macos.rs says isn't there yet
    for m in session {
        let Some((features, why)) = m.strip_prefix("plugins: no ").and_then(|m| m.split_once(" on the Mac yet: ")) else { continue };
        push("Not on the Mac yet", "features", features.replace(", ", " \u{b7} "), Health::Off, Some(format!("{why}.")), None);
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
