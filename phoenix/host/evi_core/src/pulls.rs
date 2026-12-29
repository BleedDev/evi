//! Plugins on Phoenix and evi.rest: the kill switch and health reports (GET /v1/phoenix/health,
//! POST /v1/phoenix/health/reports). Apart from the desktop app's: a plugin's Phoenix part is its
//! own build with its own versions, so pulling a broken Phoenix part leaves the desktop plugin alone
//! and the other way round.
//!
//! A pulled plugin is stopped and doesn't start again until the pull is lifted (or a version that
//! isn't pulled is installed); its switch stays as the user left it. The last answer is kept on
//! disk, so a pulled plugin never starts, even offline. evi.rest says `phoenix-pulls` on the event
//! stream (stream.rs) when an admin pulls or lifts one: Evi asks again at once.
//!
//! A plugin's Phoenix part that won't load (made for another plugin API, not an Evi plugin, Windows
//! refusing the DLL) is reported once per run: its id, version, Phoenix's build and the error with
//! paths blanked. Nothing else.
//!
//! evi.rest can also turn off one of Evi's own hooks (`hooks` beside `pulled`: which, on which
//! Phoenix builds, in which Evi versions and why), when one turns out to break Phoenix. A hook that's
//! in stays in, so the list is kept on disk and read before the hooks go in at the next start. What
//! didn't find its place in this Phoenix is reported once per run, by name: the hooks, Evi's version
//! and Phoenix's build. Nothing else.
//!
//! Each system is apart: a report says which one it's from, and what evi.rest says of Linux alone is
//! under `systems` in its answer (`pulled` and `hooks` there go with everyone's; `plugins`, what's broken
//! now, is Windows' at the top).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::{lock, log};
use crate::sys::STORE_TARGET;

/// A pulled plugin: every version (`versions` None) or some
#[derive(Clone, Debug, PartialEq)]
pub struct Pull {
    pub versions: Option<Vec<String>>,
    /// Why, as the admin wrote it: users see it
    pub reason: String,
    /// Epoch ms
    pub at: f64,
}

/// None until the disk copy or evi.rest's answer is read
static PULLED: RwLock<Option<HashMap<String, Pull>>> = RwLock::new(None);
/// Bumped on each `phoenix-pulls` event: ask evi.rest again now
pub static CHANGED: AtomicU64 = AtomicU64::new(0);
static STARTED: AtomicBool = AtomicBool::new(false);
/// Bumped whenever the pulled list is read or changes (notices.rs tells about new ones)
pub static GEN: AtomicU64 = AtomicU64::new(1);
/// How often Evi asks when the event stream says nothing (it may be down)
const EVERY: Duration = Duration::from_secs(30 * 60);
/// Reports sent this run: (plugin, version, kind)
static REPORTED: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// One of Evi's hooks turned off by evi.rest
#[derive(Clone, Debug, PartialEq)]
struct Off {
    /// As `hook` is asked for it, with `-` for `_`
    id: String,
    /// Phoenix builds, by id (`078b3d5495255e1e`) or version (`2.0.102170`); None: every build
    builds: Option<Vec<String>>,
    /// Evi versions; None: every one
    evi: Option<Vec<String>>,
    reason: String,
}

impl Off {
    fn applies(&self, id: &str, build: &str, phoenix: &str, evi: &str) -> bool {
        let among = |l: &Option<Vec<String>>, any: &[&str]| l.as_ref().is_none_or(|l| l.iter().any(|x| any.contains(&x.as_str())));
        self.id == id.replace('_', "-") && among(&self.builds, &[build, phoenix]) && among(&self.evi, &[evi])
    }
}

/// The hooks turned off when this Phoenix started
static OFF: Mutex<Option<&'static [Off]>> = Mutex::new(None);
/// The hooks evi.rest last said are off, for the next start
static OFF_NEXT: Mutex<Option<Vec<Off>>> = Mutex::new(None);
/// Hooks left out this run because evi.rest turned them off, which look for their places (scans.rs)
static LEFT_OUT: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// Hooks that didn't go in this run
static FAILED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// What GET /v1/phoenix/health says under `key` about a plugin on this system: for this system alone
/// first, then for every one
pub(crate) fn said<'a>(v: &'a Value, key: &str, id: &str) -> impl Iterator<Item = &'a Value> {
    let everyone = key != "plugins" || STORE_TARGET == "windows-x64";
    let own = own(v).and_then(|v| v.get(key)?.get(id));
    let all = v.get(key).filter(|_| everyone).and_then(|v| v.get(id));
    own.into_iter().chain(all)
}

/// What evi.rest says for this system alone
fn own(v: &Value) -> Option<&Value> {
    v.get("systems")?.get(STORE_TARGET)
}

/// What of an answer is kept for the next start
fn kept(v: &Value) -> String {
    let list = |v: &Value, k: &str, none: Value| v.get(k).cloned().unwrap_or(none);
    let mut keep = json!({ "pulled": list(v, "pulled", json!({})), "hooks": list(v, "hooks", json!([])) });
    if let Some(own) = own(v) {
        keep["systems"] = json!({ STORE_TARGET: { "pulled": list(own, "pulled", json!({})), "hooks": list(own, "hooks", json!([])) } });
    }
    keep.to_string()
}

fn cache_path() -> PathBuf {
    crate::data::dir().join("phoenix-pulled.json")
}

/// `pulled` from GET /v1/phoenix/health (or its copy on disk), everyone's and this system's own.
/// Anything malformed is left out.
pub fn parse(v: &Value) -> HashMap<String, Pull> {
    let mut out = pulls_in(v);
    for (id, own) in own(v).map(pulls_in).unwrap_or_default() {
        // Pulled for everyone in some versions and here in others: in all of them
        let versions = match (&own.versions, out.get(&id).map(|p| &p.versions)) {
            (Some(own), Some(Some(all))) => Some(all.iter().filter(|v| !own.contains(v)).chain(own).cloned().collect()),
            (None, _) | (_, Some(None)) => None,
            (own, None) => own.clone(),
        };
        out.insert(id, Pull { versions, ..own });
    }
    out
}

fn pulls_in(v: &Value) -> HashMap<String, Pull> {
    let mut out = HashMap::new();
    let Some(m) = v.get("pulled").and_then(Value::as_object) else { return out };
    for (id, p) in m.iter().take(5000) {
        let versions = match p.get("versions") {
            Some(Value::String(s)) if s == "all" => None,
            Some(Value::Array(a)) => {
                let list: Vec<String> = a.iter().filter_map(Value::as_str).filter(|s| crate::net::is_version(s)).take(100).map(String::from).collect();
                if list.is_empty() {
                    continue;
                }
                Some(list)
            }
            _ => continue,
        };
        let Some(reason) = p.get("reason").and_then(Value::as_str).map(str::trim).filter(|r| !r.is_empty()) else { continue };
        let Some(at) = p.get("at").and_then(Value::as_f64) else { continue };
        out.insert(id.clone(), Pull { versions, reason: reason.chars().take(300).collect(), at });
    }
    out
}

/// `hooks` from GET /v1/phoenix/health (or its copy on disk). Anything malformed is left out: a
/// list Evi can't read turns nothing off.
fn parse_hooks(v: &Value) -> Vec<Off> {
    // "all" or a list of names; None: neither
    let some = |v: Option<&Value>| match v {
        Some(Value::String(s)) if s == "all" => Some(None),
        Some(Value::Array(a)) => {
            let list: Vec<String> = a.iter().filter_map(Value::as_str).filter(|s| !s.is_empty() && s.len() <= 40).take(100).map(String::from).collect();
            (!list.is_empty()).then_some(Some(list))
        }
        _ => None,
    };
    let of = |v: Option<&Value>| v.and_then(|v| v.get("hooks")).and_then(Value::as_array).cloned().unwrap_or_default();
    let list = of(Some(v)).into_iter().take(200).chain(of(own(v)).into_iter().take(200));
    list.filter_map(|h| {
        let id = h.get("id").and_then(Value::as_str).filter(|s| !s.is_empty() && s.len() <= 64)?;
        let reason = h.get("reason").and_then(Value::as_str).unwrap_or_default().trim();
        Some(Off { id: id.replace('_', "-"), builds: some(h.get("builds"))?, evi: some(h.get("evi"))?, reason: reason.chars().take(300).collect() })
    })
    .collect()
}

fn saved() -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(cache_path()).ok()?).ok()
}

/// What turned a hook off for this Phoenix build and Evi version, if anything did
fn turned_off(build: u64, id: &str) -> Option<&'static Off> {
    turned_off_if(build, |o| o.id == id.replace('_', "-"))
}

fn turned_off_if(build: u64, which: impl Fn(&Off) -> bool) -> Option<&'static Off> {
    let off = *OFF.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(|| saved().map(|v| parse_hooks(&v)).unwrap_or_default().leak());
    if off.is_empty() {
        return None;
    }
    let (build, phoenix) = (format!("{build:016x}"), phoenix_build());
    off.iter().find(|o| which(o) && o.applies(&o.id, &build, &phoenix, env!("CARGO_PKG_VERSION")))
}

/// Whether any hook at all is turned off here
#[cfg(target_os = "linux")]
pub fn any_off(build: u64) -> bool {
    turned_off_if(build, |_| true).is_some()
}

pub fn is_off(build: u64, id: &str) -> bool {
    turned_off(build, id).is_some()
}

/// Puts one of Evi's hooks (or a few that belong together) in, unless evi.rest turned it off for
/// this Phoenix build and Evi version
pub fn hook<T>(img: &crate::scan::Image, id: &str, install: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    if is_off(img.id, id) {
        LEFT_OUT.lock().unwrap_or_else(|e| e.into_inner()).push(id.replace('_', "-"));
    }
    placed(img, id, install)
}

/// The same for a hook whose places aren't among the scan answers (places/ finds them all at once)
pub fn placed<T>(img: &crate::scan::Image, id: &str, install: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    if let Some(o) = turned_off(img.id, id) {
        log(&format!("hooks: {id} is turned off by Evi on this Phoenix ({})", o.reason));
        return Err("turned off by Evi".into());
    }
    install().inspect_err(|_| FAILED.lock().unwrap_or_else(|e| e.into_inner()).push(id.replace('_', "-")))
}

/// The hooks left out: what they look for in Phoenix wasn't looked for
pub fn left_out() -> Vec<String> {
    let mut l = LEFT_OUT.lock().unwrap_or_else(|e| e.into_inner()).clone();
    l.sort_unstable();
    l.dedup();
    l
}

/// As if evi.rest had turned `id` off on `build` before this start
#[cfg(test)]
pub fn turn_off(id: &str, build: u64) {
    let off = Off { id: id.into(), builds: Some(vec![format!("{build:016x}")]), evi: None, reason: "test".into() };
    *lock(&OFF) = Some(vec![off].leak());
}

/// The hooks in `failed`, as a report's lines (at most 8, of at most 300 characters)
fn hook_lines(failed: &[String]) -> Vec<String> {
    let (own, rest) = failed.split_at(failed.len().min(7));
    let mut lines: Vec<String> = own.iter().map(|h| format!("{h}: off")).collect();
    if !rest.is_empty() {
        lines.push(format!("{}: off", rest.join(", ")).chars().take(300).collect());
    }
    lines
}

/// Tells evi.rest which of Evi's hooks didn't go in on this Phoenix, once per run
pub fn tell_hooks() {
    let mut failed = std::mem::take(&mut *FAILED.lock().unwrap_or_else(|e| e.into_inner()));
    if failed.is_empty() {
        return;
    }
    failed.sort_unstable();
    failed.dedup();
    let body = json!({ "plugin": "evi-hooks", "version": env!("CARGO_PKG_VERSION"), "phoenixBuild": phoenix_build(), "system": STORE_TARGET, "kind": "load", "detail": hook_lines(&failed) });
    std::thread::spawn(move || match crate::net::api_request("POST", "/phoenix/health/reports", Some(body)) {
        Ok(_) => log(&format!("hooks: told evi.rest what isn't in on this Phoenix ({})", failed.join(", "))),
        Err(e) => log(&format!("hooks: couldn't tell evi.rest what isn't in on this Phoenix: {e}")),
    });
}

fn pulled() -> HashMap<String, Pull> {
    if let Some(m) = PULLED.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
        return m.clone();
    }
    // First ask: the copy from last time, so a pulled plugin doesn't start before evi.rest answers
    let saved = saved().map(|v| parse(&v)).unwrap_or_default();
    let mut g = PULLED.write().unwrap_or_else(|e| e.into_inner());
    if g.is_none() {
        GEN.fetch_add(1, Ordering::SeqCst);
    }
    g.get_or_insert(saved).clone()
}

/// The pull that applies to a plugin at this version, if any
pub fn pull_for(id: &str, version: &str) -> Option<Pull> {
    let p = pulled().get(id)?.clone();
    match &p.versions {
        None => Some(p),
        Some(v) if v.iter().any(|x| x == version) => Some(p),
        _ => None,
    }
}

/// For an Evi that was left out, which starts nothing that `refresh` is about: keeps evi.rest's list for the
/// next start. Whether it turns off a hook that wasn't off
#[cfg(target_os = "linux")]
pub(crate) fn news() -> Result<bool, String> {
    let v = crate::net::api_request("GET", "/phoenix/health", None)?;
    let before = saved().map(|v| parse_hooks(&v)).unwrap_or_default();
    let new = parse_hooks(&v).iter().any(|h| !before.contains(h));
    crate::data::write_atomic(&cache_path(), &kept(&v))?;
    Ok(new)
}

/// Asks evi.rest which plugins are pulled now; starts and stops plugins when that changed
fn refresh() -> Result<(), String> {
    let v = crate::net::api_request("GET", "/phoenix/health", None)?;
    let now = parse(&v);
    let before = pulled();
    let hooks = parse_hooks(&v);
    let same_hooks = {
        let mut g = OFF_NEXT.lock().unwrap_or_else(|e| e.into_inner());
        let known = g.replace(hooks.clone()).unwrap_or_else(|| saved().map(|v| parse_hooks(&v)).unwrap_or_default());
        known == hooks
    };
    if now == before && same_hooks {
        return Ok(());
    }
    let _ = std::fs::write(cache_path(), kept(&v));
    if !same_hooks {
        let ids: Vec<&str> = hooks.iter().map(|h| h.id.as_str()).collect();
        log(&format!("hooks: evi.rest's list of hooks turned off is now [{}]; it counts from the next time Discord starts", ids.join(", ")));
    }
    if now == before {
        return Ok(());
    }
    for (id, p) in &now {
        if before.get(id) != Some(p) {
            log(&format!("pulls: evi.rest turned {id} off on Phoenix ({})", p.versions.as_ref().map_or("every version".to_string(), |v| v.join(", "))));
        }
    }
    for id in before.keys().filter(|id| !now.contains_key(*id)) {
        log(&format!("pulls: {id} may run again"));
    }
    *PULLED.write().unwrap_or_else(|e| e.into_inner()) = Some(now);
    GEN.fetch_add(1, Ordering::SeqCst);
    crate::plugins::resync();
    crate::render::wake();
    Ok(())
}

/// Asks evi.rest now, then every half hour and on each `phoenix-pulls` event, on a thread of its own
pub fn start() {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        let mut seen = CHANGED.load(Ordering::SeqCst);
        loop {
            if let Err(e) = refresh() {
                log(&format!("pulls: couldn't ask evi.rest: {e}"));
            }
            let t = Instant::now();
            while t.elapsed() < EVERY && CHANGED.load(Ordering::SeqCst) == seen {
                std::thread::sleep(Duration::from_secs(2));
            }
            seen = CHANGED.load(Ordering::SeqCst);
        }
    });
}

/// Phoenix's version, from its folder (`phoenix-2.0.101989`, on Linux with the program in its `bin`), on
/// the Mac from the app's Info.plist
fn phoenix_build() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| version_in(&p))
        .filter(|b| !b.is_empty() && b.len() <= 40 && b.bytes().all(|c| c.is_ascii_alphanumeric() || b".+-".contains(&c)))
        .unwrap_or_else(|| "unknown".into())
}

#[cfg(not(target_os = "macos"))]
fn version_in(exe: &std::path::Path) -> Option<String> {
    let folder = exe.parent()?;
    #[cfg(target_os = "linux")]
    let folder = folder.parent()?;
    folder.file_name()?.to_str()?.strip_prefix("phoenix-").map(String::from)
}

#[cfg(target_os = "macos")]
fn version_in(exe: &std::path::Path) -> Option<String> {
    let plist = std::fs::read_to_string(exe.parent()?.parent()?.join("Info.plist")).ok()?;
    let value = plist.split_once("<key>CFBundleShortVersionString</key>")?.1;
    let (between, value) = value.split_once("<string>")?;
    between.trim().is_empty().then(|| value.split_once("</string>").map(|v| v.0.trim().to_string()))?
}

/// An error line without anything about this PC: the plugins folder and the user's folder blanked
fn blank(line: &str) -> String {
    let mut s = line.replace(&crate::plugins::dir().display().to_string(), "<plugins>");
    if let Some(home) = crate::sys::home() {
        s = s.replace(&home.to_string_lossy().to_string(), "~");
    }
    s.chars().filter(|c| !c.is_control()).take(300).collect()
}

/// A plugin's Phoenix part failed here ("load", "start" or "crash"): told to evi.rest once per run
pub fn report(id: &str, version: &str, kind: &'static str, detail: &str) {
    if !crate::net::is_version(version) {
        return;
    }
    let key = format!("{id}\n{version}\n{kind}");
    if !lock(&REPORTED).get_or_insert_with(HashSet::new).insert(key) {
        return;
    }
    let body = json!({ "plugin": id, "version": version, "phoenixBuild": phoenix_build(), "system": STORE_TARGET, "kind": kind, "detail": [blank(detail)] });
    let id = id.to_string();
    std::thread::spawn(move || match crate::net::api_request("POST", "/phoenix/health/reports", Some(body)) {
        Ok(_) => log(&format!("pulls: told evi.rest about {id} ({kind})")),
        // A plugin that isn't in the store (one being made) is refused: nothing to tell
        Err(e) => log(&format!("pulls: couldn't tell evi.rest about {id}: {e}")),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pulls() {
        let v = json!({ "pulled": {
            "a": { "versions": "all", "reason": "Broken", "at": 5.0 },
            "b": { "versions": ["1.0.0", "x"], "reason": " Leaks ", "at": 6.0 },
            "c": { "versions": [], "reason": "r", "at": 1.0 },
            "d": { "versions": "all", "reason": "", "at": 1.0 },
            "e": { "versions": "all", "reason": "r" },
        } });
        let m = parse(&v);
        assert_eq!(m.len(), 2);
        assert_eq!(m["a"].versions, None);
        assert_eq!(m["b"].versions, Some(vec!["1.0.0".to_string()]));
        assert_eq!(m["b"].reason, "Leaks");
    }

    #[test]
    fn hooks_turned_off() {
        let v = json!({ "pulled": {}, "hooks": [
            { "id": "native_menu_tree", "builds": "all", "evi": ["0.4.0"], "reason": "Menus crash", "at": 5.0 },
            { "id": "tint", "builds": ["078b3d5495255e1e", "2.0.101989"], "evi": "all", "reason": "x" },
            { "id": "bars", "builds": [], "evi": "all", "reason": "x" },
            { "id": "bars", "builds": "some", "evi": "all", "reason": "x" },
            { "id": "bars", "reason": "x" },
            { "builds": "all", "evi": "all" },
            "bars", 5, null,
        ] });
        let off = parse_hooks(&v);
        assert_eq!(off.len(), 2);
        let is = |id: &str, build: &str, phoenix: &str, evi: &str| off.iter().any(|o| o.applies(id, build, phoenix, evi));
        assert!(is("native_menu_tree", "aa", "unknown", "0.4.0"));
        assert!(!is("native_menu_tree", "aa", "unknown", "0.4.1"));
        assert!(is("tint", "078b3d5495255e1e", "2.0.102170", "1.0.0"));
        assert!(is("tint", "12b90a00ca396af2", "2.0.101989", "1.0.0"));
        assert!(!is("tint", "12b90a00ca396af2", "2.0.101990", "1.0.0"));
        assert!(!is("bars", "aa", "2.0.101989", "1.0.0"));
        // What Evi can't read turns nothing off
        for v in [json!({}), json!({ "hooks": "all" }), json!({ "hooks": { "tint": true } }), json!([]), json!(null)] {
            assert!(parse_hooks(&v).is_empty());
        }
    }

    #[test]
    fn this_systems_own() {
        let pull = |versions: Value, reason: &str| json!({ "versions": versions, "reason": reason, "at": 1.0, "removed": false });
        let hook = |id: &str| json!({ "id": id, "builds": "all", "evi": "all", "reason": "x" });
        let answer = |target: &str| json!({
            "plugins": { "top": { "state": "broken" } },
            "pulled": { "a": pull(json!(["1.0.0"]), "everywhere"), "b": pull(json!("all"), "everywhere"), "d": pull(json!(["1.0.0"]), "everywhere") }, "hooks": [hook("tint")],
            "systems": { target: { "plugins": { "own": { "state": "broken" } },
                "pulled": { "a": pull(json!(["1.0.0", "2.0.0"]), "here"), "b": pull(json!(["2.0.0"]), "here"), "c": pull(json!("all"), "here") }, "hooks": [hook("menus")] } },
        });
        let v = answer(STORE_TARGET);
        // What's kept for the next start says the same
        for v in [&v, &serde_json::from_str(&kept(&v)).unwrap()] {
            let m = parse(v);
            assert_eq!(m.len(), 4);
            assert_eq!(m["a"].versions, Some(vec!["1.0.0".into(), "2.0.0".into()]));
            assert_eq!((m["a"].reason.as_str(), &m["b"].versions, &m["c"].versions), ("here", &None, &None));
            assert_eq!(m["d"].versions, Some(vec!["1.0.0".into()]));
            assert_eq!(parse_hooks(v).iter().map(|h| h.id.as_str()).collect::<Vec<_>>(), ["tint", "menus"]);
        }
        assert_eq!(said(&v, "pulled", "a").filter_map(|p| p["reason"].as_str()).collect::<Vec<_>>(), ["here", "everywhere"]);
        assert_eq!(said(&v, "plugins", "own").count(), 1);
        // Broken at the top is broken on Windows
        assert_eq!(said(&v, "plugins", "top").count(), cfg!(windows) as usize);
        // Another system's is nobody's here
        let v = answer("macos-arm64");
        assert_eq!((parse(&v).len(), parse_hooks(&v).len(), said(&v, "plugins", "own").count()), (3, 1, 0));
        assert!(!kept(&v).contains("systems"));
        for v in [json!({ "systems": 5 }), json!({ "systems": { STORE_TARGET: [] } }), json!({ "systems": { STORE_TARGET: { "pulled": [], "hooks": {} } } })] {
            assert!(parse(&v).is_empty() && parse_hooks(&v).is_empty());
        }
    }

    #[test]
    fn a_hook_report_fits() {
        let many: Vec<String> = (0..40).map(|i| format!("native-hook-number-{i}")).collect();
        let lines = hook_lines(&many);
        assert_eq!((lines.len(), lines[0].as_str()), (8, "native-hook-number-0: off"));
        assert!(lines.iter().all(|l| l.len() <= 300));
        assert_eq!(hook_lines(&many[..1]), ["native-hook-number-0: off"]);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn phoenix_says_its_version() {
        let app = std::env::temp_dir().join(format!("evi-version-test-{}/Discord.app/Contents", std::process::id()));
        std::fs::create_dir_all(&app).unwrap();
        let version = |plist: &str| {
            std::fs::write(app.join("Info.plist"), plist).unwrap();
            version_in(&app.join("MacOS/Discord"))
        };
        assert_eq!(version("<dict>\n\t<key>CFBundleShortVersionString</key>\n\t<string>2.0.102170</string>\n</dict>").as_deref(), Some("2.0.102170"));
        assert_eq!(version("<dict><key>CFBundleShortVersionString</key><real>2</real><string>x</string></dict>"), None);
        assert_eq!(version("bplist00"), None);
        std::fs::remove_dir_all(app.ancestors().nth(2).unwrap()).unwrap();
    }

    #[test]
    #[cfg(not(target_os = "macos"))]
    fn phoenix_says_its_version() {
        #[cfg(windows)]
        let exe = r"C:\Discord\phoenix-2.0.102170\Discord.exe";
        #[cfg(target_os = "linux")]
        let exe = "/home/a/.config/discord/phoenix-2.0.102170/bin/discord-phoenix";
        assert_eq!(version_in(std::path::Path::new(exe)).as_deref(), Some("2.0.102170"));
        assert_eq!(version_in(std::path::Path::new("/usr/bin/discord")), None);
    }

    #[test]
    fn blanks_paths() {
        let line = format!("couldn't load {}\\x\\x.dll: denied", crate::plugins::dir().display());
        assert_eq!(blank(&line), "couldn't load <plugins>\\x\\x.dll: denied");
    }
}
