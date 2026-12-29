//! evi.rest and other HTTPS: the pooled agents, evi.rest's API as this install, and what a page has of
//! something asked for off the render thread (`Fetch`).
//!
//! `api_get` caches: a frame asks every time it draws, the first ask starts the request in the
//! background and the answer wakes the renderer. Every request sends this install's id like Evi's main
//! process (the account link is keyed by it). In previews they block once instead of running in the
//! background, so every state can be looked at.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::data;

const DEFAULT_API: &str = "https://evi.rest/v1";
/// How long an answer is reused before a frame's ask fetches it again
const FRESH: Duration = Duration::from_secs(5 * 60);
/// Where linking is: Phoenix can't switch its own pages, so a link button opens the tab and says so
pub(crate) const LINK_NOTE: &str = "Linking is on Evi’s General page, under Account.";

/// Set while drawing a preview: fetches block once instead of running in the background
static PREVIEW: AtomicBool = AtomicBool::new(false);

pub enum Fetch<T> {
    Loading,
    Ready(Arc<T>),
    Failed(String),
}

impl<T> Clone for Fetch<T> {
    fn clone(&self) -> Self {
        match self {
            Fetch::Loading => Fetch::Loading,
            Fetch::Ready(v) => Fetch::Ready(v.clone()),
            Fetch::Failed(e) => Fetch::Failed(e.clone()),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Kind {
    Plugin,
    Theme,
}

impl Kind {
    pub(crate) fn key(self) -> &'static str {
        match self {
            Kind::Plugin => "plugin",
            Kind::Theme => "theme",
        }
    }
}

// ---- agents -----------------------------------------------------------------------------------------

/// The agent for most requests. No connection is kept for the next one: after sleep or on another network
/// it may be half open, and the request would fail or hang on it (a plugin evi.rest pulled would run on)
pub(crate) fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).max_idle_connections(0).user_agent("Evi-Phoenix").build())
}

/// The one for what Phoenix's start waits on: it gives up after a few seconds
pub(crate) fn agent_fast() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| ureq::AgentBuilder::new().timeout(Duration::from_secs(4)).max_idle_connections(0).user_agent("Evi-Phoenix").build())
}

// ---- evi.rest ---------------------------------------------------------------------------------------

/// store.json, like Evi's main process reads it
pub(crate) fn store_config() -> Value {
    std::fs::read_to_string(data::dir().join("store.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null)
}

pub(crate) fn api_base() -> &'static str {
    static BASE: OnceLock<String> = OnceLock::new();
    BASE.get_or_init(|| {
        store_config()
            .get("apiUrl")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| s.starts_with("https://"))
            .unwrap_or_else(|| DEFAULT_API.into())
    })
}

/// This install's id (%APPDATA%\Evi\install-id): what evi.rest links to an account
pub(crate) fn install_id() -> Option<String> {
    let s = std::fs::read_to_string(data::dir().join("install-id")).ok()?;
    let s = s.trim().to_string();
    (s.len() >= 32 && s.len() <= 40 && s.chars().all(|c| c.is_ascii_hexdigit() || c == '-')).then_some(s)
}

/// evi.rest's refusal for an Evi that isn't linked starts like this
pub(crate) fn is_unlinked(error: &str) -> bool {
    error.starts_with("Link this Evi to your Discord account")
}

pub(crate) fn describe(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, r) => {
            let text = r.into_string().unwrap_or_default();
            serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(|s| s.chars().take(200).collect()))
                .unwrap_or_else(|| format!("The server answered {code}"))
        }
        ureq::Error::Transport(t) => t.to_string(),
    }
}

pub(crate) fn read_capped(r: ureq::Response, max: u64) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    std::io::Read::read_to_end(&mut std::io::Read::take(r.into_reader(), max + 1), &mut out).map_err(|e| e.to_string())?;
    if out.len() as u64 > max {
        return Err(format!("It's larger than {} MB", max / 1024 / 1024));
    }
    Ok(out)
}

/// A request to evi.rest's API (`path` starts with /), sent as this install like Evi's main process
pub(crate) fn api_request(method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
    let mut r = agent().request(method, &format!("{}{path}", api_base())).set("Accept", "application/json");
    if let Some(id) = install_id() {
        r = r.set("X-Evi-Install", &id);
    }
    let resp = match body {
        Some(b) => r.send_json(b),
        None => r.call(),
    }
    .map_err(describe)?;
    let bytes = read_capped(resp, 8 * 1024 * 1024)?;
    serde_json::from_slice(&bytes).map_err(|_| "The API answered without JSON".to_string())
}

/// A request to evi.rest's API with raw bytes as its body (a badge's icon), as this install
pub(crate) fn api_request_raw(method: &str, path: &str, body: &[u8], content_type: &str) -> Result<Value, String> {
    let mut r = agent().request(method, &format!("{}{path}", api_base())).set("Accept", "application/json").set("Content-Type", content_type);
    if let Some(id) = install_id() {
        r = r.set("X-Evi-Install", &id);
    }
    let resp = r.send_bytes(body).map_err(describe)?;
    let bytes = read_capped(resp, 8 * 1024 * 1024)?;
    serde_json::from_slice(&bytes).map_err(|_| "The API answered without JSON".to_string())
}

/// `url`'s bytes, at most `max` of them
pub(crate) fn get_bytes(url: &str, max: u64) -> Result<Vec<u8>, String> {
    let resp = agent().get(url).call().map_err(describe)?;
    read_capped(resp, max)
}

struct Cached {
    at: Instant,
    json: Option<Fetch<Value>>,
    bytes: Option<Fetch<Vec<u8>>>,
}

static CACHE: Mutex<Option<HashMap<String, Cached>>> = Mutex::new(None);

/// A cached GET: the first ask starts it (in a preview, runs it right away), later asks get the
/// answer; an old answer is shown while a fresh one loads
fn cached<T: Send + Sync + 'static>(key: &str, pick: fn(&mut Cached) -> &mut Option<Fetch<T>>, load: impl FnOnce() -> Result<T, String> + Send + 'static) -> Fetch<T> {
    let preview = PREVIEW.load(Ordering::Relaxed);
    {
        let mut g = crate::lock(&CACHE);
        let map = g.get_or_insert_with(HashMap::new);
        let e = map.entry(key.to_string()).or_insert_with(|| Cached { at: Instant::now(), json: None, bytes: None });
        let stale = e.at.elapsed() > FRESH && !matches!(pick(e), Some(Fetch::Loading));
        if let (Some(f), false) = (pick(e).clone(), stale) {
            return f;
        }
        let shown = pick(e).clone().filter(|f| matches!(f, Fetch::Ready(_))).unwrap_or(Fetch::Loading);
        *pick(e) = Some(Fetch::Loading);
        e.at = Instant::now();
        if !preview {
            let key = key.to_string();
            std::thread::spawn(move || {
                let result = match load() {
                    Ok(v) => Fetch::Ready(Arc::new(v)),
                    Err(e) => Fetch::Failed(e),
                };
                if let Some(e) = crate::lock(&CACHE).as_mut().and_then(|m| m.get_mut(&key)) {
                    *pick(e) = Some(result);
                    e.at = Instant::now();
                }
                crate::render::wake();
            });
            return shown;
        }
    }
    // A preview has no background: ask now (EVI_STORE_PREVIEW_LOADING shows the loading state instead)
    if std::env::var_os("EVI_STORE_PREVIEW_LOADING").is_some() {
        return Fetch::Loading;
    }
    let result = match load() {
        Ok(v) => Fetch::Ready(Arc::new(v)),
        Err(e) => Fetch::Failed(e),
    };
    if let Some(e) = crate::lock(&CACHE).as_mut().and_then(|m| m.get_mut(key)) {
        *pick(e) = Some(result.clone());
    }
    result
}

/// JSON by `load`, cached as `key`
pub(crate) fn cached_json(key: &str, load: impl FnOnce() -> Result<Value, String> + Send + 'static) -> Fetch<Value> {
    cached(key, |e| &mut e.json, load)
}

/// Bytes by `load`, cached as `key`
pub(crate) fn cached_bytes(key: &str, load: impl FnOnce() -> Result<Vec<u8>, String> + Send + 'static) -> Fetch<Vec<u8>> {
    cached(key, |e| &mut e.bytes, load)
}

/// GET `path` on evi.rest's API, as this install
pub(crate) fn api_get(path: &str) -> Fetch<Value> {
    let p = path.to_string();
    cached_json(&format!("api:{path}"), move || api_request("GET", &p, None))
}

pub(crate) fn ready(f: Fetch<Value>) -> Option<Arc<Value>> {
    match f {
        Fetch::Ready(v) => Some(v),
        _ => None,
    }
}

/// Forgets the cached answers whose key `which` picks
pub(crate) fn forget_where(which: impl Fn(&str) -> bool) {
    if let Some(m) = crate::lock(&CACHE).as_mut() {
        m.retain(|k, _| !which(k));
    }
}

/// Forgets the answer cached as `key`
pub(crate) fn forget(key: &str) {
    if let Some(m) = crate::lock(&CACHE).as_mut() {
        m.remove(key);
    }
}

/// Forgets a cached answer, so the next ask fetches it again
pub(crate) fn api_forget(path: &str) {
    forget(&format!("api:{path}"));
}

/// A write to evi.rest (stars, follows, the inbox), on its own thread; `done` runs with the answer
pub(crate) fn api_send(method: &'static str, path: &str, body: Option<Value>, done: impl FnOnce(Result<Value, String>) + Send + 'static) {
    if PREVIEW.load(Ordering::Relaxed) {
        // Previews never write to evi.rest
        return;
    }
    let path = path.to_string();
    std::thread::spawn(move || {
        done(api_request(method, &path, body));
        crate::render::wake();
    });
}

/// Previews have no background thread: fetches block once instead (see `cached`)
pub(crate) fn set_preview(on: bool) {
    PREVIEW.store(on, Ordering::Relaxed);
}

pub(crate) fn is_version(s: &str) -> bool {
    let (core, pre) = s.split_once('-').map_or((s, None), |(a, b)| (a, Some(b)));
    let parts: Vec<&str> = core.split('.').collect();
    !parts.is_empty()
        && parts.len() <= 4
        && parts.iter().all(|p| !p.is_empty() && p.len() <= 9 && p.bytes().all(|c| c.is_ascii_digit()))
        && pre.map_or(true, |p| !p.is_empty() && p.len() <= 32 && p.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        for v in ["1", "1.2.3", "1.2.3.4", "1.2.3-beta.1"] {
            assert!(is_version(v), "{v}");
        }
        for v in ["", "1.", "1.2.3.4.5", "v1.2", "1.2-", "1.2-a_b", "1234567890"] {
            assert!(!is_version(v), "{v}");
        }
    }

    #[test]
    fn forgets_only_what_was_asked() {
        let has = |key: &str| crate::lock(&CACHE).as_ref().is_some_and(|m| m.contains_key(key));
        for key in ["test-forget:a", "test-forget:b", "test-kept:a"] {
            crate::lock(&CACHE).get_or_insert_with(HashMap::new).insert(key.into(), Cached { at: Instant::now(), json: None, bytes: None });
        }
        forget("test-forget:a");
        assert!(!has("test-forget:a") && has("test-forget:b"));
        forget_where(|k| k.starts_with("test-forget:"));
        assert!(!has("test-forget:b") && has("test-kept:a"));
        forget("test-kept:a");
    }
}
