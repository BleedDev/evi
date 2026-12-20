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

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::log;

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

fn cache_path() -> PathBuf {
    crate::data::dir().join("phoenix-pulled.json")
}

/// `pulled` from GET /v1/phoenix/health (or its copy on disk). Anything malformed is left out.
pub fn parse(v: &Value) -> HashMap<String, Pull> {
    let mut out = HashMap::new();
    let Some(m) = v.get("pulled").and_then(Value::as_object) else { return out };
    for (id, p) in m.iter().take(5000) {
        let versions = match p.get("versions") {
            Some(Value::String(s)) if s == "all" => None,
            Some(Value::Array(a)) => {
                let list: Vec<String> = a.iter().filter_map(Value::as_str).filter(|s| crate::tabs::store::is_version(s)).take(100).map(String::from).collect();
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

fn pulled() -> HashMap<String, Pull> {
    if let Some(m) = PULLED.read().unwrap().as_ref() {
        return m.clone();
    }
    // First ask: the copy from last time, so a pulled plugin doesn't start before evi.rest answers
    let saved = std::fs::read_to_string(cache_path()).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()).map(|v| parse(&v)).unwrap_or_default();
    let mut g = PULLED.write().unwrap();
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

/// Asks evi.rest which plugins are pulled now; starts and stops plugins when that changed
fn refresh() -> Result<(), String> {
    let v = crate::tabs::store::api_request("GET", "/phoenix/health", None)?;
    let now = parse(&v);
    let before = pulled();
    if now == before {
        return Ok(());
    }
    let _ = std::fs::write(cache_path(), json!({ "pulled": v.get("pulled").cloned().unwrap_or(json!({})) }).to_string());
    for (id, p) in &now {
        if before.get(id) != Some(p) {
            log(&format!("pulls: evi.rest turned {id} off on Phoenix ({})", p.versions.as_ref().map_or("every version".to_string(), |v| v.join(", "))));
        }
    }
    for id in before.keys().filter(|id| !now.contains_key(*id)) {
        log(&format!("pulls: {id} may run again"));
    }
    *PULLED.write().unwrap() = Some(now);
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

/// Phoenix's version, from its folder (`phoenix-2.0.101989`)
fn phoenix_build() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent()?.file_name()?.to_str()?.strip_prefix("phoenix-").map(String::from))
        .filter(|b| !b.is_empty() && b.len() <= 40 && b.bytes().all(|c| c.is_ascii_alphanumeric() || b".+-".contains(&c)))
        .unwrap_or_else(|| "unknown".into())
}

/// An error line without anything about this PC: the plugins folder and the user's folder blanked
fn blank(line: &str) -> String {
    let mut s = line.replace(&crate::plugins::dir().display().to_string(), "<plugins>");
    if let Some(home) = std::env::var_os("USERPROFILE") {
        s = s.replace(&home.to_string_lossy().to_string(), "~");
    }
    s.chars().filter(|c| !c.is_control()).take(300).collect()
}

/// A plugin's Phoenix part failed here ("load", "start" or "crash"): told to evi.rest once per run
pub fn report(id: &str, version: &str, kind: &'static str, detail: &str) {
    if !crate::tabs::store::is_version(version) {
        return;
    }
    let key = format!("{id}\n{version}\n{kind}");
    if !REPORTED.lock().unwrap().get_or_insert_with(HashSet::new).insert(key) {
        return;
    }
    let body = json!({ "plugin": id, "version": version, "phoenixBuild": phoenix_build(), "kind": kind, "detail": [blank(detail)] });
    let id = id.to_string();
    std::thread::spawn(move || match crate::tabs::store::api_request("POST", "/phoenix/health/reports", Some(body)) {
        Ok(_) => log(&format!("pulls: told evi.rest {id} didn't {kind}")),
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
    fn blanks_paths() {
        let line = format!("couldn't load {}\\x\\x.dll: denied", crate::plugins::dir().display());
        assert_eq!(blank(&line), "couldn't load <plugins>\\x\\x.dll: denied");
    }
}
