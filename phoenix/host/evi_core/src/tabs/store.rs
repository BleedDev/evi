//! Plugins > Store and Themes > Store, drawn natively (see ui.rs for the widgets and how a frame works).
//!
//! The same store as Evi's (src/renderer/ui/Store.tsx, StoreCommunity.tsx, renderer/store.ts and
//! main/store.ts): evi.rest's registry, its front page, ratings, stars, health and authors, each
//! item's page, and installs that write the plugins and themes folders exactly as Evi's main process
//! does (every file checked against the registry's sha256, the `.evi-store.json` marker, the removed
//! plugins list, `store-themes.json`, and the settings entries the page sets).
//!
//! Everything from evi.rest goes through `api_get`/`fetch_json`, which send this install's id like
//! Evi's main process (the account link is keyed by it). In previews they block once instead of
//! running in the background, so every state can be looked at.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

use crate::data::{self, Data};
use crate::net::Fetch;
use crate::paint::{Colour, Rect};
use crate::ui::{ts, Ui};

// ---- constants --------------------------------------------------------------------------------

const DEFAULT_REGISTRY: &str = "https://evi.rest/registry.json";
const DEFAULT_API: &str = "https://evi.rest/v1";
/// The Evi that runs what this installs (Evi on Discord's desktop app), for minEviVersion
const EVI_VERSION: &str = "3.4.0";
const STORE_MARKER: &str = ".evi-store.json";
const MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;
/// A Phoenix plugin's DLL, as evi.rest caps it
const MAX_DLL_BYTES: u64 = 8 * 1024 * 1024;
const MAX_REGISTRY_BYTES: u64 = 8 * 1024 * 1024;
const MAX_IMAGE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_THEME_BYTES: u64 = 2 * 1024 * 1024;
const MAX_IMAGES: usize = 24;
/// Cards per page: four rows of three, or six of two
const PAGE_SIZE: usize = 12;
const NOTES_SHOWN: usize = 3;
const FRESH: Duration = Duration::from_secs(5 * 60);
const GOLD: &str = "#f0b232";
const PINK: &str = "#f23f78";
const LINK: &str = "#00a8fc";
const BRAND_TEXT: &str = "#949cf7";
/// Where linking is: Phoenix can't switch its own pages, so a link button opens the tab and says so
pub(crate) const LINK_NOTE: &str = "Linking is on Evi’s General page, under Account.";

/// Set while drawing a preview: fetches block once instead of running in the background
static PREVIEW: AtomicBool = AtomicBool::new(false);

// ---- small shared types -----------------------------------------------------------------------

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

#[derive(Clone, Default, PartialEq)]
pub(crate) struct Perms {
    network: Vec<String>,
    read: bool,
    send: bool,
    settings: bool,
}

#[derive(Clone, Default)]
pub(crate) struct Release {
    version: String,
    native: bool,
    min_evi: Option<String>,
    /// (name, url, sha256)
    files: Vec<(String, String, String)>,
    perms: Option<Perms>,
    updated_at: Option<String>,
    changelog: Vec<(String, Vec<String>)>,
    /// On Phoenix: the manifest.json Evi writes next to the plugin's DLL
    manifest: Option<Value>,
}

#[derive(Clone, Default)]
struct Fields {
    name: String,
    name_words: Vec<String>,
    labels: Vec<String>,
    desc_words: Vec<String>,
    all: String,
}

#[derive(Clone)]
pub(crate) struct Entry {
    pub(crate) kind: Kind,
    pub(crate) id: String,
    pub(crate) name: String,
    description: String,
    authors: Vec<String>,
    author_ids: Vec<String>,
    tags: Vec<String>,
    source: Option<String>,
    screenshots: Vec<String>,
    preview: Option<String>,
    supporters: bool,
    rel: Release,
    beta: Option<Release>,
    fields: Fields,
}

impl Entry {
    fn official(&self) -> bool {
        match self.author_ids.first() {
            Some(a) => a == "evi",
            None => self.authors.len() == 1 && self.authors[0] == "Evi",
        }
    }

    /// The release this install gets: its beta when you opted into this plugin's betas and it's newer
    fn eff(&self, betas: &HashSet<String>) -> (&Release, bool) {
        match &self.beta {
            Some(b) if self.kind == Kind::Plugin && betas.contains(&self.id) && compare_versions(&b.version, &self.rel.version) > 0 => (b, true),
            _ => (&self.rel, false),
        }
    }

    /// The beta's notes first, then the stable ones it doesn't repeat
    fn changelog(&self, betas: &HashSet<String>) -> Vec<(String, Vec<String>)> {
        let (rel, beta) = self.eff(betas);
        if !beta {
            return rel.changelog.clone();
        }
        let mut out = rel.changelog.clone();
        for c in &self.rel.changelog {
            if !out.iter().any(|b| b.0 == c.0) {
                out.push(c.clone());
            }
        }
        out
    }
}

pub(crate) struct Registry {
    pub(crate) plugins: Vec<Entry>,
    pub(crate) themes: Vec<Entry>,
    problems: usize,
    url: String,
}

impl Registry {
    pub(crate) fn list(&self, kind: Kind) -> &[Entry] {
        match kind {
            Kind::Plugin => &self.plugins,
            Kind::Theme => &self.themes,
        }
    }
    pub(crate) fn find(&self, kind: Kind, id: &str) -> Option<&Entry> {
        self.list(kind).iter().find(|e| e.id == id)
    }
}

#[derive(Clone)]
struct Installed {
    version: Option<String>,
    from_store: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Action {
    Install,
    Update,
    Installed,
    Local,
    Incompatible,
    Pulled,
}

#[derive(Clone, Copy, PartialEq)]
enum Filter {
    All,
    New,
    Updates,
    Installed,
    Uninstalled,
    Official,
    Community,
}

const FILTERS: [Filter; 7] = [Filter::All, Filter::New, Filter::Updates, Filter::Installed, Filter::Uninstalled, Filter::Official, Filter::Community];

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Name,
    Stars,
    Rating,
    Trending,
    Updated,
}

const SORTS: [(Sort, &str); 5] = [(Sort::Name, "Name"), (Sort::Stars, "Most starred"), (Sort::Rating, "Rating"), (Sort::Trending, "Trending"), (Sort::Updated, "Recently updated")];

#[derive(Clone, Debug)]
enum Op {
    Busy(String),
    Done(String),
    Error(String),
}

#[derive(Clone, PartialEq)]
enum After {
    Nothing,
    PluginIn { id: String, fresh: bool },
    ThemeIn { file: String, fresh: bool },
    ThemeOut { file: String },
}

/// Operations under way and their outcome, by "kind:id", shared with the threads doing them
static OPS: Mutex<Option<HashMap<String, (Op, After)>>> = Mutex::new(None);

fn op_key(kind: Kind, id: &str) -> String {
    format!("{}:{id}", kind.key())
}

fn set_op(key: &str, op: Op, after: After) {
    OPS.lock().unwrap().get_or_insert_with(HashMap::new).insert(key.to_string(), (op, after));
    crate::render::wake();
}

fn get_op(key: &str) -> Option<Op> {
    OPS.lock().unwrap().as_ref().and_then(|m| m.get(key)).map(|o| o.0.clone())
}

/// What an install, update or removal is waiting to be told: a confirmation Evi asks for itself
#[derive(Clone)]
enum Pending {
    Install(Kind, String),
    Uninstall(Kind, String),
}

#[derive(Clone)]
struct Confirm {
    title: String,
    body: String,
    confirm: String,
    danger: bool,
    action: Pending,
}

#[derive(Clone, PartialEq)]
enum View {
    List,
    Item(String),
    Author(String, Option<String>),
}

struct ListMemory {
    filter: Filter,
    category: String,
    sort: Sort,
    page: usize,
    view: View,
    /// Whether the store settings are unfolded
    settings_open: bool,
    asking_all: bool,
    expanded: HashSet<String>,
}

impl Default for ListMemory {
    fn default() -> Self {
        ListMemory {
            filter: Filter::All,
            category: "all".into(),
            sort: Sort::Name,
            page: 0,
            view: View::List,
            settings_open: false,
            asking_all: false,
            expanded: HashSet::new(),
        }
    }
}

enum Img {
    Ready(ID2D1Bitmap1, f32, f32),
    Failed,
}

#[derive(Default)]
pub struct State {
    reg_src: Option<Arc<Value>>,
    reg: Option<Arc<Registry>>,
    installed: HashMap<String, Installed>,
    installed_themes: HashMap<String, (String, String)>,
    scanned: Option<Instant>,
    last_draw: Option<Instant>,
    plugins: ListMemory,
    themes: ListMemory,
    /// Visible list cache: (key, ids)
    visible: Option<(String, Arc<Vec<String>>)>,
    gen: u64,
    authors_src: Option<Arc<Value>>,
    authors: Arc<HashMap<String, Author>>,
    star_override: HashMap<String, (bool, u64)>,
    following_override: HashMap<String, (bool, u64)>,
    images: HashMap<String, Img>,
    image_order: Vec<String>,
    confirm: Option<Confirm>,
    confirm_open: bool,
    copied: Option<(String, Instant)>,
    /// A short note at the pane's foot, for a button whose answer is on another page
    toast: Option<(String, Instant)>,
    /// What each store plugin's installed manifest declares, read with the folders
    installed_perms: HashMap<String, Option<Perms>>,
    /// The detail page's open disclosures and the like, by key
    open: HashSet<String>,
}

impl State {
    fn mem(&mut self, kind: Kind) -> &mut ListMemory {
        match kind {
            Kind::Plugin => &mut self.plugins,
            Kind::Theme => &mut self.themes,
        }
    }
}

#[derive(Clone, Default)]
struct Author {
    slug: String,
    name: String,
    bio: String,
    verified: bool,
    user_id: String,
    avatar: Option<String>,
    banner: Option<String>,
    github: Option<String>,
    site: Option<String>,
    pinned: Vec<String>,
    followers: u64,
    installs: u64,
}

// ---- evi.rest -----------------------------------------------------------------------------------

fn store_config() -> Value {
    std::fs::read_to_string(data::dir().join("store.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null)
}

/// `registryUrl` in store.json, like Evi's main process, else evi.rest's
fn registry_url() -> String {
    if std::env::var_os("EVI_STORE_PREVIEW_FAIL").is_some() {
        return "https://evi.rest/no-such-registry.json".into();
    }
    store_config().get("registryUrl").and_then(|v| v.as_str()).map(|s| s.trim().to_string()).filter(|s| s.starts_with("https://")).unwrap_or_else(|| DEFAULT_REGISTRY.into())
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

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).user_agent("Evi-Phoenix").build()
}

fn describe(e: ureq::Error) -> String {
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

fn read_capped(r: ureq::Response, max: u64) -> Result<Vec<u8>, String> {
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

fn get_bytes(url: &str, max: u64) -> Result<Vec<u8>, String> {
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
        let mut g = CACHE.lock().unwrap();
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
                if let Some(e) = CACHE.lock().unwrap().as_mut().and_then(|m| m.get_mut(&key)) {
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
    if let Some(e) = CACHE.lock().unwrap().as_mut().and_then(|m| m.get_mut(key)) {
        *pick(e) = Some(result.clone());
    }
    result
}

/// GET `path` on evi.rest's API, as this install
pub(crate) fn api_get(path: &str) -> Fetch<Value> {
    let p = path.to_string();
    cached(&format!("api:{path}"), |e| &mut e.json, move || api_request("GET", &p, None))
}

fn fetch_registry(url: &str) -> Fetch<Value> {
    let u = url.to_string();
    cached(&format!("registry:{url}"), |e| &mut e.json, move || {
        // Previews can read a registry from disk, to look at entries evi.rest doesn't have yet
        let bytes = match std::env::var_os("EVI_STORE_PREVIEW_REGISTRY") {
            Some(p) => std::fs::read(p).map_err(|e| e.to_string())?,
            None => get_bytes(&u, MAX_REGISTRY_BYTES)?,
        };
        serde_json::from_slice(&bytes).map_err(|_| "The registry isn't valid JSON".to_string())
    })
}

/// An image from `url`, decoded by WIC off the frame: [width LE u32, height LE u32, premultiplied BGRA]
fn fetch_pixels(url: &str) -> Fetch<Vec<u8>> {
    let u = url.to_string();
    cached(&format!("pix:{url}"), |e| &mut e.bytes, move || {
        let bytes = get_bytes(&u, MAX_IMAGE_BYTES)?;
        let (w, h, px) = wic_decode(&bytes).ok_or_else(|| "Couldn't read the image".to_string())?;
        let mut out = Vec::with_capacity(8 + px.len());
        out.extend_from_slice(&w.to_le_bytes());
        out.extend_from_slice(&h.to_le_bytes());
        out.extend_from_slice(&px);
        Ok(out)
    })
}

fn forget_pixels(url: &str) {
    if let Some(m) = CACHE.lock().unwrap().as_mut() {
        m.remove(&format!("pix:{url}"));
    }
}

/// Forgets a cached answer, so the next ask fetches it again
pub(crate) fn api_forget(path: &str) {
    if let Some(m) = CACHE.lock().unwrap().as_mut() {
        m.remove(&format!("api:{path}"));
    }
}

fn forget_registry() {
    if let Some(m) = CACHE.lock().unwrap().as_mut() {
        m.retain(|k, _| !k.starts_with("registry:"));
    }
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

// ---- registry -------------------------------------------------------------------------------------

fn is_id(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
        && b[0] != b'-'
        && b[b.len() - 1] != b'-'
}

pub(crate) fn is_version(s: &str) -> bool {
    let (core, pre) = s.split_once('-').map_or((s, None), |(a, b)| (a, Some(b)));
    let parts: Vec<&str> = core.split('.').collect();
    !parts.is_empty()
        && parts.len() <= 4
        && parts.iter().all(|p| !p.is_empty() && p.len() <= 9 && p.bytes().all(|c| c.is_ascii_digit()))
        && pre.map_or(true, |p| !p.is_empty() && p.len() <= 32 && p.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'-'))
}

/// Dotted versions: 1.2 == 1.2.0 < 1.10.0, a prerelease before its release
fn compare_versions(a: &str, b: &str) -> i32 {
    let (va, vb) = (is_version(a), is_version(b));
    if !va || !vb {
        return va as i32 - vb as i32;
    }
    let split = |v: &str| -> (Vec<u64>, Option<String>) {
        let (core, pre) = v.split_once('-').map_or((v, None), |(a, b)| (a, Some(b.to_string())));
        (core.split('.').map(|p| p.parse().unwrap_or(0)).collect(), pre)
    };
    let (ca, pa) = split(a);
    let (cb, pb) = split(b);
    for i in 0..ca.len().max(cb.len()) {
        let (x, y) = (ca.get(i).copied().unwrap_or(0), cb.get(i).copied().unwrap_or(0));
        if x != y {
            return if x > y { 1 } else { -1 };
        }
    }
    match (pa, pb) {
        (None, None) => 0,
        (None, Some(_)) => 1,
        (Some(_), None) => -1,
        (Some(pa), Some(pb)) => {
            let (xa, xb): (Vec<&str>, Vec<&str>) = (pa.split('.').collect(), pb.split('.').collect());
            for i in 0..xa.len().max(xb.len()) {
                let (Some(x), Some(y)) = (xa.get(i), xb.get(i)) else { return if xa.len() < xb.len() { -1 } else { 1 } };
                let (nx, ny) = (x.parse::<u64>().ok(), y.parse::<u64>().ok());
                let d = match (nx, ny) {
                    (Some(p), Some(q)) => p.cmp(&q) as i32,
                    (Some(_), None) => -1,
                    (None, Some(_)) => 1,
                    _ => x.cmp(y) as i32,
                };
                if d != 0 {
                    return d.signum();
                }
            }
            0
        }
    }
}

fn meets_min_evi(min: Option<&str>) -> bool {
    min.map_or(true, |m| compare_versions(EVI_VERSION, m) >= 0)
}

fn https(v: Option<&Value>) -> Option<String> {
    v.and_then(|v| v.as_str()).filter(|s| s.starts_with("https://") && s.len() <= 2048 && !s.contains('@')).map(String::from)
}

fn strs(v: Option<&Value>) -> Vec<String> {
    v.and_then(|v| v.as_array()).map_or(Vec::new(), |a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect())
}

fn changelog_of(v: Option<&Value>) -> Vec<(String, Vec<String>)> {
    v.and_then(|c| c.as_array()).map_or(Vec::new(), |c| {
        c.iter().filter_map(|e| Some((e.get("version")?.as_str()?.to_string(), strs(e.get("notes"))))).collect()
    })
}

fn perms_of(v: Option<&Value>) -> Option<Perms> {
    let p = v?.as_object()?;
    let mut network: Vec<String> = p.get("network").and_then(|n| n.as_array()).map_or(Vec::new(), |a| a.iter().filter_map(|h| h.as_str().map(|s| s.to_lowercase())).collect());
    network.sort();
    network.dedup();
    let flag = |k: &str| p.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
    Some(Perms { network, read: flag("readMessages"), send: flag("sendMessages"), settings: flag("changeSettings") })
}

fn files_of(v: Option<&Value>, native: bool) -> Option<Vec<(String, String, String)>> {
    let files = v?.as_object()?;
    let mut out = Vec::new();
    for (name, f) in files {
        if !["manifest.json", "index.js", "native.js"].contains(&name.as_str()) {
            return None;
        }
        let url = https(f.get("url"))?;
        let sha = f.get("sha256")?.as_str()?;
        if sha.len() != 64 || !sha.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)) {
            return None;
        }
        out.push((name.clone(), url, sha.to_string()));
    }
    let has = |n: &str| out.iter().any(|f| f.0 == n);
    if !has("manifest.json") || !has("index.js") || (has("native.js") && !native) {
        return None;
    }
    // The order Evi downloads them in
    out.sort_by_key(|f| ["manifest.json", "index.js", "native.js"].iter().position(|n| *n == f.0));
    Some(out)
}

fn lower_words(s: &str) -> Vec<String> {
    s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect()
}

fn entry_of(kind: Kind, e: &Value) -> Option<Entry> {
    let s = |k: &str| e.get(k).and_then(|v| v.as_str()).map(String::from);
    let id = s("id").filter(|i| is_id(i))?;
    let name = s("name").filter(|n| !n.trim().is_empty() && n.chars().count() <= 80)?;
    let version = s("version").filter(|v| is_version(v))?;
    let authors = strs(e.get("authors"));
    if authors.is_empty() {
        return None;
    }
    let native = e.get("native").and_then(|v| v.as_bool());
    let (native, files) = match kind {
        Kind::Plugin => {
            let native = native?;
            (native, files_of(e.get("files"), native)?)
        }
        Kind::Theme => {
            let f = e.get("file")?;
            let url = https(f.get("url"))?;
            let sha = f.get("sha256")?.as_str()?.to_string();
            if sha.len() != 64 {
                return None;
            }
            (false, vec![(format!("{id}.css"), url, sha)])
        }
    };
    let beta = e.get("beta").filter(|_| kind == Kind::Plugin).and_then(|b| {
        let native = b.get("native")?.as_bool()?;
        Some(Release {
            version: b.get("version")?.as_str().filter(|v| is_version(v))?.to_string(),
            native,
            min_evi: b.get("minEviVersion").and_then(|v| v.as_str()).map(String::from),
            files: files_of(b.get("files"), native)?,
            perms: perms_of(b.get("permissions")),
            updated_at: b.get("updatedAt").and_then(|v| v.as_str()).map(String::from),
            changelog: changelog_of(b.get("changelog")),
            manifest: None,
        })
    });
    let description = s("description").unwrap_or_default();
    let tags = strs(e.get("tags"));
    let labels: Vec<String> = std::iter::once(id.clone()).chain(tags.iter().cloned()).chain(authors.iter().cloned()).map(|l| l.to_lowercase()).collect();
    let fields = Fields {
        name: name.to_lowercase(),
        name_words: lower_words(&name),
        labels: labels.iter().cloned().chain(labels.iter().flat_map(|l| lower_words(l))).collect(),
        desc_words: lower_words(&description),
        all: [name.to_lowercase(), labels.join("\n"), description.to_lowercase()].join("\n"),
    };
    Some(Entry {
        kind,
        id,
        name,
        description,
        author_ids: strs(e.get("authorIds")),
        authors,
        tags,
        source: https(e.get("source")),
        screenshots: e.get("screenshots").and_then(|v| v.as_array()).map_or(Vec::new(), |a| a.iter().filter_map(|u| https(Some(u))).take(6).collect()),
        preview: https(e.get("preview")),
        supporters: e.get("supporters").and_then(|v| v.as_bool()).unwrap_or(false),
        rel: Release {
            version,
            native,
            min_evi: s("minEviVersion"),
            files,
            perms: perms_of(e.get("permissions")),
            updated_at: s("updatedAt"),
            changelog: changelog_of(e.get("changelog")),
            manifest: None,
        },
        beta,
        fields,
    })
}

/// The build evi.rest made for Phoenix: `"phoenix": {version, abi, size, file: {url, sha256}}`.
/// It stands in for the plugin's release, and there are no betas on Phoenix yet.
fn phoenix_of(e: &Value, mut entry: Entry) -> Option<Entry> {
    let p = e.get("phoenix")?;
    if p.get("abi")?.as_u64()? != evi_plugin::ABI as u64 {
        return None;
    }
    let version = p.get("version")?.as_str().filter(|v| is_version(v))?.to_string();
    let f = p.get("file")?;
    let url = https(f.get("url"))?;
    let sha = f.get("sha256")?.as_str()?;
    if sha.len() != 64 || !sha.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)) {
        return None;
    }
    let manifest = json!({
        "id": entry.id,
        "name": entry.name,
        "description": entry.description,
        "version": version,
        "authors": entry.authors,
        "enabledByDefault": false,
        "changelog": e.get("changelog").filter(|c| c.is_array()).cloned().unwrap_or(json!([])),
    });
    entry.rel = Release {
        version,
        native: false,
        min_evi: None,
        files: vec![("phoenix.dll".into(), url, sha.to_string())],
        // A store build can't reach sites, messages or settings beyond what Evi hands it
        perms: Some(Perms::default()),
        updated_at: entry.rel.updated_at.take(),
        changelog: std::mem::take(&mut entry.rel.changelog),
        manifest: Some(manifest),
    };
    entry.beta = None;
    Some(entry)
}

fn parse_registry(v: &Value, url: &str) -> Result<Registry, String> {
    if v.get("schema").and_then(|s| s.as_u64()) != Some(1) {
        return Err("The registry's schema isn't one this Evi reads".into());
    }
    let mut problems = 0;
    let mut collect = |kind: Kind, list: Option<&Value>| -> Vec<Entry> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for raw in list.and_then(|l| l.as_array()).map_or(&[][..], |a| a.as_slice()) {
            // On Phoenix, only plugins evi.rest built for it (the rest run on Discord's desktop app)
            if kind == Kind::Plugin && raw.get("phoenix").is_none() {
                continue;
            }
            let entry = entry_of(kind, raw);
            let entry = if kind == Kind::Plugin { entry.and_then(|e| phoenix_of(raw, e)) } else { entry };
            match entry {
                Some(e) if seen.insert(e.id.clone()) => out.push(e),
                _ => problems += 1,
            }
        }
        out
    };
    let plugins = collect(Kind::Plugin, v.get("plugins"));
    let themes = collect(Kind::Theme, v.get("themes"));
    Ok(Registry { plugins, themes, problems, url: url.to_string() })
}

// ---- search (shared/storeSearch.ts) ------------------------------------------------------------------

fn edit_distance(a: &[char], b: &[char], max: usize) -> usize {
    if a.len().abs_diff(b.len()) > max {
        return max + 1;
    }
    let mut prev2: Vec<usize> = Vec::new();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut row = vec![i; b.len() + 1];
        let mut best = i;
        for j in 1..=b.len() {
            let cost = (a[i - 1] != b[j - 1]) as usize;
            row[j] = (prev[j] + 1).min(row[j - 1] + 1).min(prev[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                row[j] = row[j].min(prev2[j - 2] + 1);
            }
            best = best.min(row[j]);
        }
        if best > max {
            return max + 1;
        }
        prev2 = prev;
        prev = row;
    }
    prev[b.len()]
}

fn word_score(word: &str, f: &Fields) -> u32 {
    if f.name.starts_with(word) {
        return 100;
    }
    if f.name_words.iter().any(|w| w.starts_with(word)) {
        return 60;
    }
    if f.labels.iter().any(|l| l.starts_with(word)) {
        return 40;
    }
    if f.desc_words.iter().any(|w| w.starts_with(word)) {
        return 20;
    }
    if f.all.contains(word) {
        return 10;
    }
    let wc: Vec<char> = word.chars().collect();
    let max = if wc.len() >= 8 { 2 } else if wc.len() >= 4 { 1 } else { 0 };
    if max == 0 {
        return 0;
    }
    let near = |w: &String| {
        let c: Vec<char> = w.chars().collect();
        edit_distance(&wc, &c, max) <= max || (c.len() > wc.len() && edit_distance(&wc, &c[..wc.len()], max) <= max)
    };
    if f.name_words.iter().any(near) {
        return 8;
    }
    if f.labels.iter().any(near) || f.desc_words.iter().any(near) {
        return 4;
    }
    0
}

fn search_score(f: &Fields, query: &str) -> u32 {
    let typed = lower_words(query);
    if typed.is_empty() {
        return 1;
    }
    let mut total = 0;
    for w in &typed {
        let s = word_score(w, f);
        if s == 0 {
            return 0;
        }
        total += s;
    }
    if typed.len() > 1 && f.name.contains(&typed.join(" ")) {
        total += 50;
    }
    total
}

// ---- what's installed (main/store.ts listInstalled, listInstalledThemes) ---------------------------

fn read_json(p: &std::path::Path) -> Option<Value> {
    std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str(&s).ok())
}

fn scan_installed() -> (HashMap<String, Installed>, HashMap<String, (String, String)>) {
    let dir = data::dir();
    let mut plugins = HashMap::new();
    if let Ok(entries) = std::fs::read_dir(crate::plugins::dir()) {
        for e in entries.flatten() {
            let p = e.path();
            if !p.is_dir() {
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            let marker = read_json(&p.join(STORE_MARKER)).filter(|m| m.get("version").and_then(|v| v.as_str()).is_some());
            if let Some(m) = marker.filter(|m| m.get("id").and_then(|v| v.as_str()) == Some(&name)) {
                plugins.insert(name, Installed { version: m.get("version").and_then(|v| v.as_str()).map(String::from), from_store: true });
                continue;
            }
            if let Some(m) = read_json(&p.join("manifest.json")) {
                let id = m.get("id").and_then(|v| v.as_str()).map(String::from).unwrap_or(name);
                plugins.insert(id, Installed { version: m.get("version").and_then(|v| v.as_str()).map(String::from), from_store: false });
            }
        }
    }
    let mut themes = HashMap::new();
    if let Some(record) = read_json(&dir.join("store-themes.json")).and_then(|v| v.as_object().cloned()) {
        for (id, t) in record {
            let (Some(version), Some(file)) = (t.get("version").and_then(|v| v.as_str()), t.get("file").and_then(|v| v.as_str())) else { continue };
            if is_id(&id) && file == format!("{id}.css") && dir.join("themes").join(file).exists() {
                themes.insert(id, (version.to_string(), file.to_string()));
            }
        }
    }
    (plugins, themes)
}

fn store_action(rel: &Release, installed: Option<&Installed>) -> Action {
    if installed.is_some_and(|i| !i.from_store) {
        return Action::Local;
    }
    if !meets_min_evi(rel.min_evi.as_deref()) {
        return if installed.is_some() { Action::Installed } else { Action::Incompatible };
    }
    match installed {
        None => Action::Install,
        Some(i) if compare_versions(&rel.version, i.version.as_deref().unwrap_or("0")) > 0 => Action::Update,
        Some(_) => Action::Installed,
    }
}

// ---- installing (main/store.ts install, uninstall, installTheme, uninstallTheme) ---------------------

pub(crate) fn sha256(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *x = x.wrapping_add(y);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

/// JSON as Evi's main process writes its own files: four spaces
fn pretty4(v: &Value) -> String {
    // JSON strings never hold a raw newline, so a line's leading spaces are all indentation
    serde_json::to_string_pretty(v)
        .unwrap_or_default()
        .lines()
        .map(|l| {
            let n = l.len() - l.trim_start_matches(' ').len();
            format!("{}{}", " ".repeat(n * 2), &l[n..])
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn write_atomic(p: &std::path::Path, text: &[u8]) -> Result<(), String> {
    let tmp = p.with_extension(format!("{}tmp", p.extension().map_or(String::new(), |e| format!("{}.", e.to_string_lossy()))));
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, p).map_err(|e| e.to_string())
}

fn temp_name(id: &str, what: &str) -> std::path::PathBuf {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    data::dir().join("store-staging").join(format!("{id}-{what}-{n:x}"))
}

/// The removed plugins list: Evi's updates don't put back a plugin the user removed
fn set_removed(id: &str, removed: bool) {
    let path = data::dir().join("removed-plugins.json");
    let mut list: Vec<String> = read_json(&path).map(|v| strs(Some(&v))).unwrap_or_default();
    if list.iter().any(|x| x == id) == removed {
        return;
    }
    list.retain(|x| x != id);
    if removed {
        list.push(id.to_string());
    }
    list.sort();
    let _ = write_atomic(&path, pretty4(&json!(list)).as_bytes());
}

fn download_verified(name: &str, url: &str, sha: &str, max: u64) -> Result<Vec<u8>, String> {
    let body = get_bytes(url, max).map_err(|e| format!("{name}: {e}"))?;
    let actual = sha256(&body);
    if actual != sha.to_lowercase() {
        return Err(format!(
            "{name} doesn't match the registry (sha256 {}\u{2026}, expected {}\u{2026}). Nothing was installed.",
            &actual[..12],
            &sha[..12.min(sha.len())]
        ));
    }
    Ok(body)
}

/// Checks a downloaded manifest against its registry entry (shared/store.ts whyNotManifest)
fn why_not_manifest(m: &Value, id: &str, rel: &Release) -> Option<String> {
    let m = m.as_object()?;
    if m.get("id").and_then(|v| v.as_str()) != Some(id) {
        return Some(format!("manifest.json is for \"{}\", not \"{id}\"", m.get("id").map_or("".into(), |v| v.to_string())));
    }
    if m.get("name").and_then(|v| v.as_str()).map_or(true, |n| n.trim().is_empty()) {
        return Some("manifest.json has no name".into());
    }
    if m.get("main").is_some_and(|v| v.as_str() != Some("index.js")) {
        return Some("manifest.json must use index.js as its main file".into());
    }
    let wants_native = m.get("native").is_some_and(|v| !v.is_null() && v != &json!(false));
    if wants_native && m.get("native").and_then(|v| v.as_str()) != Some("native.js") {
        return Some("manifest.json must use native.js as its native file".into());
    }
    let lists_native = rel.files.iter().any(|f| f.0 == "native.js");
    if wants_native && !lists_native {
        return Some("manifest.json wants native.js but the registry doesn't list it".into());
    }
    if !wants_native && lists_native {
        return Some("the registry lists native.js but manifest.json doesn't use it".into());
    }
    let switches = m.get("chromiumSwitches").and_then(|v| v.as_object()).is_some_and(|o| !o.is_empty());
    if (wants_native || switches) && !rel.native {
        return Some("the plugin runs outside Discord's page but the registry doesn't mark it native".into());
    }
    if perms_of(m.get("permissions")) != rel.perms {
        return Some("manifest.json's permissions don't match the registry's".into());
    }
    None
}

fn install_plugin(id: String, rel: Release, registry_url: String) -> Result<(String, bool), String> {
    let Some((_, url, sha)) = rel.files.iter().find(|f| f.0 == "phoenix.dll") else {
        return Err(format!("{id} has no build for Phoenix"));
    };
    // Download and check it in memory first: a failure leaves the disk untouched
    set_op(&op_key(Kind::Plugin, &id), Op::Busy("Downloading\u{2026}".into()), After::Nothing);
    let dll = download_verified("phoenix.dll", url, sha, MAX_DLL_BYTES)?;
    install_dll(&id, &rel, &registry_url, &dll)
}

/// Puts a build whose hash matched in place; the settings sync after it starts (or swaps) it
fn install_dll(id: &str, rel: &Release, registry_url: &str, dll: &[u8]) -> Result<(String, bool), String> {
    let key = op_key(Kind::Plugin, id);
    let (Some((_, _, sha)), Some(manifest)) = (rel.files.iter().find(|f| f.0 == "phoenix.dll"), rel.manifest.as_ref()) else {
        return Err(format!("{id} has no build for Phoenix"));
    };
    let dir = crate::plugins::dir().join(id);
    let existing = dir.join("manifest.json").exists();
    if existing && read_json(&dir.join(STORE_MARKER)).and_then(|m| m.get("id").and_then(|v| v.as_str()).map(String::from)).as_deref() != Some(id) {
        return Err(format!("A plugin named {id} is already there and wasn't installed from the store. Remove it to install this one."));
    }
    set_op(&key, Op::Busy("Checking files\u{2026}".into()), After::Nothing);
    if !dll.starts_with(b"MZ") {
        return Err("The download isn't a Windows DLL. Nothing was installed.".into());
    }

    set_op(&key, Op::Busy("Installing\u{2026}".into()), After::Nothing);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // A new file per build: the running one stays loaded (and locked) until Evi swaps it, and the
    // manifest names the new one last, so a failure part way keeps the old version working
    let file = format!("{id}-{}-{}.dll", rel.version, &sha[..8]);
    let path = dir.join(&file);
    if !path.exists() {
        let tmp = dir.join(format!("{file}.tmp"));
        std::fs::write(&tmp, dll).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    }
    let mut manifest = manifest.clone();
    manifest["dll"] = json!(file);
    let marker = json!({ "id": id, "version": rel.version, "registryUrl": registry_url, "files": { "phoenix.dll": sha } });
    write_atomic(&dir.join(STORE_MARKER), pretty4(&marker).as_bytes())?;
    write_atomic(&dir.join("manifest.json"), pretty4(&manifest).as_bytes())?;
    set_removed(id, false);
    crate::log(&format!("pages: store {} {id} {} for Phoenix", if existing { "updated" } else { "installed" }, rel.version));
    Ok((rel.version.clone(), !existing))
}

fn uninstall_plugin(id: String) -> Result<(), String> {
    let key = op_key(Kind::Plugin, &id);
    let dir = crate::plugins::dir().join(&id);
    if !dir.exists() {
        return Err(format!("{id} isn't installed"));
    }
    set_op(&key, Op::Busy("Removing\u{2026}".into()), After::Nothing);
    crate::plugins::remove(&id)?;
    set_removed(&id, true);
    crate::log(&format!("pages: store removed {id} from Phoenix"));
    Ok(())
}

fn install_theme(id: String, rel: Release) -> Result<(String, String, bool), String> {
    let key = op_key(Kind::Theme, &id);
    if !meets_min_evi(rel.min_evi.as_deref()) {
        return Err(format!("{id} needs Evi {} or newer, this is {EVI_VERSION}", rel.min_evi.clone().unwrap_or_default()));
    }
    let file = format!("{id}.css");
    let dir = data::dir();
    let record_path = dir.join("store-themes.json");
    let mut record = read_json(&record_path).and_then(|v| v.as_object().cloned()).unwrap_or_default();
    let path = dir.join("themes").join(&file);
    if path.exists() && record.get(&id).and_then(|r| r.get("file")).and_then(|f| f.as_str()) != Some(&file) {
        return Err(format!("A theme named {file} is already there and wasn't installed from the store. Remove it yourself to install this one."));
    }
    set_op(&key, Op::Busy("Downloading\u{2026}".into()), After::Nothing);
    let (_, url, sha) = rel.files.first().cloned().ok_or("The registry lists no file")?;
    let body = download_verified(&file, &url, &sha, MAX_THEME_BYTES)?;
    set_op(&key, Op::Busy("Checking files\u{2026}".into()), After::Nothing);
    std::str::from_utf8(&body).map_err(|_| format!("{file} isn't text"))?;
    set_op(&key, Op::Busy("Installing\u{2026}".into()), After::Nothing);
    std::fs::create_dir_all(dir.join("themes")).map_err(|e| e.to_string())?;
    let updating = record.contains_key(&id);
    // Write then rename, so Evi's theme watcher never reads half a file
    let tmp = dir.join("themes").join(format!(".{file}.evi-tmp"));
    std::fs::write(&tmp, &body).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    record.insert(id.clone(), json!({ "version": rel.version, "file": file }));
    write_atomic(&record_path, pretty4(&Value::Object(record)).as_bytes())?;
    crate::log(&format!("pages: store {} theme {id} {}", if updating { "updated" } else { "installed" }, rel.version));
    Ok((rel.version, file, !updating))
}

fn uninstall_theme(id: String) -> Result<String, String> {
    let key = op_key(Kind::Theme, &id);
    let dir = data::dir();
    let record_path = dir.join("store-themes.json");
    let mut record = read_json(&record_path).and_then(|v| v.as_object().cloned()).unwrap_or_default();
    let file = format!("{id}.css");
    if record.get(&id).and_then(|r| r.get("file")).and_then(|f| f.as_str()) != Some(&file) {
        return Err(format!("{id} wasn't installed from the store"));
    }
    set_op(&key, Op::Busy("Removing\u{2026}".into()), After::Nothing);
    let _ = std::fs::remove_file(dir.join("themes").join(&file));
    record.remove(&id);
    write_atomic(&record_path, pretty4(&Value::Object(record)).as_bytes())?;
    crate::log(&format!("pages: store uninstalled theme {id}"));
    Ok(file)
}

// ---- images (WIC) ------------------------------------------------------------------------------------

/// PNG, JPEG, GIF (first frame) or WebP to premultiplied BGRA, at most 1600 px on either side
fn wic_decode(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    wic_decode_bounded(bytes, 64 * 1024 * 1024, 1600)
}

pub(crate) fn wic_decode_bounded(bytes: &[u8], max_pixels: u64, edge: u32) -> Option<(u32, u32, Vec<u8>)> {
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::*;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let f: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let stream = f.CreateStream().ok()?;
        stream.InitializeFromMemory(bytes).ok()?;
        let dec = f.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand).ok()?;
        let frame = dec.GetFrame(0).ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 || u64::from(w) * u64::from(h) > max_pixels {
            return None;
        }
        let source: IWICBitmapSource = if w.max(h) > edge {
            let scaler = f.CreateBitmapScaler().ok()?;
            let scale = edge as f64 / w.max(h) as f64;
            w = (w as f64 * scale).round().max(1.) as u32;
            h = (h as f64 * scale).round().max(1.) as u32;
            scaler.Initialize(&frame, w, h, WICBitmapInterpolationModeFant).ok()?;
            windows::core::Interface::cast(&scaler).ok()?
        } else {
            windows::core::Interface::cast(&frame).ok()?
        };
        let conv = f.CreateFormatConverter().ok()?;
        conv.Initialize(&source, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeMedianCut).ok()?;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        conv.CopyPixels(std::ptr::null(), w * 4, &mut buf).ok()?;
        Some((w, h, buf))
    }
}

// ---- time and numbers ----------------------------------------------------------------------------------

pub(crate) fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

/// "3 hours ago", "yesterday", "just now" (Intl.RelativeTimeFormat, numeric: auto)
pub(crate) fn time_ago(at: f64) -> String {
    let seconds = ((at - now_ms()) / 1000.0).round();
    for (unit, size) in [("day", 86400.0), ("hour", 3600.0), ("minute", 60.0)] {
        if seconds.abs() >= size {
            let n = (seconds / size).round() as i64;
            if unit == "day" && n == -1 {
                return "yesterday".into();
            }
            if unit == "day" && n == 1 {
                return "tomorrow".into();
            }
            let k = n.unsigned_abs();
            let u = if k == 1 { unit.to_string() } else { format!("{unit}s") };
            return if n < 0 { format!("{k} {u} ago") } else { format!("in {k} {u}") };
        }
    }
    "just now".into()
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// 2026-11-14 as "Nov 14, 2026" (dateStyle: medium)
fn format_ymd(date: &str) -> String {
    let p: Vec<u32> = date.split('-').filter_map(|x| x.parse().ok()).collect();
    match p.as_slice() {
        [y, m, d] if (1..=12).contains(m) => format!("{} {d}, {y}", MONTHS[*m as usize - 1]),
        _ => date.to_string(),
    }
}

/// The local calendar day of an epoch time: (year, month, day)
pub(crate) fn local_day(ms: f64) -> (i32, u32, u32) {
    use windows::Win32::Foundation::SYSTEMTIME;
    use windows::Win32::System::Time::SystemTimeToTzSpecificLocalTime;
    let days = (ms / 86_400_000.0).floor() as i64;
    let secs = (ms / 1000.0).floor() as i64 - days * 86400;
    // civil from days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u16;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u16;
    let y = (yoe + era * 400 + (m <= 2) as i64) as u16;
    let utc = SYSTEMTIME { wYear: y, wMonth: m, wDayOfWeek: 0, wDay: d, wHour: (secs / 3600) as u16, wMinute: ((secs % 3600) / 60) as u16, wSecond: (secs % 60) as u16, wMilliseconds: 0 };
    let mut local = SYSTEMTIME::default();
    unsafe {
        if SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_ok() {
            return (local.wYear as i32, local.wMonth as u32, local.wDay as u32);
        }
    }
    (y as i32, m as u32, d as u32)
}

pub(crate) fn format_day(day: (i32, u32, u32)) -> String {
    format!("{} {}, {}", MONTHS[(day.1.clamp(1, 12) - 1) as usize], day.2, day.0)
}

fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn plural(n: u64, one: &str, other: &str) -> String {
    if n == 1 { one.replace("{count}", "1") } else { other.replace("{count}", &n.to_string()) }
}

fn tag_label(tag: &str) -> String {
    let mut c = tag.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str())
}

fn write_clipboard(text: &str) {
    use windows::Win32::Foundation::{HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    unsafe {
        if OpenClipboard(None).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) {
            let p = GlobalLock(g) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
                let _ = GlobalUnlock(g);
                let _ = SetClipboardData(13, HANDLE(g.0));
            } else {
                let _: HGLOBAL = g;
            }
        }
        let _ = CloseClipboard();
    }
}

// ---- the page ---------------------------------------------------------------------------------------

/// Previews have no background thread: fetches block once instead (see `cached`)
pub(crate) fn set_preview(on: bool) {
    PREVIEW.store(on, Ordering::Relaxed);
}

fn d2c(c: Colour) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: c.0[0], g: c.0[1], b: c.0[2], a: c.0[3] }
}

fn rrect(r: Rect, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() }, radiusX: radius, radiusY: radius }
}

#[derive(Clone, Copy)]
enum Grad {
    /// From (x0, y0) to (x1, y1)
    Linear(f32, f32, f32, f32),
    /// Centre and radii
    Radial(f32, f32, f32, f32),
}

/// Evi's CSS gold for supporter things
fn gold_stops() -> [(f32, Colour); 3] {
    [(0.0, Colour::hex("#ffd36b")), (0.55, Colour::hex(GOLD)), (1.0, Colour::hex("#c27c0e"))]
}

/// What evi.rest says about a plugin's health right now
#[derive(Clone, Default)]
struct Health {
    state: String,
    message: Option<String>,
    since: f64,
    automatic: bool,
    reports: u64,
    set_by: Option<String>,
}

impl Health {
    /// shared/health.ts healthLabel
    fn label(&self) -> &'static str {
        match (self.state.as_str(), self.automatic) {
            ("investigating", _) => "Being looked into",
            (_, true) => "Broken since Discord\u{2019}s update",
            _ => "Known to be broken",
        }
    }
}

/// One store item as the page shows it (Store.tsx's Item)
#[derive(Clone)]
struct Item {
    kind: Kind,
    idx: usize,
    action: Action,
    installed: Option<Installed>,
    op: Option<Op>,
    health: Option<Health>,
    /// (note, since, set by)
    sunset: Option<(String, f64, Option<String>)>,
    /// (reason, at)
    pulled: Option<(String, f64)>,
    beta: bool,
    locked: bool,
    growth: Option<String>,
}

/// Everything from evi.rest a frame draws with: each answer is shared, nothing is parsed per frame
struct Ctx {
    reg: Arc<Registry>,
    betas: HashSet<String>,
    health: Option<Arc<Value>>,
    stars: Option<Arc<Value>>,
    ratings: Option<Arc<Value>>,
    home: Option<Arc<Value>>,
    authors: Arc<HashMap<String, Author>>,
    following: Option<Arc<Value>>,
    linked: Option<bool>,
    me: Option<String>,
}

pub(crate) fn ready(f: Fetch<Value>) -> Option<Arc<Value>> {
    match f {
        Fetch::Ready(v) => Some(v),
        _ => None,
    }
}

fn star_key(kind: Kind, id: &str) -> String {
    format!("{}:{id}", kind.key())
}

fn one_decimal(v: f64) -> String {
    format!("{:.1}", (v * 10.0).round() / 10.0)
}

/// discordAvatarUrl: the user's avatar, or Discord's default one for their id
fn avatar_url(user_id: &str, avatar: Option<&str>, size: u32) -> String {
    match avatar.filter(|a| !a.is_empty()) {
        Some(a) => format!("https://cdn.discordapp.com/avatars/{user_id}/{a}.png?size={size}"),
        None => {
            let index = user_id.parse::<u64>().map_or(0, |n| (n >> 22) % 6);
            format!("https://cdn.discordapp.com/embed/avatars/{index}.png")
        }
    }
}

#[derive(Clone, Copy)]
enum Tone {
    Success,
    Warning,
    Danger,
    Muted,
}

enum Tag {
    Badge(String, bool),
    Health(String, bool),
    Community,
    Supporters,
}

enum Click {
    Open(String),
    Author(String),
}

/// Stars and follows evi.rest answered, for the next frame to pick up: ("star:kind:id" or "follow:slug", (on, count))
static ANSWERS: Mutex<Vec<(String, (bool, u64))>> = Mutex::new(Vec::new());

/// Update all, per kind: running, and how the last one went (message, any failed)
static UPDATE_ALL: Mutex<[(bool, Option<(String, bool)>); 2]> = Mutex::new([(false, None), (false, None)]);

fn kind_index(kind: Kind) -> usize {
    match kind {
        Kind::Plugin => 0,
        Kind::Theme => 1,
    }
}

/// Installs or updates on this thread, and leaves the outcome (and what the page sets after) in OPS
fn run_install(kind: Kind, id: String, rel: Release, url: String) -> bool {
    let key = op_key(kind, &id);
    let (op, after, ok) = match kind {
        Kind::Plugin => match install_plugin(id.clone(), rel, url) {
            Ok((_, true)) => (Op::Done("Installed and turned on".into()), After::PluginIn { id, fresh: true }, true),
            Ok((v, false)) => (Op::Done(format!("Updated to v{v}")), After::PluginIn { id, fresh: false }, true),
            Err(e) => (Op::Error(e), After::Nothing, false),
        },
        Kind::Theme => match install_theme(id, rel) {
            Ok((_, file, true)) => (Op::Done("Installed and turned on".into()), After::ThemeIn { file, fresh: true }, true),
            Ok((v, file, false)) => (Op::Done(format!("Updated to v{v}")), After::ThemeIn { file, fresh: false }, true),
            Err(e) => (Op::Error(e), After::Nothing, false),
        },
    };
    set_op(&key, op, after);
    ok
}

/// What a new version asks for beyond what the installed one declares (main/store.ts growth), or None
fn perms_growth(had: Option<&Perms>, next: Option<&Perms>) -> Option<String> {
    // A plugin that never declared had nothing holding it: there's nothing for an update to grow from
    let had = had?;
    let Some(next) = next else {
        return Some("It no longer says what it needs, so Evi can't hold it to anything.".into());
    };
    let mut parts = Vec::new();
    let hosts: Vec<&str> = next.network.iter().filter(|h| !had.network.contains(h)).map(|h| h.as_str()).collect();
    if !hosts.is_empty() {
        parts.push(format!("contact {}", hosts.join(", ")));
    }
    if next.read && !had.read {
        parts.push("read your messages".into());
    }
    if next.send && !had.send {
        parts.push("send messages".into());
    }
    if next.settings && !had.settings {
        parts.push("change your settings".into());
    }
    (!parts.is_empty()).then(|| format!("It would also {}.", parts.join(", ")))
}

/// Changelog entries after `from` up to `to` (shared/store.ts entriesBetween)
fn entries_between(changelog: &[(String, Vec<String>)], from: &str, to: &str) -> Vec<(String, Vec<String>)> {
    changelog.iter().filter(|(v, _)| compare_versions(v, from) > 0 && compare_versions(v, to) <= 0).cloned().collect()
}

impl Ui {
    /// Lays the tab out from (x, y) in a column `w` wide; returns the bottom
    pub(crate) fn tab_store(&mut self, x: f32, y: f32, w: f32, theme: bool) -> f32 {
        let kind = if theme { Kind::Theme } else { Kind::Plugin };
        set_preview(self.data.read_only);
        self.store_sync();

        // The registry: its answer is parsed once, when it arrives
        let url = registry_url();
        let failed = match fetch_registry(&url) {
            Fetch::Ready(v) => {
                if !self.tabs.store.reg_src.as_ref().is_some_and(|s| Arc::ptr_eq(s, &v)) {
                    self.tabs.store.reg_src = Some(v.clone());
                    match parse_registry(&v, &url) {
                        Ok(r) => self.tabs.store.reg = Some(Arc::new(r)),
                        Err(e) => {
                            self.tabs.store.reg = None;
                            return self.store_failed(kind, &e, x, y, w);
                        }
                    }
                    self.tabs.store.gen += 1;
                }
                None
            }
            Fetch::Failed(e) => Some(e),
            Fetch::Loading => None,
        };
        let Some(reg) = self.tabs.store.reg.clone() else {
            return match failed {
                Some(e) => self.store_failed(kind, &e, x, y, w),
                None => self.store_loading(kind, x, y, w),
            };
        };
        let ctx = self.store_ctx(reg);

        // The store's own dialog takes the mouse from the page
        let mouse = self.mouse;
        if self.tabs.store.confirm.is_some() {
            self.mouse = None;
        }
        let view = self.tabs.store.mem(kind).view.clone();
        let bottom = match view {
            View::Author(slug, from) if ctx.authors.contains_key(&slug) => self.store_author(&ctx, kind, &slug, from, x, y, w),
            View::Item(id) if ctx.reg.find(kind, &id).is_some() => self.store_detail(&ctx, kind, &id, x, y, w),
            _ => self.store_listing(&ctx, kind, x, y, w),
        };
        self.mouse = mouse;
        self.store_dialog(&ctx);
        self.store_toast();
        bottom
    }

    /// Settles finished installs into Evi's settings, takes evi.rest's answers in, and reads the
    /// folders again when the tab is opened (or something was installed)
    fn store_sync(&mut self) {
        let now = Instant::now();
        let reopened = self.tabs.store.last_draw.map_or(true, |t| now.duration_since(t) > Duration::from_secs(2));
        self.tabs.store.last_draw = Some(now);
        for (key, v) in std::mem::take(&mut *ANSWERS.lock().unwrap()) {
            if let Some(k) = key.strip_prefix("star:") {
                self.tabs.store.star_override.insert(k.to_string(), v);
            } else if let Some(slug) = key.strip_prefix("follow:") {
                self.tabs.store.following_override.insert(slug.to_string(), v);
            }
        }
        let mut afters = Vec::new();
        if let Some(m) = OPS.lock().unwrap().as_mut() {
            for (_, after) in m.values_mut() {
                if *after != After::Nothing {
                    afters.push(std::mem::replace(after, After::Nothing));
                }
            }
        }
        if !afters.is_empty() {
            // What's on disk now (Evi on Discord may have changed settings meanwhile), then what Evi's
            // store page sets after an install: a new plugin on, a new theme the one in use
            let read_only = self.data.read_only;
            self.data = Data::load();
            self.data.read_only = read_only;
            let mut changed = false;
            for a in afters {
                match a {
                    After::PluginIn { id, fresh: true } => {
                        self.data.set_enabled(&id, true);
                        changed = true;
                    }
                    After::ThemeIn { file, fresh: true } => {
                        self.data.settings["enabledThemes"] = json!([file]);
                        changed = true;
                    }
                    After::ThemeOut { file } if self.data.theme_enabled(&file) => {
                        self.data.set_theme(&file, false);
                        changed = true;
                    }
                    _ => {}
                }
            }
            if changed {
                self.data.save();
            }
            self.tabs.store.scanned = None;
        }
        if reopened || self.tabs.store.scanned.is_none() {
            let (p, t) = scan_installed();
            let dir = crate::plugins::dir();
            self.tabs.store.installed_perms =
                p.iter().filter(|(_, i)| i.from_store).map(|(id, _)| (id.clone(), read_json(&dir.join(id).join("manifest.json")).and_then(|m| perms_of(m.get("permissions"))))).collect();
            self.tabs.store.installed = p;
            self.tabs.store.installed_themes = t;
            self.tabs.store.scanned = Some(now);
            self.tabs.store.gen += 1;
        }
    }

    fn store_ctx(&mut self, reg: Arc<Registry>) -> Ctx {
        if let Some(v) = ready(api_get("/authors")) {
            if !self.tabs.store.authors_src.as_ref().is_some_and(|s| Arc::ptr_eq(s, &v)) {
                self.tabs.store.authors_src = Some(v.clone());
                let mut map = HashMap::new();
                for a in v.get("authors").and_then(|a| a.as_array()).map_or(&[][..], |a| a.as_slice()) {
                    let s = |k: &str| a.get(k).and_then(|v| v.as_str()).map(String::from);
                    let Some(slug) = s("slug").filter(|s| is_id(s)) else { continue };
                    let links = a.get("links");
                    map.insert(
                        slug.clone(),
                        Author {
                            slug,
                            name: s("name").unwrap_or_default(),
                            bio: s("bio").unwrap_or_default(),
                            verified: a.get("verified").and_then(|v| v.as_bool()).unwrap_or(false),
                            user_id: s("userId").unwrap_or_default(),
                            avatar: s("avatar"),
                            banner: https(a.get("banner")),
                            github: https(links.and_then(|l| l.get("github"))),
                            site: https(links.and_then(|l| l.get("site"))),
                            pinned: strs(a.get("pinned")),
                            followers: a.get("followers").and_then(|v| v.as_u64()).unwrap_or(0),
                            installs: a.get("installs").and_then(|v| v.as_u64()).unwrap_or(0),
                        },
                    );
                }
                self.tabs.store.authors = Arc::new(map);
            }
        }
        let following = api_get("/me/following");
        let linked = match &following {
            Fetch::Ready(_) => Some(true),
            Fetch::Failed(e) if is_unlinked(e) => Some(false),
            _ => None,
        };
        let me = ready(api_get("/link")).and_then(|l| l.get("user").and_then(|u| u.get("id")).and_then(|v| v.as_str()).map(String::from));
        Ctx {
            reg,
            betas: strs(self.data.settings.get("pluginBetas")).into_iter().collect(),
            // Phoenix's own: its parts' pulls and health (pulls.rs), not the desktop plugins'
            health: ready(api_get("/phoenix/health")),
            stars: ready(api_get("/stars")),
            ratings: ready(api_get("/ratings")),
            home: ready(api_get("/store/home")),
            authors: self.tabs.store.authors.clone(),
            following: ready(following),
            linked,
            me,
        }
    }

    /// Whether you support Evi, as evi.rest's badges say for the account this Evi is linked to
    fn store_is_supporter(&self, ctx: &Ctx) -> bool {
        let Some(me) = &ctx.me else { return false };
        ready(api_get("/badges")).is_some_and(|b| b.get("supporters").and_then(|s| s.get(me)).is_some_and(|v| !v.is_null() && v != &json!(false)))
    }

    fn store_item(&self, ctx: &Ctx, kind: Kind, idx: usize, supporter: bool) -> Item {
        let e = &ctx.reg.list(kind)[idx];
        let (rel, beta) = e.eff(&ctx.betas);
        let installed = match kind {
            Kind::Plugin => self.tabs.store.installed.get(&e.id).cloned(),
            Kind::Theme => self.tabs.store.installed_themes.get(&e.id).map(|(v, _)| Installed { version: Some(v.clone()), from_store: true }),
        };
        let mut action = store_action(rel, installed.as_ref());
        let (mut health, mut sunset, mut pulled) = (None, None, None);
        if let (Kind::Plugin, Some(h)) = (kind, &ctx.health) {
            if let Some(p) = h.get("pulled").and_then(|p| p.get(&e.id)) {
                let versions = p.get("versions");
                let hit = versions.and_then(|v| v.as_str()) == Some("all") || versions.and_then(|v| v.as_array()).is_some_and(|a| a.iter().any(|v| v.as_str() == Some(rel.version.as_str())));
                if hit || versions.is_none() {
                    pulled = Some((p.get("reason").and_then(|v| v.as_str()).unwrap_or("").to_string(), p.get("at").and_then(|v| v.as_f64()).unwrap_or(0.0)));
                }
            }
            if let Some(p) = h.get("plugins").and_then(|p| p.get(&e.id)) {
                let state = p.get("state").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let version = p.get("version").and_then(|v| v.as_str());
                let have = installed.as_ref().and_then(|i| i.version.clone()).unwrap_or_else(|| rel.version.clone());
                if ["broken", "investigating"].contains(&state.as_str()) && version.map_or(true, |v| v == have) {
                    health = Some(Health {
                        state,
                        message: p.get("message").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(String::from),
                        since: p.get("since").and_then(|v| v.as_f64()).unwrap_or(0.0),
                        automatic: p.get("automatic").and_then(|v| v.as_bool()).unwrap_or(false),
                        reports: p.get("reports").and_then(|v| v.as_u64()).unwrap_or(0),
                        set_by: p.get("setBy").and_then(|v| v.as_str()).map(String::from),
                    });
                }
            }
            if let Some(s) = h.get("sunset").and_then(|s| s.get(&e.id)) {
                let note = s.get("note").and_then(|v| v.as_str()).unwrap_or("").to_string();
                if !note.is_empty() {
                    sunset = Some((note, s.get("since").and_then(|v| v.as_f64()).unwrap_or(0.0), s.get("setBy").and_then(|v| v.as_str()).map(String::from)));
                }
            }
            if pulled.is_some() && matches!(action, Action::Install | Action::Update) {
                action = Action::Pulled;
            }
        }
        let growth = if kind == Kind::Plugin && action == Action::Update {
            self.tabs.store.installed_perms.get(&e.id).and_then(|had| perms_growth(had.as_ref(), rel.perms.as_ref()))
        } else {
            None
        };
        Item {
            kind,
            idx,
            action,
            op: get_op(&op_key(kind, &e.id)),
            locked: e.supporters && installed.is_none() && !supporter,
            installed,
            health,
            sunset,
            pulled,
            beta,
            growth,
        }
    }

    fn store_items(&self, ctx: &Ctx, kind: Kind) -> Vec<Item> {
        let supporter = ctx.reg.list(kind).iter().any(|e| e.supporters) && self.store_is_supporter(ctx);
        (0..ctx.reg.list(kind).len()).map(|i| self.store_item(ctx, kind, i, supporter)).collect()
    }

    fn stars_of(&self, ctx: &Ctx, kind: Kind, id: &str) -> Option<(bool, u64)> {
        let stars = ctx.stars.as_ref()?;
        let key = star_key(kind, id);
        if let Some(o) = self.tabs.store.star_override.get(&key) {
            return Some(*o);
        }
        let count = stars.get("counts").and_then(|c| c.get(&key)).and_then(|v| v.as_u64()).unwrap_or(0);
        let mine = stars.get("mine").and_then(|m| m.as_array()).is_some_and(|a| a.iter().any(|v| v.as_str() == Some(key.as_str())));
        Some((mine, count))
    }

    fn rating_of(&self, ctx: &Ctx, kind: Kind, id: &str) -> Option<(f64, u64)> {
        let r = ctx.ratings.as_ref()?.get(star_key(kind, id))?;
        let count = r.get("count")?.as_u64()?;
        (count > 0).then(|| (r.get("average").and_then(|v| v.as_f64()).unwrap_or(0.0).clamp(0.0, 5.0), count))
    }

    fn store_wished(&self, kind: Kind, id: &str) -> bool {
        let key = star_key(kind, id);
        self.data.settings.get("wishlist").and_then(|v| v.as_array()).is_some_and(|a| a.iter().any(|v| v.as_str() == Some(key.as_str())))
    }

    fn store_following(&self, ctx: &Ctx, slug: &str) -> bool {
        if let Some(o) = self.tabs.store.following_override.get(slug) {
            return o.0;
        }
        ctx.following.as_ref().and_then(|f| f.get("authors")).and_then(|a| a.as_array()).is_some_and(|a| a.iter().any(|v| v.as_str() == Some(slug)))
    }

    // ---- drawing helpers ------------------------------------------------------------------------

    fn store_gradient(&self, r: Rect, radius: f32, stops: &[(f32, Colour)], shape: Grad) {
        unsafe {
            let stops: Vec<D2D1_GRADIENT_STOP> = stops.iter().map(|(p, c)| D2D1_GRADIENT_STOP { position: *p, color: d2c(*c) }).collect();
            let Ok(coll) = self.p.ctx.CreateGradientStopCollection(
                &stops,
                D2D1_COLOR_SPACE_SRGB,
                D2D1_COLOR_SPACE_SRGB,
                D2D1_BUFFER_PRECISION_8BPC_UNORM,
                D2D1_EXTEND_MODE_CLAMP,
                D2D1_COLOR_INTERPOLATION_MODE_STRAIGHT,
            ) else {
                return;
            };
            let brush: ID2D1Brush = match shape {
                Grad::Linear(x0, y0, x1, y1) => {
                    let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: D2D_POINT_2F { x: x0, y: y0 }, endPoint: D2D_POINT_2F { x: x1, y: y1 } };
                    match self.p.ctx.CreateLinearGradientBrush(&props, None, &coll) {
                        Ok(b) => b.into(),
                        Err(_) => return,
                    }
                }
                Grad::Radial(cx, cy, rx, ry) => {
                    let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES { center: D2D_POINT_2F { x: cx, y: cy }, gradientOriginOffset: D2D_POINT_2F::default(), radiusX: rx, radiusY: ry };
                    match self.p.ctx.CreateRadialGradientBrush(&props, None, &coll) {
                        Ok(b) => b.into(),
                        Err(_) => return,
                    }
                }
            };
            self.p.ctx.FillRoundedRectangle(&rrect(r, radius), &brush);
        }
    }

    /// An image from the web, decoded and kept as a bitmap: None while it loads, Some(None) if it can't be shown
    fn store_image(&mut self, url: &str) -> Option<Option<(ID2D1Bitmap1, f32, f32)>> {
        if let Some(i) = self.tabs.store.images.get(url) {
            return Some(match i {
                Img::Ready(b, w, h) => Some((b.clone(), *w, *h)),
                Img::Failed => None,
            });
        }
        let img = match fetch_pixels(url) {
            Fetch::Loading => return None,
            Fetch::Failed(_) => Img::Failed,
            Fetch::Ready(px) if px.len() > 8 => {
                let w = u32::from_le_bytes([px[0], px[1], px[2], px[3]]);
                let h = u32::from_le_bytes([px[4], px[5], px[6], px[7]]);
                let props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                    colorContext: std::mem::ManuallyDrop::new(None),
                };
                match unsafe { self.p.ctx.CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(px[8..].as_ptr() as *const _), w * 4, &props) } {
                    Ok(b) => Img::Ready(b, w as f32, h as f32),
                    Err(_) => Img::Failed,
                }
            }
            Fetch::Ready(_) => Img::Failed,
        };
        // The bitmap is kept; the decoded pixels needn't be
        forget_pixels(url);
        let s = &mut self.tabs.store;
        s.images.insert(url.to_string(), img);
        s.image_order.push(url.to_string());
        while s.image_order.len() > MAX_IMAGES {
            let old = s.image_order.remove(0);
            s.images.remove(&old);
        }
        self.store_image(url)
    }

    /// Draws a bitmap covering `r` (object-fit: cover, or contain), its corners rounded or as a circle
    #[allow(clippy::too_many_arguments)]
    fn store_draw_bitmap(&self, b: &ID2D1Bitmap1, iw: f32, ih: f32, r: Rect, radius: f32, circle: bool, contain: bool) {
        unsafe {
            let props = D2D1_BITMAP_BRUSH_PROPERTIES1 { extendModeX: D2D1_EXTEND_MODE_CLAMP, extendModeY: D2D1_EXTEND_MODE_CLAMP, interpolationMode: D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC };
            let Ok(brush) = self.p.ctx.CreateBitmapBrush(b, Some(&props), None) else { return };
            let s = if contain { (r.w / iw).min(r.h / ih) } else { (r.w / iw).max(r.h / ih) };
            let (dw, dh) = (iw * s, ih * s);
            let (tx, ty) = (r.x + (r.w - dw) / 2.0, r.y + (r.h - dh) / 2.0);
            brush.SetTransform(&Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: tx, M32: ty });
            if circle {
                self.p.ctx.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: r.x + r.w / 2.0, y: r.y + r.h / 2.0 }, radiusX: r.w / 2.0, radiusY: r.h / 2.0 }, &brush);
            } else if contain {
                let d = Rect::new(tx.max(r.x), ty.max(r.y), dw.min(r.w), dh.min(r.h));
                self.p.ctx.FillRectangle(&D2D_RECT_F { left: d.x, top: d.y, right: d.right(), bottom: d.bottom() }, &brush);
            } else {
                self.p.ctx.FillRoundedRectangle(&rrect(r, radius), &brush);
            }
        }
    }

    /// The skeletons' breathing: to half opacity and back, 1.2 s each way (Evi's dl-pulse)
    fn store_pulse(&mut self) -> f32 {
        self.animating = true;
        let t = (now_ms() / 1200.0) % 2.0;
        let k = if t < 1.0 { t } else { 2.0 - t } as f32;
        1.0 - 0.5 * (0.5 - 0.5 * (std::f32::consts::PI * k).cos())
    }

    /// Evi's Glyph: the name's first letter on a tile (40, or 72 on a page); gold for supporter items
    fn store_glyph(&self, name: &str, x: f32, y: f32, size: f32, gold: bool) {
        let r = Rect::new(x, y, size, size);
        let radius = if size > 40.0 { 12.0 } else { 8.0 };
        let ink = if gold {
            self.store_gradient(r, radius, &gold_stops(), Grad::Linear(x, y, x, y + size));
            self.p.fill(Rect::new(x + radius / 2.0, y, size - radius, 1.0), 0.0, Colour::hex("#ffffff").alpha(0.45));
            Colour::hex("#3d2600")
        } else {
            self.p.fill(r, radius, self.c.emphasis);
            self.c.strong
        };
        let letter: String = name.chars().next().map(|c| c.to_string()).unwrap_or_default();
        let s = if size > 40.0 { ts(32.0, 700, ink, size) } else { ts(18.0, 700, ink, size) };
        let lw = self.p.measure(&letter, &s);
        self.p.text(&letter, x + (size - lw) / 2.0, y, size, &s, false);
    }

    /// Evi's Status: an icon and words, 12 px. Returns its width.
    fn store_status(&self, tone: Tone, text: &str, quiet: bool, x: f32, y: f32, w: f32) -> f32 {
        let (icon, c) = match tone {
            Tone::Success => ("circleCheck", self.c.positive),
            Tone::Warning => ("warning", self.c.warning),
            Tone::Danger => ("circleError", self.c.critical),
            Tone::Muted => ("clock", self.c.subtle),
        };
        let text_c = if quiet || matches!(tone, Tone::Muted) { self.c.subtle } else { c };
        self.icon(icon, x, y + 1.0, 14.0, c);
        let (tw, _) = self.p.text(text, x + 18.0, y, (w - 18.0).max(10.0), &ts(12.0, 500, text_c, 16.0), false);
        18.0 + tw
    }

    /// A link-coloured action with an icon (dl-store-source): returns (width, clicked)
    fn store_link(&mut self, id: &str, icon: &str, label: &str, x: f32, y: f32) -> (f32, bool) {
        let s = ts(14.0, 500, Colour::hex(LINK), 18.0);
        let lw = self.p.measure(label, &s);
        let w = 16.0 + 6.0 + lw;
        let resp = self.hit(Rect::new(x, y, w, 18.0));
        self.icon(icon, x, y + 1.0, 16.0, Colour::hex(LINK));
        self.p.text(label, x + 22.0, y, lw + 1.0, &s, false);
        if resp.hover {
            self.p.fill(Rect::new(x + 22.0, y + 16.0, lw, 1.0), 0.0, Colour::hex(LINK));
        }
        let _ = id;
        (w, resp.clicked)
    }

    /// A small text button (dl-link-button): returns clicked
    fn store_text_button(&mut self, label: &str, x: f32, y: f32, size: f32, colour: Colour) -> bool {
        let s = ts(size, 500, colour, size + 4.0);
        let w = self.p.measure(label, &s);
        let resp = self.hit(Rect::new(x, y, w, size + 4.0));
        self.p.text(label, x, y, w + 1.0, &s, false);
        if resp.hover {
            self.p.fill(Rect::new(x, y + size + 2.0, w, 1.0), 0.0, colour);
        }
        resp.clicked
    }

    /// A row with a title, a hint and a switch at its end (Evi's SwitchRow): returns (height, toggled)
    pub(crate) fn store_switch_row(&mut self, id: &str, label: &str, hint: &str, on: bool, x: f32, y: f32, w: f32) -> (f32, bool) {
        let tw = w - 40.0 - 16.0;
        let hs = ts(14.0, 400, self.c.subtle, 18.0);
        let hh = if hint.is_empty() { 0.0 } else { 4.0 + self.p.layout(hint, &hs, tw, true).2 };
        let h = 20.0 + hh;
        let row = Rect::new(x, y, w, h);
        let resp = self.hit(row);
        self.p.text(label, x, y, tw, &ts(16.0, 500, self.c.strong, 20.0), false);
        if !hint.is_empty() {
            self.p.text(hint, x, y + 24.0, tw, &hs, true);
        }
        let flipped = self.switch(id, on, x + w - 40.0, y + (h - 24.0) / 2.0);
        (h, flipped || (resp.clicked && !Rect::new(x + w - 40.0, y + (h - 24.0) / 2.0, 40.0, 24.0).contains(self.press_at.0, self.press_at.1)))
    }

    // ---- states before the registry --------------------------------------------------------------

    /// The toolbar as it will be, quiet while there's nothing to search
    fn store_toolbar_skeleton(&mut self, kind: Kind, x: f32, y: f32, w: f32) -> f32 {
        let search_w = w - 8.0 - 190.0 - 8.0 - 32.0;
        self.search(&format!("store-search-{}", kind.key()), if kind == Kind::Plugin { "Search plugins" } else { "Search themes" }, Rect::new(x, y, search_w, 40.0));
        let _ = self.dropdown(&format!("store-sort-{}", kind.key()), SORTS.iter().map(|s| s.1.to_string()).collect(), 0, Rect::new(x + search_w + 8.0, y, 190.0, 40.0));
        if self.icon_button(&format!("store-refresh-{}", kind.key()), "refresh", x + w - 32.0, y + 4.0) {
            self.store_refresh();
        }
        y + 40.0 + 16.0
    }

    /// Cards breathing where the list will be, like Evi's skeletons
    fn store_loading(&mut self, kind: Kind, x: f32, y: f32, w: f32) -> f32 {
        let mut y = self.store_toolbar_skeleton(kind, x, y, w);
        let a = self.store_pulse();
        // Filter chips to be
        let mut cx = x;
        for cw in [52.0, 58.0, 84.0, 88.0, 112.0, 86.0, 104.0] {
            self.p.fill(Rect::new(cx, y, cw, 30.0), 15.0, self.c.emphasis.alpha(a));
            cx += cw + 8.0;
        }
        y += 30.0 + 16.0;
        self.store_status(Tone::Muted, "Loading the store\u{2026}", false, x, y, w);
        y += 16.0 + 8.0;
        let cols = (((w + 10.0) / 290.0).floor() as usize).max(1);
        let cw = (w - 10.0 * (cols - 1) as f32) / cols as f32;
        let ch = 154.0;
        let block = self.c.emphasis.alpha(a);
        for k in 0..6 {
            let r = Rect::new(x + (k % cols) as f32 * (cw + 10.0), y + (k / cols) as f32 * (ch + 10.0), cw, ch);
            self.p.fill(r, 12.0, self.c.group);
            self.p.stroke(r, 12.0, 1.0, self.c.border_group);
            self.p.fill(Rect::new(r.x + 14.0, r.y + 12.0, 40.0, 40.0), 8.0, block);
            self.p.fill(Rect::new(r.x + 66.0, r.y + 15.0, (cw * 0.42).min(150.0), 14.0), 4.0, block);
            self.p.fill(Rect::new(r.x + 66.0, r.y + 37.0, (cw * 0.28).min(100.0), 10.0), 4.0, block);
            self.p.fill(Rect::new(r.x + 14.0, r.y + 64.0, cw - 28.0, 10.0), 4.0, block);
            self.p.fill(Rect::new(r.x + 14.0, r.y + 82.0, (cw - 28.0) * 0.66, 10.0), 4.0, block);
            self.p.fill(Rect::new(r.x + 14.0, r.y + 104.0, cw - 28.0, 1.0), 0.0, self.c.divider);
            self.p.fill(Rect::new(r.right() - 14.0 - 82.0, r.y + 113.0, 82.0, 28.0), 8.0, block);
        }
        y + 3.0 * ch + 2.0 * 10.0
    }

    fn store_failed(&mut self, kind: Kind, error: &str, x: f32, y: f32, w: f32) -> f32 {
        let y = self.store_toolbar_skeleton(kind, x, y, w);
        let body = format!("{}. Check your connection, then try again.", error.trim_end_matches('.'));
        let (h, clicked) = self.empty_state("store", "Couldn\u{2019}t load the store", &body, Some(("Try again", "refresh")), x, y, w);
        if clicked {
            self.store_refresh();
        }
        y + h
    }

    fn store_refresh(&mut self) {
        forget_registry();
        for p in ["/phoenix/health", "/stars", "/ratings", "/store/home", "/authors", "/me/following", "/link", "/badges"] {
            api_forget(p);
        }
        if let Some(m) = CACHE.lock().unwrap().as_mut() {
            m.retain(|k, _| !k.starts_with("api:/plugins/"));
        }
        self.tabs.store.star_override.clear();
        self.tabs.store.following_override.clear();
        self.tabs.store.scanned = None;
        crate::render::wake();
    }
}

// ---- the listing ------------------------------------------------------------------------------------

const FILTER_LABELS: [&str; 7] = ["All", "New", "Updates", "Installed", "Not installed", "Official", "Community"];

impl Ui {
    fn store_passes(&self, i: &Item, e: &Entry, f: Filter, fresh: &HashSet<String>) -> bool {
        match f {
            Filter::All => true,
            Filter::New => fresh.contains(&star_key(i.kind, &e.id)),
            Filter::Updates => i.action == Action::Update,
            Filter::Installed => matches!(i.action, Action::Installed | Action::Update | Action::Local),
            Filter::Uninstalled => matches!(i.action, Action::Install | Action::Incompatible) || (i.action == Action::Pulled && i.installed.is_none()),
            Filter::Official => e.official(),
            Filter::Community => !e.official(),
        }
    }

    /// The ids the list shows, in order: kept until the search, filters, sort or data change
    fn store_visible(&mut self, ctx: &Ctx, kind: Kind, items: &[Item], q: &str, fresh: &HashSet<String>) -> Arc<Vec<String>> {
        let m = self.tabs.store.mem(kind);
        let (filter, category, sort) = (m.filter, m.category.clone(), m.sort);
        let actions: String = items.iter().map(|i| (i.action as u8 + b'0') as char).collect();
        let key = format!(
            "{}|{q}|{}|{category}|{}|{}|{}|{}|{}|{}",
            kind.key(),
            FILTERS.iter().position(|f| *f == filter).unwrap_or(0),
            SORTS.iter().position(|s| s.0 == sort).unwrap_or(0),
            self.tabs.store.gen,
            actions,
            ctx.stars.as_ref().map_or(0, |a| Arc::as_ptr(a) as usize),
            ctx.ratings.as_ref().map_or(0, |a| Arc::as_ptr(a) as usize),
            ctx.home.as_ref().map_or(0, |a| Arc::as_ptr(a) as usize),
        );
        if let Some((k, v)) = &self.tabs.store.visible {
            if *k == key {
                return v.clone();
            }
        }
        let list = ctx.reg.list(kind);
        let trending = ctx.home.as_ref().map(|h| strs(h.get("trending"))).unwrap_or_default();
        let mut keep: Vec<(usize, f64)> = items
            .iter()
            .filter(|i| self.store_passes(i, &list[i.idx], filter, fresh) && (category == "all" || list[i.idx].tags.contains(&category)))
            .map(|i| {
                let e = &list[i.idx];
                let score = match sort {
                    Sort::Stars => self.stars_of(ctx, kind, &e.id).map_or(0.0, |s| s.1 as f64),
                    // A few ratings count for less than many (renderer/store.ts ratingScore)
                    Sort::Rating => self.rating_of(ctx, kind, &e.id).map_or(0.0, |(avg, n)| (avg * n as f64 + 3.0 * 3.0) / (n as f64 + 3.0)),
                    Sort::Trending => trending.iter().position(|k| *k == star_key(kind, &e.id)).map_or(0.0, |p| (trending.len() - p) as f64),
                    _ => 0.0,
                };
                (i.idx, score)
            })
            .collect();
        keep.sort_by(|(a, sa), (b, sb)| {
            let (ea, eb) = (&list[*a], &list[*b]);
            let by_name = ea.name.to_lowercase().cmp(&eb.name.to_lowercase());
            match sort {
                Sort::Name => by_name,
                Sort::Updated => eb.rel.updated_at.cmp(&ea.rel.updated_at).then(by_name),
                _ => sb.partial_cmp(sa).unwrap_or(std::cmp::Ordering::Equal).then(by_name),
            }
        });
        let mut ids: Vec<(String, u32)> = keep.iter().map(|(i, _)| (list[*i].id.clone(), if q.is_empty() { 1 } else { search_score(&list[*i].fields, q) })).filter(|(_, s)| *s > 0).collect();
        // While searching, the best matches first; ties keep the chosen order
        ids.sort_by(|a, b| b.1.cmp(&a.1));
        let out = Arc::new(ids.into_iter().map(|(id, _)| id).collect::<Vec<_>>());
        self.tabs.store.visible = Some((key, out.clone()));
        out
    }

    fn store_listing(&mut self, ctx: &Ctx, kind: Kind, x: f32, mut y: f32, w: f32) -> f32 {
        let list = ctx.reg.list(kind);
        let items = self.store_items(ctx, kind);
        let search_id = format!("store-search-{}", kind.key());
        let mut tags: Vec<String> = list.iter().flat_map(|e| e.tags.iter().cloned()).collect::<HashSet<_>>().into_iter().collect();
        tags.sort();

        // Toolbar: search, category, sort, refresh
        let sel_w = 190.0;
        let selects = if tags.is_empty() { 1.0 } else { 2.0 };
        let search_w = w - selects * (sel_w + 8.0) - 8.0 - 32.0;
        let before = self.text.get(&search_id).cloned().unwrap_or_default();
        self.search(&search_id, if kind == Kind::Plugin { "Search plugins" } else { "Search themes" }, Rect::new(x, y, search_w, 40.0));
        let q = self.text.get(&search_id).cloned().unwrap_or_default();
        if q != before {
            self.tabs.store.mem(kind).page = 0;
        }
        let q = q.trim().to_string();
        let mut sx = x + search_w + 8.0;
        if !tags.is_empty() {
            let mut options = vec!["All categories".to_string()];
            options.extend(tags.iter().map(|t| tag_label(t)));
            let current = tags.iter().position(|t| *t == self.tabs.store.mem(kind).category).map_or(0, |p| p + 1);
            if let Some(i) = self.dropdown(&format!("store-cat-{}", kind.key()), options, current, Rect::new(sx, y, sel_w, 40.0)) {
                let m = self.tabs.store.mem(kind);
                m.category = if i == 0 { "all".into() } else { tags[i - 1].clone() };
                m.page = 0;
            }
            sx += sel_w + 8.0;
        }
        let sort_i = SORTS.iter().position(|s| s.0 == self.tabs.store.mem(kind).sort).unwrap_or(0);
        if let Some(i) = self.dropdown(&format!("store-sort-{}", kind.key()), SORTS.iter().map(|s| s.1.to_string()).collect(), sort_i, Rect::new(sx, y, sel_w, 40.0)) {
            let m = self.tabs.store.mem(kind);
            m.sort = SORTS[i].0;
            m.page = 0;
        }
        if self.icon_button(&format!("store-refresh-{}", kind.key()), "refresh", x + w - 32.0, y + 4.0) {
            self.store_refresh();
        }
        y += 40.0 + 16.0;

        // Filter chips, each with how many it would show in this category
        let fresh: HashSet<String> = ctx.home.as_ref().map(|h| strs(h.get("fresh"))).unwrap_or_default().into_iter().collect();
        let category = self.tabs.store.mem(kind).category.clone();
        let current = self.tabs.store.mem(kind).filter;
        let (mut cx, mut cy) = (x, y);
        for (k, f) in FILTERS.iter().enumerate() {
            let count = items.iter().filter(|i| self.store_passes(i, &list[i.idx], *f, &fresh) && (category == "all" || list[i.idx].tags.contains(&category))).count();
            let cw = self.store_chip_w(FILTER_LABELS[k], count);
            if cx > x && cx + cw > x + w {
                cx = x;
                cy += 30.0 + 8.0;
            }
            if self.store_chip(&format!("store-chip-{}-{k}", kind.key()), FILTER_LABELS[k], count, *f == current, cx, cy) {
                let m = self.tabs.store.mem(kind);
                m.filter = *f;
                m.page = 0;
            }
            cx += cw + 8.0;
        }
        y = cy + 30.0 + 16.0;

        // On Phoenix: where what's installed here runs
        let note = match kind {
            Kind::Plugin => "These plugins run in Phoenix. More are on the way.",
            Kind::Theme => "Phoenix doesn\u{2019}t use CSS themes. What you install here shows in Evi on Discord\u{2019}s desktop app.",
        };
        self.icon("info", x, y + 1.0, 16.0, self.c.muted);
        let (_, nh) = self.p.text(note, x + 24.0, y, w - 24.0, &ts(14.0, 400, self.c.subtle, 18.0), true);
        y += nh + 16.0;

        // Update all, with what changed in each
        let h = self.store_update_all(ctx, kind, &items, x, y, w);
        if h > 0.0 {
            y += h + 16.0;
        }

        let filter = self.tabs.store.mem(kind).filter;
        let show_home = q.is_empty() && filter == Filter::All && category == "all" && ctx.home.is_some();
        if show_home {
            let h = self.store_home(ctx, kind, x, y, w);
            if h > 0.0 {
                y += h + 16.0;
            }
        }

        let visible = self.store_visible(ctx, kind, &items, &q, &fresh);
        if show_home {
            self.p.text(if kind == Kind::Plugin { "All plugins" } else { "All themes" }, x, y, w, &ts(16.0, 600, self.c.strong, 20.0), false);
            y += 20.0 + 16.0;
        }
        if ctx.reg.problems > 0 {
            self.store_status(Tone::Warning, &plural(ctx.reg.problems as u64, "Skipped {count} invalid entry", "Skipped {count} invalid entries"), false, x, y, w);
            y += 16.0 + 16.0;
        }

        if visible.is_empty() {
            let many = if kind == Kind::Plugin { "plugins" } else { "themes" };
            let title = if list.is_empty() {
                format!("No {many} in the store yet")
            } else if !q.is_empty() {
                format!("No {many} match \u{201c}{q}\u{201d}")
            } else {
                format!("No {many} in this filter")
            };
            let body = if list.is_empty() { "This registry doesn\u{2019}t list any yet. Check back later." } else { "Try a different word, or clear the filters." };
            let (h, clicked) = self.empty_state(if list.is_empty() { "store" } else { "search" }, &title, body, (!list.is_empty()).then_some(("Show everything", "")), x, y, w);
            if clicked {
                self.text.insert(search_id, String::new());
                let m = self.tabs.store.mem(kind);
                m.filter = Filter::All;
                m.category = "all".into();
                m.page = 0;
            }
            y += h;
        } else {
            let pages = visible.len().div_ceil(PAGE_SIZE);
            let page = self.tabs.store.mem(kind).page.min(pages - 1);
            let shown: Vec<Item> = visible[page * PAGE_SIZE..((page + 1) * PAGE_SIZE).min(visible.len())]
                .iter()
                .filter_map(|id| items.iter().find(|i| list[i.idx].id == *id).cloned())
                .collect();
            y = self.store_grid(ctx, &shown, &[], x, y, w);
            if pages > 1 {
                y += 16.0;
                if let Some(p) = self.pagination(&format!("store-pages-{}", kind.key()), page, pages, x, y, w) {
                    self.tabs.store.mem(kind).page = p;
                    self.store_scroll_top(kind);
                }
                y += 32.0;
            }
        }
        y += 24.0;
        self.store_settings(kind, &ctx.reg.url, x, y, w)
    }

    fn store_chip_w(&self, label: &str, count: usize) -> f32 {
        let s = ts(14.0, 500, self.c.default, 18.0);
        2.0 + 24.0 + self.p.measure(label, &s).ceil() + 6.0 + self.p.measure(&count.to_string(), &s).ceil()
    }

    /// Evi's filter chip: a pill with its label and count, pressed when it's the one shown
    fn store_chip(&mut self, id: &str, label: &str, count: usize, on: bool, x: f32, y: f32) -> bool {
        let w = self.store_chip_w(label, count);
        let r = Rect::new(x, y, w, 30.0);
        let resp = self.hit(r);
        if on && resp.hover {
            self.hand = false;
        }
        let hover = self.ease(&format!("{id}:h"), resp.hover as u8 as f32, 0.15);
        let sel = self.ease(&format!("{id}:on"), on as u8 as f32, 0.15);
        let bg = self.c.selected.mix(self.c.hover.mix(self.c.emphasis, hover), sel);
        self.p.fill(r, 15.0, bg);
        self.p.stroke(r, 15.0, 1.0, self.c.strong.mix(self.c.control, sel));
        let s = ts(14.0, 500, self.c.strong.mix(self.c.default, sel), 18.0);
        let (lw, _) = self.p.text(label, x + 13.0, y + 6.0, w, &s, false);
        self.p.text(&count.to_string(), x + 13.0 + lw + 6.0, y + 6.0, w, &ts(14.0, 500, self.c.muted, 18.0), false);
        resp.clicked && !on
    }

    fn store_scroll_top(&mut self, kind: Kind) {
        let key = if kind == Kind::Plugin { "plugins/store" } else { "themes/store" };
        if let Some(s) = self.scroll.get_mut(key) {
            *s = (0.0, 0.0);
        }
    }

    fn store_open(&mut self, kind: Kind, view: View) {
        self.tabs.store.mem(kind).view = view;
        self.focus = None;
        self.store_scroll_top(kind);
        crate::render::wake();
    }

    /// Opens a store item's page, or the store's list (the inbox's links)
    pub(crate) fn store_show(&mut self, kind: Kind, id: Option<&str>) {
        self.store_open(kind, id.map_or(View::List, |id| View::Item(id.into())));
    }

    /// Readies a tab on another page and says where it is: Phoenix's pages are its own to switch
    pub(crate) fn store_point_to(&mut self, page: &'static str, tab: usize, note: &str) {
        self.tab.insert(page, tab);
        self.tabs.store.toast = Some((note.to_string(), Instant::now()));
        crate::render::wake();
    }

    /// The note from `store_point_to`, at the pane's foot for a few seconds: rises and fades in, then out
    pub(crate) fn store_toast(&mut self) {
        let Some((note, at)) = self.tabs.store.toast.clone() else { return };
        let showing = at.elapsed() < Duration::from_secs(4);
        let t = self.ease("store-toast", showing as u8 as f32, 0.2);
        if !showing && t < 0.01 {
            self.tabs.store.toast = None;
            return;
        }
        self.animating = true;
        let s = ts(14.0, 500, self.c.strong.alpha(t), 18.0);
        let tw = self.p.measure(&note, &s).min(self.view.w - 96.0);
        let w = 16.0 + 16.0 + 8.0 + tw + 16.0;
        let r = Rect::new(self.view.x + (self.view.w - w) / 2.0, self.view.bottom() - 24.0 - 42.0 + 8.0 * (1.0 - t), w, 42.0);
        self.p.fill(r, 8.0, self.c.popout.alpha(t));
        self.p.stroke(r, 8.0, 1.0, self.c.popout_border.alpha(t));
        self.icon("info", r.x + 16.0, r.y + 13.0, 16.0, self.c.subtle.alpha(t));
        self.p.text(&note, r.x + 40.0, r.y + 12.0, tw + 1.0, &s, false);
    }

    // ---- the front page -----------------------------------------------------------------------------

    /// Staff picks, what's trending and Evi's collections, only this store's kind of items
    fn store_home(&mut self, ctx: &Ctx, kind: Kind, x: f32, y: f32, w: f32) -> f32 {
        let Some(home) = ctx.home.clone() else { return 0.0 };
        let tiles = |keys: Vec<String>, max: usize| -> Vec<String> {
            keys.iter().filter_map(|k| k.strip_prefix(&format!("{}:", kind.key())).map(String::from)).filter(|id| ctx.reg.find(kind, id).is_some()).take(max).collect()
        };
        let collections = home.get("collections").and_then(|c| c.as_array()).cloned().unwrap_or_default();
        let field = |c: &Value, k: &str| c.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let mut rows: Vec<(String, String, Vec<String>, bool)> = Vec::new();
        if let Some(p) = collections.iter().find(|c| field(c, "id") == "staff-picks") {
            let title = Some(field(p, "title")).filter(|t| !t.is_empty()).unwrap_or_else(|| "Staff picks".into());
            rows.push((title, field(p, "description"), tiles(strs(p.get("items")), 4), true));
        }
        rows.push(("Trending".into(), String::new(), tiles(strs(home.get("trending")), 8), false));
        for c in collections.iter().filter(|c| field(c, "id") != "staff-picks") {
            rows.push((field(c, "title"), field(c, "description"), tiles(strs(c.get("items")), 8), false));
        }
        let mut cy = y;
        let mut any = false;
        let mut open = None;
        for (title, desc, ids, hero) in rows {
            if ids.is_empty() {
                continue;
            }
            if any {
                cy += 24.0;
            }
            any = true;
            let (h, clicked) = self.store_home_row(ctx, kind, &title, &desc, &ids, hero, x, cy, w);
            if clicked.is_some() {
                open = clicked;
            }
            cy += h;
        }
        if let Some(id) = open {
            self.store_open(kind, View::Item(id));
        }
        if any { cy - y } else { 0.0 }
    }

    /// A heading and its tiles: returns (height, a tile clicked)
    #[allow(clippy::too_many_arguments)]
    fn store_home_row(&mut self, ctx: &Ctx, kind: Kind, title: &str, desc: &str, ids: &[String], hero: bool, x: f32, y: f32, w: f32) -> (f32, Option<String>) {
        let mut cy = y;
        let head = if hero { ts(20.0, 600, self.c.strong, 24.0) } else { ts(16.0, 600, self.c.strong, 20.0) };
        self.p.text(title, x, cy, w, &head, false);
        cy += if hero { 24.0 } else { 20.0 };
        if !desc.is_empty() {
            let (_, h) = self.p.text(desc, x, cy + 2.0, w, &ts(14.0, 400, self.c.subtle, 18.0), true);
            cy += 2.0 + h;
        }
        cy += 10.0;
        let (min, gap) = if hero { (260.0, 10.0) } else { (200.0, 8.0) };
        let cols = (((w + gap) / (min + gap)).floor() as usize).max(1);
        let tw = (w - gap * (cols - 1) as f32) / cols as f32;
        // Every tile in a row as tall as the tallest
        let heights: Vec<f32> = ids.iter().map(|id| self.store_tile_h(ctx, kind, id, tw, hero)).collect();
        let mut clicked = None;
        for (row, chunk) in ids.chunks(cols).enumerate() {
            let rh = heights[row * cols..row * cols + chunk.len()].iter().cloned().fold(0.0, f32::max);
            for (k, id) in chunk.iter().enumerate() {
                let r = Rect::new(x + k as f32 * (tw + gap), cy, tw, rh);
                if r.bottom() >= self.view.y && r.y <= self.view.bottom() && self.store_tile(ctx, kind, id, r, hero) {
                    clicked = Some(id.clone());
                }
            }
            cy += rh + gap;
        }
        (cy - gap - y, clicked)
    }

    fn store_tile_h(&self, ctx: &Ctx, kind: Kind, id: &str, tw: f32, hero: bool) -> f32 {
        let Some(e) = ctx.reg.find(kind, id) else { return 0.0 };
        let (px, py) = if hero { (16.0, 14.0) } else { (12.0, 10.0) };
        let text_w = tw - 2.0 * px - 40.0 - 10.0;
        let mut h = 18.0;
        if self.rating_of(ctx, kind, id).is_some() {
            h += 2.0 + 16.0;
        }
        if !e.description.is_empty() {
            h += 2.0 + self.p.layout(&e.description, &ts(12.0, 400, self.c.subtle, 16.0), text_w, true).2.min(32.0);
        }
        2.0 * py + h.max(40.0)
    }

    fn store_tile(&mut self, ctx: &Ctx, kind: Kind, id: &str, r: Rect, hero: bool) -> bool {
        let Some(e) = ctx.reg.find(kind, id).cloned() else { return false };
        let resp = self.hit(r);
        let key = format!("store-tile-{}-{id}-{}", kind.key(), hero as u8);
        let hover = self.ease(&format!("{key}:h"), resp.hover as u8 as f32, 0.15);
        let press = self.ease(&format!("{key}:p"), resp.down as u8 as f32, 0.2);
        let s = 1.0 - 0.02 * press;
        let r = Rect::new(r.x + r.w * (1.0 - s) / 2.0, r.y + r.h * (1.0 - s) / 2.0, r.w * s, r.h * s);
        self.p.fill(r, 12.0, self.c.emphasis.mix(self.c.group, hover));
        let mut border = self.c.control.mix(self.c.border_group, hover);
        if hero {
            self.store_gradient(r, 12.0, &[(0.0, self.c.brand.alpha(0.16 * (1.0 - hover))), (0.7, self.c.brand.alpha(0.0))], Grad::Linear(r.x, r.y, r.x + r.w * 0.5 + r.h * 0.5, r.y + r.h * 0.5 + r.w * 0.5));
            border = self.c.control.mix(self.c.brand.alpha(0.28), hover);
        }
        if e.supporters {
            border = self.c.control.mix(Colour::hex(GOLD).alpha(0.4), hover);
        }
        self.p.stroke(r, 12.0, 1.0, border);
        let (px, py) = if hero { (16.0, 14.0) } else { (12.0, 10.0) };
        self.store_glyph(&e.name, r.x + px, r.y + py, 40.0, e.supporters);
        let tx = r.x + px + 40.0 + 10.0;
        let tw = r.right() - px - tx;
        let mut ty = r.y + py;
        let installed = match kind {
            Kind::Plugin => self.tabs.store.installed.contains_key(id),
            Kind::Theme => self.tabs.store.installed_themes.contains_key(id),
        };
        let name_s = ts(14.0, 600, self.c.strong, 18.0);
        let name_w = (tw - if installed { 20.0 } else { 0.0 }).max(20.0);
        let (nw, _) = self.p.text(&e.name, tx, ty, name_w, &name_s, false);
        if installed {
            self.icon("circleCheck", tx + nw + 6.0, ty + 2.0, 14.0, self.c.positive);
        }
        ty += 18.0;
        if let Some(rating) = self.rating_of(ctx, kind, id) {
            self.store_rating_mini(rating, tx, ty + 2.0);
            ty += 18.0;
        }
        if !e.description.is_empty() {
            self.p.text_lines(&e.description, tx, ty + 2.0, tw, &ts(12.0, 400, self.c.subtle, 16.0), 2);
        }
        resp.clicked
    }

    /// "★ 4.6 (23)", 12 px
    fn store_rating_mini(&self, (avg, count): (f64, u64), x: f32, y: f32) -> f32 {
        self.icon("star", x, y + 2.0, 12.0, Colour::hex(GOLD));
        let s = ts(12.0, 600, self.c.default, 16.0);
        let (aw, _) = self.p.text(&one_decimal(avg), x + 16.0, y, 60.0, &s, false);
        let (cw, _) = self.p.text(&format!("({count})"), x + 16.0 + aw + 4.0, y, 60.0, &ts(12.0, 500, self.c.muted, 16.0), false);
        16.0 + aw + 4.0 + cw
    }

    /// Five stars, the gold ones cut to the rating
    fn store_stars(&self, value: f64, x: f32, y: f32, size: f32) -> f32 {
        let gap = 2.0;
        let w = 5.0 * size + 4.0 * gap;
        for i in 0..5 {
            self.icon("star", x + i as f32 * (size + gap), y, size, self.c.muted.alpha(0.45));
        }
        let fill = (value.clamp(0.0, 5.0) / 5.0) as f32 * w;
        self.p.clip(Rect::new(x, y, fill, size));
        for i in 0..5 {
            self.icon("star", x + i as f32 * (size + gap), y, size, Colour::hex(GOLD));
        }
        self.p.unclip();
        w
    }

    // ---- cards ------------------------------------------------------------------------------------

    /// Cards, as many to a row as fit at 280 px; a row is as tall as its tallest card
    fn store_grid(&mut self, ctx: &Ctx, items: &[Item], pinned: &[String], x: f32, y: f32, w: f32) -> f32 {
        if items.is_empty() {
            return y;
        }
        let cols = (((w + 10.0) / 290.0).floor() as usize).max(1);
        let cw = (w - 10.0 * (cols - 1) as f32) / cols as f32;
        let heights: Vec<f32> = items.iter().map(|i| self.store_card_h(ctx, i, cw, pinned)).collect();
        let mut ry = y;
        let mut click = None;
        for (row, chunk) in items.chunks(cols).enumerate() {
            let rh = heights[row * cols..row * cols + chunk.len()].iter().cloned().fold(0.0, f32::max);
            for (k, it) in chunk.iter().enumerate() {
                let r = Rect::new(x + k as f32 * (cw + 10.0), ry, cw, rh);
                if r.bottom() >= self.view.y && r.y <= self.view.bottom() {
                    if let Some(c) = self.store_card(ctx, it, r, pinned) {
                        click = Some((it.kind, c));
                    }
                }
            }
            ry += rh + 10.0;
        }
        if let Some((kind, c)) = click {
            match c {
                Click::Open(id) => self.store_open(kind, View::Item(id)),
                Click::Author(slug) => self.store_open_author(kind, slug),
            }
        }
        ry - 10.0
    }

    fn store_open_author(&mut self, kind: Kind, slug: String) {
        let from = match &self.tabs.store.mem(kind).view {
            View::Item(id) => Some(id.clone()),
            View::Author(_, from) => from.clone(),
            View::List => None,
        };
        self.store_open(kind, View::Author(slug, from));
    }

    fn store_tags(&self, ctx: &Ctx, it: &Item, pinned: bool) -> Vec<Tag> {
        let e = &ctx.reg.list(it.kind)[it.idx];
        let (rel, _) = e.eff(&ctx.betas);
        let mut tags = Vec::new();
        if it.sunset.is_some() {
            tags.push(Tag::Badge("Deprecated soon".into(), true));
        }
        if let Some(h) = &it.health {
            tags.push(Tag::Health(h.label().into(), h.state == "broken"));
        }
        if pinned {
            tags.push(Tag::Badge("Pinned".into(), false));
        }
        if it.beta {
            tags.push(Tag::Badge("Beta".into(), false));
        }
        if e.supporters {
            tags.push(Tag::Supporters);
        }
        if !e.official() {
            tags.push(Tag::Community);
        }
        if rel.native {
            tags.push(Tag::Badge("Native".into(), true));
        }
        if it.kind == Kind::Plugin && rel.perms.is_none() {
            tags.push(Tag::Badge("Doesn\u{2019}t declare its permissions".into(), false));
        }
        tags
    }

    fn store_tag_size(&self, t: &Tag) -> (f32, f32) {
        match t {
            Tag::Badge(s, _) => {
                let s = s.to_uppercase();
                (self.p.measure(&s, &ts(11.0, 600, self.c.default, 16.0)).ceil() + 12.0 + s.chars().count() as f32 * 0.22, 16.0)
            }
            Tag::Health(s, _) => (8.0 + 12.0 + 4.0 + self.p.measure(s, &ts(12.0, 600, self.c.default, 18.0)).ceil() + 8.0, 18.0),
            Tag::Community => (8.0 + 14.0 + 4.0 + self.p.measure("Community", &ts(12.0, 600, self.c.default, 18.0)).ceil() + 8.0, 18.0),
            Tag::Supporters => (6.0 + 12.0 + 4.0 + self.p.measure("SUPPORTERS", &ts(11.0, 700, self.c.default, 16.0)).ceil() + 2.0 + 8.0, 20.0),
        }
    }

    /// Lays tags out in rows `w` wide, 6 px apart: draws them when `at` is given. Returns the height.
    fn store_lay_tags(&self, tags: &[Tag], at: Option<(f32, f32)>, w: f32) -> f32 {
        if tags.is_empty() {
            return 0.0;
        }
        let (mut cx, mut cy, mut row) = (0.0f32, 0.0f32, 0.0f32);
        for t in tags {
            let (tw, th) = self.store_tag_size(t);
            if cx > 0.0 && cx + tw > w {
                cy += row + 6.0;
                cx = 0.0;
                row = 0.0;
            }
            if let Some((x, y)) = at {
                self.store_draw_tag(t, x + cx, y + cy);
            }
            cx += tw + 6.0;
            row = row.max(th);
        }
        cy + row
    }

    fn store_draw_tag(&self, t: &Tag, x: f32, y: f32) {
        let (tw, th) = self.store_tag_size(t);
        match t {
            Tag::Badge(s, warn) => {
                self.badge(s, x, y, *warn);
            }
            Tag::Health(s, broken) => {
                let c = if *broken { self.c.critical } else { self.c.warning };
                self.p.fill(Rect::new(x, y, tw, th), 9.0, c.alpha(0.16));
                self.icon("warning", x + 8.0, y + 3.0, 12.0, c);
                self.p.text(s, x + 24.0, y, tw, &ts(12.0, 600, c, 18.0), false);
            }
            Tag::Community => {
                self.p.fill(Rect::new(x, y, tw, th), 9.0, self.c.emphasis);
                self.icon("people", x + 8.0, y + 2.0, 14.0, self.c.subtle);
                self.p.text("Community", x + 26.0, y, tw, &ts(12.0, 600, self.c.subtle, 18.0), false);
            }
            Tag::Supporters => {
                let r = Rect::new(x, y, tw, th);
                self.store_gradient(r, 10.0, &gold_stops(), Grad::Linear(x, y, x, y + th));
                self.p.fill(Rect::new(x + 8.0, y, tw - 16.0, 1.0), 0.0, Colour::hex("#ffffff").alpha(0.45));
                let ink = Colour::hex("#3d2600");
                self.icon("heart", x + 6.0, y + 4.0, 12.0, ink);
                self.p.text("SUPPORTERS", x + 22.0, y + 2.0, tw, &ts(11.0, 700, ink, 16.0), false);
            }
        }
    }

    fn store_card_h(&self, ctx: &Ctx, it: &Item, cw: f32, pinned: &[String]) -> f32 {
        let e = &ctx.reg.list(it.kind)[it.idx];
        let iw = cw - 28.0;
        let title = 20.0 + 2.0 + 16.0 + if self.rating_of(ctx, it.kind, &e.id).is_some() { 2.0 + 16.0 } else { 0.0 };
        let mut h = 12.0 + (title as f32).max(40.0);
        if !e.description.is_empty() {
            h += 8.0 + self.p.layout(&e.description, &ts(14.0, 400, self.c.subtle, 18.0), iw, true).2.min(36.0);
        }
        let tags = self.store_tags(ctx, it, pinned.contains(&e.id));
        if !tags.is_empty() {
            h += 8.0 + self.store_lay_tags(&tags, None, iw);
        }
        h + 8.0 + 1.0 + 8.0 + 34.0 + 12.0
    }

    /// Evi's StoreCard: the whole card opens the item's page; the marks and buttons sit above that
    fn store_card(&mut self, ctx: &Ctx, it: &Item, r: Rect, pinned: &[String]) -> Option<Click> {
        let e = ctx.reg.list(it.kind)[it.idx].clone();
        let rel = e.eff(&ctx.betas).0.clone();
        let resp = self.hit(r);
        let key = format!("store-card-{}-{}", it.kind.key(), e.id);
        let hover = self.ease(&format!("{key}:h"), resp.hover as u8 as f32, 0.15);
        self.p.fill(r, 12.0, self.c.emphasis.mix(self.c.group, hover));
        if e.supporters {
            self.store_gradient(
                r,
                12.0,
                &[(0.0, Colour::hex(GOLD).alpha(0.12 + 0.06 * hover)), (0.6, Colour::hex(GOLD).alpha(0.0))],
                Grad::Radial(r.x, r.y, r.w * 1.2, r.h * 0.8),
            );
        }
        let border = match &it.health {
            Some(h) if h.state == "broken" => self.c.critical.alpha(0.6),
            Some(_) => self.c.warning.alpha(0.6),
            None if e.supporters => Colour::hex(GOLD).alpha(0.45 + 0.25 * hover),
            None => self.c.control.mix(self.c.border_group, hover),
        };
        self.p.stroke(r, 12.0, 1.0, border);
        let mut inner: Vec<Rect> = Vec::new();
        let mut out = None;
        let ix = r.x + 14.0;
        let iw = r.w - 28.0;
        let mut y = r.y + 12.0;

        // Top: glyph, title column, marks
        self.store_glyph(&e.name, ix, y, 40.0, e.supporters);
        let stars = self.stars_of(ctx, it.kind, &e.id);
        let star_w = stars.map_or(0.0, |(_, n)| self.store_star_w(n, false, false));
        let marks_w = 28.0 + if stars.is_some() { 8.0 + star_w } else { 0.0 };
        let tx = ix + 40.0 + 12.0;
        let title_w = (ix + iw - marks_w - 12.0 - tx).max(40.0);
        self.p.text(&e.name, tx, y, title_w, &ts(16.0, 600, self.c.strong, 20.0), false);
        if let Some(slug) = self.store_byline(ctx, &e, &rel.version, tx, y + 22.0, title_w, false, &mut inner) {
            out = Some(Click::Author(slug));
        }
        let mut title_h = 38.0;
        if let Some(rating) = self.rating_of(ctx, it.kind, &e.id) {
            self.store_rating_mini(rating, tx, y + 40.0);
            title_h += 18.0;
        }
        let mut mx = ix + iw - marks_w;
        inner.push(Rect::new(mx, y, 28.0, 28.0));
        let wished = self.store_wished(it.kind, &e.id);
        if self.store_wish(&format!("{key}:wish"), wished, false, mx, y) {
            self.store_toggle_wish(ctx, it.kind, &e.id);
        }
        mx += 28.0 + 8.0;
        if let Some((mine, n)) = stars {
            inner.push(Rect::new(mx, y, star_w, 28.0));
            if self.store_star(&format!("{key}:star"), mine, n, false, mx, y) {
                self.store_toggle_star(it.kind, &e.id, mine, n);
            }
        }
        y += (title_h as f32).max(40.0);

        if !e.description.is_empty() {
            y += 8.0;
            let (_, dh) = self.p.text_lines(&e.description, ix, y, iw, &ts(14.0, 400, self.c.subtle, 18.0), 2);
            y += dh.min(36.0);
        }
        let tags = self.store_tags(ctx, it, pinned.contains(&e.id));
        if !tags.is_empty() {
            self.store_lay_tags(&tags, Some((ix, y + 8.0)), iw);
        }

        // Foot, at the card's bottom
        let fy = r.bottom() - 12.0 - 34.0 - 8.0 - 1.0;
        self.p.fill(Rect::new(ix, fy, iw, 1.0), 0.0, self.c.divider);
        let by = fy + 1.0 + 8.0;
        let buttons_w = self.store_buttons(ctx, it, ix + iw, by, &mut inner);
        self.p.clip(Rect::new(ix, by, (iw - buttons_w - 8.0).max(0.0), 34.0));
        self.store_item_status(ctx, it, true, ix, by + 9.0, iw - buttons_w - 8.0);
        self.p.unclip();

        if resp.clicked && out.is_none() && !inner.iter().any(|ir| ir.contains(self.press_at.0, self.press_at.1)) {
            out = Some(Click::Open(e.id.clone()));
        }
        out
    }

    /// "v1.2.0 · By Aurologic ✓": verified authors open their page. Returns an author clicked.
    #[allow(clippy::too_many_arguments)]
    fn store_byline(&mut self, ctx: &Ctx, e: &Entry, version: &str, x: f32, y: f32, w: f32, large: bool, inner: &mut Vec<Rect>) -> Option<String> {
        let (size, line, colour) = if large { (14.0, 18.0, self.c.subtle) } else { (12.0, 16.0, self.c.muted) };
        let s = ts(size, 400, colour, line);
        let prefix = if version.is_empty() { "By ".to_string() } else { format!("v{version} \u{b7} By ") };
        self.p.clip(Rect::new(x, y, w, line));
        let (pw, _) = self.p.text(&prefix, x, y, w, &s, false);
        let mut cx = x + pw;
        let mut out = None;
        let official = e.official();
        let check = if large { 14.0 } else { 12.0 };
        for (i, name) in e.authors.iter().enumerate() {
            if i > 0 {
                let (cw, _) = self.p.text(", ", cx, y, w, &s, false);
                cx += cw;
            }
            let evi = official && i == 0;
            let slug = if evi { Some("evi".to_string()) } else { e.author_ids.get(i).cloned() };
            let profile = slug.as_ref().and_then(|s| ctx.authors.get(s)).filter(|a| a.verified).cloned();
            match profile {
                Some(a) => {
                    let nw = self.p.measure(&a.name, &s);
                    let r = Rect::new(cx, y, nw + 4.0 + check, line);
                    let resp = self.hit(r);
                    inner.push(r);
                    self.p.text(&a.name, cx, y, nw + 1.0, &s, false);
                    if resp.hover {
                        self.p.fill(Rect::new(cx, y + line - 2.0, nw, 1.0), 0.0, colour);
                    }
                    self.icon("circleCheck", cx + nw + 4.0, y + (line - check) / 2.0 + 1.0, check, Colour::hex(BRAND_TEXT));
                    cx += nw + 4.0 + check;
                    if resp.clicked {
                        out = Some(a.slug.clone());
                    }
                }
                None if evi => {
                    let (nw, _) = self.p.text("Evi", cx, y, w, &s, false);
                    self.icon("circleCheck", cx + nw + 4.0, y + (line - check) / 2.0 + 1.0, check, Colour::hex(BRAND_TEXT));
                    cx += nw + 4.0 + check;
                }
                None => {
                    let (nw, _) = self.p.text(name, cx, y, w, &s, false);
                    cx += nw;
                }
            }
        }
        self.p.unclip();
        out
    }

    fn store_star_w(&self, count: u64, mine: bool, large: bool) -> f32 {
        if large {
            let label = format!("{} \u{b7} {count}", if mine { "Starred" } else { "Star" });
            2.0 + 24.0 + 18.0 + 4.0 + self.p.measure(&label, &ts(14.0, 600, self.c.strong, 18.0)).ceil()
        } else {
            2.0 + 16.0 + 14.0 + 4.0 + self.p.measure(&count.to_string(), &ts(13.0, 600, self.c.strong, 16.0)).ceil()
        }
    }

    /// GitHub-style star: one per install
    fn store_star(&mut self, id: &str, mine: bool, count: u64, large: bool, x: f32, y: f32) -> bool {
        let w = self.store_star_w(count, mine, large);
        let h = if large { 32.0 } else { 28.0 };
        let r = Rect::new(x, y, w, h);
        let resp = self.hit(r);
        let hover = self.ease(&format!("{id}:h"), resp.hover as u8 as f32, 0.15);
        if hover > 0.0 {
            self.p.fill(r, if large { 8.0 } else { 14.0 }, self.c.hover.alpha(hover));
        }
        self.p.stroke(r, if large { 8.0 } else { 14.0 }, 1.0, self.c.control);
        let fg = if mine { self.c.strong } else { self.c.interactive_hover.mix(self.c.interactive, hover) };
        let isz = if large { 18.0 } else { 14.0 };
        let px = if large { 13.0 } else { 9.0 };
        self.icon("star", x + px, y + (h - isz) / 2.0, isz, if mine { Colour::hex(GOLD) } else { fg });
        let label = if large { format!("{} \u{b7} {count}", if mine { "Starred" } else { "Star" }) } else { count.to_string() };
        let s = if large { ts(14.0, 600, fg, 18.0) } else { ts(13.0, 600, fg, 16.0) };
        self.p.text(&label, x + px + isz + 4.0, y + (h - s.line) / 2.0, w, &s, false);
        resp.clicked
    }

    fn store_wish_w(&self, wished: bool, large: bool) -> f32 {
        if large {
            2.0 + 24.0 + 18.0 + 6.0 + self.p.measure(if wished { "On your wishlist" } else { "Wishlist" }, &ts(14.0, 600, self.c.strong, 18.0)).ceil()
        } else {
            28.0
        }
    }

    /// The heart: you hear in the inbox when it updates, gets a beta or works again
    fn store_wish(&mut self, id: &str, wished: bool, large: bool, x: f32, y: f32) -> bool {
        let w = self.store_wish_w(wished, large);
        let h = if large { 32.0 } else { 28.0 };
        let r = Rect::new(x, y, w, h);
        let resp = self.hit(r);
        let hover = self.ease(&format!("{id}:h"), resp.hover as u8 as f32, 0.15);
        let press = self.ease(&format!("{id}:p"), resp.down as u8 as f32, 0.15);
        let radius = if large { 8.0 } else { 14.0 };
        if hover > 0.0 {
            self.p.fill(r, radius, self.c.hover.alpha(hover));
        }
        self.p.stroke(r, radius, 1.0, self.c.control);
        let fg = if wished { self.c.strong } else { self.c.interactive_hover.mix(self.c.interactive, hover) };
        let isz = (if large { 18.0 } else { 14.0 }) * (1.0 - 0.04 * press);
        let ix = if large { x + 13.0 } else { x + (w - isz) / 2.0 };
        self.icon("heart", ix, y + (h - isz) / 2.0, isz, if wished { Colour::hex(PINK) } else { fg });
        if large {
            self.p.text(if wished { "On your wishlist" } else { "Wishlist" }, x + 13.0 + 18.0 + 6.0, y + 7.0, w, &ts(14.0, 600, fg, 18.0), false);
        }
        resp.clicked
    }

    /// The item's state in a word or two (cards) or a sentence (its page)
    fn store_item_status(&self, ctx: &Ctx, it: &Item, short: bool, x: f32, y: f32, w: f32) {
        let e = &ctx.reg.list(it.kind)[it.idx];
        let rel = e.eff(&ctx.betas).0;
        let have = it.installed.as_ref().and_then(|i| i.version.clone());
        let (tone, text, quiet) = match &it.op {
            Some(Op::Busy(l)) => (Tone::Muted, l.clone(), false),
            Some(Op::Done(m)) => (Tone::Success, m.clone(), false),
            Some(Op::Error(m)) => (Tone::Danger, m.clone(), false),
            None => match it.action {
                Action::Installed => (Tone::Success, match (&have, short) {
                    (Some(v), false) => format!("Installed v{v}"),
                    _ => "Installed".into(),
                }, true),
                Action::Update => (
                    Tone::Warning,
                    if short { format!("v{} \u{2192} v{}", have.unwrap_or_default(), rel.version) } else { format!("Update available, you have v{}", have.unwrap_or_default()) },
                    false,
                ),
                Action::Local => (
                    Tone::Success,
                    match (&have, short) {
                        (_, true) => "Installed".into(),
                        (Some(v), false) => format!("Installed outside the store, v{v}"),
                        (None, false) => "Installed outside the store".into(),
                    },
                    true,
                ),
                Action::Incompatible => (Tone::Danger, format!("Needs Evi {} or newer", rel.min_evi.clone().unwrap_or_default()), false),
                Action::Pulled => (
                    Tone::Danger,
                    match (&have, short) {
                        (_, true) => "Pulled".into(),
                        (Some(v), false) => format!("Pulled by Evi, you have v{v}"),
                        (None, false) => "Pulled by Evi".into(),
                    },
                    false,
                ),
                Action::Install => return,
            },
        };
        self.store_status(tone, &text, quiet, x, y, w);
    }

    /// Uninstall, Remove, Install or Update, right-aligned to end at `right`. Returns their width.
    fn store_buttons(&mut self, ctx: &Ctx, it: &Item, right: f32, y: f32, inner: &mut Vec<Rect>) -> f32 {
        let id = ctx.reg.list(it.kind)[it.idx].id.clone();
        let busy = matches!(it.op, Some(Op::Busy(_)));
        let from_store = it.installed.as_ref().is_some_and(|i| i.from_store);
        // (label, icon, accent, disabled, what it does: 1 remove, 2 install)
        let mut list: Vec<(&str, Option<&str>, bool, bool, u8)> = Vec::new();
        if from_store {
            list.push(("Uninstall", None, false, busy, 1));
        }
        if !from_store && it.kind == Kind::Plugin && it.action == Action::Local {
            list.push(("Remove", None, false, busy, 1));
        }
        match it.action {
            Action::Install if it.locked => list.push(("For supporters", None, false, true, 0)),
            Action::Install => list.push(("Install", Some("download"), true, busy, 2)),
            Action::Update => list.push(("Update", Some("download"), true, busy, 2)),
            _ => {}
        }
        let widths: Vec<f32> = list.iter().map(|b| self.button_w(b.0, b.1)).collect();
        let total = widths.iter().sum::<f32>() + 8.0 * list.len().saturating_sub(1) as f32;
        let mut bx = right - total;
        for (k, b) in list.iter().enumerate() {
            inner.push(Rect::new(bx, y, widths[k], 34.0));
            if self.button(&format!("store-btn-{}-{id}-{}", it.kind.key(), b.0), b.0, b.1, bx, y, b.2, b.3) {
                match b.4 {
                    1 => self.store_ask_uninstall(ctx, it.kind, &id, from_store),
                    2 => self.store_ask_install(ctx, it.kind, &id),
                    _ => {}
                }
            }
            bx += widths[k] + 8.0;
        }
        total
    }

    // ---- update all -----------------------------------------------------------------------------------

    /// Evi's UpdateAll: what has an update, what changed in each, and one question for the ones that need one
    fn store_update_all(&mut self, ctx: &Ctx, kind: Kind, items: &[Item], x: f32, y: f32, w: f32) -> f32 {
        let (running, result) = UPDATE_ALL.lock().unwrap()[kind_index(kind)].clone();
        let list = ctx.reg.list(kind);
        let updates: Vec<&Item> = items.iter().filter(|i| i.action == Action::Update).collect();
        let mut cy = y;
        if let Some((msg, failed)) = &result {
            let r = Rect::new(x, cy, w, 50.0);
            let c = if *failed { self.c.critical } else { self.c.positive };
            self.p.fill(r, 8.0, if *failed { c.alpha(0.08) } else { self.c.group });
            self.p.stroke(r, 8.0, 1.0, if *failed { c.alpha(0.45) } else { self.c.border_group });
            self.icon(if *failed { "circleError" } else { "circleCheck" }, x + 16.0, cy + 15.0, 20.0, c);
            self.p.text(msg, x + 48.0, cy + 16.0, w - 64.0, &ts(14.0, 400, self.c.default, 18.0), false);
            cy += 50.0 + 16.0;
        }
        if updates.is_empty() {
            return if result.is_some() { cy - 16.0 - y } else { 0.0 };
        }
        let native: Vec<&Item> = updates.iter().copied().filter(|i| list[i.idx].eff(&ctx.betas).0.native).collect();
        let more: Vec<&Item> = updates.iter().copied().filter(|i| !list[i.idx].eff(&ctx.betas).0.native && i.growth.is_some()).collect();
        let asking = self.tabs.store.mem(kind).asking_all;

        // Measure first, then draw the box behind
        let ix = x + 16.0;
        let iw = w - 32.0;
        let notes_s = ts(14.0, 400, self.c.subtle, 20.0);
        let mut rows = Vec::new();
        for it in &updates {
            let e = &list[it.idx];
            let rel = e.eff(&ctx.betas).0;
            let have = it.installed.as_ref().and_then(|i| i.version.clone()).unwrap_or_default();
            let entries = entries_between(&e.changelog(&ctx.betas), &have, &rel.version);
            let multi = entries.len() > 1;
            let notes: Vec<(String, String)> = entries.iter().flat_map(|(v, n)| n.iter().map(move |n| (v.clone(), n.clone()))).collect();
            let expanded = self.tabs.store.mem(kind).expanded.contains(&e.id);
            let shown = if expanded { notes.len() } else { notes.len().min(NOTES_SHOWN) };
            let mut h = 32.0;
            if notes.is_empty() {
                h += 6.0 + 18.0;
            } else {
                h += 6.0;
                for (k, (_, n)) in notes.iter().take(shown).enumerate() {
                    h += self.p.layout(n, &notes_s, iw - 18.0 - if multi { 50.0 } else { 0.0 }, true).2 + if k > 0 { 4.0 } else { 0.0 };
                }
            }
            if notes.len() > NOTES_SHOWN {
                h += 6.0 + 18.0;
            }
            rows.push((it, notes, shown, multi, expanded, h + 20.0));
        }
        let ask_h = if asking { self.store_ask_all_h(&native, &more, list, iw) + 12.0 } else { 0.0 };
        let box_h = 12.0 + 34.0 + 12.0 + rows.iter().map(|r| r.5).sum::<f32>() + ask_h + 12.0 - 10.0;
        let r = Rect::new(x, cy, w, box_h);
        self.p.fill(r, 12.0, self.c.group);
        self.p.stroke(r, 12.0, 1.0, self.c.border_group);
        let mut ry = cy + 12.0;
        self.icon("download", ix, ry + 7.0, 20.0, self.c.positive);
        let n = updates.len() as u64;
        self.p.text(&plural(n, "{count} update available", "{count} updates available"), ix + 32.0, ry + 7.0, iw - 200.0, &ts(16.0, 600, self.c.strong, 20.0), false);
        let label = if running { "Updating\u{2026}" } else { "Update all" };
        let bw = self.button_w(label, None);
        if self.button(&format!("store-update-all-{}", kind.key()), label, None, ix + iw - bw, ry, true, running || asking) {
            if native.is_empty() && more.is_empty() {
                self.store_run_update_all(ctx, kind, false);
            } else {
                self.tabs.store.mem(kind).asking_all = true;
            }
        }
        ry += 34.0 + 12.0;
        let mut install = None;
        let mut toggle = None;
        for (k, (it, notes, shown, multi, expanded, h)) in rows.iter().enumerate() {
            self.p.fill(Rect::new(ix, ry, iw, 1.0), 0.0, self.c.border_group);
            let e = &list[it.idx];
            let rel = e.eff(&ctx.betas).0;
            let have = it.installed.as_ref().and_then(|i| i.version.clone()).unwrap_or_default();
            let top = ry + 10.0;
            if top < self.view.bottom() && top + h > self.view.y {
                let (nw, _) = self.p.text(&e.name, ix, top + 7.0, iw * 0.5, &ts(14.0, 600, self.c.strong, 18.0), false);
                let (vw, _) = self.p.text(&format!("{have} \u{2192} {}", rel.version), ix + nw + 8.0, top + 8.0, 200.0, &ts(12.0, 400, self.c.subtle, 16.0).mono(), false);
                let mut bx = ix + nw + 8.0 + vw + 8.0;
                if rel.native {
                    bx += self.badge("Native", bx, top + 8.0, true) + 8.0;
                } else if it.growth.is_some() {
                    bx += self.badge("Asks for more", bx, top + 8.0, true) + 8.0;
                }
                let _ = bx;
                // Full access and asking for more go through Update all, which asks first
                if !rel.native && it.growth.is_none() {
                    let busy = matches!(it.op, Some(Op::Busy(_)));
                    let l = if busy { "Updating\u{2026}" } else { "Update" };
                    let w2 = self.store_small_button_w(l);
                    if self.store_small_button(&format!("store-upd-{}-{}", kind.key(), e.id), l, ix + iw - w2, top, busy) {
                        install = Some(e.id.clone());
                    }
                }
                let mut ny = top + 32.0 + 6.0;
                if notes.is_empty() {
                    self.p.text("No release notes for this version.", ix, ny, iw, &ts(14.0, 400, self.c.muted, 18.0), false);
                } else {
                    for (k2, (v, note)) in notes.iter().take(*shown).enumerate() {
                        if k2 > 0 {
                            ny += 4.0;
                        }
                        self.p.circle(ix + 7.0, ny + 10.0, 2.0, self.c.subtle);
                        let mut nx = ix + 18.0;
                        if *multi {
                            self.p.text(v, nx, ny + 2.0, 44.0, &ts(12.0, 400, self.c.muted, 16.0).mono(), false);
                            nx += 50.0;
                        }
                        let (_, th) = self.p.text(note, nx, ny, ix + iw - nx, &notes_s, true);
                        ny += th;
                    }
                    if notes.len() > NOTES_SHOWN {
                        let l = if *expanded { "Show less".to_string() } else { format!("Show {} more", notes.len() - NOTES_SHOWN) };
                        if self.store_text_button(&l, ix, ny + 6.0, 14.0, Colour::hex(LINK)) {
                            toggle = Some(e.id.clone());
                        }
                    }
                }
            }
            let _ = k;
            ry += h;
        }
        if asking {
            ry += 2.0;
            match self.store_ask_all(&native, &more, &updates, list, ix, ry, iw) {
                Some(true) => self.store_run_update_all(ctx, kind, true),
                Some(false) => self.store_run_update_all(ctx, kind, false),
                None => {}
            }
        }
        if let Some(id) = install {
            self.store_ask_install(ctx, kind, &id);
        }
        if let Some(id) = toggle {
            let m = self.tabs.store.mem(kind);
            if !m.expanded.remove(&id) {
                m.expanded.insert(id);
            }
        }
        cy + box_h - y
    }

    fn store_ask_all_lines(&self, native: &[&Item], more: &[&Item], list: &[Entry]) -> Vec<String> {
        let names = |v: &[&Item]| v.iter().map(|i| list[i.idx].name.clone()).collect::<Vec<_>>().join(", ");
        let mut out = Vec::new();
        if !native.is_empty() {
            out.push(format!("{} {} with full access to your computer", names(native), if native.len() == 1 { "runs" } else { "run" }));
        }
        if !more.is_empty() {
            out.push(if more.len() == 1 { format!("{} asks for more than the version you have", names(more)) } else { format!("{} ask for more than the versions you have", names(more)) });
        }
        out
    }

    fn store_ask_all_h(&self, native: &[&Item], more: &[&Item], list: &[Entry], w: f32) -> f32 {
        let t = ts(14.0, 600, self.c.strong, 18.0);
        let lines = self.store_ask_all_lines(native, more, list);
        let mut h = 16.0;
        for l in &lines {
            h += self.p.layout(l, &t, w - 32.0 - 28.0, true).2.max(20.0) + 8.0;
        }
        h + 18.0 + 8.0 + 34.0 + 16.0
    }

    /// The question Update all asks first (dl-store-confirm): Some(true) all, Some(false) only the others
    #[allow(clippy::too_many_arguments)]
    fn store_ask_all(&mut self, native: &[&Item], more: &[&Item], updates: &[&Item], list: &[Entry], x: f32, y: f32, w: f32) -> Option<bool> {
        let h = self.store_ask_all_h(native, more, list, w);
        let r = Rect::new(x, y, w, h);
        self.p.fill(r, 8.0, self.c.warning.alpha(0.08));
        self.p.stroke(r, 8.0, 1.0, self.c.warning.alpha(0.45));
        let mut cy = y + 16.0;
        let t = ts(14.0, 600, self.c.strong, 18.0);
        for l in self.store_ask_all_lines(native, more, list) {
            self.icon("info", x + 16.0, cy, 20.0, self.c.warning);
            let (_, th) = self.p.text(&l, x + 16.0 + 28.0, cy + 1.0, w - 32.0 - 28.0, &t, true);
            cy += th.max(20.0) + 8.0;
        }
        let n = native.len() + more.len();
        let hint = if n == 1 {
            "A new version may do more than the one you agreed to. Update it too, or only the rest?"
        } else {
            "A new version may do more than the one you agreed to. Update them too, or only the rest?"
        };
        self.p.text(hint, x + 16.0, cy, w - 32.0, &ts(14.0, 400, self.c.muted, 18.0), false);
        cy += 18.0 + 8.0;
        let mut bx = x + 16.0;
        let all = if native.is_empty() { "Update all and allow" } else { "Update all, including full access" };
        let mut out = None;
        if self.button("store-ask-all-yes", all, None, bx, cy, true, false) {
            out = Some(true);
        }
        bx += self.button_w(all, None) + 8.0;
        if updates.len() > n {
            if self.button("store-ask-all-others", "Only the others", None, bx, cy, false, false) {
                out = Some(false);
            }
            bx += self.button_w("Only the others", None) + 8.0;
        }
        if self.button("store-ask-all-cancel", "Cancel", None, bx, cy, false, false) {
            for m in [&mut self.tabs.store.plugins, &mut self.tabs.store.themes] {
                m.asking_all = false;
            }
        }
        out
    }

    fn store_small_button_w(&self, label: &str) -> f32 {
        2.0 + 16.0 + self.p.measure(label, &ts(14.0, 500, self.c.strong, 18.0)).ceil()
    }

    /// Evi's small Button (32 tall)
    fn store_small_button(&mut self, id: &str, label: &str, x: f32, y: f32, disabled: bool) -> bool {
        let w = self.store_small_button_w(label);
        let r = Rect::new(x, y, w, 32.0);
        let resp = if disabled { Default::default() } else { self.hit(r) };
        let hover = self.ease(&format!("{id}:h"), resp.hover as u8 as f32, 0.15);
        let a = if disabled { 0.5 } else { 1.0 };
        self.p.fill(r, 8.0, self.c.hover.mix(self.c.emphasis, hover).alpha(a));
        self.p.stroke(r, 8.0, 1.0, self.c.control.alpha(a));
        self.p.text(label, x + 9.0, y + 7.0, w, &ts(14.0, 500, self.c.strong.alpha(a), 18.0), false);
        resp.clicked
    }

    /// Every update, one after another on a thread (renderer/store.ts updateAll)
    fn store_run_update_all(&mut self, ctx: &Ctx, kind: Kind, include_asking: bool) {
        self.tabs.store.mem(kind).asking_all = false;
        if self.data.read_only {
            return;
        }
        let ki = kind_index(kind);
        {
            let mut g = UPDATE_ALL.lock().unwrap();
            if g[ki].0 {
                return;
            }
            g[ki] = (true, None);
        }
        let items = self.store_items(ctx, kind);
        let list = ctx.reg.list(kind);
        let jobs: Vec<(String, String, Release)> = items
            .iter()
            .filter(|i| i.action == Action::Update)
            .filter(|i| include_asking || (!list[i.idx].eff(&ctx.betas).0.native && i.growth.is_none()))
            .map(|i| (list[i.idx].id.clone(), list[i.idx].name.clone(), list[i.idx].eff(&ctx.betas).0.clone()))
            .collect();
        let url = ctx.reg.url.clone();
        std::thread::spawn(move || {
            let (mut updated, mut failed) = (0u64, Vec::new());
            for (id, name, rel) in jobs {
                if matches!(get_op(&op_key(kind, &id)), Some(Op::Busy(_))) {
                    continue;
                }
                set_op(&op_key(kind, &id), Op::Busy("Starting\u{2026}".into()), After::Nothing);
                if run_install(kind, id, rel, url.clone()) {
                    updated += 1;
                } else {
                    failed.push(name);
                }
            }
            let msg = if failed.is_empty() {
                match kind {
                    Kind::Plugin => plural(updated, "Updated {count} plugin", "Updated {count} plugins"),
                    Kind::Theme => plural(updated, "Updated {count} theme", "Updated {count} themes"),
                }
            } else {
                format!("Updated {updated}, {} failed: {}", failed.len(), failed.join(", "))
            };
            UPDATE_ALL.lock().unwrap()[kind_index(kind)] = (false, Some((msg, !failed.is_empty())));
            crate::render::wake();
        });
    }

    // ---- store settings --------------------------------------------------------------------------

    /// Auto-update and the reporting switches, folded away under the listing
    fn store_settings(&mut self, kind: Kind, registry: &str, x: f32, y: f32, w: f32) -> f32 {
        let open = self.tabs.store.mem(kind).settings_open;
        let dr = Rect::new(x, y, 140.0, 26.0);
        let resp = self.hit(dr);
        let turn = self.ease(&format!("store-settings-{}:turn", kind.key()), open as u8 as f32, 0.2);
        let c = if resp.hover { self.c.default } else { self.c.subtle };
        self.icon_turned("chevronRight", x, y + 5.0, 16.0, c, turn * 0.5);
        self.p.text("Store settings", x + 22.0, y + 4.0, 200.0, &ts(14.0, 600, c, 18.0), false);
        if resp.clicked {
            self.tabs.store.mem(kind).settings_open = !open;
        }
        let mut cy = y + 26.0;
        // Opens like Evi's Collapse: the rows fade in as the section grows
        let t = self.ease(&format!("store-settings-{}:open", kind.key()), open as u8 as f32, 0.2);
        if t < 0.01 {
            return cy;
        }
        cy += 8.0;
        let auto = "Installs plugin and theme updates in the background and tells you what changed. Plugins with full access to your computer still wait for your OK.";
        let health = "Tells evi.rest when a store plugin can\u{2019}t find parts of Discord. Only the plugin, its version, Discord\u{2019}s build and what failed in it (for its author) are sent.";
        let crash = "Shows the whole report before Send to author sends it to the plugin\u{2019}s author.";
        let usage = "Once a day, tells evi.rest which store plugins you have and which are on: their ids and versions, and Evi's version. Nothing about you or your messages. Authors see the totals.";
        // (key, label, hint, on, inverted)
        let mut rows: Vec<(&str, &str, &str, bool, bool)> = vec![("autoUpdate", "Update automatically", auto, self.data.flag("autoUpdate", false), false)];
        if kind == Kind::Plugin {
            rows.push(("healthReports", "Help spot broken plugins", health, self.data.flag("healthReports", true), false));
            rows.push(("crashReportConsent", "Ask before sending a crash report", crash, !self.data.flag("crashReportConsent", false), true));
            rows.push(("shareUsage", "Share anonymous usage", usage, self.data.flag("shareUsage", true), false));
        }
        let iw = w - 32.0;
        let heights: Vec<f32> = rows
            .iter()
            .map(|r| 20.0 + 4.0 + self.p.layout(r.2, &ts(14.0, 400, self.c.subtle, 18.0), iw - 56.0, true).2 + 24.0)
            .collect();
        let list_h: f32 = heights.iter().sum();
        let full_h = list_h + 12.0 + 40.0;
        self.p.clip(Rect::new(x - 4.0, cy, w + 8.0, full_h * t + 4.0));
        let lr = Rect::new(x, cy, w, list_h);
        self.p.fill(lr, 12.0, self.c.group.alpha(t));
        self.p.stroke(lr, 12.0, 1.0, self.c.border_group.alpha(t));
        let mut ry = cy;
        let mut flip = None;
        for (k, r) in rows.iter().enumerate() {
            if k > 0 {
                self.p.fill(Rect::new(x + 16.0, ry, iw, 1.0), 0.0, self.c.divider);
            }
            let (_, toggled) = self.store_switch_row(&format!("store-set-{}", r.0), r.1, r.2, r.3, x + 16.0, ry + 12.0, iw);
            if toggled {
                flip = Some((r.0, !r.3, r.4));
            }
            ry += heights[k];
        }
        let hint = format!(
            "Everything comes from {registry} and is checked against the registry\u{2019}s sha256 before it\u{2019}s installed. To use another registry, set registryUrl in store.json in your data folder."
        );
        let (_, hh) = self.p.text(&hint, x, ry + 12.0, w, &ts(14.0, 400, self.c.muted, 18.0), true);
        self.p.unclip();
        if let Some((key, on, inverted)) = flip {
            if !self.data.read_only {
                self.data.set_flag(key, if inverted { !on } else { on });
                self.data.save();
            }
        }
        cy + (list_h + 12.0 + hh) * t
    }
}

// ---- an item's page -----------------------------------------------------------------------------------

/// A plugin's page on evi.rest (shared/reviews.ts parsePluginPage), as the page draws it
struct PluginPage {
    rating: (f64, u64, [u64; 5]),
    /// (user id, name, avatar, rating, body, version, updated at)
    reviews: Vec<(String, String, Option<String>, u8, String, String, f64)>,
    mine: Option<(u8, String, bool)>,
    related: Vec<String>,
    /// (kind, text, since)
    issues: Vec<(String, String, Option<f64>)>,
    note: Option<(String, String)>,
    sunset: Option<(String, f64, Option<String>)>,
    installs: Option<u64>,
}

fn parse_page(p: &Value) -> PluginPage {
    let num = |v: Option<&Value>| v.and_then(|v| v.as_f64());
    let text = |v: Option<&Value>, max: usize| v.and_then(|v| v.as_str()).map(|s| s.chars().take(max).collect::<String>()).unwrap_or_default();
    let r = p.get("rating");
    let mut counts = [0u64; 5];
    if let Some(c) = r.and_then(|r| r.get("counts")).and_then(|c| c.as_array()).filter(|c| c.len() == 5) {
        for (i, v) in c.iter().enumerate() {
            counts[i] = v.as_u64().unwrap_or(0);
        }
    }
    let review = |v: &Value| -> Option<(String, String, Option<String>, u8, String, String, f64)> {
        let user = v.get("user")?;
        let id = user.get("id")?.as_str()?.to_string();
        if !(5..=25).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let rating = v.get("rating")?.as_f64()?.round();
        if !(1.0..=5.0).contains(&rating) {
            return None;
        }
        let avatar = user.get("avatar").and_then(|a| a.as_str()).filter(|a| a.len() <= 34 && a.trim_start_matches("a_").len() == 32 && a.trim_start_matches("a_").bytes().all(|b| b.is_ascii_hexdigit())).map(String::from);
        let name = Some(text(user.get("name"), 80)).filter(|n| !n.is_empty()).unwrap_or_else(|| "Someone".into());
        Some((id, name, avatar, rating as u8, text(v.get("body"), 2000), text(v.get("version"), 64), num(v.get("updatedAt")).unwrap_or(0.0)))
    };
    let mine = p.get("mine").and_then(|m| review(m).map(|r| (r.3, r.4, m.get("hidden").and_then(|h| h.as_bool()).unwrap_or(false))));
    let mine_id = p.get("mine").and_then(|m| m.get("user")).and_then(|u| u.get("id")).and_then(|v| v.as_str()).map(String::from);
    let reviews = p.get("reviews").and_then(|r| r.as_array()).map_or(Vec::new(), |a| a.iter().filter_map(review).filter(|r| Some(&r.0) != mine_id.as_ref()).take(50).collect());
    let issues = p
        .get("issues")
        .and_then(|i| i.as_array())
        .map_or(Vec::new(), |a| {
            a.iter()
                .filter(|i| i.get("sunset").and_then(|s| s.as_bool()) != Some(true))
                .filter_map(|i| {
                    let kind = i.get("kind")?.as_str()?;
                    ["broken", "status", "hotfix", "pulled"].contains(&kind).then(|| (kind.to_string(), text(i.get("text"), 500), num(i.get("since"))))
                })
                .take(5)
                .collect()
        });
    let note = p.get("note").and_then(|n| Some((n.get("version")?.as_str()?.chars().take(64).collect(), n.get("text")?.as_str()?.chars().take(500).collect())));
    let sunset = p.get("sunset").and_then(|s| {
        let note = s.get("note")?.as_str().filter(|n| !n.is_empty())?.to_string();
        Some((note, s.get("since")?.as_f64()?, s.get("setBy").and_then(|v| v.as_str()).map(String::from)))
    });
    PluginPage {
        rating: (num(r.and_then(|r| r.get("average"))).unwrap_or(0.0).clamp(0.0, 5.0), r.and_then(|r| r.get("count")).and_then(|c| c.as_u64()).unwrap_or(0), counts),
        reviews,
        mine,
        related: strs(p.get("related")).into_iter().filter(|id| is_id(id)).take(6).collect(),
        issues,
        note,
        sunset,
        installs: p.get("installs").and_then(|v| v.as_u64()),
    }
}

impl Ui {
    /// Evi's callout (dl-store-access and friends): an icon, a title, a line or two, who and when
    #[allow(clippy::too_many_arguments)]
    fn store_callout(&mut self, icon: &str, tint: Option<Colour>, icon_c: Colour, title: &str, body: &str, body_md: bool, foot: &str, x: f32, y: f32, w: f32) -> f32 {
        let tw = (w - 32.0 - 32.0).max(40.0);
        let body_s = if body_md { ts(16.0, 400, self.c.default, 20.0) } else { ts(14.0, 400, self.c.subtle, 18.0) };
        let title_s = ts(16.0, 600, self.c.strong, 20.0);
        let th = self.p.layout(title, &title_s, tw, true).2;
        let bh = if body.is_empty() { 0.0 } else { 2.0 + self.p.layout(body, &body_s, tw, true).2 };
        let fh = if foot.is_empty() { 0.0 } else { 2.0 + 16.0 };
        let h = 12.0 + th + bh + fh + 12.0;
        let r = Rect::new(x, y, w, h);
        match tint {
            Some(c) => {
                self.p.fill(r, 12.0, c.alpha(0.08));
                self.p.stroke(r, 12.0, 1.0, c.alpha(0.45));
            }
            None => {
                self.p.fill(r, 12.0, self.c.group);
                self.p.stroke(r, 12.0, 1.0, self.c.border_group);
            }
        }
        self.icon(icon, x + 16.0, y + 13.0, 20.0, icon_c);
        let tx = x + 16.0 + 32.0;
        let mut cy = y + 12.0;
        self.p.text(title, tx, cy, tw, &title_s, true);
        cy += th;
        if !body.is_empty() {
            self.p.text(body, tx, cy + 2.0, tw, &body_s, true);
            cy += bh;
        }
        if !foot.is_empty() {
            self.p.text(foot, tx, cy + 2.0, tw, &ts(12.0, 400, self.c.muted, 16.0), false);
        }
        h
    }

    fn store_heading(&self, text: &str, x: f32, y: f32, w: f32) -> f32 {
        self.p.text(text, x, y, w, &ts(16.0, 600, self.c.strong, 20.0), false);
        20.0
    }

    fn store_detail(&mut self, ctx: &Ctx, kind: Kind, id: &str, x: f32, y: f32, w: f32) -> f32 {
        let items = self.store_items(ctx, kind);
        let list = ctx.reg.list(kind);
        let Some(it) = items.iter().find(|i| list[i.idx].id == id).cloned() else { return y };
        let e = list[it.idx].clone();
        let (rel, _) = e.eff(&ctx.betas);
        let rel = rel.clone();
        let page = if kind == Kind::Plugin {
            match api_get(&format!("/plugins/{id}/page")) {
                Fetch::Ready(v) => Some(Ok(parse_page(&v))),
                Fetch::Failed(e) => Some(Err(e)),
                Fetch::Loading => None,
            }
        } else {
            Some(Err(String::new()))
        };
        let pg = page.as_ref().and_then(|p| p.as_ref().ok());
        let gap = 24.0;
        let mut cy = y;

        // Back to the store, where the list was
        let back = if kind == Kind::Plugin { "Plugin Store" } else { "Theme Store" };
        if self.button(&format!("store-back-{}", kind.key()), back, Some("chevronLeft"), x, cy, false, false) {
            self.store_open(kind, View::List);
        }
        cy += 34.0 + gap;

        // Header: glyph, title with its labels, byline, status; marks and buttons
        let mut inner = Vec::new();
        let mut controls_w = 0.0;
        let stars = self.stars_of(ctx, kind, id);
        let wished = self.store_wished(kind, id);
        let buttons = self.store_detail_buttons(&it);
        let copied = self.tabs.store.copied.as_ref().is_some_and(|c| c.0 == id && c.1.elapsed() < Duration::from_secs(2));
        let copy_label = if copied { "Link copied" } else { "Copy link" };
        let mut widths = vec![self.store_wish_w(wished, true)];
        if let Some((mine, n)) = stars {
            widths.push(self.store_star_w(n, mine, true));
        }
        if kind == Kind::Plugin {
            widths.push(self.button_w(copy_label, Some("link")));
        }
        for b in &buttons {
            widths.push(self.button_w(b.0, b.1));
        }
        controls_w += widths.iter().sum::<f32>() + 8.0 * (widths.len() - 1) as f32;
        // The controls go under the title when the column is too narrow for both
        let title_min = 220.0;
        let side = w - 72.0 - 16.0 - controls_w - 16.0 >= title_min;
        let title_w = if side { w - 72.0 - 16.0 - controls_w - 16.0 } else { w - 72.0 - 16.0 };
        let tx = x + 72.0 + 16.0;
        let title_s = ts(24.0, 700, self.c.strong, 30.0);
        let name_w = self.p.measure(&e.name, &title_s).min(title_w);
        let mut tags: Vec<Tag> = Vec::new();
        if e.supporters {
            tags.push(Tag::Supporters);
        }
        if !e.official() {
            tags.push(Tag::Community);
        }
        if rel.native {
            tags.push(Tag::Badge("Native".into(), true));
        }
        if kind == Kind::Plugin && rel.perms.is_none() {
            tags.push(Tag::Badge("Doesn\u{2019}t declare its permissions".into(), false));
        }
        let tags_w = tags.iter().map(|t| self.store_tag_size(t).0 + 8.0).sum::<f32>();
        let tags_inline = name_w + 8.0 + tags_w <= title_w;
        let tags_h = if tags.is_empty() || tags_inline { 0.0 } else { 4.0 + self.store_lay_tags(&tags, None, title_w) };
        let title_h = 30.0 + tags_h + 4.0 + 18.0 + 4.0 + 16.0;
        let head_h = title_h.max(72.0);
        self.store_glyph(&e.name, x, cy + (head_h - 72.0) / 2.0, 72.0, e.supporters);
        let mut ty = cy + (head_h - title_h) / 2.0;
        self.p.text(&e.name, tx, ty, title_w, &title_s, false);
        if !tags.is_empty() {
            if tags_inline {
                let mut bx = tx + name_w + 8.0;
                for t in &tags {
                    let (tw, th) = self.store_tag_size(t);
                    self.store_draw_tag(t, bx, ty + (30.0 - th) / 2.0);
                    bx += tw + 8.0;
                }
            } else {
                self.store_lay_tags(&tags, Some((tx, ty + 34.0)), title_w);
            }
        }
        ty += 30.0 + tags_h + 4.0;
        let author = self.store_byline(ctx, &e, "", tx, ty, title_w, true, &mut inner);
        ty += 18.0 + 4.0;
        self.store_item_status(ctx, &it, false, tx, ty, title_w);
        cy += head_h;
        let (mut bx, by) = if side { (x + w - controls_w, y + 34.0 + gap + (head_h - 34.0) / 2.0) } else { (x, cy + 12.0) };
        if !side {
            cy += 12.0 + 34.0;
        }
        if self.store_wish(&format!("store-detail-wish-{id}"), wished, true, bx, by + 1.0) {
            self.store_toggle_wish(ctx, kind, id);
        }
        bx += widths[0] + 8.0;
        let mut wi = 1;
        if let Some((mine, n)) = stars {
            if self.store_star(&format!("store-detail-star-{id}"), mine, n, true, bx, by + 1.0) {
                self.store_toggle_star(kind, id, mine, n);
            }
            bx += widths[wi] + 8.0;
            wi += 1;
        }
        if kind == Kind::Plugin {
            if self.button(&format!("store-copy-{id}"), copy_label, Some("link"), bx, by, false, false) {
                write_clipboard(&format!("https://evi.rest/p/{id}"));
                self.tabs.store.copied = Some((id.to_string(), Instant::now()));
            }
            bx += widths[wi] + 8.0;
            wi += 1;
        }
        if copied {
            self.animating = true;
        }
        let from_store = it.installed.as_ref().is_some_and(|i| i.from_store);
        for b in &buttons {
            if self.button(&format!("store-detail-btn-{id}-{}", b.0), b.0, b.1, bx, by, b.2, b.3) {
                match b.4 {
                    1 => self.store_ask_uninstall(ctx, kind, id, from_store),
                    2 => self.store_ask_install(ctx, kind, id),
                    _ => {}
                }
            }
            bx += widths[wi] + 8.0;
            wi += 1;
        }
        if let Some(slug) = author {
            self.store_open_author(kind, slug);
        }
        cy += gap;

        // Going away, before anything else: someone about to install it should know
        let sunset = it.sunset.clone().or_else(|| pg.and_then(|p| p.sunset.clone()));
        if let Some((note, since, by)) = &sunset {
            let foot = [by.as_ref().map(|b| format!("Set by {b}")), (*since > 0.0).then(|| time_ago(*since))].into_iter().flatten().collect::<Vec<_>>().join(" \u{b7} ");
            cy += self.store_callout("clock", Some(self.c.warning), self.c.warning, "Deprecated soon", note, true, &foot, x, cy, w) + gap;
        }
        if e.supporters {
            cy += self.store_supporters_banner(it.locked, x, cy, w) + gap;
        }
        if !e.official() {
            let note = format!("Made by {}, not by Evi. Evi\u{2019}s team reviewed this version before it went into the store.", e.authors.join(", "));
            self.icon("info", x, cy + 1.0, 16.0, self.c.muted);
            let (_, h) = self.p.text(&note, x + 24.0, cy, w - 24.0, &ts(14.0, 400, self.c.subtle, 18.0), true);
            cy += h + gap;
        }
        if !e.description.is_empty() {
            let (_, h) = self.p.text(&e.description, x, cy, w.min(620.0), &ts(16.0, 400, self.c.default, 20.0), true);
            cy += h + gap;
        }
        if let Some((reason, at)) = &it.pulled {
            let foot = format!("It can\u{2019}t be installed \u{b7} {}", time_ago(*at));
            cy += self.store_callout("circleError", Some(self.c.critical), self.c.critical, &format!("Evi pulled v{} from every install", rel.version), reason, false, &foot, x, cy, w) + gap;
        }
        if let Some(h) = &it.health {
            let who = h.set_by.as_ref().map(|b| format!("Set by {b}")).or_else(|| (h.reports > 0).then(|| plural(h.reports, "{count} install reported it", "{count} installs reported it")));
            let foot = [who, (h.since > 0.0).then(|| time_ago(h.since))].into_iter().flatten().collect::<Vec<_>>().join(" \u{b7} ");
            cy += self.store_callout("warning", Some(self.c.warning), self.c.warning, h.label(), h.message.as_deref().unwrap_or(""), false, &foot, x, cy, w) + gap;
        }
        if let Some((version, text)) = pg.and_then(|p| p.note.clone()) {
            cy += self.store_callout("pencil", None, Colour::hex(BRAND_TEXT), "From the author", &text, false, &format!("About v{version}"), x, cy, w) + gap;
        }

        // What it looks like in use: a GIF's first frame or a picture (video can't play here)
        if let Some(url) = e.preview.clone().filter(|u| !u.to_lowercase().split('?').next().unwrap_or("").ends_with(".mp4") && !u.to_lowercase().split('?').next().unwrap_or("").ends_with(".webm")) {
            let pw = w.min(720.0);
            let r = Rect::new(x, cy, pw, pw * 9.0 / 16.0);
            match self.store_image(&url) {
                Some(None) => {}
                Some(Some((b, iw, ih))) => {
                    self.p.fill(r, 12.0, Colour::hex("#000000"));
                    self.store_draw_bitmap(&b, iw, ih, r, 12.0, false, true);
                    self.p.stroke(r, 12.0, 1.0, self.c.border_group);
                    cy += r.h + gap;
                }
                None => {
                    let a = self.store_pulse();
                    self.p.fill(r, 12.0, self.c.group.alpha(a));
                    self.p.stroke(r, 12.0, 1.0, self.c.border_group);
                    cy += r.h + gap;
                }
            }
        }
        if !e.screenshots.is_empty() {
            let cols = (((w + 12.0) / 252.0).floor() as usize).max(1);
            let sw = (w - 12.0 * (cols - 1) as f32) / cols as f32;
            let sh = sw * 10.0 / 16.0;
            let mut shown = 0;
            for url in &e.screenshots {
                let k = shown;
                let r = Rect::new(x + (k % cols) as f32 * (sw + 12.0), cy + (k / cols) as f32 * (sh + 12.0), sw, sh);
                let visible = r.bottom() >= self.view.y && r.y <= self.view.bottom();
                let img = if visible { self.store_image(url) } else { None };
                match img {
                    Some(None) => continue,
                    Some(Some((b, iw, ih))) => {
                        self.p.fill(r, 8.0, self.c.group);
                        self.store_draw_bitmap(&b, iw, ih, r, 8.0, false, false);
                        self.p.stroke(r, 8.0, 1.0, self.c.border_group);
                    }
                    None => {
                        let a = if visible { self.store_pulse() } else { 1.0 };
                        self.p.fill(r, 8.0, self.c.group.alpha(a));
                        self.p.stroke(r, 8.0, 1.0, self.c.border_group);
                    }
                }
                shown += 1;
            }
            if shown > 0 {
                cy += (shown.div_ceil(cols)) as f32 * (sh + 12.0) - 12.0 + gap;
            }
        }

        // Facts
        let have = it.installed.as_ref().and_then(|i| i.version.clone());
        let mut facts: Vec<(&str, String)> = vec![(
            "Version",
            match &have {
                Some(v) if *v != rel.version => format!("v{} (you have v{v})", rel.version),
                _ => format!("v{}", rel.version),
            },
        )];
        if let Some(u) = &rel.updated_at {
            facts.push(("Updated", format_ymd(u.get(..10).unwrap_or(u))));
        }
        if let Some(m) = &rel.min_evi {
            facts.push(("Needs", format!("Evi {m}+")));
        }
        if let Some(n) = pg.and_then(|p| p.installs) {
            facts.push(("Installs", thousands(n)));
        }
        if !e.tags.is_empty() {
            facts.push(("Categories", e.tags.iter().map(|t| tag_label(t)).collect::<Vec<_>>().join(", ")));
        }
        cy += self.store_facts(&facts, x, cy, w) + gap;

        // What it can access
        let (t, h) = match (rel.native, kind) {
            (true, _) => (
                "Full access to your computer",
                "Runs code in Discord\u{2019}s main process or changes how Discord starts. It can read and change your files, start programs and use your network.",
            ),
            (false, Kind::Theme) => ("Looks only", "A theme is a stylesheet: it changes how Discord looks and can\u{2019}t run code."),
            (false, Kind::Plugin) => ("Runs inside Discord only", "Runs in Discord\u{2019}s page like Discord\u{2019}s own code. It can see and change what Discord shows, but not your files."),
        };
        cy += self.store_callout(
            if rel.native { "warning" } else { "circleCheck" },
            rel.native.then_some(self.c.warning),
            if rel.native { self.c.warning } else { self.c.positive },
            t,
            h,
            false,
            "",
            x,
            cy,
            w,
        ) + gap;

        if kind == Kind::Plugin {
            if let Some(beta) = &e.beta {
                let on = ctx.betas.contains(id);
                let hint = format!("Version {} is out for testing. You get it before everyone else, rough edges and all.", beta.version);
                let hh = 20.0 + 4.0 + self.p.layout(&hint, &ts(14.0, 400, self.c.subtle, 18.0), w - 32.0 - 56.0, true).2;
                let r = Rect::new(x, cy, w, hh + 24.0);
                self.p.fill(r, 12.0, self.c.group);
                self.p.stroke(r, 12.0, 1.0, self.c.border_group);
                let (_, flipped) = self.store_switch_row(&format!("store-beta-{id}"), "Get beta versions", &hint, on, x + 16.0, cy + 12.0, w - 32.0);
                if flipped && !self.data.read_only {
                    let mut betas = strs(self.data.settings.get("pluginBetas"));
                    if on {
                        betas.retain(|b| b != id);
                    } else {
                        betas.push(id.to_string());
                    }
                    self.data.settings["pluginBetas"] = json!(betas);
                    self.data.save();
                    self.tabs.store.gen += 1;
                }
                cy += r.h + gap;
            }
            cy += self.store_permissions(&rel, x, cy, w) + gap;
            // Known issues: what evi.rest knows beyond the health and pull callouts
            let issues: Vec<(String, String, Option<f64>)> = pg.map(|p| p.issues.iter().filter(|i| (i.0 == "status" || i.0 == "hotfix") && it.health.is_none()).cloned().collect()).unwrap_or_default();
            if !issues.is_empty() {
                cy += self.store_heading("Known issues", x, cy, w) + 8.0;
                for (k, (kind_s, text, since)) in issues.iter().enumerate() {
                    if k > 0 {
                        cy += 6.0;
                    }
                    let tone = match kind_s.as_str() {
                        "hotfix" => Tone::Success,
                        "status" => Tone::Muted,
                        _ => Tone::Warning,
                    };
                    let line = match since {
                        Some(s) => format!("{text} \u{b7} {}", time_ago(*s)),
                        None => text.clone(),
                    };
                    let (icon, c) = match tone {
                        Tone::Success => ("circleCheck", self.c.positive),
                        Tone::Muted => ("clock", self.c.subtle),
                        _ => ("warning", self.c.warning),
                    };
                    self.icon(icon, x, cy + 3.0, 14.0, c);
                    let (_, th) = self.p.text(&line, x + 18.0, cy, w.min(620.0) - 18.0, &ts(14.0, 500, if matches!(tone, Tone::Muted) { self.c.subtle } else { c }, 20.0), true);
                    cy += th;
                }
                cy += gap;
            }
        }

        // Links: a community item's code as evi.rest serves it, and its own project link
        let code = (!e.official()).then(|| rel.files.iter().find(|f| f.0 == "index.js" || f.0.ends_with(".css")).map(|f| f.1.clone())).flatten();
        if code.is_some() || e.source.is_some() {
            let mut lx = x;
            if let Some(u) = code.clone().or_else(|| e.source.clone()) {
                let (lw, clicked) = self.store_link(&format!("store-src-{id}"), "link", "View source", lx, cy);
                if clicked {
                    data::open_url(&u);
                }
                lx += lw + 20.0;
            }
            if let (Some(_), Some(u)) = (&code, &e.source) {
                let (_, clicked) = self.store_link(&format!("store-proj-{id}"), "link", "Project link", lx, cy);
                if clicked {
                    data::open_url(u);
                }
            }
            cy += 18.0 + gap;
        }

        // What's new
        cy += self.store_heading("What\u{2019}s new", x, cy, w) + 8.0;
        let changelog = e.changelog(&ctx.betas);
        if changelog.is_empty() {
            let t = if kind == Kind::Plugin { "No changelog published for this plugin." } else { "No changelog published for this theme." };
            self.p.text(t, x, cy, w, &ts(14.0, 400, self.c.muted, 18.0), false);
            cy += 18.0;
        } else {
            for (k, (v, notes)) in changelog.iter().enumerate() {
                if k > 0 {
                    cy += 16.0;
                }
                let top = cy;
                let (vw, _) = self.p.text(&format!("v{v}"), x + 14.0, cy, 200.0, &ts(14.0, 600, self.c.strong, 18.0), false);
                if have.as_deref() == Some(v.as_str()) {
                    self.badge("Installed", x + 14.0 + vw + 8.0, cy + 1.0, false);
                }
                cy += 18.0;
                for n in notes {
                    cy += 4.0;
                    if cy > self.view.bottom() + 400.0 {
                        cy += 18.0;
                        continue;
                    }
                    self.p.circle(x + 14.0 + 7.0, cy + 9.0, 2.0, self.c.subtle);
                    let (_, th) = self.p.text(n, x + 14.0 + 18.0, cy, w - 32.0, &ts(14.0, 400, self.c.subtle, 18.0), true);
                    cy += th;
                }
                self.p.fill(Rect::new(x, top, 2.0, cy - top), 0.0, self.c.divider);
            }
        }
        cy += gap;

        if kind == Kind::Plugin {
            cy += self.store_reviews(ctx, &it, page.as_ref(), x, cy, w);
            if let Some(p) = pg.filter(|p| !p.related.is_empty()) {
                let ids: Vec<String> = p.related.iter().filter(|r| ctx.reg.find(Kind::Plugin, r).is_some()).cloned().collect();
                if !ids.is_empty() {
                    let (h, clicked) = self.store_home_row(ctx, Kind::Plugin, "People also install", "", &ids, false, x, cy, w);
                    cy += h + gap;
                    if let Some(id) = clicked {
                        self.store_open(Kind::Plugin, View::Item(id));
                    }
                }
            }
        }
        cy - gap
    }

    /// The header's buttons: (label, icon, accent, disabled, what it does)
    fn store_detail_buttons(&self, it: &Item) -> Vec<(&'static str, Option<&'static str>, bool, bool, u8)> {
        let busy = matches!(it.op, Some(Op::Busy(_)));
        let from_store = it.installed.as_ref().is_some_and(|i| i.from_store);
        let mut list = Vec::new();
        if from_store {
            list.push(("Uninstall", None, false, busy, 1));
        }
        if !from_store && it.kind == Kind::Plugin && it.action == Action::Local {
            list.push(("Remove", None, false, busy, 1));
        }
        match it.action {
            Action::Install if it.locked => list.push(("For supporters", None, false, true, 0)),
            Action::Install => list.push(("Install", Some("download"), true, busy, 2)),
            Action::Update => list.push(("Update", Some("download"), true, busy, 2)),
            _ => {}
        }
        list
    }

    /// Facts in a grid of cells at least 140 wide, divided by hairlines
    fn store_facts(&mut self, facts: &[(&str, String)], x: f32, y: f32, w: f32) -> f32 {
        let cols = ((w / 140.0).floor() as usize).clamp(1, facts.len().max(1));
        let cw = w / cols as f32;
        let value_s = ts(14.0, 500, self.c.strong, 18.0);
        let rows = facts.len().div_ceil(cols);
        let row_h: Vec<f32> = (0..rows)
            .map(|r| facts[r * cols..((r + 1) * cols).min(facts.len())].iter().map(|f| 12.0 + 16.0 + 2.0 + self.p.layout(&f.1, &value_s, cw - 32.0, true).2 + 12.0).fold(0.0, f32::max))
            .collect();
        let h: f32 = row_h.iter().sum();
        let r = Rect::new(x, y, w, h);
        self.p.fill(r, 12.0, self.c.group);
        let mut ry = y;
        for (row, rh) in row_h.iter().enumerate() {
            for (k, f) in facts[row * cols..((row + 1) * cols).min(facts.len())].iter().enumerate() {
                let fx = x + k as f32 * cw;
                self.p.text(f.0, fx + 16.0, ry + 12.0, cw - 32.0, &ts(12.0, 600, self.c.muted, 16.0), false);
                self.p.text(&f.1, fx + 16.0, ry + 12.0 + 16.0 + 2.0, cw - 32.0, &value_s, true);
                if k + 1 < cols {
                    self.p.fill(Rect::new(fx + cw - 1.0, ry, 1.0, *rh), 0.0, self.c.divider);
                }
            }
            if row + 1 < rows {
                self.p.fill(Rect::new(x, ry + rh - 1.0, w, 1.0), 0.0, self.c.divider);
            }
            ry += rh;
        }
        self.p.stroke(r, 12.0, 1.0, self.c.border_group);
        h
    }

    /// Permissions: what it declares, in plain words (PluginPermissions.tsx's store section)
    fn store_permissions(&mut self, rel: &Release, x: f32, y: f32, w: f32) -> f32 {
        let mut cy = y;
        cy += self.store_heading("Permissions", x, cy, w) + 8.0;
        let reviewed = rel.perms.is_some();
        if reviewed {
            self.store_status(Tone::Success, "Checked by the Evi team before it went in the store.", false, x, cy, w);
            cy += 16.0 + 8.0;
        }
        let Some(p) = &rel.perms else {
            self.store_status(Tone::Warning, "Doesn\u{2019}t declare its permissions", false, x, cy, w);
            cy += 16.0 + 4.0;
            let hint = "Plugins made for Evi 0.7 and newer say what they need, and Evi blocks the rest. This one doesn\u{2019}t, so nothing holds it back.";
            let (_, h) = self.p.text(hint, x, cy, w, &ts(14.0, 400, self.c.subtle, 18.0), true);
            return cy + h - y;
        };
        self.p.text("What it asks for", x, cy, w, &ts(14.0, 600, self.c.strong, 18.0), false);
        cy += 18.0 + 8.0;
        // (icon, title, hint, sites)
        let mut rows: Vec<(&str, String, &str, Vec<String>)> = Vec::new();
        if rel.native {
            rows.push(("terminal", "Full access to your computer".into(), "Part of it runs outside Discord\u{2019}s page, so it can use your files and network like any app on your computer.", vec![]));
        }
        if !p.network.is_empty() {
            rows.push(("link", plural(p.network.len() as u64, "Contacts 1 site", "Contacts {count} sites"), "Sends and receives data from these sites.", p.network.clone()));
        }
        if p.read {
            rows.push(("search", "Reads your messages".into(), "Sees messages as they arrive and the ones Discord has loaded, yours included.", vec![]));
        }
        if p.send {
            rows.push(("pencil", "Sends messages".into(), "Can post messages for you, for example from one of its slash commands.", vec![]));
        }
        if p.settings {
            rows.push(("settings", "Changes your settings".into(), "Can change your Discord account settings and your Evi badges.", vec![]));
        }
        if rows.is_empty() {
            let (_, h) = self.p.text("Asks for nothing beyond Discord\u{2019}s page: no sites, no messages, no settings.", x, cy, w, &ts(14.0, 400, self.c.subtle, 18.0), true);
            return cy + h - y;
        }
        let tw = w - 32.0 - 28.0;
        let hint_s = ts(14.0, 400, self.c.subtle, 18.0);
        let chip_s = ts(12.0, 400, self.c.subtle, 18.0).mono();
        let heights: Vec<f32> = rows
            .iter()
            .map(|r| {
                let mut h = 12.0 + 18.0 + 4.0 + self.p.layout(r.2, &hint_s, tw, true).2;
                if !r.3.is_empty() {
                    let (mut lx, mut lines) = (0.0, 1.0);
                    for s in &r.3 {
                        let cw = self.p.measure(s, &chip_s) + 12.0;
                        if lx > 0.0 && lx + cw > tw {
                            lines += 1.0;
                            lx = 0.0;
                        }
                        lx += cw + 6.0;
                    }
                    h += 4.0 + lines * 18.0 + (lines - 1.0) * 6.0;
                }
                h + 12.0
            })
            .collect();
        let total: f32 = heights.iter().sum();
        let r = Rect::new(x, cy, w, total);
        self.p.fill(r, 12.0, self.c.group);
        self.p.stroke(r, 12.0, 1.0, self.c.border_group);
        let mut ry = cy;
        for (k, row) in rows.iter().enumerate() {
            if k > 0 {
                self.p.fill(Rect::new(x + 1.0, ry, w - 2.0, 1.0), 0.0, self.c.divider);
            }
            self.icon(row.0, x + 16.0, ry + 14.0, 16.0, self.c.default);
            let tx = x + 16.0 + 28.0;
            self.p.text(&row.1, tx, ry + 12.0, tw, &ts(14.0, 600, self.c.strong, 18.0), false);
            let (_, hh) = self.p.text(row.2, tx, ry + 12.0 + 18.0 + 4.0, tw, &hint_s, true);
            if !row.3.is_empty() {
                let (mut lx, mut ly) = (tx, ry + 12.0 + 18.0 + 4.0 + hh + 4.0);
                for s in &row.3 {
                    let cw = self.p.measure(s, &chip_s) + 12.0;
                    if lx > tx && lx + cw > tx + tw {
                        lx = tx;
                        ly += 18.0 + 6.0;
                    }
                    self.p.fill(Rect::new(lx, ly, cw, 18.0), 4.0, self.c.emphasis);
                    self.p.text(s, lx + 6.0, ly, cw, &chip_s, false);
                    lx += cw + 6.0;
                }
            }
            ry += heights[k];
        }
        cy + total - y
    }

    /// For supporters: thanks when you support Evi, the way in when you don't
    fn store_supporters_banner(&mut self, locked: bool, x: f32, y: f32, w: f32) -> f32 {
        let title = if locked { "For people supporting Evi" } else { "A thank-you for supporters" };
        let body = if locked {
            "This one is a thank-you for people supporting Evi. Support Evi to install it."
        } else {
            "Thanks for supporting Evi: this one's yours, along with everything else supporters get."
        };
        let bw = if locked { self.button_w("Become a supporter", None) + 14.0 } else { 0.0 };
        let tw = w - 32.0 - 40.0 - 14.0 - bw;
        let bh = self.p.layout(body, &ts(14.0, 400, self.c.subtle, 18.0), tw, true).2;
        let h = (14.0 + 20.0 + 2.0 + bh + 14.0).max(68.0);
        let r = Rect::new(x, y, w, h);
        self.p.fill(r, 12.0, self.c.group);
        self.store_gradient(r, 12.0, &[(0.0, Colour::hex(GOLD).alpha(0.2)), (0.7, Colour::hex(GOLD).alpha(0.0))], Grad::Radial(x, y + h / 2.0, w * 0.9, h * 1.4));
        self.p.stroke(r, 12.0, 1.0, Colour::hex(GOLD).alpha(0.45));
        let ir = Rect::new(x + 16.0, y + (h - 40.0) / 2.0, 40.0, 40.0);
        self.store_gradient(ir, 20.0, &gold_stops(), Grad::Linear(ir.x, ir.y, ir.x, ir.bottom()));
        self.icon("heart", ir.x + 10.0, ir.y + 10.0, 20.0, Colour::hex("#3d2600"));
        let tx = x + 16.0 + 40.0 + 14.0;
        let ty = y + (h - (20.0 + 2.0 + bh)) / 2.0;
        self.p.text(title, tx, ty, tw, &ts(16.0, 600, self.c.strong, 20.0), false);
        self.p.text(body, tx, ty + 22.0, tw, &ts(14.0, 400, self.c.subtle, 18.0), true);
        if locked && self.button("store-become-supporter", "Become a supporter", None, x + w - 16.0 - (bw - 14.0), y + (h - 34.0) / 2.0, true, false) {
            // Supporting is on the Account tab, on Phoenix's General page
            self.store_point_to("general", 1, "Supporting is on Evi’s General page, under Account.");
        }
        h
    }

    /// Ratings and reviews: the summary, yours, and everyone's, newest first
    fn store_reviews(&mut self, ctx: &Ctx, it: &Item, page: Option<&Result<PluginPage, String>>, x: f32, y: f32, w: f32) -> f32 {
        let mut cy = y;
        let p = match page {
            None => {
                self.store_status(Tone::Muted, "Loading reviews\u{2026}", false, x, cy, w);
                return 16.0 + 24.0;
            }
            Some(Err(_)) => return 0.0,
            Some(Ok(p)) => p,
        };
        cy += self.store_heading("Ratings and reviews", x, cy, w) + 8.0;
        let (avg, count, counts) = p.rating;
        if count > 0 {
            let avg_s = ts(40.0, 700, self.c.strong, 40.0);
            let (aw, _) = self.p.text(&one_decimal(avg), x, cy, 120.0, &avg_s, false);
            let sw = self.store_stars(avg, x, cy + 44.0, 16.0);
            let (cw, _) = self.p.text(&plural(count, "{count} rating", "{count} ratings"), x, cy + 44.0 + 16.0 + 4.0, 200.0, &ts(12.0, 400, self.c.muted, 16.0), false);
            let left = aw.max(sw).max(cw);
            let bx = x + left + 24.0;
            let bw = (w - left - 24.0).clamp(200.0, 360.0);
            let s = ts(12.0, 400, self.c.muted, 16.0);
            for (k, n) in [5u64, 4, 3, 2, 1].iter().enumerate() {
                let ly = cy + k as f32 * 20.0;
                self.p.text(&n.to_string(), bx, ly, 12.0, &s, false);
                let track = Rect::new(bx + 16.0, ly + 5.0, bw - 16.0 - 8.0 - 24.0, 6.0);
                self.p.fill(track, 3.0, self.c.emphasis);
                let c = counts[(*n - 1) as usize];
                if c > 0 {
                    self.p.fill(Rect::new(track.x, track.y, track.w * c as f32 / count as f32, 6.0), 3.0, Colour::hex(GOLD));
                }
                let t = c.to_string();
                let tw = self.p.measure(&t, &s);
                self.p.text(&t, bx + bw - tw, ly, 24.0, &s, false);
            }
            cy += (40.0 + 4.0 + 16.0 + 4.0 + 16.0f32).max(5.0 * 20.0 - 4.0) + 16.0;
        } else {
            self.p.text("No ratings yet. Be the first.", x, cy, w, &ts(14.0, 400, self.c.muted, 18.0), false);
            cy += 18.0 + 16.0;
        }

        // Yours
        if ctx.linked == Some(false) {
            let t = "Link Evi to your Discord account to rate plugins and write reviews.";
            let r = Rect::new(x, cy, w, 12.0 + 18.0 + 8.0 + 34.0 + 12.0);
            self.p.fill(r, 12.0, self.c.group);
            self.p.stroke(r, 12.0, 1.0, self.c.border_group);
            self.p.text(t, x + 16.0, cy + 12.0, w - 32.0, &ts(14.0, 400, self.c.subtle, 18.0), false);
            if self.button("store-review-link", "Link your account", Some("link"), x + 16.0, cy + 12.0 + 18.0 + 8.0, false, false) {
                self.store_point_to("general", 1, LINK_NOTE);
            }
            cy += r.h + 16.0;
        } else if let Some((rating, body, hidden)) = &p.mine {
            let bh = if body.is_empty() { 0.0 } else { 4.0 + self.p.layout(body, &ts(14.0, 400, self.c.default, 18.0), w - 32.0, true).2 };
            let r = Rect::new(x, cy, w, 12.0 + 18.0 + bh + 12.0);
            self.p.fill(r, 12.0, self.c.group);
            self.p.stroke(r, 12.0, 1.0, self.c.border_group);
            let (tw, _) = self.p.text("Your review", x + 16.0, cy + 12.0, 200.0, &ts(14.0, 600, self.c.strong, 18.0), false);
            let sw = self.store_stars(*rating as f64, x + 16.0 + tw + 8.0, cy + 15.0, 12.0);
            if *hidden {
                self.p.text("Hidden for review", x + 16.0 + tw + 8.0 + sw + 8.0, cy + 13.0, 200.0, &ts(12.0, 400, self.c.muted, 16.0), false);
            }
            if !body.is_empty() {
                self.p.text(body, x + 16.0, cy + 12.0 + 18.0 + 4.0, w - 32.0, &ts(14.0, 400, self.c.default, 18.0), true);
            }
            cy += r.h + 16.0;
        } else if it.installed.is_none() {
            self.p.text("Install it to rate it.", x, cy, w, &ts(14.0, 400, self.c.muted, 18.0), false);
            cy += 18.0 + 16.0;
        }

        // Everyone else's
        let avatar_px = 32.0;
        for (uid, name, avatar, rating, body, version, at) in &p.reviews {
            let bh = if body.is_empty() { 0.0 } else { 4.0 + self.p.layout(body, &ts(14.0, 400, self.c.default, 18.0), w - avatar_px - 12.0, true).2 };
            let h = 12.0 + (18.0 + bh).max(avatar_px) + 12.0;
            if cy + h >= self.view.y && cy <= self.view.bottom() {
                self.p.fill(Rect::new(x, cy, w, 1.0), 0.0, self.c.divider);
                let ar = Rect::new(x, cy + 12.0, avatar_px, avatar_px);
                match self.store_image(&avatar_url(uid, avatar.as_deref(), 64)) {
                    Some(Some((b, iw, ih))) => self.store_draw_bitmap(&b, iw, ih, ar, 16.0, true, false),
                    _ => self.p.circle(ar.x + 16.0, ar.y + 16.0, 16.0, self.c.emphasis),
                }
                let tx = x + avatar_px + 12.0;
                let (nw, _) = self.p.text(name, tx, cy + 12.0, w * 0.5, &ts(14.0, 600, self.c.strong, 18.0), false);
                let sw = self.store_stars(*rating as f64, tx + nw + 8.0, cy + 15.0, 12.0);
                let meta = [(*at > 0.0).then(|| time_ago(*at)), (!version.is_empty()).then(|| format!("v{version}"))].into_iter().flatten().collect::<Vec<_>>().join(" \u{b7} ");
                self.p.text(&meta, tx + nw + 8.0 + sw + 8.0, cy + 13.0, 240.0, &ts(12.0, 400, self.c.muted, 16.0), false);
                if !body.is_empty() {
                    self.p.text(body, tx, cy + 12.0 + 18.0 + 4.0, w - avatar_px - 12.0, &ts(14.0, 400, self.c.default, 18.0), true);
                }
            }
            cy += h;
        }
        if !p.reviews.is_empty() {
            cy += 8.0;
        }
        cy + 24.0 - y
    }

    // ---- an author's page ------------------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn store_author(&mut self, ctx: &Ctx, kind: Kind, slug: &str, from: Option<String>, x: f32, y: f32, w: f32) -> f32 {
        let Some(a) = ctx.authors.get(slug).cloned() else { return y };
        let gap = 24.0;
        let mut cy = y;
        let back_label = match from.as_ref().and_then(|id| ctx.reg.find(kind, id)) {
            Some(e) => e.name.clone(),
            None => (if kind == Kind::Plugin { "Plugin Store" } else { "Theme Store" }).to_string(),
        };
        if self.button(&format!("store-author-back-{}", kind.key()), &back_label, Some("chevronLeft"), x, cy, false, false) {
            self.store_open(kind, from.map_or(View::List, View::Item));
            return cy + 34.0;
        }
        cy += 34.0 + gap;
        if let Some(url) = &a.banner {
            match self.store_image(url) {
                Some(Some((b, iw, ih))) => {
                    let h = (w * ih / iw).min(180.0);
                    let r = Rect::new(x, cy, w, h);
                    self.store_draw_bitmap(&b, iw, ih, r, 12.0, false, false);
                    self.p.stroke(r, 12.0, 1.0, Colour::hex("#ffffff").alpha(0.08));
                    cy += h + gap;
                }
                None => {}
                Some(None) => {}
            }
        }

        // Header: avatar, name, facts; Follow
        let list = ctx.reg.list(kind);
        let mine: Vec<usize> = (0..list.len()).filter(|&i| list[i].author_ids.iter().any(|s| s == slug) || (slug == "evi" && list[i].official())).collect();
        let many = if kind == Kind::Plugin { ("{count} plugin in the store", "{count} plugins in the store") } else { ("{count} theme in the store", "{count} themes in the store") };
        let facts = [
            Some(if a.verified { "Verified author".to_string() } else { "Author".to_string() }),
            Some(plural(mine.len() as u64, many.0, many.1)),
            (a.followers > 0).then(|| plural(a.followers, "{count} follower", "{count} followers")),
            (a.installs > 0).then(|| plural(a.installs, "{count} install", "{count} installs")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" \u{b7} ");
        let ar = Rect::new(x, cy, 64.0, 64.0);
        let avatar = if a.user_id.is_empty() { None } else { self.store_image(&avatar_url(&a.user_id, a.avatar.as_deref(), 64)) };
        match avatar {
            Some(Some((b, iw, ih))) => self.store_draw_bitmap(&b, iw, ih, ar, 32.0, true, false),
            _ => self.p.circle(ar.x + 32.0, ar.y + 32.0, 32.0, self.c.emphasis),
        }
        let me = ctx.me.as_deref() == Some(a.user_id.as_str());
        let following = self.store_following(ctx, slug);
        let follow_label = if ctx.linked == Some(false) { "Link your account to follow" } else if following { "Following" } else { "Follow" };
        let fw = if me { 0.0 } else { self.button_w(follow_label, (ctx.linked == Some(false)).then_some("link")) };
        let tx = x + 64.0 + 16.0;
        let tw = w - 64.0 - 16.0 - fw - 16.0;
        let name_s = ts(24.0, 700, self.c.strong, 30.0);
        let (nw, _) = self.p.text(&a.name, tx, cy + 6.0, tw - 24.0, &name_s, false);
        if a.verified {
            self.icon("circleCheck", tx + nw + 4.0, cy + 6.0 + 6.0, 18.0, Colour::hex(BRAND_TEXT));
        }
        self.p.text(&facts, tx, cy + 6.0 + 30.0 + 4.0, tw, &ts(14.0, 400, self.c.subtle, 18.0), false);
        if !me {
            let accent = ctx.linked != Some(false) && !following;
            let busy = self.tabs.store.following_override.get(slug).is_some_and(|o| o.1 == u64::MAX);
            if self.button(&format!("store-follow-{slug}"), follow_label, (ctx.linked == Some(false)).then_some("link"), x + w - fw, cy + 15.0, accent, busy) {
                if ctx.linked == Some(false) {
                    self.store_point_to("general", 1, LINK_NOTE);
                } else {
                    self.store_toggle_follow(slug, following, a.followers);
                }
            }
        }
        cy += 64.0 + gap;
        if !a.bio.is_empty() {
            let (_, h) = self.p.text(&a.bio, x, cy, w.min(620.0), &ts(16.0, 400, self.c.default, 20.0), true);
            cy += h + gap;
        }
        let mut lx = x;
        let mut any = false;
        for (k, (icon, label, url)) in [("github", "GitHub", a.github.clone()), ("link", "Website", a.site.clone()), ("link", "View on evi.rest", self.tabs.store.authors_src.as_ref().and_then(|v| https(v.get("site"))).map(|site| format!("{}/author?u={}", site.trim_end_matches('/'), a.slug)))].into_iter().enumerate() {
            let Some(url) = url else { continue };
            let (lw, clicked) = self.store_link(&format!("store-author-link-{k}"), icon, label, lx, cy);
            if clicked {
                data::open_url(&url);
            }
            lx += lw + 20.0;
            any = true;
        }
        if any {
            cy += 18.0 + gap;
        }

        cy += self.store_heading(if kind == Kind::Plugin { "Plugins" } else { "Themes" }, x, cy, w) + 16.0;
        if mine.is_empty() {
            let t = format!("No {} from {} in this store yet.", if kind == Kind::Plugin { "plugins" } else { "themes" }, a.name);
            self.p.text(&t, x, cy, w, &ts(14.0, 400, self.c.muted, 18.0), false);
            return cy + 18.0;
        }
        let supporter = list.iter().any(|e| e.supporters) && self.store_is_supporter(ctx);
        let mut items: Vec<Item> = mine.iter().map(|&i| self.store_item(ctx, kind, i, supporter)).collect();
        // Pinned ones first, in the author's order
        items.sort_by_key(|i| a.pinned.iter().position(|p| *p == list[i.idx].id).unwrap_or(usize::MAX));
        self.store_grid(ctx, &items, &a.pinned, x, cy, w)
    }
}

// ---- doing things --------------------------------------------------------------------------------------

impl Ui {
    /// Install or update. Full access, a changed full-access part and an update that asks for more
    /// are asked first, as Evi's main process asks in its own dialog (main/store.ts)
    fn store_ask_install(&mut self, ctx: &Ctx, kind: Kind, id: &str) {
        // Asking writes nothing (previews show the question); the install itself is guarded
        let Some(e) = ctx.reg.find(kind, id) else { return };
        let rel = e.eff(&ctx.betas).0;
        if kind == Kind::Plugin && rel.manifest.is_none() {
            let dir = data::dir().join("plugins").join(id);
            let marker = read_json(&dir.join(STORE_MARKER)).filter(|m| m.get("id").and_then(|v| v.as_str()) == Some(id));
            let trusted = marker.as_ref().and_then(|m| m.get("native")).and_then(|v| v.as_bool()) == Some(true);
            if rel.native {
                let new_sha = rel.files.iter().find(|f| f.0 == "native.js").map(|f| f.2.clone());
                let old_sha = marker.as_ref().and_then(|m| m.pointer("/files/native.js")).and_then(|v| v.as_str()).map(String::from);
                if !trusted {
                    let title = format!("Install {}? It has full access to your computer.", e.name);
                    let body = format!(
                        "{} by {} has a part that runs outside Discord\u{2019}s page, so it can use your files and network like any app on your computer. The Evi team checked it before it went in the store.",
                        e.name,
                        e.authors.join(", ")
                    );
                    return self.store_confirm(title, body, "Install", false, Pending::Install(kind, id.into()));
                }
                if new_sha != old_sha {
                    let title = format!("Update {} to {}? Its full-access part changed", e.name, rel.version);
                    let body = format!("This version changes the part of {} that runs outside Discord\u{2019}s page. The Evi team checked it before it went in the store.", e.name);
                    return self.store_confirm(title, body, "Update", false, Pending::Install(kind, id.into()));
                }
            } else if marker.is_some() {
                let had = read_json(&dir.join("manifest.json")).and_then(|m| perms_of(m.get("permissions")));
                if let Some(growth) = perms_growth(had.as_ref(), rel.perms.as_ref()) {
                    let title = format!("Update {}? It asks for more access.", e.name);
                    let body = format!("{growth} The Evi team checked this version before it went in the store, and Evi still blocks anything it doesn\u{2019}t ask for.");
                    return self.store_confirm(title, body, "Update", false, Pending::Install(kind, id.into()));
                }
            }
        }
        self.store_install(ctx, kind, id);
    }

    fn store_install(&mut self, ctx: &Ctx, kind: Kind, id: &str) {
        if self.data.read_only {
            return;
        }
        let Some(e) = ctx.reg.find(kind, id) else { return };
        let key = op_key(kind, id);
        if matches!(get_op(&key), Some(Op::Busy(_))) {
            return;
        }
        if kind == Kind::Plugin && self.store_item(ctx, kind, ctx.reg.list(kind).iter().position(|x| x.id == id).unwrap_or(0), true).action == Action::Pulled {
            return set_op(&key, Op::Error("Evi pulled this version".into()), After::Nothing);
        }
        let rel = e.eff(&ctx.betas).0.clone();
        let (id, url) = (id.to_string(), ctx.reg.url.clone());
        set_op(&key, Op::Busy("Starting\u{2026}".into()), After::Nothing);
        std::thread::spawn(move || {
            run_install(kind, id, rel, url);
        });
    }

    fn store_ask_uninstall(&mut self, ctx: &Ctx, kind: Kind, id: &str, from_store: bool) {
        // Asking writes nothing (previews show the question); the install itself is guarded
        if kind == Kind::Plugin && !from_store {
            // A folder the store didn't make may be someone's own work: Evi asks before deleting it
            let dir = crate::plugins::dir().join(id);
            let name = ctx.reg.find(kind, id).map_or(id.to_string(), |e| e.name.clone());
            return self.store_confirm(
                format!("Delete {name} from your plugins folder?"),
                format!("It wasn't installed from the store, so its folder ({}) is deleted for good.", dir.display()),
                "Delete",
                true,
                Pending::Uninstall(kind, id.into()),
            );
        }
        self.store_uninstall(kind, id);
    }

    fn store_uninstall(&mut self, kind: Kind, id: &str) {
        if self.data.read_only {
            return;
        }
        let key = op_key(kind, id);
        if matches!(get_op(&key), Some(Op::Busy(_))) {
            return;
        }
        let id = id.to_string();
        set_op(&key, Op::Busy("Removing\u{2026}".into()), After::Nothing);
        std::thread::spawn(move || {
            let (op, after) = match kind {
                Kind::Plugin => match uninstall_plugin(id.clone()) {
                    // Nothing to set; the folders are read again
                    Ok(()) => (Op::Done("Uninstalled".into()), After::PluginIn { id, fresh: false }),
                    Err(e) => (Op::Error(e), After::Nothing),
                },
                Kind::Theme => match uninstall_theme(id) {
                    Ok(file) => (Op::Done("Uninstalled".into()), After::ThemeOut { file }),
                    Err(e) => (Op::Error(e), After::Nothing),
                },
            };
            set_op(&key, op, after);
        });
    }

    /// The heart: in your wishlist you hear when it updates. The version it's at now counts as seen.
    fn store_toggle_wish(&mut self, ctx: &Ctx, kind: Kind, id: &str) {
        if self.data.read_only {
            return;
        }
        let key = star_key(kind, id);
        let mut list = strs(self.data.settings.get("wishlist"));
        let mut seen = self.data.settings.get("wishlistSeen").and_then(|v| v.as_object().cloned()).unwrap_or_default();
        if list.contains(&key) {
            list.retain(|k| *k != key);
            seen.remove(&key);
            seen.remove(&format!("{key}#beta"));
        } else {
            list.push(key.clone());
            if let Some(e) = ctx.reg.find(kind, id) {
                seen.insert(key.clone(), json!(e.rel.version));
                if let Some(b) = &e.beta {
                    seen.insert(format!("{key}#beta"), json!(b.version));
                }
            }
        }
        self.data.settings["wishlist"] = json!(list);
        self.data.settings["wishlistSeen"] = Value::Object(seen);
        self.data.save();
    }

    /// Stars or unstars at once, and puts it back if evi.rest says no
    fn store_toggle_star(&mut self, kind: Kind, id: &str, mine: bool, count: u64) {
        if self.data.read_only {
            return;
        }
        let key = star_key(kind, id);
        let on = !mine;
        self.tabs.store.star_override.insert(key.clone(), (on, if on { count + 1 } else { count.saturating_sub(1) }));
        let path = format!("/stars/{}/{id}", kind.key());
        api_send(if on { "PUT" } else { "DELETE" }, &path.clone(), None, move |r| {
            let v = match r {
                Ok(v) => (on, v.get("count").and_then(|c| c.as_u64()).unwrap_or(if on { count + 1 } else { count.saturating_sub(1) })),
                Err(e) => {
                    crate::log(&format!("pages: couldn't {} {path}: {e}", if on { "star" } else { "unstar" }));
                    (mine, count)
                }
            };
            ANSWERS.lock().unwrap().push((format!("star:{key}"), v));
        });
    }

    /// Follows an author: their new plugins and versions come to your inbox
    fn store_toggle_follow(&mut self, slug: &str, following: bool, followers: u64) {
        if self.data.read_only {
            return;
        }
        // u64::MAX marks it as on its way
        self.tabs.store.following_override.insert(slug.to_string(), (following, u64::MAX));
        let on = !following;
        let s = slug.to_string();
        api_send(if on { "PUT" } else { "DELETE" }, &format!("/authors/{slug}/follow"), None, move |r| {
            let v = match r {
                Ok(v) => (v.get("following").and_then(|f| f.as_bool()).unwrap_or(on), v.get("followers").and_then(|f| f.as_u64()).unwrap_or(followers)),
                Err(e) => {
                    crate::log(&format!("pages: couldn't follow {s}: {e}"));
                    (following, followers)
                }
            };
            ANSWERS.lock().unwrap().push((format!("follow:{s}"), v));
            api_forget("/authors");
        });
    }

    fn store_confirm(&mut self, title: String, body: String, confirm: &str, danger: bool, action: Pending) {
        self.tabs.store.confirm = Some(Confirm { title, body, confirm: confirm.into(), danger, action });
        self.tabs.store.confirm_open = true;
        // The click that asked mustn't also answer
        self.tabs.store.open.insert("dialog-fresh".into());
        self.focus = None;
    }

    /// The store's own question, over the pane: fades and scales in from 95%, and out again
    fn store_dialog(&mut self, ctx: &Ctx) {
        let open = self.tabs.store.confirm_open && self.tabs.store.confirm.is_some();
        let t = self.ease("store-dialog", open as u8 as f32, 0.2);
        let Some(c) = self.tabs.store.confirm.clone() else { return };
        if !open && t < 0.01 {
            self.tabs.store.confirm = None;
            return;
        }
        let pane = self.view;
        self.p.fill(pane, 0.0, Colour::hex("#000000").alpha(0.7 * t));
        let w = 440.0f32.min(pane.w - 48.0);
        let body_s = ts(16.0, 400, self.c.default, 20.0);
        let bh = self.p.layout(&c.body, &body_s, w - 32.0, true).2;
        let title_s = ts(20.0, 600, self.c.strong, 24.0);
        let th = self.p.layout(&c.title, &title_s, w - 32.0 - 32.0, true).2;
        let h = 24.0 + th + 12.0 + bh + 24.0 + 34.0 + 16.0;
        let s = 0.95 + 0.05 * t;
        let r = Rect::new(pane.x + (pane.w - w) / 2.0, pane.y + (pane.h - h) / 2.0, w, h);
        let (cx, cy) = (r.x + w / 2.0, r.y + h / 2.0);
        unsafe {
            self.p.set_transform(&Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: cx - s * cx, M32: cy - s * cy });
        }
        for i in 0..6 {
            let f = i as f32;
            self.p.fill(Rect::new(r.x - f, r.y - f + 8.0, r.w + 2.0 * f, r.h + 2.0 * f), 12.0 + f, Colour([0.0, 0.0, 0.0, 0.05 * t]));
        }
        self.p.fill(r, 12.0, self.c.popout.alpha(t));
        self.p.stroke(r, 12.0, 1.0, self.c.popout_border.alpha(t));
        self.p.text(&c.title, r.x + 16.0, r.y + 24.0, w - 32.0 - 32.0, &ts(20.0, 600, self.c.strong.alpha(t), 24.0), true);
        self.p.text(&c.body, r.x + 16.0, r.y + 24.0 + th + 12.0, w - 32.0, &ts(16.0, 400, self.c.default.alpha(t), 20.0), true);
        let mut choice = None;
        let fresh = self.tabs.store.open.remove("dialog-fresh");
        if open && !fresh {
            if self.icon_button("store-dialog-close", "close", r.right() - 16.0 - 32.0 + 8.0, r.y + 16.0) {
                choice = Some(false);
            }
            let by = r.bottom() - 16.0 - 34.0;
            let cw = self.button_w(&c.confirm, None);
            let confirmed = if c.danger { self.danger_button("store-dialog-yes", &c.confirm, r.right() - 16.0 - cw, by) } else { self.button("store-dialog-yes", &c.confirm, None, r.right() - 16.0 - cw, by, true, false) };
            if confirmed {
                choice = Some(true);
            }
            let kw = self.button_w("Cancel", None);
            if self.button("store-dialog-no", "Cancel", None, r.right() - 16.0 - cw - 8.0 - kw, by, false, false) {
                choice = Some(false);
            }
            // Escape and a click on the backdrop say no, like Discord's dialogs
            if self.focus.is_none() && self.input.chars.contains(&'\u{1b}') {
                choice = Some(false);
            }
            if self.released && self.mouse.is_some_and(|(mx, my)| pane.contains(mx, my) && !r.contains(mx, my)) && !r.contains(self.press_at.0, self.press_at.1) {
                choice = Some(false);
            }
            if self.mouse.is_some_and(|(mx, my)| pane.contains(mx, my)) {
                self.clicked_any |= self.released;
            }
        }
        unsafe {
            self.p.set_transform(&Matrix3x2::identity());
        }
        if let Some(yes) = choice {
            self.tabs.store.confirm_open = false;
            if yes {
                match c.action {
                    Pending::Install(kind, id) => self.store_install(ctx, kind, &id),
                    Pending::Uninstall(kind, id) => self.store_uninstall(kind, &id),
                }
            }
        }
    }
}

#[cfg(test)]
mod phoenix_store_tests {
    use super::*;

    /// Lists only Phoenix builds, then installs, updates (a live swap) and removes one
    #[test]
    fn installs_updates_and_removes() {
        let _env = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!("evi-store-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::env::set_var("APPDATA", &tmp);
        let dll = std::fs::read(std::env::var("EVI_PLUGIN").unwrap_or(r"C:\Users\Public\evi-phoenix\plugins\tgt\release\message_logger.dll".into())).unwrap();
        let sha = sha256(&dll);
        let files = json!({
            "manifest.json": { "url": "https://evi.rest/store/plugins/x/manifest.json", "sha256": "a".repeat(64) },
            "index.js": { "url": "https://evi.rest/store/plugins/x/index.js", "sha256": "b".repeat(64) },
        });
        let entry = |id: &str, version: &str, phoenix: Option<Value>| {
            let mut e = json!({ "id": id, "name": "Message Logger", "description": "Keeps deleted messages", "authors": ["Evi"], "authorIds": ["evi"],
                "version": "1.3.5", "native": false, "files": files, "changelog": [{ "version": version, "notes": ["Phoenix"] }] });
            if let Some(p) = phoenix {
                e["phoenix"] = p;
            }
            e
        };
        let build = |version: &str, sha: &str| json!({ "version": version, "abi": 2, "size": 1, "file": { "url": "https://evi.rest/store/plugins/message-logger/phoenix.dll", "sha256": sha } });
        let reg = json!({ "schema": 1, "themes": [], "plugins": [
            entry("message-logger", "1.1.0", Some(build("1.1.0", &sha))),
            entry("desktop-only", "1.0.0", None),
            entry("other-abi", "1.0.0", Some(json!({ "version": "1.0.0", "abi": 99, "size": 1, "file": { "url": "https://evi.rest/x.dll", "sha256": sha } }))),
        ] });
        let r = parse_registry(&reg, "https://evi.rest/registry.json").unwrap();
        assert_eq!(r.plugins.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["message-logger"]);
        let rel = r.plugins[0].rel.clone();
        assert_eq!(rel.version, "1.1.0");

        assert!(!install_dll("message-logger", &rel, &r.url, b"not a dll").is_ok());
        assert_eq!(install_dll("message-logger", &rel, &r.url, &dll).unwrap(), ("1.1.0".into(), true));
        let (p, _) = scan_installed();
        assert!(p.get("message-logger").is_some_and(|i| i.from_store && i.version.as_deref() == Some("1.1.0")));
        let settings = json!({ "plugins": { "message-logger": { "enabled": true } } });
        crate::plugins::sync(&settings);
        assert!(crate::plugins::any());

        // An update names a new file: the plugin is swapped and the old DLL deleted
        let mut reg2 = reg.clone();
        reg2["plugins"][0]["phoenix"] = build("1.1.1", &"c".repeat(64));
        let rel2 = parse_registry(&reg2, &r.url).unwrap().plugins[0].rel.clone();
        assert_eq!(install_dll("message-logger", &rel2, &r.url, &dll).unwrap(), ("1.1.1".into(), false));
        crate::plugins::sync(&settings);
        assert!(crate::plugins::any());
        let folder = crate::plugins::dir().join("message-logger");
        let dlls: Vec<String> = std::fs::read_dir(&folder).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|f| f.ends_with(".dll")).collect();
        assert_eq!(dlls, ["message-logger-1.1.1-cccccccc.dll"]);

        uninstall_plugin("message-logger".into()).unwrap();
        assert!(!folder.exists());
        assert!(!crate::plugins::any());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}

