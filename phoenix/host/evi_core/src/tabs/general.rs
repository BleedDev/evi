//! General > Updates, Account, Backup, drawn natively (see ui.rs for the widgets and how a frame works).
//!
//! - Updates: this Evi for Phoenix (its own version, not Evi for Discord's desktop app's), checked
//!   against its `phoenix-v` releases on GitHub as update.rs checks them, and installed from here
//!   with Install (update.rs's Setup, which starts with Discord next time).
//! - Account: this install's link to evi.rest (install-id in the data folder, sent as X-Evi-Install),
//!   linked from here as Evi does it: a code, the browser, and a check every few seconds.
//! - Backup: Evi's backup file (format "evi-backup" v1), exported and restored here in the same
//!   format, with Windows' own file dialogs.
//!
//! Network answers and file dialogs come back on worker threads (`Slot`s) and wake the renderer;
//! in previews (`data.read_only`) the GETs run before the frame instead, and nothing is written.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};
use windows::core::Interface;
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::{IDWriteTextLayout1, DWRITE_TEXT_RANGE};

use crate::data::{self, Data};
use crate::paint::{Colour, Rect};
use crate::ui::{ts, Ui};

/// An answer from a worker thread: None until it arrives
type Slot<T> = Arc<Mutex<Option<T>>>;

const RELEASE_REPO: &str = "BleedDev/evi";
const DEFAULT_API: &str = "https://evi.rest/v1";
const CREDITS_URL: &str = "https://evi.rest/credits";
/// Evi's links (var(--text-link, #00a8fc)) and the credits' heart
const LINK: &str = "#00a8fc";
const PINK: &str = "#eb459e";
/// Checks again when the tab opens after this long
const RECHECK: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_secs(3);
const CODE_TTL: Duration = Duration::from_secs(10 * 60);
const MAX_BACKUP_BYTES: u64 = 16 * 1024 * 1024;
const MAX_THEME_BYTES: u64 = 2 * 1024 * 1024;
const DAY_MS: f64 = 86_400_000.0;
/// Supporter levels: (badge, name, days)
const TIERS: [(&str, &str, f64); 8] = [
    ("supporter-bronze", "Bronze", 0.0),
    ("supporter-silver", "Silver", 30.0),
    ("supporter-gold", "Gold", 60.0),
    ("supporter-emerald", "Emerald", 90.0),
    ("supporter-sapphire", "Sapphire", 120.0),
    ("supporter-amethyst", "Amethyst", 150.0),
    ("supporter-ruby", "Ruby", 180.0),
    ("supporter-prismatic", "Prismatic", 365.0),
];
/// How many supporters the credits show before "+N more"
const CREDITS_SHOWN: usize = 24;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Tone {
    Success,
    Warning,
    Danger,
    Muted,
}

#[derive(Clone, Debug)]
struct Release {
    version: String,
    url: String,
    prerelease: bool,
    notes: Vec<Block>,
}

#[derive(Clone, Debug)]
enum UpdateStatus {
    Current,
    Available(Release),
    Error(String),
}

/// Release notes, shown plainly as Evi shows them
#[derive(Clone, Debug, PartialEq)]
enum Block {
    Heading(String),
    Para(String),
    List(Vec<String>),
}

#[derive(Clone, Debug)]
struct Supporter {
    user_id: String,
    name: String,
    avatar: Option<String>,
    since: f64,
    level: String,
}

#[derive(Clone, Debug)]
struct User {
    id: String,
    username: String,
    global_name: Option<String>,
    avatar: Option<String>,
}

#[derive(Clone, Debug, Default)]
enum Acct {
    #[default]
    Loading,
    Offline(String),
    Idle(Option<String>),
    Starting,
    Waiting(String),
    Linked(User),
}

enum PollEnd {
    Linked(User),
    Expired,
}

enum Img {
    Loading(Slot<Result<(u32, u32, Vec<u8>), String>>),
    Ready(ID2D1Bitmap1, ID2D1BitmapBrush1, f32, f32),
    Failed,
}

// ---- backup types --------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Manifest {
    id: String,
    name: String,
    enabled_by_default: bool,
    /// Native code or Chromium switches: Evi asks before turning it on
    beyond: bool,
}

#[derive(Clone, Debug)]
struct Source {
    settings: Value,
    quick_css: String,
    themes: Vec<(String, String)>,
    plugins: Vec<Manifest>,
}

#[derive(Clone, Debug)]
struct BPlugin {
    id: String,
    name: String,
    dev: bool,
    /// Kept as the file has it (Evi only lists it)
    #[allow(dead_code)]
    enabled: bool,
}

#[derive(Clone, Debug)]
struct Backup {
    created_at: String,
    evi_version: String,
    /// Only what Evi restores: plugins, quickCss, enabledThemes
    settings: Value,
    quick_css: String,
    themes: Vec<(String, String)>,
    plugins: Vec<BPlugin>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum QuickChange {
    Replaced,
    Kept,
    Unchanged,
}

#[derive(Clone, Debug)]
struct Preview {
    plugins_on: Vec<String>,
    plugins_off: Vec<String>,
    plugin_settings: Vec<String>,
    missing: Vec<BPlugin>,
    themes_added: Vec<String>,
    themes_over: Vec<String>,
    themes_on: Vec<String>,
    themes_off: Vec<String>,
    quick: QuickChange,
    quick_toggle: Option<bool>,
    changes: usize,
}

#[derive(Clone, Debug)]
struct Plan {
    settings: Value,
    quick_css: Option<String>,
    themes: Vec<(String, String)>,
    preview: Preview,
}

#[derive(Clone, Debug)]
struct Opened {
    file_name: String,
    backup: Backup,
    /// merge, replace
    previews: [Preview; 2],
}

#[derive(Default)]
pub struct State {
    /// The tab drawn last, and when: a different tab or a long gap means it was opened again
    seen: &'static str,
    seen_at: Option<Instant>,
    ch72: f32,
    // Updates
    version: Option<String>,
    status: Option<UpdateStatus>,
    checking: Option<Slot<UpdateStatus>>,
    checked_at: Option<Instant>,
    /// Install: update.rs's answer, then shown under the card
    installing: Option<Slot<String>>,
    installed: Option<String>,
    credits: Option<Vec<Supporter>>,
    credits_slot: Option<Slot<Result<Vec<Supporter>, String>>>,
    badges: Option<Value>,
    badges_slot: Option<Slot<Result<Value, String>>>,
    // Account
    api: String,
    install_id: Option<String>,
    acct: Acct,
    acct_slot: Option<Slot<Result<Option<User>, String>>>,
    acct_at: Option<Instant>,
    link_slot: Option<Slot<Result<String, String>>>,
    poll_slot: Option<Slot<PollEnd>>,
    link_gen: Arc<AtomicU64>,
    credited: Option<bool>,
    credited_slot: Option<Slot<Result<bool, String>>>,
    credited_set: Option<Slot<(bool, Result<bool, String>)>>,
    perks_error: Option<String>,
    // Backup
    export_note: Option<(Tone, String)>,
    import_note: Option<(Tone, String)>,
    export_slot: Option<Slot<Result<Option<String>, String>>>,
    open_slot: Option<Slot<Result<Option<Opened>, String>>>,
    opened: Option<Opened>,
    mode: usize,
    apply_error: Option<String>,
    confirm: bool,
    confirm_shown: bool,
    // Pictures (avatars, badges), by URL
    images: HashMap<String, Img>,
    outline: Option<ID2D1SolidColorBrush>,
}

// ---- workers -------------------------------------------------------------------------------

/// Runs `work` on a worker thread (the renderer is woken with its answer), or right here when
/// `blocking` (previews, which have no later frame to show it in)
fn general_run<T: Send + 'static>(blocking: bool, work: impl FnOnce() -> T + Send + 'static) -> Slot<T> {
    let slot = Arc::new(Mutex::new(None));
    if blocking {
        *slot.lock().unwrap() = Some(work());
        return slot;
    }
    let out = slot.clone();
    std::thread::spawn(move || {
        let v = work();
        *out.lock().unwrap() = Some(v);
        crate::render::wake();
    });
    slot
}

/// The answer in `slot`, if it came; the slot is emptied when it did
fn general_take<T>(slot: &mut Option<Slot<T>>) -> Option<T> {
    let v = slot.as_ref().and_then(|s| s.lock().unwrap().take());
    if v.is_some() {
        *slot = None;
    }
    v
}

fn general_agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(Duration::from_secs(15)).user_agent("evi-app").build()
}

fn general_transport(t: &ureq::Transport) -> String {
    match t.message() {
        Some(m) => format!("{}: {m}", t.kind()),
        None => t.kind().to_string(),
    }
}

// ---- Evi's version and releases --------------------------------------------------------------

/// The version of the Evi in the data folder: core/package.json, else what its main.js was built
/// as (it sends it to evi.rest as X-Evi-Version), else the newest notes in releases.json
fn general_version(dir: &Path) -> Option<String> {
    let core = dir.join("core");
    let read_json = |p: PathBuf| std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok());
    if let Some(v) = read_json(core.join("package.json")).and_then(|v| v.get("version").and_then(|v| v.as_str()).map(String::from)) {
        return Some(v);
    }
    if let Ok(main) = std::fs::read_to_string(core.join("main.js")) {
        for marker in ["\"X-Evi-Version\":\"", "const current=\""] {
            if let Some(at) = main.find(marker) {
                let rest = &main[at + marker.len()..];
                if let Some(end) = rest.find('"') {
                    let v = &rest[..end];
                    if general_is_version(v) {
                        return Some(v.to_string());
                    }
                }
            }
        }
    }
    read_json(core.join("releases.json"))
        .and_then(|v| v.pointer("/releases/0/version").and_then(|v| v.as_str()).map(String::from))
}

fn general_is_version(v: &str) -> bool {
    let (core, pre) = match v.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (v, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    (1..=4).contains(&parts.len())
        && parts.iter().all(|p| !p.is_empty() && p.len() <= 9 && p.bytes().all(|b| b.is_ascii_digit()))
        && pre.is_none_or(|p| !p.is_empty() && p.len() <= 32 && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-'))
}

/// "v1.2.3-beta.1+build" -> "1.2.3-beta.1"
fn general_clean(tag: &str) -> String {
    let t = tag.trim();
    let t = t.strip_prefix(['v', 'V']).unwrap_or(t);
    t.split('+').next().unwrap_or("").to_string()
}

#[cfg(test)]
/// Evi's compareVersions: 1.2 == 1.2.0 < 1.10.0, a prerelease before its release, invalid lowest
fn general_compare(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering::*;
    let (va, vb) = (general_is_version(a), general_is_version(b));
    if !va || !vb {
        return va.cmp(&vb);
    }
    let split = |v: &str| -> (Vec<u64>, Option<String>) {
        match v.split_once('-') {
            Some((c, p)) => (c.split('.').map(|n| n.parse().unwrap_or(0)).collect(), Some(p.to_string())),
            None => (v.split('.').map(|n| n.parse().unwrap_or(0)).collect(), None),
        }
    };
    let ((ca, pa), (cb, pb)) = (split(a), split(b));
    for i in 0..ca.len().max(cb.len()) {
        let o = ca.get(i).unwrap_or(&0).cmp(cb.get(i).unwrap_or(&0));
        if o != Equal {
            return o;
        }
    }
    match (pa, pb) {
        (None, None) => Equal,
        (None, Some(_)) => Greater,
        (Some(_), None) => Less,
        (Some(pa), Some(pb)) => {
            let (xa, xb): (Vec<&str>, Vec<&str>) = (pa.split('.').collect(), pb.split('.').collect());
            for i in 0..xa.len().max(xb.len()) {
                let (Some(x), Some(y)) = (xa.get(i), xb.get(i)) else {
                    return if xa.len() < xb.len() { Less } else { Greater };
                };
                let (nx, ny) = (x.bytes().all(|b| b.is_ascii_digit()), y.bytes().all(|b| b.is_ascii_digit()));
                let o = if nx && ny {
                    x.parse::<u64>().unwrap_or(0).cmp(&y.parse::<u64>().unwrap_or(0))
                } else if nx != ny {
                    if nx { Less } else { Greater }
                } else {
                    x.cmp(y)
                };
                if o != Equal {
                    return o;
                }
            }
            Equal
        }
    }
}

/// `**bold**`, `code` and [links](..) as plain words
fn general_md_inline(s: &str) -> String {
    let s = s.replace("**", "").replace('`', "");
    let mut out = String::new();
    let mut rest = s.as_str();
    while let Some(open) = rest.find('[') {
        let Some(close) = rest[open..].find("](").map(|i| open + i) else { break };
        let Some(end) = rest[close..].find(')').map(|i| close + i) else { break };
        out.push_str(&rest[..open]);
        out.push_str(&rest[open + 1..close]);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

/// GitHub's release notes as headings, paragraphs and lists (Evi's Notes)
fn general_notes(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut list: Vec<String> = Vec::new();
    let flush = |blocks: &mut Vec<Block>, list: &mut Vec<String>| {
        if !list.is_empty() {
            blocks.push(Block::List(std::mem::take(list)));
        }
    };
    for raw in text.lines() {
        let line = general_md_inline(raw.trim());
        if line.is_empty() {
            flush(&mut blocks, &mut list);
            continue;
        }
        if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            list.push(item.trim_start().to_string());
            continue;
        }
        flush(&mut blocks, &mut list);
        let hashes = line.bytes().take_while(|b| *b == b'#').count();
        if (1..=6).contains(&hashes) && line[hashes..].starts_with(char::is_whitespace) {
            blocks.push(Block::Heading(line[hashes..].trim().to_string()));
        } else {
            blocks.push(Block::Para(line));
        }
    }
    flush(&mut blocks, &mut list);
    blocks
}

fn general_release(json: &Value) -> Option<Release> {
    let tag = json.get("tag_name")?.as_str()?;
    if json.get("draft").and_then(|v| v.as_bool()) == Some(true) {
        return None;
    }
    let version = general_clean(tag);
    let url = json
        .get("html_url")
        .and_then(|v| v.as_str())
        .filter(|u| u.starts_with("https://github.com/"))
        .map_or(format!("https://github.com/{RELEASE_REPO}/releases"), String::from);
    let body: String = json.get("body").and_then(|v| v.as_str()).unwrap_or("").trim().chars().take(4000).collect();
    let prerelease = json.get("prerelease").and_then(|v| v.as_bool()) == Some(true) || version.contains('-');
    Some(Release { version, url, prerelease, notes: general_notes(&body) })
}

/// Evi for Phoenix's own releases (`phoenix-v` tags), as update.rs picks them
fn general_check_phoenix(beta: bool) -> UpdateStatus {
    let list = match crate::update::releases() {
        Ok(l) => l,
        Err(e) => return UpdateStatus::Error(format!("Couldn\u{2019}t reach GitHub: {e}")),
    };
    let Some((found, r)) = crate::update::pick_release(&list, env!("CARGO_PKG_VERSION"), beta) else { return UpdateStatus::Current };
    match general_release(r) {
        // Every Evi for Phoenix release is marked prerelease on GitHub: a beta is one with a "-"
        Some(rel) => UpdateStatus::Available(Release { prerelease: found.version.contains('-'), version: found.version, ..rel }),
        None => UpdateStatus::Current,
    }
}

// ---- evi.rest ------------------------------------------------------------------------------

/// `apiUrl` in store.json (https only), else evi.rest
fn general_api(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("store.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("apiUrl").and_then(|v| v.as_str()).map(|s| s.trim().trim_end_matches('/').to_string()))
        .filter(|s| s.starts_with("https://"))
        .unwrap_or_else(|| DEFAULT_API.to_string())
}

fn general_install_ok(id: &str) -> bool {
    let b = id.as_bytes();
    let hex = |r: std::ops::Range<usize>| b[r].iter().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c));
    b.len() == 36
        && b[8] == b'-'
        && b[13] == b'-'
        && b[18] == b'-'
        && b[23] == b'-'
        && hex(0..8)
        && hex(9..13)
        && b[14] == b'4'
        && hex(15..18)
        && matches!(b[19], b'8' | b'9' | b'a' | b'b')
        && hex(20..23)
        && hex(24..36)
}

fn general_install_id(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join("install-id")).ok().map(|s| s.trim().to_string()).filter(|s| general_install_ok(s))
}

/// A new random install id (a v4 UUID), as Evi makes one
fn general_new_install_id() -> String {
    let n = unsafe { windows::Win32::System::Com::CoCreateGuid() }.map(|g| g.to_u128()).unwrap_or_else(|_| {
        let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        t ^ ((std::process::id() as u128) << 64)
    });
    let mut b = n.to_be_bytes();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

/// A request to evi.rest as this install, answered as JSON (Evi's apiRequest)
fn general_request(method: &str, url: &str, install: &str, body: Option<Value>) -> Result<Value, String> {
    let r = general_agent().request(method, url).set("X-Evi-Install", install).set("Accept", "application/json");
    let r = match body {
        Some(b) => r.send_json(b),
        None => r.call(),
    };
    match r {
        Ok(resp) => resp.into_json::<Value>().map_err(|_| "The API answered without JSON".to_string()),
        Err(ureq::Error::Status(code, resp)) => {
            let json: Option<Value> = resp.into_json().ok();
            Err(json
                .and_then(|j| j.get("error").and_then(|e| e.as_str()).map(|s| s.chars().take(200).collect()))
                .unwrap_or(format!("The API answered {code}")))
        }
        Err(ureq::Error::Transport(t)) => Err(general_transport(&t)),
    }
}

fn general_user(json: &Value) -> Option<User> {
    let u = json.get("user")?;
    let id = u.get("id")?.as_str()?;
    if !(17..=20).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let s = |k: &str| u.get(k).and_then(|v| v.as_str()).map(|s| s.chars().take(64).collect::<String>());
    Some(User { id: id.to_string(), username: s("username")?, global_name: s("globalName"), avatar: s("avatar").filter(|a| general_avatar_hash(a)) })
}

fn general_avatar_hash(a: &str) -> bool {
    let h = a.strip_prefix("a_").unwrap_or(a);
    h.len() == 32 && h.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Discord's avatar URL (a still PNG), or its default avatar
fn general_avatar_url(user_id: &str, avatar: Option<&str>, size: u32) -> String {
    match avatar {
        Some(a) => format!("https://cdn.discordapp.com/avatars/{user_id}/{a}.png?size={size}"),
        None => format!("https://cdn.discordapp.com/embed/avatars/{}.png", user_id.parse::<u64>().map_or(0, |n| (n >> 22) % 6)),
    }
}

fn general_get_json(url: &str) -> Result<Value, String> {
    match general_agent().get(url).set("Accept", "application/json").call() {
        Ok(r) => r.into_json().map_err(|e| e.to_string()),
        Err(ureq::Error::Status(code, _)) => Err(format!("evi.rest answered {code}")),
        Err(ureq::Error::Transport(t)) => Err(general_transport(&t)),
    }
}

fn general_supporters(json: &Value) -> Vec<Supporter> {
    json.get("supporters")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|s| {
                    Some(Supporter {
                        user_id: s.get("userId")?.as_str()?.to_string(),
                        name: s.get("name")?.as_str()?.to_string(),
                        avatar: s.get("avatar").and_then(|v| v.as_str()).filter(|a| general_avatar_hash(a)).map(String::from),
                        since: s.get("since")?.as_f64()?,
                        level: s.get("level").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn general_level_name(badge: &str) -> String {
    TIERS.iter().find(|t| t.0 == badge).map_or_else(|| badge.trim_start_matches("supporter-").to_string(), |t| t.1.to_string())
}

/// "3 months": how long, in the largest unit that fits
fn general_how_long(since: f64) -> String {
    let days = general_days(since);
    let (n, unit) = if days >= 365.0 {
        ((days / 365.0).floor(), "year")
    } else if days >= 30.0 {
        ((days / 30.0).floor(), "month")
    } else {
        (days.max(1.0), "day")
    };
    format!("{n} {unit}{}", if n == 1.0 { "" } else { "s" })
}

fn general_now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as f64
}

fn general_days(since: f64) -> f64 {
    ((general_now_ms() - since) / DAY_MS).floor().max(0.0)
}

// ---- pictures ------------------------------------------------------------------------------

/// Downloads an image and decodes it to premultiplied BGRA with WIC (on the worker thread)
fn general_fetch_image(url: &str) -> Result<(u32, u32, Vec<u8>), String> {
    // "file:<path>": a picture on this PC (a badge icon chosen on the Developers page, before it's uploaded)
    if let Some(path) = url.strip_prefix("file:") {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        return unsafe { general_decode(&bytes) }.map_err(|e| e.message().to_string());
    }
    let resp = ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).user_agent("Evi-Phoenix").build().get(url).call().map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    resp.into_reader().take(4 * 1024 * 1024).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    unsafe { general_decode(&bytes) }.map_err(|e| e.message().to_string())
}

unsafe fn general_decode(bytes: &[u8]) -> windows::core::Result<(u32, u32, Vec<u8>)> {
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::*;
    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    let f: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
    let stream = f.CreateStream()?;
    stream.InitializeFromMemory(bytes)?;
    let decoder = f.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?;
    let frame = decoder.GetFrame(0)?;
    let conv = f.CreateFormatConverter()?;
    conv.Initialize(&frame, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
    let (mut w, mut h) = (0, 0);
    conv.GetSize(&mut w, &mut h)?;
    let mut px = vec![0u8; (w * h * 4) as usize];
    conv.CopyPixels(std::ptr::null(), w * 4, &mut px)?;
    Ok((w, h, px))
}

// ---- time ----------------------------------------------------------------------------------

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

/// (year, month, day) of a day count since 1970 (Howard Hinnant's civil_from_days)
fn general_civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}

/// Now as JavaScript's toISOString writes it
fn general_iso_now() -> String {
    let ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64;
    let (secs, milli) = (ms.div_euclid(1000), ms.rem_euclid(1000));
    let (y, m, d) = general_civil(secs.div_euclid(86_400));
    let t = secs.rem_euclid(86_400);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{milli:03}Z", t / 3600, t / 60 % 60, t % 60)
}

/// UTC milliseconds to the local wall clock
fn general_local(ms: f64) -> windows::Win32::Foundation::SYSTEMTIME {
    use windows::Win32::Foundation::SYSTEMTIME;
    let ms = ms as i64;
    let secs = ms.div_euclid(1000);
    let (y, m, d) = general_civil(secs.div_euclid(86_400));
    let t = secs.rem_euclid(86_400);
    let utc = SYSTEMTIME {
        wYear: y as u16,
        wMonth: m as u16,
        wDay: d as u16,
        wHour: (t / 3600) as u16,
        wMinute: (t / 60 % 60) as u16,
        wSecond: (t % 60) as u16,
        wMilliseconds: ms.rem_euclid(1000) as u16,
        wDayOfWeek: 0,
    };
    let mut local = utc;
    unsafe {
        let _ = windows::Win32::System::Time::SystemTimeToTzSpecificLocalTime(None, &utc, &mut local);
    }
    local
}

/// "2026-12-11T20:40:00.000Z" to UTC milliseconds
fn general_parse_iso(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' || !s.ends_with('Z') {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d, hh, mm, ss) = (n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?);
    let milli = s[19..s.len() - 1].strip_prefix('.').and_then(|f| format!("{:0<3}", f).get(0..3)?.parse::<i64>().ok()).unwrap_or(0);
    // days_from_civil
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = if y2 >= 0 { y2 } else { y2 - 399 } / 400;
    let yoe = y2 - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 86_400 + hh * 3600 + mm * 60 + ss) * 1000 + milli) as f64)
}

/// "Dec 11, 2026, 9:40 PM" (dateStyle medium, timeStyle short)
fn general_date_time(iso: &str) -> String {
    let Some(ms) = general_parse_iso(iso) else { return iso.to_string() };
    let t = general_local(ms);
    let h12 = if t.wHour % 12 == 0 { 12 } else { t.wHour % 12 };
    format!("{} {}, {}, {}:{:02} {}", &MONTHS[(t.wMonth as usize).clamp(1, 12) - 1][..3], t.wDay, t.wYear, h12, t.wMinute, if t.wHour < 12 { "AM" } else { "PM" })
}

/// "November 6, 2026" (dateStyle long)
fn general_long_date(ms: f64) -> String {
    let t = general_local(ms);
    format!("{} {}, {}", MONTHS[(t.wMonth as usize).clamp(1, 12) - 1], t.wDay, t.wYear)
}

/// evi-backup-2026-09-26.json, in local time
fn general_backup_name() -> String {
    let t = general_local(general_now_ms());
    format!("evi-backup-{:04}-{:02}-{:02}.json", t.wYear, t.wMonth, t.wDay)
}

// ---- backups: Evi's format (src/shared/backup.ts) ------------------------------------------

fn general_is_theme_file(file: &str) -> bool {
    file.to_lowercase().ends_with(".css")
}

/// A plain file name inside the themes folder: no folders, no reserved characters
fn general_safe_theme_file(file: &str) -> bool {
    file.chars().count() <= 200
        && general_is_theme_file(file)
        && !file.chars().any(|c| "\\/:*?\"<>|".contains(c) || (c as u32) < 0x20)
        && !file.starts_with(['.', ' ', '\t', '\n', '\r'])
        && !["__proto__", "constructor", "prototype"].contains(&file)
}

/// Settings as Evi's main holds them: the file over the defaults
fn general_read_settings(dir: &Path) -> Value {
    let mut s = std::fs::read_to_string(dir.join("settings.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .filter(|v| v.is_object())
        .unwrap_or(json!({}));
    let o = s.as_object_mut().unwrap();
    o.entry("plugins").or_insert(json!({}));
    o.entry("quickCss").or_insert(json!(true));
    o.entry("enabledThemes").or_insert(json!([]));
    s
}

/// What a backup is made from, and restored over
fn general_source(dir: &Path) -> Source {
    let settings = general_read_settings(dir);
    let quick_css = std::fs::read_to_string(dir.join("quick.css")).unwrap_or_default();
    let mut themes = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir.join("themes")) {
        for e in entries.flatten() {
            let file = e.file_name().to_string_lossy().into_owned();
            if !general_is_theme_file(&file) || e.metadata().map_or(true, |m| !m.is_file() || m.len() > MAX_THEME_BYTES) {
                continue;
            }
            if let Ok(css) = std::fs::read_to_string(e.path()) {
                themes.push((file, css));
            }
        }
    }
    let mut plugins = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir.join("plugins")) {
        for e in entries.flatten() {
            let Some(m) = std::fs::read_to_string(e.path().join("manifest.json")).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) else { continue };
            let Some(id) = m.get("id").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) else { continue };
            let native = m.get("native").is_some_and(|v| v.as_bool().unwrap_or(false) || v.as_str().is_some_and(|s| !s.is_empty()));
            let switches = m.get("chromiumSwitches").and_then(|v| v.as_object()).is_some_and(|o| !o.is_empty());
            plugins.push(Manifest {
                id: id.to_string(),
                name: m.get("name").and_then(|v| v.as_str()).unwrap_or(id).to_string(),
                enabled_by_default: m.get("enabledByDefault").and_then(|v| v.as_bool()).unwrap_or(false),
                beyond: native || switches,
            });
        }
    }
    Source { settings, quick_css, themes, plugins }
}

fn general_enabled(settings: &Value, m: &Manifest) -> bool {
    settings.get("plugins").and_then(|p| p.get(&m.id)).and_then(|e| e.get("enabled")).and_then(|v| v.as_bool()).unwrap_or(m.enabled_by_default)
}

fn general_locale_sort(list: &mut [String]) {
    list.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b)));
}

/// JSON.stringify(value, null, 4)
fn general_json(v: &Value, depth: usize, out: &mut String) {
    let indent = |out: &mut String, d: usize| out.extend(std::iter::repeat_n(' ', d * 4));
    match v {
        Value::Array(a) if !a.is_empty() => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push('\n');
                indent(out, depth + 1);
                general_json(x, depth + 1, out);
            }
            out.push('\n');
            indent(out, depth);
            out.push(']');
        }
        Value::Object(o) if !o.is_empty() => {
            out.push('{');
            for (i, (k, x)) in o.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push('\n');
                indent(out, depth + 1);
                out.push_str(&serde_json::to_string(k).unwrap_or_default());
                out.push_str(": ");
                general_json(x, depth + 1, out);
            }
            out.push('\n');
            indent(out, depth);
            out.push('}');
        }
        other => out.push_str(&serde_json::to_string(other).unwrap_or_default()),
    }
}

/// Evi's buildBackup, written as Evi writes it (keys in its order, 4 spaces)
fn general_build_backup(src: &Source, version: &str, created_at: &str) -> String {
    let mut themes: Vec<&(String, String)> = src.themes.iter().collect();
    themes.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()).then_with(|| a.0.cmp(&b.0)));
    let mut plugins: Vec<&Manifest> = src.plugins.iter().collect();
    plugins.sort_by(|a, b| a.id.to_lowercase().cmp(&b.id.to_lowercase()).then_with(|| a.id.cmp(&b.id)));
    let fields: Vec<(&str, Value)> = vec![
        ("format", json!("evi-backup")),
        ("version", json!(1)),
        ("createdAt", json!(created_at)),
        ("eviVersion", json!(version)),
        ("settings", src.settings.clone()),
        ("quickCss", json!(src.quick_css)),
        ("themes", Value::Array(themes.iter().map(|(file, css)| json!({ "file": file, "css": css })).collect())),
        (
            "plugins",
            Value::Array(plugins.iter().map(|m| json!({ "id": m.id, "name": m.name, "source": "user", "enabled": general_enabled(&src.settings, m) })).collect()),
        ),
    ];
    // Object keys in Evi's order (serde_json would sort them)
    let mut out = String::from("{");
    for (i, (k, v)) in fields.iter().enumerate() {
        out.push_str(if i == 0 { "\n    " } else { ",\n    " });
        out.push_str(&format!("\"{k}\": "));
        general_json(v, 1, &mut out);
    }
    out.push_str("\n}");
    out
}

fn general_bad_key(k: &str) -> bool {
    k.is_empty() || k.chars().count() > 128 || ["__proto__", "constructor", "prototype"].contains(&k)
}

/// Evi's parseBackup: strict, and only what Evi understands is kept
fn general_parse_backup(text: &str) -> Result<Backup, String> {
    if text.len() as u64 > MAX_BACKUP_BYTES {
        return Err("That file is larger than 16 MB".into());
    }
    let raw: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|_| "That file isn\u{2019}t valid JSON".to_string())?;
    let Some(o) = raw.as_object().filter(|o| o.get("format").and_then(|v| v.as_str()) == Some("evi-backup")) else {
        return Err("That file isn't a Evi backup".into());
    };
    let version = o.get("version").and_then(|v| v.as_f64()).filter(|v| v.fract() == 0.0).ok_or("The backup has no valid version")?;
    if version > 1.0 {
        return Err(format!("The backup was made by a newer Evi (format {version}), update Evi to restore it"));
    }
    if version != 1.0 {
        return Err(format!("Unsupported backup format {version}"));
    }
    let text_of = |v: Option<&Value>, where_: &str, max: usize| -> Result<String, String> {
        v.and_then(|v| v.as_str()).filter(|s| s.encode_utf16().count() <= max).map(String::from).ok_or(format!("{where_} must be text"))
    };
    let created_at = text_of(o.get("createdAt"), "createdAt", 64)?;
    if !created_at.bytes().any(|b| b.is_ascii_digit()) {
        return Err("createdAt isn't a date".into());
    }
    let evi_version = text_of(o.get("eviVersion"), "eviVersion", 64)?;

    // settings
    let s = o.get("settings").and_then(|v| v.as_object()).ok_or("settings must be an object")?;
    let ps = s.get("plugins").and_then(|v| v.as_object()).ok_or("settings.plugins must be an object")?;
    let mut plugins = Map::new();
    for (id, entry) in ps {
        if general_bad_key(id) {
            return Err(format!("A plugin in settings has an invalid name: {}", json!(id.chars().take(40).collect::<String>())));
        }
        let e = entry.as_object().ok_or(format!("settings of {id} must be an object"))?;
        let mut clean = Map::new();
        if let Some(v) = e.get("enabled") {
            clean.insert("enabled".into(), json!(v.as_bool().ok_or(format!("{id}.enabled must be true or false"))?));
        }
        if let Some(v) = e.get("settings") {
            let so = v.as_object().ok_or(format!("{id}.settings must be an object"))?;
            if let Some(k) = so.keys().find(|k| general_bad_key(k)) {
                return Err(format!("A setting of {id} has an invalid name: {}", json!(k.chars().take(40).collect::<String>())));
            }
            clean.insert("settings".into(), v.clone());
        }
        plugins.insert(id.clone(), Value::Object(clean));
    }
    let quick = s.get("quickCss").and_then(|v| v.as_bool()).ok_or("settings.quickCss must be true or false")?;
    let et = s.get("enabledThemes").and_then(|v| v.as_array()).ok_or("settings.enabledThemes must be a list")?;
    let mut enabled_themes = Vec::new();
    for (i, f) in et.iter().enumerate() {
        enabled_themes.push(json!(text_of(Some(f), &format!("settings.enabledThemes[{i}]"), 256)?));
    }
    let settings = json!({ "plugins": plugins, "quickCss": quick, "enabledThemes": enabled_themes });

    // themes
    let ts_ = o.get("themes").and_then(|v| v.as_array()).ok_or("themes must be a list")?;
    let mut seen = std::collections::HashSet::new();
    let mut themes = Vec::new();
    for (i, t) in ts_.iter().enumerate() {
        let t = t.as_object().ok_or(format!("themes[{i}] must be an object"))?;
        let file = text_of(t.get("file"), &format!("themes[{i}].file"), 256)?;
        if !general_safe_theme_file(&file) {
            return Err(format!("themes[{i}] has an unsafe file name: {}", json!(file.chars().take(60).collect::<String>())));
        }
        if !seen.insert(file.to_lowercase()) {
            return Err(format!("The theme {file} is in the backup twice"));
        }
        let css = text_of(t.get("css"), &format!("themes[{i}].css"), MAX_THEME_BYTES as usize)?;
        if css.contains('\0') {
            return Err(format!("The theme {file} isn't text"));
        }
        themes.push((file, css));
    }

    // plugins
    let pl = o.get("plugins").and_then(|v| v.as_array()).ok_or("plugins must be a list")?;
    let mut bplugins = Vec::new();
    for (i, p) in pl.iter().enumerate() {
        let p = p.as_object().ok_or(format!("plugins[{i}] must be an object"))?;
        let id = text_of(p.get("id"), &format!("plugins[{i}].id"), 256)?;
        if general_bad_key(&id) {
            return Err(format!("plugins[{i}] has an invalid name: {}", json!(id.chars().take(40).collect::<String>())));
        }
        let name = text_of(p.get("name"), &format!("plugins[{i}].name"), 256)?;
        let source = p.get("source").and_then(|v| v.as_str()).filter(|s| *s == "user" || *s == "dev").ok_or(format!("plugins[{i}].source must be \"user\" or \"dev\""))?;
        let enabled = p.get("enabled").and_then(|v| v.as_bool()).ok_or(format!("plugins[{i}].enabled must be true or false"))?;
        bplugins.push(BPlugin { id, name, dev: source == "dev", enabled });
    }
    let quick_css = text_of(o.get("quickCss"), "quickCss", MAX_BACKUP_BYTES as usize)?;
    Ok(Backup { created_at, evi_version, settings, quick_css, themes, plugins: bplugins })
}

/// The unique entries in order, then only the last (one theme at a time)
fn general_last_unique(list: Vec<String>) -> Vec<Value> {
    let mut seen = Vec::new();
    for f in list {
        if !seen.contains(&f) {
            seen.push(f);
        }
    }
    seen.pop().map(|f| vec![json!(f)]).unwrap_or_default()
}

fn general_strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
}

/// Evi's planImport: what restoring `b` over `cur` does, merged or replacing
fn general_plan(cur: &Source, b: &Backup, replace: bool) -> Plan {
    let existing: HashMap<String, &(String, String)> = cur.themes.iter().map(|t| (t.0.to_lowercase(), t)).collect();
    let on_disk = |f: &str| existing.get(&f.to_lowercase()).map_or(f.to_string(), |t| t.0.clone());
    let mut themes = Vec::new();
    let (mut added, mut over) = (Vec::new(), Vec::new());
    for (file, css) in &b.themes {
        match existing.get(&file.to_lowercase()) {
            None => added.push(file.clone()),
            Some(have) if &have.1 != css => over.push(have.0.clone()),
            _ => continue,
        }
        themes.push((on_disk(file), css.clone()));
    }
    let from_backup: Vec<String> = general_strings(b.settings.get("enabledThemes")).iter().map(|f| on_disk(f)).collect();
    let cur_themes = general_strings(cur.settings.get("enabledThemes"));
    let mut settings = cur.settings.clone();
    if replace {
        settings["plugins"] = b.settings["plugins"].clone();
        settings["quickCss"] = b.settings["quickCss"].clone();
        settings["enabledThemes"] = Value::Array(general_last_unique(from_backup));
    } else {
        let mut plugins = cur.settings.get("plugins").and_then(|v| v.as_object()).cloned().unwrap_or_default();
        if let Some(incoming) = b.settings.get("plugins").and_then(|v| v.as_object()) {
            for (id, entry) in incoming {
                let mine = plugins.get(id).and_then(|v| v.as_object()).cloned().unwrap_or_default();
                let mut merged = mine.clone();
                if let Some(e) = entry.get("enabled") {
                    merged.insert("enabled".into(), e.clone());
                }
                let theirs = entry.get("settings").and_then(|v| v.as_object());
                let ours = mine.get("settings").and_then(|v| v.as_object());
                if theirs.is_some() || ours.is_some() {
                    let mut s = ours.cloned().unwrap_or_default();
                    for (k, v) in theirs.cloned().unwrap_or_default() {
                        s.insert(k, v);
                    }
                    merged.insert("settings".into(), Value::Object(s));
                }
                plugins.insert(id.clone(), Value::Object(merged));
            }
        }
        settings["plugins"] = Value::Object(plugins);
        settings["quickCss"] = b.settings["quickCss"].clone();
        let mut all = cur_themes.clone();
        all.extend(from_backup);
        settings["enabledThemes"] = Value::Array(general_last_unique(all));
    }

    let (mut on, mut off) = (Vec::new(), Vec::new());
    for m in &cur.plugins {
        let (before, after) = (general_enabled(&cur.settings, m), general_enabled(&settings, m));
        if after && !before {
            on.push(m.name.clone());
        }
        if before && !after {
            off.push(m.name.clone());
        }
    }
    let name_of = |id: &str| {
        cur.plugins.iter().find(|m| m.id == id).map(|m| m.name.clone()).or_else(|| b.plugins.iter().find(|p| p.id == id).map(|p| p.name.clone())).unwrap_or(id.to_string())
    };
    let plugin_settings_of = |s: &Value, id: &str| s.get("plugins").and_then(|p| p.get(id)).and_then(|e| e.get("settings")).cloned().unwrap_or(json!({}));
    let mut ids: Vec<String> = Vec::new();
    for s in [&cur.settings, &settings] {
        for k in s.get("plugins").and_then(|v| v.as_object()).map(|o| o.keys().cloned().collect::<Vec<_>>()).unwrap_or_default() {
            if !ids.contains(&k) {
                ids.push(k);
            }
        }
    }
    let mut changed: Vec<String> = ids.iter().filter(|id| plugin_settings_of(&cur.settings, id) != plugin_settings_of(&settings, id)).map(|id| name_of(id)).collect();
    let missing: Vec<BPlugin> = b.plugins.iter().filter(|p| !cur.plugins.iter().any(|m| m.id == p.id)).cloned().collect();
    let is_on = general_strings(settings.get("enabledThemes"));
    let mut themes_on: Vec<String> = is_on.iter().filter(|f| !cur_themes.contains(f)).cloned().collect();
    let mut themes_off: Vec<String> = cur_themes.iter().filter(|f| !is_on.contains(f)).cloned().collect();

    let mut quick_css = None;
    let mut quick = QuickChange::Unchanged;
    if b.quick_css != cur.quick_css {
        if replace || cur.quick_css.trim().is_empty() {
            quick_css = Some(b.quick_css.clone());
            quick = QuickChange::Replaced;
        } else {
            quick = QuickChange::Kept;
        }
    }
    let quick_toggle = (settings.get("quickCss") != cur.settings.get("quickCss")).then(|| settings.get("quickCss").and_then(|v| v.as_bool()).unwrap_or(false));
    for l in [&mut on, &mut off, &mut changed, &mut added, &mut over, &mut themes_on, &mut themes_off] {
        general_locale_sort(l);
    }
    let listed = on.len() + off.len() + changed.len() + themes.len() + themes_on.len() + themes_off.len() + quick_css.is_some() as usize + quick_toggle.is_some() as usize;
    let changes = if listed > 0 { listed } else { (cur.settings != settings) as usize };
    Plan {
        settings,
        quick_css,
        themes,
        preview: Preview {
            plugins_on: on,
            plugins_off: off,
            plugin_settings: changed,
            missing,
            themes_added: added,
            themes_over: over,
            themes_on,
            themes_off,
            quick,
            quick_toggle,
            changes,
        },
    }
}

/// Plugins the plan turns on that reach beyond Discord's page stay as they were (Evi asks about
/// those in a dialog of its own); their names
fn general_hold(cur: &Source, plan: &mut Plan) -> Vec<String> {
    let mut held = Vec::new();
    for m in cur.plugins.iter().filter(|m| m.beyond) {
        if general_enabled(&cur.settings, m) || !general_enabled(&plan.settings, m) {
            continue;
        }
        let was = cur.settings.get("plugins").and_then(|p| p.get(&m.id)).and_then(|e| e.get("enabled")).cloned();
        if let Some(entry) = plan.settings["plugins"].get_mut(&m.id).and_then(|e| e.as_object_mut()) {
            match was {
                Some(v) => {
                    entry.insert("enabled".into(), v);
                }
                None => {
                    entry.remove("enabled");
                }
            }
        }
        held.push(m.name.clone());
    }
    held
}

/// Writes the plan, all or nothing (Evi's commitFiles + saveSettings): theme files and Quick CSS
/// staged and renamed into place, then settings.json; anything already replaced is put back if a
/// step fails
fn general_apply(dir: &Path, plan: &Plan) -> Result<(), String> {
    let mut writes: Vec<(PathBuf, &str)> = Vec::new();
    for (file, css) in &plan.themes {
        let base = Path::new(file).file_name().map(|f| f.to_owned()).unwrap_or_default();
        writes.push((dir.join("themes").join(base), css));
    }
    if let Some(q) = &plan.quick_css {
        writes.push((dir.join("quick.css"), q));
    }
    let _ = std::fs::create_dir_all(dir.join("themes"));
    let mut staged: Vec<(PathBuf, PathBuf, Option<String>)> = Vec::new();
    let write_failed = |e: std::io::Error| format!("Couldn\u{2019}t write the files, nothing was changed: {e}");
    for (path, data) in &writes {
        let mut tmp = path.clone().into_os_string();
        tmp.push(".evi-import");
        let tmp = PathBuf::from(tmp);
        if let Err(e) = std::fs::write(&tmp, data) {
            for (_, t, _) in &staged {
                let _ = std::fs::remove_file(t);
            }
            return Err(write_failed(e));
        }
        let previous = path.exists().then(|| std::fs::read_to_string(path).unwrap_or_default());
        staged.push((path.clone(), tmp, previous));
    }
    let undo = |done: &[&(PathBuf, PathBuf, Option<String>)]| {
        for (path, _, previous) in done {
            let _ = match previous {
                Some(p) => std::fs::write(path, p),
                None => std::fs::remove_file(path),
            };
        }
    };
    let mut done = Vec::new();
    for entry in &staged {
        if let Err(e) = std::fs::rename(&entry.1, &entry.0) {
            undo(&done);
            for (_, t, _) in &staged {
                let _ = std::fs::remove_file(t);
            }
            return Err(write_failed(e));
        }
        done.push(entry);
    }
    let mut text = String::new();
    general_json(&plan.settings, 0, &mut text);
    let settings = dir.join("settings.json");
    let tmp = dir.join("settings.json.tmp");
    if let Err(e) = std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &settings)) {
        let _ = std::fs::remove_file(&tmp);
        undo(&done);
        return Err(format!("Couldn\u{2019}t save settings, nothing was changed: {e}"));
    }
    Ok(())
}

/// Reads and checks a backup file (Evi's readBackup)
fn general_read_backup(path: &Path) -> Result<Backup, String> {
    let read_failed = |e: std::io::Error| format!("Couldn\u{2019}t read that file: {e}");
    if std::fs::metadata(path).map_err(read_failed)?.len() > MAX_BACKUP_BYTES {
        return Err("That file is larger than 16 MB".into());
    }
    let bytes = std::fs::read(path).map_err(read_failed)?;
    let text = String::from_utf8(bytes).map_err(|_| "That file isn\u{2019}t text".to_string())?;
    general_parse_backup(&text)
}

/// Windows' own Save or Open dialog for a backup file, owned by Phoenix's window. Runs on a worker
/// thread with COM of its own. None when it's closed without a file. EVI_TEST_BACKUP_PATH answers
/// both instead, as in Evi's tests.
fn general_pick(save: bool, name: &str) -> Result<Option<PathBuf>, String> {
    if let Some(p) = std::env::var_os("EVI_TEST_BACKUP_PATH") {
        return Ok(Some(PathBuf::from(p)));
    }
    use windows::core::{w, HSTRING};
    use windows::Win32::Foundation::{ERROR_CANCELLED, HANDLE, HWND};
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::*;
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let result = (|| -> windows::core::Result<Option<PathBuf>> {
            let dialog: IFileDialog = if save {
                CoCreateInstance::<_, IFileSaveDialog>(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?.cast()?
            } else {
                CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?.cast()?
            };
            let backup = COMDLG_FILTERSPEC { pszName: w!("Evi backup"), pszSpec: w!("*.json") };
            let all = COMDLG_FILTERSPEC { pszName: w!("All files"), pszSpec: w!("*.*") };
            if save {
                dialog.SetTitle(w!("Save Evi backup"))?;
                dialog.SetFileTypes(&[backup])?;
                dialog.SetFileName(&HSTRING::from(name))?;
                if let Ok(docs) = SHGetKnownFolderItem::<_, IShellItem>(&FOLDERID_Documents, KF_FLAG_DEFAULT, HANDLE::default()) {
                    let _ = dialog.SetFolder(&docs);
                }
            } else {
                dialog.SetTitle(w!("Restore Evi backup"))?;
                dialog.SetFileTypes(&[backup, all])?;
            }
            dialog.SetFileTypeIndex(1)?;
            dialog.SetDefaultExtension(w!("json"))?;
            let options = dialog.GetOptions()?;
            let extra = if save { FOS_OVERWRITEPROMPT } else { FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST };
            dialog.SetOptions(options | FOS_FORCEFILESYSTEM | extra)?;
            let owner = (*crate::uia::MAIN.lock().unwrap()).map_or(HWND::default(), |h| HWND(h as _));
            let _held = crate::uia::Dialog::open();
            if let Err(e) = dialog.Show(owner) {
                if e.code() == ERROR_CANCELLED.to_hresult() {
                    return Ok(None);
                }
                return Err(e);
            }
            let item = dialog.GetResult()?;
            let p = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as _));
            Ok(Some(PathBuf::from(path)))
        })();
        if init.is_ok() {
            CoUninitialize();
        }
        result.map_err(|e| e.message().to_string())
    }
}

/// One line per kind of change, in plain words (BackupTab's describe)
fn general_describe(p: &Preview) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = |one: &str, other: &str, items: &[String]| {
        if !items.is_empty() {
            let template = if items.len() == 1 { one } else { other };
            lines.push(template.replace("{count}", &items.len().to_string()).replace("{list}", &items.join(", ")));
        }
    };
    line("Turns on {count} plugin: {list}", "Turns on {count} plugins: {list}", &p.plugins_on);
    line("Turns off {count} plugin: {list}", "Turns off {count} plugins: {list}", &p.plugins_off);
    line("Changes settings of {count} plugin: {list}", "Changes settings of {count} plugins: {list}", &p.plugin_settings);
    line("Adds {count} theme: {list}", "Adds {count} themes: {list}", &p.themes_added);
    line("Overwrites {count} theme with the backup\u{2019}s version: {list}", "Overwrites {count} themes with the backup\u{2019}s version: {list}", &p.themes_over);
    line("Turns on {count} theme: {list}", "Turns on {count} themes: {list}", &p.themes_on);
    line("Turns off {count} theme: {list}", "Turns off {count} themes: {list}", &p.themes_off);
    match p.quick {
        QuickChange::Replaced => lines.push("Replaces your Quick CSS with the backup\u{2019}s".into()),
        QuickChange::Kept => lines.push("Keeps your Quick CSS, the backup\u{2019}s is different. Replace everything to use it.".into()),
        QuickChange::Unchanged => {}
    }
    if let Some(on) = p.quick_toggle {
        lines.push(if on { "Turns Quick CSS on" } else { "Turns Quick CSS off" }.into());
    }
    lines
}

fn general_d2d(c: Colour) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: c.0[0], g: c.0[1], b: c.0[2], a: c.0[3] }
}

// ---- drawing -------------------------------------------------------------------------------

impl Ui {
    /// Whether `tab` was just opened (another tab before, or nothing drawn for a while)
    fn general_opened(&mut self, tab: &'static str) -> bool {
        let g = &mut self.tabs.general;
        let now = Instant::now();
        let fresh = g.seen != tab || g.seen_at.is_none_or(|t| now - t > Duration::from_secs(2));
        if g.seen != tab {
            g.confirm = false;
            g.confirm_shown = false;
        }
        g.seen = tab;
        g.seen_at = Some(now);
        if g.ch72 == 0.0 {
            g.ch72 = 72.0 * self.p.measure("0", &ts(14.0, 400, self.c.subtle, 18.0));
        }
        fresh
    }

    fn general_tone(&self, tone: Tone) -> (Colour, &'static str) {
        match tone {
            Tone::Success => (self.c.positive, "circleCheck"),
            Tone::Warning => (self.c.warning, "warning"),
            Tone::Danger => (self.c.critical, "circleError"),
            Tone::Muted => (self.c.subtle, "clock"),
        }
    }

    /// Evi's Status: an icon and words (12/16, 500); quiet keeps the words subtle. Returns (width, height)
    fn general_status(&self, tone: Tone, quiet: bool, text: &str, x: f32, y: f32, w: f32) -> (f32, f32) {
        let (colour, icon) = self.general_tone(tone);
        self.icon(icon, x, y + 1.0, 14.0, colour);
        let s = ts(12.0, 500, if quiet { self.c.subtle } else { colour }, 16.0);
        let (tw, th) = self.p.text(text, x + 18.0, y, (w - 18.0).max(10.0), &s, true);
        (18.0 + tw, th.max(16.0))
    }

    fn general_status_h(&self, text: &str, w: f32) -> f32 {
        self.p.layout(text, &ts(12.0, 500, self.c.subtle, 16.0), (w - 18.0).max(10.0), true).2.max(16.0)
    }

    /// A Section's head: heading-xl title, its description (72ch at most), and an action at its
    /// end aligned to the bottom. Returns (bottom, action clicked)
    #[allow(clippy::too_many_arguments)]
    fn general_head(&mut self, id: &str, title: &str, desc: Option<&str>, x: f32, y: f32, w: f32, action: Option<(&str, &str, bool, bool)>) -> (f32, bool) {
        let aw = action.map_or(0.0, |(label, icon, ..)| self.button_w(label, (!icon.is_empty()).then_some(icon)));
        let tw = if aw > 0.0 { w - aw - 16.0 } else { w };
        let title_s = ts(24.0, 400, self.c.strong, 30.0);
        let desc_s = ts(14.0, 400, self.c.subtle, 18.0);
        let title_h = self.p.layout(title, &title_s, tw, true).2.max(30.0);
        let dw = tw.min(self.tabs.general.ch72.max(200.0));
        let desc_h = desc.map_or(0.0, |d| 4.0 + self.p.layout(d, &desc_s, dw, true).2);
        let text_h = title_h + desc_h;
        let head_h = if aw > 0.0 { text_h.max(34.0) } else { text_h };
        let ty = y + head_h - text_h;
        self.p.text(title, x, ty, tw, &title_s, true);
        if let Some(d) = desc {
            self.p.text(d, x, ty + title_h + 4.0, dw, &desc_s, true);
        }
        let mut clicked = false;
        if let Some((label, icon, accent, disabled)) = action {
            clicked = self.button(id, label, (!icon.is_empty()).then_some(icon), x + w - aw, y + head_h - 34.0, accent, disabled);
        }
        (y + head_h, clicked)
    }

    /// Evi's SwitchRow: label (16/500) and description (14/18) beside a switch. Returns (height, clicked)
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn general_switch_row(&mut self, id: &str, label: &str, desc: &str, on: bool, x: f32, y: f32, w: f32) -> (f32, bool) {
        let tw = w - 16.0 - 40.0;
        let label_s = ts(16.0, 500, self.c.strong, 20.0);
        let desc_s = ts(14.0, 400, self.c.subtle, 18.0);
        let lh = self.p.layout(label, &label_s, tw, true).2.max(20.0);
        let dh = self.p.layout(desc, &desc_s, tw, true).2;
        let h = lh + 4.0 + dh;
        if y + h >= self.view.y && y <= self.view.bottom() {
            self.p.text(label, x, y, tw, &label_s, true);
            self.p.text(desc, x, y + lh + 4.0, tw, &desc_s, true);
        }
        let clicked = self.switch(id, on, x + w - 40.0, y + (h - 24.0) / 2.0);
        (h, clicked)
    }

    /// A link (Evi's dl-store-source): 14/500 in the link colour, underlined on hover
    fn general_link(&mut self, id: &str, label: &str, icon: Option<&str>, x: f32, y: f32) -> (f32, bool) {
        let s = ts(14.0, 500, Colour::hex(LINK), 18.0);
        let lw = self.p.measure(label, &s).ceil();
        let iw = if icon.is_some() { 16.0 + 6.0 } else { 0.0 };
        let r = Rect::new(x, y, iw + lw, 18.0);
        let resp = self.hit(r);
        let _ = id;
        if let Some(i) = icon {
            self.icon(i, x, y + 1.0, 16.0, Colour::hex(LINK));
        }
        self.p.text(label, x + iw, y, lw + 2.0, &s, false);
        if resp.hover {
            self.p.fill(Rect::new(x + iw, y + 15.5, lw, 1.0), 0.0, Colour::hex(LINK));
        }
        (iw + lw, resp.clicked)
    }

    fn general_card(&self, r: Rect) {
        self.p.fill(r, 12.0, self.c.group);
        self.p.stroke(r, 12.0, 1.0, self.c.border_group);
    }

    /// A picture from `url`, fetched and decoded off the render thread
    fn general_image(&mut self, url: &str) -> Option<(ID2D1Bitmap1, ID2D1BitmapBrush1, f32, f32)> {
        let blocking = self.data.read_only;
        let g = &mut self.tabs.general;
        let entry = g.images.entry(url.to_string()).or_insert_with(|| {
            let u = url.to_string();
            Img::Loading(general_run(blocking, move || general_fetch_image(&u)))
        });
        if let Img::Loading(slot) = entry {
            let answer = slot.lock().unwrap().take();
            match answer {
                Some(Ok((w, h, px))) => unsafe {
                    let props = D2D1_BITMAP_PROPERTIES1 {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                        ..Default::default()
                    };
                    let made = self.p.ctx.CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(px.as_ptr() as _), w * 4, &props).and_then(|bmp| {
                        let bp = D2D1_BITMAP_BRUSH_PROPERTIES1 {
                            extendModeX: D2D1_EXTEND_MODE_CLAMP,
                            extendModeY: D2D1_EXTEND_MODE_CLAMP,
                            interpolationMode: D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                        };
                        let brush = self.p.ctx.CreateBitmapBrush(&bmp, Some(&bp), None)?;
                        Ok((bmp, brush))
                    });
                    *entry = match made {
                        Ok((bmp, brush)) => Img::Ready(bmp, brush, w as f32, h as f32),
                        Err(_) => Img::Failed,
                    };
                },
                Some(Err(_)) => *entry = Img::Failed,
                None => {}
            }
        }
        match entry {
            Img::Ready(b, br, w, h) => Some((b.clone(), br.clone(), *w, *h)),
            _ => None,
        }
    }

    /// A round avatar (a plain circle until it loads), with Evi's faint outline
    pub(crate) fn general_avatar(&mut self, url: &str, x: f32, y: f32, d: f32) {
        let r = d / 2.0;
        let (cx, cy) = (x + r, y + r);
        let ellipse = D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: r, radiusY: r };
        match self.general_image(url) {
            Some((_, brush, w, h)) => unsafe {
                brush.SetTransform(&Matrix3x2 { M11: d / w, M12: 0.0, M21: 0.0, M22: d / h, M31: x, M32: y });
                self.p.ctx.FillEllipse(&ellipse, &brush);
                if self.tabs.general.outline.is_none() {
                    self.tabs.general.outline = self.p.ctx.CreateSolidColorBrush(&general_d2d(Colour([1.0, 1.0, 1.0, 0.08])), None).ok();
                }
                if let Some(o) = &self.tabs.general.outline {
                    let inner = D2D1_ELLIPSE { point: ellipse.point, radiusX: r - 0.5, radiusY: r - 0.5 };
                    self.p.ctx.DrawEllipse(&inner, o, 1.0, None);
                }
            },
            None => self.p.circle(cx, cy, r, self.c.emphasis),
        }
    }

    /// A picture fitted into a square (badges)
    pub(crate) fn general_picture(&mut self, url: &str, x: f32, y: f32, size: f32) {
        if let Some((bmp, _, w, h)) = self.general_image(url) {
            let s = (size / w).min(size / h);
            let (dw, dh) = (w * s, h * s);
            let dest = D2D_RECT_F { left: x + (size - dw) / 2.0, top: y + (size - dh) / 2.0, right: x + (size + dw) / 2.0, bottom: y + (size + dh) / 2.0 };
            unsafe { self.p.ctx.DrawBitmap(&bmp, Some(&dest), 1.0, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None) };
        }
    }

    // ---- Updates ----------------------------------------------------------------------------

    fn general_check_now(&mut self) {
        let g = &mut self.tabs.general;
        if g.checking.is_some() {
            return;
        }
        let beta = self.data.flag("betaUpdates", false);
        g.checking = Some(general_run(self.data.read_only, move || general_check_phoenix(beta)));
        g.checked_at = Some(Instant::now());
    }

    /// Lays the tab out from (x, y) in a column `w` wide; returns the bottom
    pub(crate) fn tab_updates(&mut self, x: f32, y: f32, w: f32) -> f32 {
        let blocking = self.data.read_only;
        if self.general_opened("updates") {
            let dir = data::dir();
            let g = &mut self.tabs.general;
            g.version = Some(env!("CARGO_PKG_VERSION").to_string());
            // Opening the tab looks again, as Evi does
            if g.checked_at.is_none_or(|t| t.elapsed() > RECHECK) {
                self.general_check_now();
            }
            let g = &mut self.tabs.general;
            if g.credits.is_none() && g.credits_slot.is_none() {
                let url = format!("{}/credits", general_api(&dir));
                g.credits_slot = Some(general_run(blocking, move || general_get_json(&url).map(|v| general_supporters(&v))));
            }
            if g.badges.is_none() && g.badges_slot.is_none() {
                let url = format!("{}/badges", general_api(&dir));
                g.badges_slot = Some(general_run(blocking, move || general_get_json(&url)));
            }
        }
        {
            let g = &mut self.tabs.general;
            if let Some(s) = general_take(&mut g.checking) {
                g.status = Some(s);
            }
            if let Some(s) = general_take(&mut g.installing) {
                g.installed = Some(s);
            }
            if let Some(r) = general_take(&mut g.credits_slot) {
                g.credits = Some(r.unwrap_or_default());
            }
            if let Some(r) = general_take(&mut g.badges_slot) {
                g.badges = r.ok();
            }
        }

        let mut y = y;
        let (b, _) = self.general_head(
            "upd-head",
            "Evi updates",
            Some("New versions of Evi for Phoenix come from its releases on GitHub. They start with Discord next time. Your plugins, themes and settings stay."),
            x,
            y,
            w,
            None,
        );
        y = b + 20.0;
        y = self.general_update_card(x, y, w);

        if let Some(UpdateStatus::Available(rel)) = self.tabs.general.status.clone() {
            y += 24.0;
            let (b, _) = self.general_head("upd-new", &format!("What\u{2019}s new in {}", rel.version), None, x, y, w, None);
            y = b + 20.0;
            y = self.general_notes(&rel.notes, x, y, w);
            y += 8.0;
            if self.general_link("upd-release", "View the release on GitHub", None, x, y).1 {
                data::open_url(&rel.url);
            }
            y += 18.0;
        }

        // The switches
        y += 24.0;
        let rows: [(&str, &str, &str, &str, bool); 2] = [
            ("upd-auto", "checkEviUpdates", "Update Evi by itself", "When Discord starts, and every few hours while it runs, a new version downloads and installs. It starts with Discord next time.", true),
            ("upd-beta", "betaUpdates", "Get beta versions", "New versions a few days before everyone else. They may have bugs.", false),
        ];
        for (i, (id, key, label, desc, default)) in rows.into_iter().enumerate() {
            if i > 0 {
                y += 20.0;
            }
            let on = self.data.flag(key, default);
            let (h, clicked) = self.general_switch_row(id, label, desc, on, x, y, w);
            if clicked {
                self.data.set_flag(key, !on);
                self.data.save();
                if key == "betaUpdates" {
                    // The newest release counts betas now, or doesn't
                    self.tabs.general.checking = None;
                    self.general_check_now();
                }
            }
            y += h;
        }

        if let Some(credits) = self.tabs.general.credits.clone().filter(|c| !c.is_empty()) {
            y += 24.0;
            y = self.general_credits(&credits, x, y, w);
        }
        if let Some(err) = self.data.error.clone() {
            y += 12.0;
            y += self.general_status(Tone::Danger, false, &err, x, y, w).1;
        }
        y
    }

    /// The version card: what's installed, what the last check found, and Check for updates
    fn general_update_card(&mut self, x: f32, y: f32, w: f32) -> f32 {
        let g = &self.tabs.general;
        let checking = g.checking.is_some();
        let version = g.version.clone();
        let status = g.status.clone();
        let installing = g.installing.is_some();
        let installed = g.installed.clone();
        let available = matches!(status, Some(UpdateStatus::Available(_)));
        let label = match (checking, installing, available && installed.is_none()) {
            (true, _, _) => "Checking\u{2026}",
            (_, true, _) => "Installing\u{2026}",
            (_, _, true) => "Install",
            _ => "Check for updates",
        };
        let bw = self.button_w(label, None);
        let tx = x + 17.0 + 40.0 + 16.0;
        let tw = (x + w - 17.0 - bw - 16.0 - tx).max(80.0);

        // (tone, quiet, words, beta badge)
        let line: Option<(Tone, bool, String, bool)>;
        let mut hint: Option<&str> = None;
        match (checking, &status) {
            (true, _) => line = Some((Tone::Muted, false, "Checking for updates\u{2026}".into(), false)),
            (false, None) => line = Some((Tone::Muted, false, "Not checked yet".into(), false)),
            (false, Some(UpdateStatus::Current)) => line = Some((Tone::Success, true, "Up to date".into(), false)),
            (false, Some(UpdateStatus::Error(e))) => line = Some((Tone::Danger, false, e.clone(), false)),
            (false, Some(UpdateStatus::Available(r))) => {
                line = Some((Tone::Warning, false, format!("Evi for Phoenix {} is available", r.version), r.prerelease));
            }
        }
        // What Install did (update.rs's words for the log, said plainly)
        let said;
        if let Some(i) = &installed {
            said = if i.contains("installing it") {
                "Installed. It starts with Discord next time.".to_string()
            } else if i.contains("is the newest") {
                "Already the newest.".to_string()
            } else {
                format!("Couldn\u{2019}t install it: {}", i.split_once(": ").map_or(i.as_str(), |x| x.1))
            };
            hint = Some(said.as_str());
        }
        let title = version.as_ref().map_or("Evi for Phoenix".to_string(), |v| format!("Evi for Phoenix {v}"));
        let hint_s = ts(14.0, 400, self.c.subtle, 18.0);
        let mut text_h = 20.0;
        if let Some((_, _, words, beta)) = &line {
            text_h += 4.0 + self.general_status_h(words, tw - if *beta { 60.0 } else { 0.0 });
        }
        if let Some(h) = hint {
            text_h += 4.0 + self.p.layout(h, &hint_s, tw, true).2;
        }
        let content_h = text_h.max(40.0);
        let r = Rect::new(x, y, w, content_h + 34.0);
        self.general_card(r);
        let cy = y + 17.0 + content_h / 2.0;
        self.p.circle(x + 17.0 + 20.0, cy, 20.0, self.c.pane);
        self.icon("download", x + 17.0 + 10.0, cy - 10.0, 20.0, self.c.strong);

        let mut ty = y + 17.0 + (content_h - text_h) / 2.0;
        let title_s = ts(16.0, 600, self.c.strong, 20.0);
        let (nw, _) = self.p.text(&title, tx, ty, tw, &title_s, false);
        if version.as_deref().is_some_and(|v| v.contains('-')) {
            self.badge("Beta", tx + nw + 8.0, ty + 2.0, false);
        }
        ty += 20.0;
        if let Some((tone, quiet, words, beta)) = &line {
            ty += 4.0;
            let (sw, sh) = self.general_status(*tone, *quiet, words, tx, ty, tw - if *beta { 60.0 } else { 0.0 });
            if *beta {
                self.badge("Beta", tx + sw + 4.0, ty, false);
            }
            ty += sh;
        }
        if let Some(h) = hint {
            ty += 4.0;
            self.p.text(h, tx, ty, tw, &hint_s, true);
        }
        if self.button("upd-check", label, None, x + w - 17.0 - bw, y + 17.0 + (content_h - 34.0) / 2.0, false, checking || installing) {
            if available && installed.is_none() {
                let beta = self.data.flag("betaUpdates", false);
                self.tabs.general.installing = Some(general_run(self.data.read_only, move || crate::update::install_newest(env!("CARGO_PKG_VERSION"), beta)));
            } else {
                self.tabs.general.checking = None;
                self.tabs.general.installed = None;
                self.general_check_now();
            }
        }
        r.bottom()
    }

    /// Release notes: headings, paragraphs and lists, 8 apart
    fn general_notes(&mut self, notes: &[Block], x: f32, mut y: f32, w: f32) -> f32 {
        let w = w.min(self.tabs.general.ch72.max(300.0) * 14.0 / 14.0);
        if notes.is_empty() {
            return y + self.p.text("This release has no notes.", x, y, w, &ts(14.0, 400, self.c.subtle, 18.0), true).1;
        }
        let item_s = ts(14.0, 400, self.c.default, 19.6);
        for (i, b) in notes.iter().enumerate() {
            if i > 0 {
                y += 8.0;
            }
            match b {
                Block::Heading(t) => y += self.p.text(t, x, y, w, &ts(14.0, 600, self.c.strong, 18.0), true).1,
                Block::Para(t) => y += self.p.text(t, x, y, w, &ts(14.0, 400, self.c.default, 18.0), true).1,
                Block::List(items) => {
                    for (k, item) in items.iter().enumerate() {
                        if k > 0 {
                            y += 4.0;
                        }
                        let visible = y < self.view.bottom() && y + 200.0 > self.view.y;
                        let h = if visible {
                            self.p.circle(x + 8.5, y + 10.0, 2.25, self.c.default);
                            self.p.text(item, x + 20.0, y, w - 20.0, &item_s, true).1
                        } else {
                            self.p.layout(item, &item_s, w - 20.0, true).2
                        };
                        y += h;
                    }
                }
            }
        }
        y
    }

    /// "Evi is made possible by": supporters who chose to be named
    fn general_credits(&mut self, credits: &[Supporter], x: f32, y: f32, w: f32) -> f32 {
        let (b, _) = self.general_head("upd-credits", "Evi is made possible by", Some("Everyone here chose to be named. Thank you."), x, y, w, None);
        let top = b + 20.0;
        let shown = &credits[..credits.len().min(CREDITS_SHOWN)];
        let more = credits.len() - shown.len();
        let inner = w - 2.0 - 32.0;
        let cols = (((inner + 16.0) / (208.0 + 16.0)).floor() as usize).max(1);
        let cw = (inner - 16.0 * (cols - 1) as f32) / cols as f32;
        let rows = shown.len().div_ceil(cols);
        let list_h = rows as f32 * 40.0 + rows.saturating_sub(1) as f32 * 16.0;
        let foot_h = 18.0_f32.max(20.0);
        let h = 1.0 + 16.0 + list_h + 16.0 + 1.0 + 16.0 + foot_h + 16.0 + 1.0;
        let r = Rect::new(x, top, w, h);
        self.general_card(r);
        let badges = self.tabs.general.badges.clone();
        for (i, s) in shown.iter().enumerate() {
            let px = x + 17.0 + (i % cols) as f32 * (cw + 16.0);
            let py = top + 17.0 + (i / cols) as f32 * 56.0;
            if py > self.view.bottom() || py + 40.0 < self.view.y {
                continue;
            }
            self.general_avatar(&general_avatar_url(&s.user_id, s.avatar.as_deref(), 128), px, py, 40.0);
            let nx = px + 52.0;
            let nw = cw - 52.0;
            self.p.text(&s.name, nx, py + 1.0, nw, &ts(16.0, 600, self.c.strong, 20.0), false);
            if TIERS.iter().any(|t| t.0 == s.level) {
                let mut lx = nx;
                if let Some(icon) = badges.as_ref().and_then(|b| b.pointer(&format!("/badges/{}/icon", s.level))).and_then(|v| v.as_str()).map(String::from) {
                    self.general_picture(&icon, lx, py + 23.0, 16.0);
                    lx += 16.0 + 6.0;
                }
                let words = format!("{} \u{b7} {}", general_level_name(&s.level), general_how_long(s.since));
                self.p.text(&words, lx, py + 23.0, nx + nw - lx, &ts(12.0, 500, self.c.subtle, 16.0), false);
            }
        }
        let fy = top + 1.0 + 16.0 + list_h + 16.0;
        self.p.fill(Rect::new(x + 1.0, fy, w - 2.0, 1.0), 0.0, self.c.divider);
        let fy = fy + 1.0 + 16.0;
        self.icon("heart", x + 17.0, fy + 2.0, 16.0, Colour::hex(PINK));
        let words = if more > 0 { format!("+{more} more") } else { "Thank you for keeping Evi going.".to_string() };
        self.p.text(&words, x + 17.0 + 24.0, fy + 1.0, w - 200.0, &ts(14.0, 400, self.c.subtle, 18.0), false);
        let lw = 16.0 + 6.0 + self.p.measure("See everyone", &ts(14.0, 500, self.c.strong, 18.0)).ceil();
        if self.general_link("upd-credits-all", "See everyone", Some("link"), x + w - 17.0 - lw, fy + 1.0).1 {
            data::open_url(CREDITS_URL);
        }
        r.bottom()
    }

    // ---- Account ----------------------------------------------------------------------------

    fn general_account_check(&mut self) {
        let g = &mut self.tabs.general;
        let dir = data::dir();
        // Previews only: how the card looks while a code is out (nothing can be sent from a preview)
        if let Some(code) = std::env::var("EVI_PREVIEW_LINK_CODE").ok().filter(|_| self.data.read_only) {
            g.acct = Acct::Waiting(code);
            g.acct_at = Some(Instant::now());
            return;
        }
        g.api = general_api(&dir);
        g.install_id = general_install_id(&dir);
        g.acct_at = Some(Instant::now());
        match g.install_id.clone() {
            // Never linked from this install: nothing to ask
            None => g.acct = Acct::Idle(None),
            Some(id) => {
                let url = format!("{}/link", g.api);
                g.acct_slot = Some(general_run(self.data.read_only, move || general_request("GET", &url, &id, None).map(|j| general_user(&j))));
                if !matches!(g.acct, Acct::Linked(_)) {
                    g.acct = Acct::Loading;
                }
            }
        }
    }

    /// Asks evi.rest for a code, opens the page that confirms it, and checks every few seconds
    /// until the link lands (Evi's linkAccount)
    fn general_link_start(&mut self) {
        if self.data.read_only {
            return;
        }
        let dir = data::dir();
        let g = &mut self.tabs.general;
        let id = match general_install_id(&dir) {
            Some(id) => id,
            None => {
                let id = general_new_install_id();
                if let Err(e) = std::fs::write(dir.join("install-id"), &id) {
                    g.acct = Acct::Idle(Some(format!("Couldn\u{2019}t save this install\u{2019}s id: {e}")));
                    return;
                }
                id
            }
        };
        g.install_id = Some(id.clone());
        let api = g.api.clone();
        let gen = g.link_gen.fetch_add(1, Ordering::SeqCst) + 1;
        g.acct = Acct::Starting;
        g.poll_slot = None;
        g.link_slot = Some(general_run(false, move || {
            let json = general_request("POST", &format!("{api}/link/start"), &id, None)?;
            let code = json.get("code").and_then(|v| v.as_str()).unwrap_or("");
            let url = json.get("url").and_then(|v| v.as_str()).unwrap_or("");
            let code_ok = code.len() == 9
                && code.as_bytes()[4] == b'-'
                && code.bytes().enumerate().all(|(i, b)| i == 4 || (b.is_ascii_uppercase() && !b"ILO".contains(&b)) || (b'2'..=b'9').contains(&b));
            if !code_ok || url.is_empty() {
                return Err("The server sent something unexpected".into());
            }
            if !url.starts_with("https://") {
                return Err("The server sent a link that isn't https".into());
            }
            data::open_url(url);
            Ok(code.to_string())
        }));
        // The check for the link, every few seconds while the code is out
        let api = g.api.clone();
        let id = g.install_id.clone().unwrap_or_default();
        let counter = g.link_gen.clone();
        let slot: Slot<PollEnd> = Arc::new(Mutex::new(None));
        let out = slot.clone();
        g.poll_slot = Some(slot);
        std::thread::spawn(move || {
            let start = Instant::now();
            loop {
                std::thread::sleep(POLL);
                if counter.load(Ordering::SeqCst) != gen {
                    return;
                }
                if start.elapsed() > CODE_TTL {
                    *out.lock().unwrap() = Some(PollEnd::Expired);
                    crate::render::wake();
                    return;
                }
                if let Ok(Some(user)) = general_request("GET", &format!("{api}/link"), &id, None).map(|j| general_user(&j)) {
                    if counter.load(Ordering::SeqCst) == gen {
                        *out.lock().unwrap() = Some(PollEnd::Linked(user));
                        crate::render::wake();
                    }
                    return;
                }
            }
        });
    }

    /// Lays the tab out from (x, y) in a column `w` wide; returns the bottom
    pub(crate) fn tab_account(&mut self, x: f32, y: f32, w: f32) -> f32 {
        if self.general_opened("account") {
            let g = &self.tabs.general;
            let waiting = matches!(g.acct, Acct::Waiting(..) | Acct::Starting);
            if !waiting && g.acct_at.is_none_or(|t| t.elapsed() > Duration::from_secs(30)) {
                self.general_account_check();
            }
            if self.tabs.general.badges.is_none() && self.tabs.general.badges_slot.is_none() {
                let url = format!("{}/badges", general_api(&data::dir()));
                self.tabs.general.badges_slot = Some(general_run(self.data.read_only, move || general_get_json(&url)));
            }
        }
        {
            let g = &mut self.tabs.general;
            if let Some(r) = general_take(&mut g.acct_slot) {
                g.acct = match r {
                    Ok(Some(u)) => Acct::Linked(u),
                    Ok(None) => Acct::Idle(None),
                    Err(e) => Acct::Offline(e),
                };
            }
            if let Some(r) = general_take(&mut g.link_slot) {
                g.acct = match r {
                    Ok(code) => Acct::Waiting(code),
                    Err(e) => {
                        g.link_gen.fetch_add(1, Ordering::SeqCst);
                        Acct::Idle(Some(e))
                    }
                };
            }
            if matches!(g.acct, Acct::Waiting(..)) {
                match general_take(&mut g.poll_slot) {
                    Some(PollEnd::Linked(u)) => {
                        g.acct = Acct::Linked(u);
                        g.credited = None;
                    }
                    Some(PollEnd::Expired) => g.acct = Acct::Idle(Some("That code expired. Get a new one to try again.".into())),
                    None => {}
                }
            }
            if let Some(r) = general_take(&mut g.badges_slot) {
                g.badges = r.ok();
            }
            if let Some(r) = general_take(&mut g.credited_slot) {
                g.credited = r.ok();
            }
            if let Some((wanted, r)) = general_take(&mut g.credited_set) {
                match r {
                    Ok(v) => g.credited = Some(v),
                    Err(e) => {
                        g.credited = Some(!wanted);
                        g.perks_error = Some(e);
                    }
                }
            }
        }

        let mut y = y;
        let (b, _) = self.general_head(
            "acct-head",
            "Evi account",
            Some("Link this install to your Discord account on evi.rest. Your stars follow you to every PC you link, and your dashboard shows them all."),
            x,
            y,
            w,
            None,
        );
        y = b + 20.0;
        y = self.general_account_card(x, y, w);
        if let Acct::Linked(user) = self.tabs.general.acct.clone() {
            y = self.general_perks(&user, x, y, w);
        }
        y
    }

    fn general_account_card(&mut self, x: f32, y: f32, w: f32) -> f32 {
        let acct = self.tabs.general.acct.clone();
        let title_s = ts(16.0, 600, self.c.strong, 20.0);
        let sub_s = ts(14.0, 400, self.c.subtle, 18.0);
        let ix = x + 17.0;
        let iw = w - 34.0;
        match acct {
            Acct::Loading => {
                let r = Rect::new(x, y, w, 18.0 + 34.0);
                self.general_card(r);
                self.p.text("Checking\u{2026}", ix, y + 17.0, iw, &ts(14.0, 400, self.c.muted, 18.0), false);
                r.bottom()
            }
            Acct::Offline(err) => {
                let bw = self.button_w("Try again", None);
                let tw = iw - 16.0 - bw;
                let text_h = 20.0 + 4.0 + self.general_status_h(&err, tw);
                let ch = text_h.max(34.0);
                let r = Rect::new(x, y, w, ch + 34.0);
                self.general_card(r);
                let ty = y + 17.0 + (ch - text_h) / 2.0;
                self.p.text("Couldn\u{2019}t reach evi.rest", ix, ty, tw, &title_s, false);
                self.general_status(Tone::Danger, false, &err, ix, ty + 24.0, tw);
                if self.button("acct-retry", "Try again", None, x + w - 17.0 - bw, y + 17.0 + (ch - 34.0) / 2.0, false, false) {
                    self.general_account_check();
                }
                r.bottom()
            }
            Acct::Idle(_) | Acct::Starting => {
                let note = if let Acct::Idle(n) = &acct { n.clone() } else { None };
                let starting = matches!(acct, Acct::Starting);
                let label = if starting { "Opening evi.rest\u{2026}" } else { "Link to your account" };
                let bw = self.button_w(label, Some("link"));
                let tw = iw - 16.0 - bw;
                let hint = "Your browser opens evi.rest, where you log in with Discord and confirm.";
                let mut text_h = 20.0 + 4.0 + self.p.layout(hint, &sub_s, tw, true).2;
                if let Some(n) = &note {
                    text_h += 4.0 + self.general_status_h(n, tw);
                }
                let ch = text_h.max(34.0);
                let r = Rect::new(x, y, w, ch + 34.0);
                self.general_card(r);
                let mut ty = y + 17.0 + (ch - text_h) / 2.0;
                self.p.text("This install isn\u{2019}t linked", ix, ty, tw, &title_s, false);
                ty += 24.0;
                ty += self.p.text(hint, ix, ty, tw, &sub_s, true).1;
                if let Some(n) = &note {
                    self.general_status(Tone::Danger, false, n, ix, ty + 4.0, tw);
                }
                if self.button("acct-link", label, Some("link"), x + w - 17.0 - bw, y + 17.0 + (ch - 34.0) / 2.0, true, starting) {
                    self.general_link_start();
                }
                r.bottom()
            }
            Acct::Waiting(code) => {
                let confirm = "Confirm this code on evi.rest. Log in with Discord there if it asks.";
                let ch = self.p.layout(confirm, &sub_s, iw, true).2 + 10.0 + 34.0 + 10.0 + 16.0 + 10.0 + 34.0;
                let r = Rect::new(x, y, w, ch + 34.0);
                self.general_card(r);
                let mut ty = y + 17.0;
                ty += self.p.text(confirm, ix, ty, iw, &sub_s, true).1 + 10.0;
                let code_s = ts(28.0, 600, self.c.strong, 34.0).mono();
                let (layout, _, _) = self.p.layout(&code, &code_s, iw, false);
                if let Ok(l1) = layout.cast::<IDWriteTextLayout1>() {
                    unsafe {
                        let _ = l1.SetCharacterSpacing(0.0, 28.0 * 0.14, 0.0, DWRITE_TEXT_RANGE { startPosition: 0, length: code.len() as u32 });
                    }
                }
                self.p.draw_layout(&layout, ix, ty, self.c.strong);
                ty += 34.0 + 10.0;
                self.general_status(Tone::Muted, false, "Waiting for you to confirm\u{2026}", ix, ty, iw);
                ty += 16.0 + 10.0;
                let nw = self.button_w("Get a new code", None);
                if self.button("acct-new", "Get a new code", None, ix, ty, false, false) {
                    self.general_link_start();
                }
                if self.button("acct-cancel", "Cancel", None, ix + nw + 8.0, ty, false, false) {
                    let g = &mut self.tabs.general;
                    g.link_gen.fetch_add(1, Ordering::SeqCst);
                    g.poll_slot = None;
                    g.acct = Acct::Idle(None);
                }
                r.bottom()
            }
            Acct::Linked(user) => {
                let bw = self.button_w("Open dashboard", None);
                let tw = iw - 40.0 - 16.0 - 16.0 - bw;
                let ch = 40.0;
                let r = Rect::new(x, y, w, ch + 34.0);
                self.general_card(r);
                self.general_avatar(&general_avatar_url(&user.id, user.avatar.as_deref(), 128), ix, y + 17.0, 40.0);
                let tx = ix + 56.0;
                let name = user.global_name.clone().filter(|n| !n.is_empty()).unwrap_or(user.username.clone());
                self.p.text(&name, tx, y + 17.0, tw, &title_s, false);
                self.general_status(Tone::Success, true, &format!("Linked as @{}", user.username), tx, y + 17.0 + 24.0, tw);
                if self.button("acct-dash", "Open dashboard", None, x + w - 17.0 - bw, y + 17.0 + 3.0, false, false) {
                    let api = self.tabs.general.api.clone();
                    let origin = api.splitn(4, '/').take(3).collect::<Vec<_>>().join("/");
                    data::open_url(&format!("{origin}/dashboard"));
                }
                r.bottom()
            }
        }
    }

    /// Supporter perks, for a linked supporter: level, how far to the next, what's theirs
    fn general_perks(&mut self, user: &User, x: f32, y: f32, w: f32) -> f32 {
        let since = self.tabs.general.badges.as_ref().and_then(|b| b.pointer(&format!("/supporters/{}", user.id))).and_then(|v| v.as_f64());
        let Some(since) = since else { return y };
        if self.tabs.general.credited.is_none() && self.tabs.general.credited_slot.is_none() {
            if let Some(id) = self.tabs.general.install_id.clone() {
                let url = format!("{}/me/credits", self.tabs.general.api);
                self.tabs.general.credited_slot = Some(general_run(self.data.read_only, move || {
                    general_request("GET", &url, &id, None).and_then(|j| j.get("credited").and_then(|v| v.as_bool()).ok_or("The API answered without it".to_string()))
                }));
                if let Some(r) = general_take(&mut self.tabs.general.credited_slot) {
                    self.tabs.general.credited = r.ok();
                }
            }
        }
        let days = general_days(since);
        let current = TIERS.iter().rev().find(|t| t.2 <= days).copied().unwrap_or(TIERS[0]);
        let next = TIERS.iter().find(|t| t.2 > days).copied();
        let progress = next.map_or(1.0, |n| ((days - current.2) / (n.2 - current.2)).min(1.0)) as f32;

        let mut y = y + 24.0;
        let (b, _) = self.general_head("perks-head", "Supporter perks", Some("Thank you for supporting Evi. Here\u{2019}s where you are, and what\u{2019}s yours."), x, y, w, None);
        y = b + 20.0;
        let perks = [
            "Your supporter badge, next to your name for everyone using Evi",
            "Supporter-only themes and plugins in the store",
            "Your name in the credits, if you want it there",
            "Our thanks: you keep Evi free for everyone else",
        ];
        let iw = w - 34.0;
        let item_s = ts(14.0, 400, self.c.default, 18.0);
        let list_h: f32 = perks.iter().map(|p| self.p.layout(p, &item_s, iw - 24.0, true).2.max(20.0)).sum::<f32>() + 8.0 * 3.0;
        let head_h = 16.0 + 48.0 + 16.0;
        let prog_h = 16.0 + 8.0 + 8.0 + 16.0 + 16.0;
        let have_h = 16.0 + 18.0 + 8.0 + list_h + 16.0;
        let r = Rect::new(x, y, w, 1.0 + head_h + 1.0 + prog_h + 1.0 + have_h + 1.0);
        self.general_card(r);
        let ix = x + 17.0;
        // Level
        let mut cy = y + 1.0 + 16.0;
        let mut tx = ix;
        if let Some(icon) = self.tabs.general.badges.as_ref().and_then(|b| b.pointer(&format!("/badges/{}/icon", current.0))).and_then(|v| v.as_str()).map(String::from) {
            self.general_picture(&icon, ix, cy, 48.0);
            tx += 48.0 + 16.0;
        }
        self.p.text(&format!("{} Supporter", current.1), tx, cy + 5.0, ix + iw - tx, &ts(16.0, 600, self.c.strong, 20.0), false);
        self.p.text(&format!("Supporting Evi since {}", general_long_date(since)), tx, cy + 25.0, ix + iw - tx, &ts(14.0, 400, self.c.subtle, 18.0), false);
        cy += 48.0 + 16.0;
        self.p.fill(Rect::new(x + 1.0, cy, w - 2.0, 1.0), 0.0, self.c.divider);
        // Progress to the next level
        cy += 1.0 + 16.0;
        let bar = Rect::new(ix, cy, iw, 8.0);
        self.p.fill(bar, 4.0, self.c.emphasis);
        if progress > 0.0 {
            self.general_gradient(Rect::new(ix, cy, iw * progress, 8.0), self.c.brand, Colour::hex(PINK));
        }
        cy += 8.0 + 8.0;
        let next_words = match next {
            Some(n) => format!("{} on {}", n.1, general_long_date(since + n.2 * DAY_MS)),
            None => "You\u{2019}re at the top level. Thank you.".to_string(),
        };
        self.p.text(&next_words, ix, cy, iw, &ts(12.0, 500, self.c.muted, 16.0), false);
        cy += 16.0 + 16.0;
        self.p.fill(Rect::new(x + 1.0, cy, w - 2.0, 1.0), 0.0, self.c.divider);
        // What you get
        cy += 1.0 + 16.0;
        self.p.text("What you get", ix, cy, iw, &ts(14.0, 600, self.c.strong, 18.0), false);
        cy += 18.0 + 8.0;
        for p in perks {
            self.icon("circleCheck", ix, cy + 2.0, 16.0, self.c.positive);
            cy += self.p.text(p, ix + 24.0, cy + 1.0, iw - 24.0, &item_s, true).1.max(20.0) + 8.0;
        }
        let mut y = r.bottom();
        if let Some(on) = self.tabs.general.credited {
            y += 20.0;
            let (h, clicked) = self.general_switch_row("perks-credits", "Show my name in the credits", "Your Discord name on evi.rest/credits and in Evi's Updates tab.", on, x, y, w);
            if clicked && !self.data.read_only && self.tabs.general.credited_set.is_none() {
                let g = &mut self.tabs.general;
                g.credited = Some(!on);
                g.perks_error = None;
                let url = format!("{}/me/credits", g.api);
                let id = g.install_id.clone().unwrap_or_default();
                let wanted = !on;
                g.credited_set = Some(general_run(false, move || {
                    let r = general_request("PUT", &url, &id, Some(json!({ "credited": wanted })))
                        .and_then(|j| j.get("credited").and_then(|v| v.as_bool()).ok_or("The API answered without it".to_string()));
                    (wanted, r)
                }));
            }
            y += h;
        }
        if let Some(e) = self.tabs.general.perks_error.clone() {
            y += 20.0;
            y += self.general_status(Tone::Danger, false, &e, x, y, w).1;
        }
        y
    }

    fn general_gradient(&self, r: Rect, from: Colour, to: Colour) {
        unsafe {
            let stops = [D2D1_GRADIENT_STOP { position: 0.0, color: general_d2d(from) }, D2D1_GRADIENT_STOP { position: 1.0, color: general_d2d(to) }];
            let rt: &ID2D1RenderTarget = &self.p.ctx;
            let Ok(collection) = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) else { return };
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: D2D_POINT_2F { x: r.x, y: r.y }, endPoint: D2D_POINT_2F { x: r.right(), y: r.y } };
            let Ok(brush) = self.p.ctx.CreateLinearGradientBrush(&props, None, &collection) else { return };
            let rr = D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() }, radiusX: 4.0, radiusY: 4.0 };
            self.p.ctx.FillRoundedRectangle(&rr, &brush);
        }
    }

    // ---- Backup -----------------------------------------------------------------------------

    /// Lays the tab out from (x, y) in a column `w` wide; returns the bottom
    pub(crate) fn tab_backup(&mut self, x: f32, y: f32, w: f32) -> f32 {
        self.general_opened("backup");
        {
            let g = &mut self.tabs.general;
            if let Some(r) = general_take(&mut g.export_slot) {
                match r {
                    Ok(Some(path)) => g.export_note = Some((Tone::Success, format!("Saved to {path}"))),
                    Ok(None) => {}
                    Err(e) => g.export_note = Some((Tone::Danger, e)),
                }
            }
            if let Some(r) = general_take(&mut g.open_slot) {
                match r {
                    Ok(Some(o)) => {
                        g.opened = Some(o);
                        g.mode = 0;
                        g.apply_error = None;
                    }
                    Ok(None) => {}
                    Err(e) => g.import_note = Some((Tone::Danger, e)),
                }
            }
        }
        // The confirm dialog takes the mouse from the page
        let dialog = self.tabs.general.confirm || self.tabs.general.confirm_shown;
        let saved_mouse = self.mouse;
        if dialog {
            self.mouse = None;
        }

        let mut y = y;
        let exporting = self.tabs.general.export_slot.is_some();
        let (b, clicked) = self.general_head(
            "bk-export",
            "Save a backup",
            Some("One file with your settings, plugin choices, themes and Quick CSS. Plugin code isn\u{2019}t included, the file lists which plugins you had."),
            x,
            y,
            w,
            Some(("Export backup", "download", true, exporting)),
        );
        if clicked {
            self.general_export();
        }
        y = b + 20.0;
        if let Some((tone, note)) = self.tabs.general.export_note.clone() {
            y += self.general_status(tone, false, &note, x, y, w).1.max(18.0);
        } else {
            y += 18.0;
        }

        y += 24.0;
        let opening = self.tabs.general.open_slot.is_some();
        let (b, clicked) = self.general_head(
            "bk-open",
            "Restore a backup",
            Some("You\u{2019}ll see exactly what changes before anything is written."),
            x,
            y,
            w,
            Some(("Choose backup file", "folder", false, opening)),
        );
        if clicked {
            self.general_open_backup();
        }
        y = b + 20.0;
        if let Some((tone, note)) = self.tabs.general.import_note.clone() {
            y += self.general_status(tone, false, &note, x, y, w).1.max(18.0);
        } else {
            y += 18.0;
        }
        if let Some(opened) = self.tabs.general.opened.clone() {
            y += 20.0;
            y = self.general_preview(&opened, x, y, w);
        }

        self.mouse = saved_mouse;
        if dialog {
            self.general_confirm();
        }
        y
    }

    fn general_export(&mut self) {
        let test = std::env::var_os("EVI_TEST_BACKUP_PATH").is_some();
        // Previews never write, except to a test path they were given
        if self.data.read_only && !test {
            return;
        }
        let g = &mut self.tabs.general;
        g.export_note = None;
        let name = general_backup_name();
        g.export_slot = Some(general_run(self.data.read_only, move || {
            let Some(path) = general_pick(true, &name)? else { return Ok(None) };
            let dir = data::dir();
            let text = general_build_backup(&general_source(&dir), &general_version(&dir).unwrap_or_default(), &general_iso_now());
            let mut tmp = path.clone().into_os_string();
            tmp.push(".tmp");
            std::fs::write(&tmp, text)
                .and_then(|_| std::fs::rename(&tmp, &path))
                .map_err(|e| format!("Couldn\u{2019}t save the backup: {e}"))?;
            crate::log(&format!("pages: saved a backup to {}", path.display()));
            Ok(Some(path.display().to_string()))
        }));
    }

    fn general_open_backup(&mut self) {
        if self.data.read_only && std::env::var_os("EVI_TEST_BACKUP_PATH").is_none() {
            return;
        }
        let g = &mut self.tabs.general;
        g.import_note = None;
        g.open_slot = Some(general_run(self.data.read_only, move || {
            let Some(path) = general_pick(false, "")? else { return Ok(None) };
            let backup = general_read_backup(&path)?;
            let src = general_source(&data::dir());
            let previews = [general_plan(&src, &backup, false).preview, general_plan(&src, &backup, true).preview];
            let file_name = path.file_name().map_or(path.display().to_string(), |f| f.to_string_lossy().into_owned());
            Ok(Some(Opened { file_name, backup, previews }))
        }));
    }

    /// What restoring the opened backup changes, how, and the buttons (BackupTab's Preview)
    fn general_preview(&mut self, opened: &Opened, x: f32, y: f32, w: f32) -> f32 {
        let mode = self.tabs.general.mode.min(1);
        let p = &opened.previews[mode];
        let lines = general_describe(p);
        let ix = x + 17.0;
        let iw = w - 34.0;
        let label_s = ts(16.0, 500, self.c.strong, 20.0);
        let hint_s = ts(14.0, 400, self.c.subtle, 18.0);
        let item_s = ts(14.0, 400, self.c.default, 19.6);
        let mode_hint = if mode == 0 {
            "The backup\u{2019}s plugin choices and settings win, everything else stays. Enabled themes are combined. Your Quick CSS is kept unless it\u{2019}s empty."
        } else {
            "Your settings and Quick CSS become exactly the backup\u{2019}s. Themes that aren\u{2019}t in the backup are turned off, their files stay."
        };
        let missing: Vec<String> = p.missing.iter().map(|m| m.name.clone()).collect();
        let list_h = |me: &Self, items: &[String]| -> f32 { items.iter().map(|l| me.p.layout(l, &item_s, iw - 20.0, true).2).sum::<f32>() + 4.0 * items.len().saturating_sub(1) as f32 };

        // Heights first: the card is drawn under its contents
        let made = format!("Made {} with Evi v{}", general_date_time(&opened.backup.created_at), opened.backup.evi_version);
        let head_text_h = 20.0 + self.p.layout(&made, &hint_s, iw, true).2;
        let head_h = (head_text_h + 16.0).max(56.0);
        let mode_h = 20.0 + 8.0 + self.p.layout(mode_hint, &hint_s, iw, true).2 + 8.0 + 40.0;
        let changes_body = if lines.is_empty() {
            let words = if p.changes > 0 { "Only settings of plugins that aren\u{2019}t installed here." } else { "Nothing, this backup matches what you have." };
            self.p.layout(words, &hint_s, iw, true).2
        } else {
            list_h(self, &lines)
        };
        let changes_h = 20.0 + 8.0 + changes_body;
        let missing_hint = "Backups don\u{2019}t include plugin code. Their settings are restored anyway and apply once you install them.";
        let missing_h = if missing.is_empty() { 0.0 } else { 12.0 + 20.0 + 8.0 + self.p.layout(missing_hint, &hint_s, iw, true).2 + 8.0 + list_h(self, &missing) };
        let err = self.tabs.general.apply_error.clone();
        let err_h = err.as_ref().map_or(0.0, |e| 12.0 + self.general_status_h(e, iw));
        let body_h = 16.0 + mode_h + 12.0 + changes_h + missing_h + 12.0 + 34.0 + err_h + 16.0;
        let r = Rect::new(x, y, w, 1.0 + head_h + 1.0 + body_h + 1.0);
        self.general_card(r);

        // Head: the file, and when and with what it was made
        unsafe {
            self.p.ctx.PushAxisAlignedClip(&D2D_RECT_F { left: r.x, top: r.y, right: r.right(), bottom: r.y + 1.0 + head_h }, D2D1_ANTIALIAS_MODE_ALIASED);
        }
        self.p.fill(r.inset(1.0, 1.0), 11.0, Colour([151.0 / 255.0, 151.0 / 255.0, 159.0 / 255.0, 0.08]));
        unsafe { self.p.ctx.PopAxisAlignedClip() };
        self.p.fill(Rect::new(x + 1.0, y + 1.0 + head_h, w - 2.0, 1.0), 0.0, self.c.divider);
        let hy = y + 1.0 + (head_h - head_text_h) / 2.0;
        self.p.text(&opened.file_name, ix, hy, iw, &ts(16.0, 500, self.c.strong, 20.0).mono(), false);
        self.p.text(&made, ix, hy + 20.0, iw, &hint_s, true);

        // How to restore
        let mut cy = y + 1.0 + head_h + 1.0 + 16.0;
        self.p.text("How to restore", ix, cy, iw, &label_s, false);
        cy += 20.0 + 8.0;
        cy += self.p.text(mode_hint, ix, cy, iw, &hint_s, true).1 + 8.0;
        let options = vec!["Merge into what you have".to_string(), "Replace everything".to_string()];
        if let Some(i) = self.dropdown("bk-mode", options, mode, Rect::new(ix, cy, iw, 40.0)) {
            self.tabs.general.mode = i;
            self.tabs.general.apply_error = None;
        }
        cy += 40.0 + 12.0;

        // What changes
        self.p.text("What changes", ix, cy, iw, &label_s, false);
        cy += 20.0 + 8.0;
        if lines.is_empty() {
            let words = if p.changes > 0 { "Only settings of plugins that aren\u{2019}t installed here." } else { "Nothing, this backup matches what you have." };
            cy += self.p.text(words, ix, cy, iw, &hint_s, true).1;
        } else {
            cy = self.general_bullets(&lines, &[], ix, cy, iw);
        }
        if !p.missing.is_empty() {
            cy += 12.0;
            self.p.text("Not installed here", ix, cy, iw, &label_s, false);
            cy += 20.0 + 8.0;
            cy += self.p.text(missing_hint, ix, cy, iw, &hint_s, true).1 + 8.0;
            let notes: Vec<String> = p.missing.iter().map(|m| if m.dev { "DEV".to_string() } else { format!("plugins/{}", m.id) }).collect();
            cy = self.general_bullets(&missing, &notes, ix, cy, iw);
        }

        // Restore or cancel
        cy += 12.0;
        let label = if mode == 0 { "Merge backup" } else { "Replace with backup" };
        let aw = self.button_w(label, None);
        if self.button("bk-apply", label, None, ix, cy, true, p.changes == 0) {
            self.tabs.general.confirm = true;
            self.tabs.general.confirm_shown = true;
            self.anim.insert("general-confirm".into(), 0.0);
        }
        if self.button("bk-cancel", "Cancel", None, ix + aw + 8.0, cy, false, false) {
            self.tabs.general.opened = None;
        }
        cy += 34.0;
        if let Some(e) = err {
            self.general_status(Tone::Danger, false, &e, ix, cy + 12.0, iw);
        }
        r.bottom()
    }

    /// A disc list (dl-backup-changes); `notes` are shown after each item, subtle
    fn general_bullets(&mut self, items: &[String], notes: &[String], x: f32, mut y: f32, w: f32) -> f32 {
        let s = ts(14.0, 400, self.c.default, 19.6);
        let note_s = ts(14.0, 400, self.c.subtle, 19.6).mono();
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                y += 4.0;
            }
            self.p.circle(x + 8.5, y + 10.0, 2.25, self.c.default);
            let (iw, h) = self.p.text(item, x + 20.0, y, w - 20.0, &s, true);
            if let Some(n) = notes.get(i) {
                if n == "DEV" {
                    self.badge("Dev", x + 20.0 + iw + 6.0, y + 2.0, false);
                } else {
                    self.p.text(n, x + 20.0 + iw + 6.0, y, (w - 20.0 - iw - 6.0).max(20.0), &note_s, false);
                }
            }
            y += h;
        }
        y
    }

    /// Restores the opened backup in the chosen way, after the confirm (Evi's applyBackup)
    fn general_restore(&mut self) {
        if self.data.read_only {
            return;
        }
        let Some(opened) = self.tabs.general.opened.clone() else { return };
        let replace = self.tabs.general.mode == 1;
        let dir = data::dir();
        // Planned again against what's on disk now, in case something changed since the preview
        let src = general_source(&dir);
        let mut plan = general_plan(&src, &opened.backup, replace);
        let held = general_hold(&src, &mut plan);
        match general_apply(&dir, &plan) {
            Ok(()) => {
                crate::log(&format!("pages: restored a backup ({}), {} changes", if replace { "replace" } else { "merge" }, plan.preview.changes));
                let n = plan.preview.changes;
                let mut note = format!("Restored {}, {n} change{} applied", opened.file_name, if n == 1 { "" } else { "s" });
                if !held.is_empty() {
                    note.push_str(&format!(". {} stayed off: {} code outside Discord\u{2019}s page, so turn {} on yourself if you want {}.", held.join(", "), if held.len() == 1 { "it runs" } else { "they run" }, if held.len() == 1 { "it" } else { "them" }, if held.len() == 1 { "it" } else { "them" }));
                }
                let read_only = self.data.read_only;
                self.data = Data::load();
                self.data.read_only = read_only;
                let g = &mut self.tabs.general;
                g.opened = None;
                g.import_note = Some((Tone::Success, note));
            }
            Err(e) => self.tabs.general.apply_error = Some(e),
        }
    }

    /// "Merge this backup?": the last word before anything is written, over the pane, fading and
    /// growing in from 95% like Discord's modals
    fn general_confirm(&mut self) {
        let open = self.tabs.general.confirm;
        let t = self.ease("general-confirm", open as u8 as f32, 0.2);
        if !open && t <= 0.01 {
            self.tabs.general.confirm_shown = false;
            self.anim.remove("general-confirm");
            if self.focus.as_deref() == Some("code:general-confirm") {
                self.focus = None;
            }
            return;
        }
        let Some(opened) = self.tabs.general.opened.clone() else {
            self.tabs.general.confirm = false;
            return;
        };
        // Keys come to Evi while it's up: Escape closes it, Enter restores
        if open {
            self.focus = Some("code:general-confirm".into());
        }
        let keys: Vec<char> = self.input.chars.clone();
        let pane = self.view;
        self.p.fill(pane, 0.0, Colour([0.0, 0.0, 0.0, 0.7 * t]));
        let replace = self.tabs.general.mode == 1;
        let changes = opened.previews[replace as usize].changes;
        let title = if replace { "Replace with this backup?" } else { "Merge this backup?" };
        let body = format!(
            "{} written to Evi\u{2019}s data folder, which Evi on Discord\u{2019}s desktop app uses too. If Discord\u{2019}s desktop app is open, restart it afterwards so it picks them up.",
            if changes == 1 { "1 change is".to_string() } else { format!("{changes} changes are") }
        );
        let mut over = Vec::new();
        let p = &opened.previews[replace as usize];
        if !p.themes_over.is_empty() {
            over.push(format!("Overwrites {}", p.themes_over.join(", ")));
        }
        if p.quick == QuickChange::Replaced {
            over.push("Replaces your Quick CSS".to_string());
        }
        let w = 440.0_f32.min(pane.w - 32.0);
        let inner = w - 32.0;
        let body_s = ts(16.0, 400, self.c.default, 20.0);
        let item_s = ts(14.0, 400, self.c.default, 19.6);
        let mut body_h = self.p.layout(&body, &body_s, inner, true).2;
        if !over.is_empty() {
            body_h += 12.0 + over.iter().map(|o| self.p.layout(o, &item_s, inner - 20.0, true).2).sum::<f32>() + 4.0 * (over.len() - 1) as f32;
        }
        let h = 16.0 + 24.0 + 12.0 + body_h + 24.0 + 34.0 + 16.0;
        let x = pane.x + (pane.w - w) / 2.0;
        let y = pane.y + (pane.h - h) / 2.0;
        let s = 0.95 + 0.05 * t;
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        let r = Rect::new(x, y, w, h);
        unsafe {
            self.p.set_transform(&Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: cx - s * cx, M32: cy - s * cy });
            self.p.ctx.PushLayer(
                &D2D1_LAYER_PARAMETERS1 {
                    contentBounds: D2D_RECT_F { left: x - 1.0, top: y - 1.0, right: x + w + 1.0, bottom: y + h + 1.0 },
                    opacity: t,
                    maskTransform: Matrix3x2::identity(),
                    ..Default::default()
                },
                None,
            );
        }
        self.p.fill(r, 12.0, self.c.popout);
        self.p.stroke(r, 12.0, 1.0, self.c.popout_border);
        self.p.text(title, x + 16.0, y + 16.0, inner - 40.0, &ts(20.0, 600, self.c.strong, 24.0), false);
        let mut close = false;
        let mut confirm = false;
        if open && self.icon_button("general-confirm-x", "close", x + w - 16.0 - 32.0 + 6.0, y + 12.0) {
            close = true;
        }
        let mut by = y + 16.0 + 24.0 + 12.0;
        by += self.p.text(&body, x + 16.0, by, inner, &body_s, true).1;
        if !over.is_empty() {
            by += 12.0;
            self.general_bullets(&over, &[], x + 16.0, by, inner);
        }
        let fy = y + h - 16.0 - 34.0;
        let label = if replace { "Replace with backup" } else { "Merge backup" };
        let lw = self.button_w(label, None);
        if open && self.button("general-confirm-ok", label, None, x + w - 16.0 - lw, fy, true, false) {
            confirm = true;
        }
        let cw = self.button_w("Cancel", None);
        if open && self.button("general-confirm-cancel", "Cancel", None, x + w - 16.0 - lw - 8.0 - cw, fy, false, false) {
            close = true;
        }
        unsafe {
            self.p.ctx.PopLayer();
            self.p.set_transform(&Matrix3x2::identity());
        }
        if open {
            if keys.contains(&'\u{1b}') {
                close = true;
            } else if keys.contains(&'\r') {
                confirm = true;
            }
            // A click on the backdrop closes it
            if self.released && !self.clicked_any && !r.contains(self.press_at.0, self.press_at.1) && self.mouse.is_some_and(|(mx, my)| !r.contains(mx, my)) {
                close = true;
            }
            // Over the dialog, the hand is only for its buttons
            if self.mouse.is_some_and(|(mx, my)| pane.contains(mx, my)) {
                self.clicked_any |= self.released;
            }
        }
        if confirm {
            self.general_restore();
            close = true;
        }
        if close {
            self.tabs.general.confirm = false;
            self.focus = None;
            crate::render::wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("evi-general-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("themes")).unwrap();
        std::fs::create_dir_all(d.join("plugins/fake-deafen")).unwrap();
        std::fs::create_dir_all(d.join("plugins/native-one")).unwrap();
        std::fs::write(d.join("plugins/fake-deafen/manifest.json"), r#"{"id":"fake-deafen","name":"Fake Deafen"}"#).unwrap();
        std::fs::write(d.join("plugins/native-one/manifest.json"), r#"{"id":"native-one","name":"Native One","native":"native.js"}"#).unwrap();
        d
    }

    #[test]
    fn versions() {
        use std::cmp::Ordering::*;
        assert_eq!(general_compare("3.4.0", "3.4.0"), Equal);
        assert_eq!(general_compare("3.10.0", "3.4.0"), Greater);
        assert_eq!(general_compare("3.5.0-beta.1", "3.5.0"), Less);
        assert_eq!(general_compare("3.5.0-beta.2", "3.5.0-beta.10"), Less);
        assert_eq!(general_compare("1.2", "1.2.0"), Equal);
        assert_eq!(general_clean("v3.4.0+x"), "3.4.0");
        assert!(general_install_ok(&general_new_install_id()));
    }

    #[test]
    fn notes() {
        let n = general_notes("## New\n- **Bold** thing\n- [link](https://x) `code`\n\nPlain");
        assert_eq!(n, vec![Block::Heading("New".into()), Block::List(vec!["Bold thing".into(), "link code".into()]), Block::Para("Plain".into())]);
    }

    #[test]
    fn iso_round_trip() {
        let ms = general_parse_iso("2026-12-11T20:40:05.123Z").unwrap();
        assert_eq!(ms, 1_797_021_605_123.0);
        assert!(general_parse_iso(&general_iso_now()).is_some());
    }

    #[test]
    fn backup_round_trip() {
        let a = temp("a");
        std::fs::write(a.join("settings.json"), r#"{"plugins":{"fake-deafen":{"enabled":true,"settings":{"x":1}},"native-one":{"enabled":true}},"quickCss":true,"enabledThemes":["Midnight.css"],"betaUpdates":true}"#).unwrap();
        std::fs::write(a.join("quick.css"), "body{}").unwrap();
        std::fs::write(a.join("themes/Midnight.css"), "/* mid */").unwrap();
        let text = general_build_backup(&general_source(&a), "3.4.0", "2026-12-11T20:40:05.123Z");
        assert!(text.starts_with("{\n    \"format\": \"evi-backup\",\n    \"version\": 1,"));
        let b = general_parse_backup(&text).unwrap();
        assert_eq!(b.themes.len(), 1);
        assert_eq!(b.plugins.len(), 2);

        // Restore into a fresh folder with a different theme and Quick CSS
        let c = temp("c");
        std::fs::write(c.join("settings.json"), r#"{"plugins":{},"quickCss":false,"enabledThemes":[],"autoSafeMode":false}"#).unwrap();
        std::fs::write(c.join("quick.css"), "mine{}").unwrap();
        std::fs::write(c.join("themes/midnight.css"), "/* old */").unwrap();
        let src = general_source(&c);
        let merge = general_plan(&src, &b, false);
        assert_eq!(merge.preview.quick, QuickChange::Kept);
        assert_eq!(merge.preview.themes_over, vec!["midnight.css".to_string()]);
        assert_eq!(merge.preview.plugins_on, vec!["Fake Deafen".to_string(), "Native One".to_string()]);
        let mut replace = general_plan(&src, &b, true);
        assert_eq!(replace.preview.quick, QuickChange::Replaced);
        let held = general_hold(&src, &mut replace);
        assert_eq!(held, vec!["Native One".to_string()]);
        general_apply(&c, &replace).unwrap();
        let after = general_read_settings(&c);
        assert_eq!(after["plugins"]["fake-deafen"]["enabled"], json!(true));
        assert!(after["plugins"]["native-one"].get("enabled").is_none());
        assert_eq!(after["autoSafeMode"], json!(false));
        assert_eq!(after["enabledThemes"], json!(["midnight.css"]));
        assert_eq!(std::fs::read_to_string(c.join("quick.css")).unwrap(), "body{}");
        assert_eq!(std::fs::read_to_string(c.join("themes/midnight.css")).unwrap(), "/* mid */");
        // Nothing left behind
        assert!(!c.join("quick.css.evi-import").exists());
        let _ = std::fs::remove_dir_all(&a);
        let _ = std::fs::remove_dir_all(&c);
    }

    #[test]
    fn rejects_bad_backups() {
        assert_eq!(general_parse_backup("nope").unwrap_err(), "That file isn\u{2019}t valid JSON");
        assert_eq!(general_parse_backup("{}").unwrap_err(), "That file isn't a Evi backup");
        assert!(general_parse_backup(r#"{"format":"evi-backup","version":2}"#).unwrap_err().contains("newer Evi"));
        let bad = r#"{"format":"evi-backup","version":1,"createdAt":"2026-01-01T00:00:00.000Z","eviVersion":"3.4.0","settings":{"plugins":{},"quickCss":true,"enabledThemes":[]},"quickCss":"","themes":[{"file":"../x.css","css":""}],"plugins":[]}"#;
        assert!(general_parse_backup(bad).unwrap_err().contains("unsafe file name"));
    }
}
