//! evi.rest and other HTTPS, off the render thread. A frame asks for a URL every time it draws;
//! the first ask starts the request in the background and the answer wakes the renderer.
//!
//! ```ignore
//! match net::json("https://evi.rest/api/registry") {
//!     Fetch::Loading => /* skeleton */,
//!     Fetch::Ready(v) => /* draw v */,
//!     Fetch::Failed(e) => /* error state */,
//! }
//! ```

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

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

struct Entry {
    at: Instant,
    json: Option<Fetch<Value>>,
    bytes: Option<Fetch<Vec<u8>>>,
}

static CACHE: Mutex<Option<HashMap<String, Entry>>> = Mutex::new(None);
/// Headers sent with every request to evi.rest (e.g. the account token), set by the Account tab
pub static AUTH: Mutex<Option<String>> = Mutex::new(None);

/// How long an answer is reused before a frame's ask fetches it again
const FRESH: Duration = Duration::from_secs(10 * 60);

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).user_agent("Evi-Phoenix").build()
}

fn request(method: &str, url: &str) -> ureq::Request {
    let mut r = agent().request(method, url);
    if url.starts_with("https://evi.rest/") {
        if let Some(token) = AUTH.lock().unwrap().clone() {
            r = r.set("Authorization", &format!("Bearer {token}"));
        }
    }
    r
}

fn ask<T: Send + Sync + 'static>(
    url: &str,
    pick: fn(&mut Entry) -> &mut Option<Fetch<T>>,
    load: fn(&str) -> Result<T, String>,
) -> Fetch<T> {
    let mut g = CACHE.lock().unwrap();
    let map = g.get_or_insert_with(HashMap::new);
    let e = map.entry(url.to_string()).or_insert_with(|| Entry { at: Instant::now(), json: None, bytes: None });
    let stale = e.at.elapsed() > FRESH && !matches!(pick(e), Some(Fetch::Loading));
    if let (Some(f), false) = (pick(e).clone(), stale) {
        return f;
    }
    // Keep showing the old answer while a fresh one loads
    let shown = pick(e).clone().filter(|f| matches!(f, Fetch::Ready(_))).unwrap_or(Fetch::Loading);
    *pick(e) = Some(Fetch::Loading);
    e.at = Instant::now();
    let url = url.to_string();
    std::thread::spawn(move || {
        let result = match load(&url) {
            Ok(v) => Fetch::Ready(Arc::new(v)),
            Err(e) => Fetch::Failed(e),
        };
        if let Some(map) = CACHE.lock().unwrap().as_mut() {
            if let Some(e) = map.get_mut(&url) {
                *pick(e) = Some(result);
                e.at = Instant::now();
            }
        }
        crate::render::wake();
    });
    shown
}

fn load_json(url: &str) -> Result<Value, String> {
    request("GET", url).call().map_err(describe)?.into_json::<Value>().map_err(|e| e.to_string())
}

fn load_bytes(url: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    std::io::Read::read_to_end(&mut request("GET", url).call().map_err(describe)?.into_reader(), &mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

fn describe(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, r) => format!("{code} {}", r.status_text()),
        ureq::Error::Transport(t) => t.to_string(),
    }
}

/// JSON at `url` (GET), cached
pub fn json(url: &str) -> Fetch<Value> {
    ask(url, |e| &mut e.json, load_json)
}

/// Raw bytes at `url` (images, files), cached
pub fn bytes(url: &str) -> Fetch<Vec<u8>> {
    ask(url, |e| &mut e.bytes, load_bytes)
}

/// Forgets `url`, so the next ask fetches it again (a "Check again" button)
pub fn forget(url: &str) {
    if let Some(map) = CACHE.lock().unwrap().as_mut() {
        map.remove(url);
    }
}

/// A one-off request (POST/PUT/DELETE with a JSON body) on its own thread; `done` runs with the
/// answer on that thread, then the renderer is woken.
pub fn send(method: &'static str, url: &str, body: Option<Value>, done: impl FnOnce(Result<Value, String>) + Send + 'static) {
    let url = url.to_string();
    std::thread::spawn(move || {
        let r = request(method, &url);
        let result = match body {
            Some(b) => r.send_json(b),
            None => r.call(),
        }
        .map_err(describe)
        .and_then(|resp| {
            let text = resp.into_string().map_err(|e| e.to_string())?;
            Ok(serde_json::from_str(&text).unwrap_or(Value::String(text)))
        });
        done(result);
        crate::render::wake();
    });
}
