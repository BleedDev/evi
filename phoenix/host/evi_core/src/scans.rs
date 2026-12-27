//! What Evi's scans of Phoenix found, kept so they're done once per Phoenix build.
//!
//! Finding Phoenix's functions and tables means reading its whole image (over 300 MB of code)
//! for byte patterns, which took seconds on every start. On one build the answers never change,
//! so each whole-image search (scan.rs) is asked here first, by what it searches for:
//! - shipped: answers for the Phoenix builds known at release, built into Evi (`scans.txt`, made by
//!   running Evi and `probe` on each build before a release), so most PCs never scan;
//! - local: answers found on this PC (`%LOCALAPPDATA%\Evi\phoenix\scans\<build>.txt`), for a build
//!   that came out after the release: it's scanned once, the first time.
//!
//! Answers are offsets in the image (it loads at another address each start), and scan.rs checks
//! each one against the bytes at it before using it (a wrong one is searched for again).
//!
//! "Not there" (`-`) can't be checked against anything, so it only counts when this Evi version
//! searched for it: the file says who did (`# by <version>`, for the lines after it). A build is
//! known when a whole start of this Evi version found its answers there (`# complete <build>
//! <version>`, at the end); a few answers, or another version's, still save their searches. With a
//! hook turned off from evi.rest (pulls.rs) that start didn't look for the hook's places: `without
//! <hooks>` after the version says so, and the build is known here for as long as those are off.
//! Such answers aren't offered to evi.rest. Older Evis skip all these lines. EVI_SCAN_FRESH=1
//! searches everything again (still saving what it finds): for checking a build.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::Mutex;
use std::time::Duration;

/// One line per answer: `<build> <query> <values>`, values comma-separated hex (`-`: none)
#[cfg(not(target_os = "linux"))]
const SHIPPED: &str = include_str!("../scans.txt");
/// Its own file: Linux's builds are others, and it's made another way (`tools/linux/probes.sh`)
#[cfg(target_os = "linux")]
const SHIPPED: &str = include_str!("../scans-linux.txt");
/// Whose searches "not there" and "complete" are about
const VERSION: &str = env!("CARGO_PKG_VERSION");
/// An answer longer than this isn't kept (a list of every caller of a common function was
/// megabytes of a file read at every start)
pub const MOST: usize = 2000;
/// The most evi.rest's answers for a build can be
const MAX_BYTES: u64 = 1 << 20;

#[derive(Default)]
struct Store {
    map: HashMap<(u64, String), Vec<u64>>,
    loaded: HashSet<u64>,
    /// Builds with every answer this Evi version asks for
    complete: HashSet<u64>,
    /// Builds with every answer but those of these hooks, which were turned off
    without: HashMap<u64, Vec<String>>,
    /// Builds whose file here has a `# by` line of this run (get appends after it)
    signed: HashSet<u64>,
    /// Builds whose file here is worth writing again: something was searched for, or left out of it
    changed: HashSet<u64>,
}

static STORE: Mutex<Option<Store>> = Mutex::new(None);

fn local_dir() -> Option<PathBuf> {
    Some(crate::sys::evi_local()?.join("scans"))
}

fn file(id: u64) -> Option<PathBuf> {
    Some(local_dir()?.join(format!("{id:016x}.txt")))
}

fn fresh() -> bool {
    std::env::var_os("EVI_SCAN_FRESH").is_some_and(|v| v == "1")
}

fn parse(line: &str) -> Option<(u64, String, Vec<u64>)> {
    let mut it = line.split(' ');
    let id = u64::from_str_radix(it.next()?, 16).ok()?;
    let key = it.next()?.to_string();
    let vals = it.next()?;
    let vals = if vals == "-" { Vec::new() } else { vals.split(',').map(|v| u64::from_str_radix(v, 16)).collect::<Result<_, _>>().ok()? };
    Some((id, key, vals))
}

fn line(id: u64, key: &str, vals: &[u64]) -> String {
    let v = if vals.is_empty() { "-".to_string() } else { vals.iter().map(|v| format!("{v:x}")).collect::<Vec<_>>().join(",") };
    format!("{id:016x} {key} {v}")
}

/// Build `id`'s usable answers in a file
struct Answers {
    /// (query, answer, found by this Evi version)
    list: Vec<(String, Vec<u64>, bool)>,
    /// The file has every answer this Evi version asks for
    complete: bool,
    /// ... but those of these hooks
    without: Option<Vec<String>>,
    /// Lines left out (too long, or another version's "not there")
    left_out: usize,
}

fn read(id: u64, text: &str) -> Answers {
    let own = format!("{id:016x} ");
    // A last line without its end was cut off (Discord closed while it was written), and a list
    // that lost its last places looks like a right one
    let text = &text[..text.rfind('\n').map_or(0, |i| i + 1)];
    let lines = text.lines().map(str::trim_end);
    let done = lines.clone().filter_map(|l| l.strip_prefix("# complete ")?.strip_prefix(&own)?.strip_prefix(VERSION));
    let complete = done.clone().any(str::is_empty);
    let without = done.filter_map(|l| l.strip_prefix(" without ")).last().map(|l| l.split(',').map(String::from).collect());
    let mut out = Answers { list: Vec::new(), complete, without, left_out: 0 };
    let mut mine = false;
    for l in lines {
        if let Some(by) = l.strip_prefix("# by ") {
            mine = by == VERSION;
        }
        if !l.starts_with(&own) {
            continue;
        }
        // Counted before it's read: the lists that are too long are megabytes
        let long = l.len() > own.len() + MOST * 2 && l.bytes().filter(|&b| b == b',').count() >= MOST;
        match (!long).then(|| parse(l)).flatten() {
            Some((_, k, v)) if !v.is_empty() || mine || complete => out.list.push((k, v, mine)),
            _ => out.left_out += 1,
        }
    }
    out
}

/// Build `id`'s whole file, from what's known
fn write(s: &mut Store, id: u64) {
    let Some(path) = file(id) else { return };
    let mut lines: Vec<String> = s.map.iter().filter(|(k, _)| k.0 == id).map(|(k, v)| line(id, &k.1, v)).collect();
    lines.sort_unstable();
    let mut text = format!("# by {VERSION}\n{}\n", lines.join("\n"));
    if s.complete.contains(&id) {
        text.push_str(&format!("# complete {id:016x} {VERSION}\n"));
    } else if let Some(hooks) = s.without.get(&id) {
        text.push_str(&format!("# complete {id:016x} {VERSION} without {}\n", hooks.join(",")));
    }
    let _ = path.parent().map(std::fs::create_dir_all);
    // In one go: Discord closing halfway must not leave half a file
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, &path).is_ok() {
        s.signed.insert(id);
        s.changed.remove(&id);
    } else {
        let _ = std::fs::remove_file(&tmp);
    }
}

fn with_store<R>(id: u64, f: impl FnOnce(&mut Store) -> R) -> R {
    let mut g = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let s = g.get_or_insert_with(Store::default);
    if s.loaded.insert(id) && !fresh() {
        let local = file(id).and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
        for (n, text) in [SHIPPED, &local].into_iter().enumerate() {
            let a = read(id, text);
            if a.complete {
                s.complete.insert(id);
            }
            if let Some(hooks) = a.without {
                s.without.insert(id, hooks);
            }
            for (k, v, mine) in a.list {
                // (what this version was shipped with, over what an older one found here)
                if mine || !s.map.contains_key(&(id, k.clone())) {
                    s.map.insert((id, k), v);
                }
            }
            if n == 1 && a.left_out > 0 {
                write(s, id);
            }
        }
    }
    f(s)
}

/// This build's answers are all known (shipped, from evi.rest, or found here before) to this Evi
/// version: starting needs no scanning
pub fn known(id: u64) -> bool {
    known_with(id, |hook| crate::pulls::is_off(id, hook))
}

fn known_with(id: u64, off: impl Fn(&str) -> bool) -> bool {
    with_store(id, |s| s.complete.contains(&id) || s.without.get(&id).is_some_and(|hooks| hooks.iter().all(|h| off(h))))
}

/// Everything this Evi version looks for in build `id` was looked for, but for the hooks in
/// `left_out` (turned off): the next start knows it
pub fn finish(id: u64, left_out: &[String]) {
    with_store(id, |s| {
        // (a hook left out now may have been looked for before)
        let missing: Vec<String> = left_out.iter().filter(|h| s.without.get(&id).is_none_or(|w| w.contains(h))).cloned().collect();
        let news = if s.complete.contains(&id) {
            false
        } else if missing.is_empty() {
            s.without.remove(&id);
            s.complete.insert(id)
        } else {
            s.without.insert(id, missing.clone()).is_none_or(|before| before != missing)
        };
        if news || s.changed.contains(&id) {
            write(s, id);
        }
    });
}

thread_local! {
    /// While `kept` runs: whether every answer asked for was there
    static ONLY_KEPT: Cell<Option<bool>> = const { Cell::new(None) };
}

/// Whether every answer `ask` asks for is known and fits. Nothing is searched for: `ask` gets "not
/// there" for what isn't.
pub fn kept(ask: impl FnOnce()) -> bool {
    ONLY_KEPT.set(Some(true));
    ask();
    ONLY_KEPT.take().unwrap_or(false)
}

/// Where evi.rest keeps the answers for Phoenix builds that came out after this Evi
fn url(id: u64) -> String {
    let base = std::env::var("EVI_SCANS_BASE").unwrap_or_else(|_| "https://evi.rest/store/phoenix-scans".into());
    format!("{base}/{id:016x}.txt")
}

/// Asks evi.rest for this build's answers on a thread of its own (looking its address up alone can
/// take longer than Evi waits): whether the build is known now
pub fn ask(id: u64) -> Receiver<bool> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(download(id));
    });
    rx
}

/// Fetches this build's answers from evi.rest (published for each Phoenix build as it comes out),
/// keeping them on this PC. False when evi.rest hasn't all of them (then this PC scans for the
/// rest, once) or can't be reached in a few seconds. Each answer is still checked against
/// Phoenix's bytes before use.
fn download(id: u64) -> bool {
    if fresh() {
        return false;
    }
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(4)).user_agent("Evi-Phoenix").build();
    let text = match agent.get(&url(id)).call() {
        Ok(r) => {
            let mut s = String::new();
            use std::io::Read;
            let n = r.into_reader().take(MAX_BYTES + 1).read_to_string(&mut s);
            // Half a file would do harm: its last line can be half an answer
            if !n.is_ok_and(|n| n as u64 <= MAX_BYTES) || !s.ends_with('\n') {
                crate::log(&format!("scans: evi.rest's answers for Phoenix build {id:016x} didn't arrive whole; not used"));
                return false;
            }
            s
        }
        Err(ureq::Error::Status(404, _)) => {
            crate::log(&format!("scans: evi.rest has nothing for Phoenix build {id:016x} yet; it's scanned here, once"));
            return false;
        }
        Err(e) => {
            crate::log(&format!("scans: evi.rest couldn't be asked about Phoenix build {id:016x} ({e}); it's scanned here, once"));
            return false;
        }
    };
    let got = read(id, &text);
    if got.list.is_empty() {
        return false;
    }
    let (n, all) = (got.list.len(), got.complete);
    let known = with_store(id, |s| {
        s.map.extend(got.list.into_iter().map(|(k, v, _)| ((id, k), v)));
        if all {
            s.complete.insert(id);
        }
        write(s, id);
        s.complete.contains(&id)
    });
    if all {
        // evi.rest has them already: nothing to offer it
        let _ = sent(id).map(|p| std::fs::write(p, VERSION));
    }
    crate::log(&format!("scans: {n} answers for Phoenix build {id:016x} from evi.rest{}", if known { "; nothing to scan" } else { ", made by another Evi version; the rest is searched for here" }));
    known
}

/// Says which Evi version's answers for a build evi.rest was offered
fn sent(id: u64) -> Option<PathBuf> {
    Some(local_dir()?.join(format!("{id:016x}.sent")))
}

/// Offers this PC's answers to evi.rest, once per build and Evi version, so other PCs needn't scan
/// it: again a little later when that fails, and at the next start. Only an Evi linked to one of
/// Evi's developers can publish them (evi.rest refuses everyone else's, and this Evi keeps its own
/// copy either way).
pub fn upload(id: u64) {
    for wait in [60, 600] {
        if offer(id) {
            return;
        }
        std::thread::sleep(Duration::from_secs(wait));
    }
    offer(id);
}

/// One try: whether there's nothing (more) to offer
fn offer(id: u64) -> bool {
    let (Some(sent), Some(path)) = (sent(id), file(id)) else { return true };
    if !known(id) || std::fs::read_to_string(&sent).is_ok_and(|v| v == VERSION) {
        return true;
    }
    let Some(install) = crate::rest::install_id() else { return true };
    // Not there, or not all of them: the build's answers were shipped with this Evi
    let Some(text) = std::fs::read_to_string(path).ok().filter(|t| read(id, t).complete) else { return true };
    let base = std::env::var("EVI_SCANS_API").unwrap_or_else(|_| "https://evi.rest/v1".into());
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).user_agent("Evi-Phoenix").build();
    let r = agent.put(&format!("{base}/admin/phoenix-scans/{id:016x}")).set("X-Evi-Install", &install).set("Content-Type", "text/plain; charset=utf-8").send_string(&text);
    match r {
        Ok(_) => crate::log(&format!("scans: published {} answers for Phoenix build {id:016x} on evi.rest", text.lines().filter(|l| !l.starts_with('#')).count())),
        Err(ureq::Error::Status(401 | 403, _)) => {}
        Err(e) => {
            crate::log(&format!("scans: couldn't offer Phoenix build {id:016x}'s answers to evi.rest: {e}"));
            return false;
        }
    }
    let _ = std::fs::write(sent, VERSION);
    true
}

/// The answer to `key` on build `id`: known and passing `check`, else `find` (and kept, unless
/// it's too long)
pub fn get(id: u64, key: &str, check: impl Fn(&[u64]) -> bool, find: impl FnOnce() -> Vec<u64>) -> Vec<u64> {
    let known = with_store(id, |s| s.map.get(&(id, key.to_string())).cloned());
    let wrong = match known {
        Some(v) if check(&v) => return v,
        v => v.is_some(),
    };
    if ONLY_KEPT.get().is_some() {
        ONLY_KEPT.set(Some(false));
        return Vec::new();
    }
    if wrong {
        crate::log(&format!("scans: a kept answer for {} no longer matches; searching again", key.split(':').next().unwrap_or(key)));
    }
    let v = find();
    with_store(id, |s| {
        s.changed.insert(id);
        if v.len() > MOST {
            s.map.remove(&(id, key.to_string()));
            return;
        }
        s.map.insert((id, key.to_string()), v.clone());
        let Some(path) = file(id) else { return };
        let _ = path.parent().map(std::fs::create_dir_all);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            // (An empty line first: the last one can be cut off)
            let by = if s.signed.insert(id) { format!("\n# by {VERSION}\n") } else { String::new() };
            let _ = f.write_all(format!("{by}{}\n", line(id, key, &v)).as_bytes());
        }
    });
    v
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests below set LOCALAPPDATA and the URLs for the whole process: one at a time
    use crate::data::TEST_APPDATA as ENV;

    #[test]
    fn lines_round_trip() {
        for vals in [vec![], vec![0x1a2b], vec![1, 0xffff_ffff_ffff, 3]] {
            let l = line(0xabc, "rdata:68690a", &vals);
            assert_eq!(parse(&l), Some((0xabc, "rdata:68690a".to_string(), vals)));
        }
        assert!(SHIPPED.lines().all(|l| l.trim().is_empty() || l.starts_with('#') || parse(l).is_some()));
    }

    /// What the next start of Evi would have: nothing read yet
    fn restart() {
        *STORE.lock().unwrap() = None;
    }

    /// A folder of its own as %LOCALAPPDATA%, and where build `id`'s answers go in it
    fn place(name: &str, id: u64) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("evi-{name}-test-{}", std::process::id()));
        std::env::set_var(crate::sys::EVI_LOCAL_VAR, &root);
        std::fs::create_dir_all(local_dir().unwrap()).unwrap();
        (root, file(id).unwrap())
    }

    /// The builds shipped as known are so for this Evi version. When this fails: run `probe` on them
    /// and take over what it writes (Evi's version, or what it looks for, changed).
    #[test]
    fn shipped_builds_are_this_versions() {
        let done: Vec<&str> = SHIPPED.lines().filter_map(|l| l.strip_prefix("# complete ")).collect();
        assert!(!done.is_empty());
        for l in done {
            let (id, version) = l.split_once(' ').unwrap();
            assert_eq!(version, VERSION, "scans.txt's answers for {id}");
            let a = read(u64::from_str_radix(id, 16).unwrap(), SHIPPED);
            assert!(a.complete && a.list.len() > if cfg!(windows) { 50 } else { 5 } && a.left_out == 0);
        }
    }

    /// "Not there" counts from this version only, and lists too long to keep aren't read (nor stay)
    #[test]
    fn old_nothings_and_long_lists_are_left_out() {
        let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let id = 0x3333_0000_0000_0001u64;
        let (root, path) = place("scans-old", id);
        let long = line(id, "calls:1", &vec![0x7ec9a6a; MOST + 1]);
        std::fs::write(&path, format!("{id:016x} rdata:01 -\n{id:016x} rdata:02 5\n{long}\n# by 0.0.1\n{id:016x} rdata:03 -\n# by {VERSION}\n{id:016x} rdata:04 -\n{id:016x} rdata:05 1,2")).unwrap();
        restart();
        assert!(!known(id));
        let asked = |key: &str| get(id, key, |_| true, || vec![9]);
        assert_eq!([asked("rdata:01"), asked("rdata:02"), asked("rdata:03"), asked("rdata:04")], [vec![9], vec![5], vec![9], vec![]]);
        assert!(!std::fs::read_to_string(&path).unwrap().contains("calls:1"));
        // (its last line was cut off)
        assert_eq!(asked("rdata:05"), [9]);
        // Long lists are given, not kept
        assert_eq!(get(id, "calls:2", |_| true, || vec![1; MOST + 1]).len(), MOST + 1);
        assert_eq!(get(id, "calls:2", |_| true, || vec![2]), [2]);
        // The next start knows the same, and this version's "not there" too
        restart();
        assert!(!known(id));
        assert_eq!(get(id, "rdata:01", |_| true, || panic!("searched again")), [9]);
        assert!(get(id, "rdata:04", |_| true, || panic!("searched again")).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A build is known once a whole start looked for everything, not after its first answer
    #[test]
    fn known_after_a_whole_start() {
        let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let id = 0x3333_0000_0000_0002u64;
        let (root, path) = place("scans-known", id);
        restart();
        assert!(!known(id));
        assert!(get(id, "rdata:01", |_| true, Vec::new).is_empty());
        assert_eq!(get(id, "rdata:02", |_| true, || vec![7]), [7]);
        assert!(!known(id));
        restart();
        // Stopped halfway: its answers save their searches, but the rest is still to do
        assert!(!known(id));
        assert_eq!(get(id, "rdata:02", |_| true, || panic!("searched again")), [7]);
        finish(id, &[]);
        assert!(known(id));
        restart();
        assert!(known(id));
        assert!(get(id, "rdata:01", |_| true, || panic!("searched again")).is_empty());
        // Another Evi version's: known again only after its own whole start
        let other = std::fs::read_to_string(&path).unwrap().replace(VERSION, "0.0.1");
        std::fs::write(&path, other).unwrap();
        restart();
        assert!(!known(id));
        assert_eq!(get(id, "rdata:01", |_| true, || vec![3]), [3]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// With a hook turned off from evi.rest, the second start has nothing left to look for either;
    /// once it's on again its places still are, and only then are the answers whole
    #[test]
    fn known_with_a_hook_turned_off() {
        let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let img = unsafe { crate::scan::Image::current() }.unwrap();
        let id = img.id;
        let (root, path) = place("scans-off", id);
        crate::pulls::turn_off("tint", id);
        for start in 1..=2 {
            restart();
            assert_eq!(known(id), start == 2);
            let searched = std::cell::Cell::new(false);
            let find = || {
                searched.set(true);
                vec![7]
            };
            assert_eq!(get(id, "rdata:01", |_| true, find), [7]);
            assert_eq!(searched.get(), start == 1);
            assert!(crate::pulls::hook(&img, "tint", || -> Result<(), String> { panic!("put in") }).is_err());
            finish(id, &crate::pulls::left_out());
            assert!(known(id));
            // Not whole, so not for evi.rest
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.ends_with(&format!("# complete {id:016x} {VERSION} without tint\n")) && !read(id, &text).complete);
        }
        // Another one off too changes nothing: this PC has its answers
        finish(id, &["bars".into(), "tint".into()]);
        assert!(known(id));
        assert!(!known_with(id, |h| h == "bars"));
        assert!(!known_with(id, |_| false));
        finish(id, &[]);
        assert!(known_with(id, |_| false));
        assert!(read(id, &std::fs::read_to_string(&path).unwrap()).complete);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// An answer kept that doesn't fit Phoenix's bytes is searched for again, and the new one kept
    #[test]
    fn wrong_answers_are_replaced() {
        let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let id = 0x3333_0000_0000_0003u64;
        let (root, path) = place("scans-wrong", id);
        std::fs::write(&path, format!("# by {VERSION}\n{id:016x} rdata:01 5\n# complete {id:016x} {VERSION}\n")).unwrap();
        restart();
        // (only asked whether it's kept, nothing is searched for)
        assert!(!kept(|| assert!(get(id, "rdata:01", |v| v == [6], || panic!("searched")).is_empty())));
        assert!(kept(|| assert_eq!(get(id, "rdata:01", |_| true, || panic!("searched")), [5])));
        assert!(!kept(|| assert!(get(id, "rdata:02", |_| true, || panic!("searched")).is_empty())));
        assert_eq!(get(id, "rdata:01", |v| v == [6], || vec![6]), [6]);
        finish(id, &[]);
        restart();
        assert!(known(id));
        assert_eq!(get(id, "rdata:01", |v| v == [6], || panic!("searched again")), [6]);
        assert_eq!(std::fs::read_to_string(&path).unwrap().lines().filter(|l| l.contains("rdata:01")).count(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// After a scan, the answers go to evi.rest's admin route with this install's id, once per build
    #[test]
    fn answers_offered_once() {
        let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
        use std::io::{BufRead, BufReader, Read, Write};
        let root = std::env::temp_dir().join(format!("evi-upload-test-{}", std::process::id()));
        std::env::set_var(crate::sys::EVI_DIR_VAR, root.join("appdata"));
        std::fs::create_dir_all(crate::data::dir()).unwrap();
        let install = "0123456789abcdef0123456789abcdef";
        std::fs::write(crate::data::dir().join("install-id"), install).unwrap();
        let id = 0x2222_3333_4444_5555u64;
        std::env::set_var(crate::sys::EVI_LOCAL_VAR, root.join("local"));
        let scans = local_dir().unwrap();
        std::fs::create_dir_all(&scans).unwrap();
        let answers = format!("# by {VERSION}\n{id:016x} rdata:6869 1a2b\n# complete {id:016x} {VERSION}\n");
        std::fs::write(scans.join(format!("{id:016x}.txt")), &answers).unwrap();
        // (what an older Evi left after offering its own answers)
        std::fs::write(scans.join(format!("{id:016x}.sent")), "").unwrap();
        // evi.rest can't be reached at first: that isn't "sent"
        std::env::set_var("EVI_SCANS_API", "http://127.0.0.1:9");
        std::env::set_var(crate::sys::EVI_LOCAL_VAR, root.join("local"));
        restart();
        assert!(!offer(id));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std::env::set_var("EVI_SCANS_API", format!("http://{}", listener.local_addr().unwrap()));
        let got = std::thread::spawn(move || {
            let (c, _) = listener.accept().unwrap();
            let mut r = BufReader::new(c.try_clone().unwrap());
            let mut head = Vec::new();
            loop {
                let mut l = String::new();
                r.read_line(&mut l).unwrap();
                if l == "\r\n" {
                    break;
                }
                head.push(l.trim_end().to_string());
            }
            let len: usize = head.iter().find_map(|h| h.to_ascii_lowercase().strip_prefix("content-length: ").map(|v| v.parse().unwrap())).unwrap();
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            let mut c = c;
            write!(c, "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}").unwrap();
            (head, String::from_utf8(body).unwrap())
        });
        // LOCALAPPDATA is read by local_dir(); the download test sets it too, so set it right before
        std::env::set_var(crate::sys::EVI_LOCAL_VAR, root.join("local"));
        assert!(offer(id));
        let (head, body) = got.join().unwrap();
        assert_eq!(head[0], format!("PUT /admin/phoenix-scans/{id:016x} HTTP/1.1"));
        assert!(head.iter().any(|h| h.eq_ignore_ascii_case(&format!("x-evi-install: {install}"))));
        assert_eq!(body, answers);
        assert_eq!(std::fs::read_to_string(scans.join(format!("{id:016x}.sent"))).unwrap(), VERSION);
        // Once: nothing listens now, and nothing is tried
        assert!(offer(id));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A build evi.rest has answers for: they're fetched, kept on this PC, and the build is known if
    /// they're all there; lines for another build and garbage are left out, half a file isn't used,
    /// and a build it has nothing for stays unknown
    #[test]
    fn answers_from_evi_rest() {
        let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
        use std::io::{BufRead, BufReader, Write};
        let dir = std::env::temp_dir().join(format!("evi-scans-test-{}", std::process::id()));
        std::env::set_var(crate::sys::EVI_LOCAL_VAR, &dir);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std::env::set_var("EVI_SCANS_BASE", format!("http://{}", listener.local_addr().unwrap()));
        let (id, other) = (0x1234_5678_9abc_def0u64, 0x0fed_cba9_8765_4321u64);
        let (older, cut) = (0x1234_5678_9abc_def1u64, 0x1234_5678_9abc_def2u64);
        restart();
        std::thread::spawn(move || {
            for conn in listener.incoming().take(4) {
                let mut c = conn.unwrap();
                let mut first = String::new();
                BufReader::new(&c).read_line(&mut first).unwrap();
                let (status, body) = if first.contains(&format!("{id:016x}")) {
                    ("200 OK", format!("{id:016x} rdata:6869 1a2b\n{other:016x} rdata:6869 99\nnot an answer\n{id:016x} calls:10 5,6\n{id:016x} rdata:70 -\n# complete {id:016x} {VERSION}\n"))
                } else if first.contains(&format!("{older:016x}")) {
                    ("200 OK", format!("{older:016x} rdata:6869 1a2b\n{older:016x} rdata:70 -\n# complete {older:016x} 0.0.1\n"))
                } else if first.contains(&format!("{cut:016x}")) {
                    ("200 OK", format!("{cut:016x} rdata:6869 1a2b\n{cut:016x} rdata:70 1a"))
                } else {
                    ("404 Not Found", "Not found".to_string())
                };
                write!(c, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        assert!(ask(id).recv().unwrap());
        assert!(known(id));
        // evi.rest has them: they aren't offered back
        assert!(offer(id));
        let kept = std::fs::read_to_string(file(id).unwrap()).unwrap();
        assert_eq!(kept.lines().filter(|l| !l.starts_with('#')).count(), 3);
        assert!(!kept.contains(&format!("{other:016x}")));
        assert_eq!(get(id, "calls:10", |_| true, || panic!("scanned a known answer")), vec![5, 6]);
        assert!(get(id, "rdata:70", |_| true, || panic!("scanned a known answer")).is_empty());
        // Another version's answers are used, but its "not there" is searched for, and there's more to do
        assert!(!download(older));
        assert_eq!(get(older, "rdata:6869", |_| true, || panic!("scanned a known answer")), vec![0x1a2b]);
        assert_eq!(get(older, "rdata:70", |_| true, || vec![4]), [4]);
        assert!(!download(cut));
        assert_eq!(get(cut, "rdata:6869", |_| true, || vec![4]), [4]);
        assert!(!download(0x1111_2222_3333_4444));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
