//! Evi's Developers page (src/renderer/ui/developers/*.tsx), drawn natively: its own row in Evi's
//! settings section, there only for an Evi linked to one of evi.rest's admins (lib.rs, visible_hook).
//!
//! Overview shows Evi for Phoenix's own numbers: GET /v1/admin/live?client=phoenix, which counts
//! the Evis whose event stream (stream.rs) says X-Evi-Client: phoenix apart from Evi on Discord's
//! desktop app (server/src/usage.ts). Plugins, Review, Announcements and People work as on the
//! desktop app's Developers page, against the same admin API, with its words.
//!
//! This file: evi.rest's admin API (GETs and writes, off the render thread), the pieces the tabs
//! share (rows, notices, fields, dialogs and Confirm), Overview with Require an update, and Plugins.
//! dev_review.rs has Review and Announcements; dev_people.rs has People and its two dialogs.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use windows::Foundation::Numerics::Matrix3x2;

use crate::paint::{Colour, Rect, TextStyle};
use crate::tabs::store::{api_get, api_request, api_request_raw, format_day, local_day, ready, time_ago};
use crate::ui::{ts, Dialog, Ui};

/// Evi for Phoenix's numbers (Overview, the Review tab's pill, installs on Plugins)
pub(crate) const LIVE: &str = "/admin/live?client=phoenix";
/// The desktop app's numbers: only to say how many Evis a required version makes update, since
/// a required version is about Evi on the desktop app (shared/required.ts)
const LIVE_DESKTOP: &str = "/admin/live";
/// Plugins' Phoenix parts: reports from Phoenix installs and Phoenix's own pulls (pulls.rs)
const HEALTH: &str = "/admin/phoenix/health";
const REQUIRED: &str = "/admin/required-version";
pub(crate) const REVIEW_PATHS: [&str; 4] =
    ["/admin/submissions?status=pending", "/admin/theme-submissions?status=pending", "/admin/reports?status=open", "/admin/reviews?status=reported"];
pub(crate) const ANNOUNCEMENTS: &str = "/admin/announcements";
pub(crate) const BADGES: &str = "/admin/badges";

/// The live numbers are asked for again this often while a tab that shows them is open (data.ts)
const EVERY: Duration = Duration::from_secs(10);
/// A tab counts as opened again (its lists load again, as each mount does in Evi) after this long unseen
const REOPEN: Duration = Duration::from_millis(1500);
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// This Evi is linked to one of evi.rest's admins (GET /v1/link, cached with the store's answers)
pub(crate) fn is_admin() -> bool {
    ready(api_get("/link")).is_some_and(|l| l.get("admin").and_then(Value::as_bool) == Some(true))
}

// ---- evi.rest's admin API -----------------------------------------------------------------------

struct Slot {
    value: Option<Arc<Value>>,
    error: Option<String>,
    loading: bool,
    at: Option<Instant>,
    /// Asked to load (again): the next look starts it
    stale: bool,
}

static GETS: Mutex<Option<HashMap<String, Slot>>> = Mutex::new(None);

/// An admin GET as a tab shows it (data.ts useAdmin): the last answer stays while a new one loads
#[derive(Clone, Default)]
pub(crate) struct Got {
    pub(crate) value: Option<Arc<Value>>,
    pub(crate) error: Option<String>,
    pub(crate) loading: bool,
    pub(crate) at: Option<Instant>,
}

/// A preview can read saved answers instead of evi.rest's: EVI_PREVIEW_LIVE for Overview's
/// numbers, EVI_PREVIEW_DEV a folder with one file per path ("/admin/health" is admin_health.json)
fn saved(path: &str) -> Option<Result<Value, String>> {
    let live = (path == LIVE).then(|| std::env::var_os("EVI_PREVIEW_LIVE")).flatten().map(std::path::PathBuf::from);
    let file = live
        .or_else(|| {
            let dir = std::env::var_os("EVI_PREVIEW_DEV")?;
            let name: String = path.trim_start_matches('/').chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
            Some(std::path::PathBuf::from(dir).join(format!("{name}.json")))
        })
        .filter(|p| p.is_file())?;
    Some(std::fs::read(&file).map_err(|e| e.to_string()).and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string())))
}

/// GET `path` on the admin API: the first look starts it (a preview's waits for it), later looks
/// get the answer
pub(crate) fn get(path: &str, preview: bool) -> Got {
    let start = {
        let mut g = GETS.lock().unwrap();
        let s = g.get_or_insert_with(HashMap::new).entry(path.to_string()).or_insert(Slot { value: None, error: None, loading: false, at: None, stale: true });
        let start = s.stale && !s.loading;
        if start {
            s.loading = true;
            s.stale = false;
        }
        start
    };
    if start {
        let p = path.to_string();
        let load = move || {
            let r = preview.then(|| saved(&p)).flatten().unwrap_or_else(|| api_request("GET", &p, None));
            if let Some(s) = GETS.lock().unwrap().as_mut().and_then(|m| m.get_mut(&p)) {
                match r {
                    Ok(v) => {
                        s.value = Some(Arc::new(v));
                        s.error = None;
                    }
                    Err(e) => s.error = Some(e),
                }
                s.loading = false;
                s.at = Some(Instant::now());
            }
            crate::render::wake();
        };
        if preview {
            load();
        } else {
            std::thread::spawn(load);
        }
    }
    let g = GETS.lock().unwrap();
    let s = &g.as_ref().unwrap()[path];
    Got { value: s.value.clone(), error: s.error.clone(), loading: s.loading, at: s.at }
}

/// Like `get`, asked again once its answer is older than `every`
fn get_every(path: &str, preview: bool, every: Duration) -> Got {
    let got = get(path, preview);
    if !preview && !got.loading && got.at.is_some_and(|t| t.elapsed() >= every) {
        reload(path);
        return get(path, preview);
    }
    got
}

/// Loads `path` again on its next look (the answer shown meanwhile stays)
pub(crate) fn reload(path: &str) {
    if let Some(s) = GETS.lock().unwrap().as_mut().and_then(|m| m.get_mut(path)) {
        s.stale = true;
    }
}

/// A write's body: JSON (evi.rest reads one on every write, `{}` when empty), or a badge's image
#[derive(Clone)]
pub(crate) enum Body {
    Json(Value),
    Image(Vec<u8>, &'static str),
}

static NEXT: AtomicU64 = AtomicU64::new(1);
static DONE: Mutex<Option<HashMap<u64, Result<Value, String>>>> = Mutex::new(None);

/// Sends `reqs` one after another on their own thread, stopping at the first refusal; `take` gets
/// the last answer. Previews never change evi.rest.
pub(crate) fn send(reqs: Vec<(&'static str, String, Body)>, preview: bool) -> u64 {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let finish = move |r: Result<Value, String>| {
        DONE.lock().unwrap().get_or_insert_with(HashMap::new).insert(id, r);
        crate::render::wake();
    };
    if preview {
        finish(Err("Previews don't change evi.rest".into()));
        return id;
    }
    std::thread::spawn(move || {
        let mut last = Ok(Value::Null);
        for (method, path, body) in reqs {
            crate::log(&format!("developers: {method} {path}"));
            last = match body {
                Body::Json(v) => api_request(method, &path, Some(v)),
                Body::Image(bytes, kind) => api_request_raw(method, &path, &bytes, kind),
            };
            if last.is_err() {
                break;
            }
        }
        finish(last);
    });
    id
}

/// The answer to `send`'s request `id`, once
pub(crate) fn take(id: u64) -> Option<Result<Value, String>> {
    DONE.lock().unwrap().as_mut()?.remove(&id)
}

pub(crate) fn json_body(v: Value) -> Body {
    Body::Json(v)
}

// ---- reading answers ------------------------------------------------------------------------------

pub(crate) fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

pub(crate) fn n(v: &Value, k: &str) -> f64 {
    v.get(k).and_then(Value::as_f64).filter(|n| n.is_finite() && *n >= 0.0).unwrap_or(0.0)
}

pub(crate) fn list<'a>(v: &'a Value, k: &str) -> Vec<&'a Value> {
    v.get(k).and_then(Value::as_array).map(|a| a.iter().filter(|x| x.is_object()).collect()).unwrap_or_default()
}

/// A person's name as devAdmin.ts reads it: global name, name, username, then id
pub(crate) fn user_name(u: &Value) -> String {
    ["globalName", "name", "username", "id"].iter().map(|k| s(u, k)).find(|x| !x.is_empty()).unwrap_or_default()
}

/// 1234567 as "1,234,567"
pub(crate) fn count(n: f64) -> String {
    let s = (n.max(0.0).round() as u64).to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// "2026-12-17" as "Dec 17" (data.ts dayLabel)
pub(crate) fn day_label(day: &str) -> String {
    let mut parts = day.split('-').filter_map(|p| p.parse::<usize>().ok());
    match (parts.next(), parts.next(), parts.next()) {
        (Some(_), Some(m), Some(d)) if (1..=12).contains(&m) => format!("{} {d}", MONTHS[m - 1]),
        _ => day.to_string(),
    }
}

/// An epoch time as "Nov 14, 2026" (PersonDialog's day)
pub(crate) fn date(ms: f64) -> String {
    format_day(local_day(ms))
}

/// Days since 1970-01-01 of "2026-12-17", and back
fn day_number(day: &str) -> Option<i64> {
    let p: Vec<i64> = day.split('-').filter_map(|x| x.parse().ok()).collect();
    let [y, m, d] = p[..] else { return None };
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

fn day_of(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    format!("{y:04}-{m:02}-{d:02}")
}

/// shared/store.ts isVersion
pub(crate) fn is_version(v: &str) -> bool {
    let (main, pre) = v.split_once('-').map_or((v, None), |(m, p)| (m, Some(p)));
    let parts: Vec<&str> = main.split('.').collect();
    (1..=4).contains(&parts.len())
        && parts.iter().all(|p| (1..=9).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
        && pre.is_none_or(|p| (1..=32).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-'))
}

/// shared/store.ts compareVersions on the main parts (1.2 == 1.2.0 < 1.10.0)
fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let parts = |v: &str| -> Vec<u64> { v.split('-').next().unwrap_or("").split('.').map(|p| p.parse().unwrap_or(0)).collect() };
    let (mut a, mut b) = (parts(a), parts(b));
    let len = a.len().max(b.len());
    a.resize(len, 0);
    b.resize(len, 0);
    a.cmp(&b)
}

/// Newest first, a prerelease after its release, then Evis from before 1.5.0 ("old")
fn by_version(a: &str, b: &str) -> std::cmp::Ordering {
    match (a == "old", b == "old") {
        (true, false) => std::cmp::Ordering::Greater,
        (false, true) => std::cmp::Ordering::Less,
        _ => compare_versions(b, a).then_with(|| a.contains('-').cmp(&b.contains('-'))),
    }
}

/// RequireUpdate.tsx belowCount: Evis online now older than `version` ("old" always is)
fn below_count(versions: &[(String, f64)], version: &str) -> f64 {
    versions.iter().filter(|(v, _)| v == "old" || (is_version(v) && compare_versions(v, version).is_lt())).map(|(_, c)| c).sum()
}

/// "old" for an Evi that didn't say its version (devLive.ts)
fn version_of(v: &Value) -> String {
    let t = s(v, "version");
    if t.is_empty() || t == "unknown" {
        "old".into()
    } else {
        t
    }
}

// ---- state --------------------------------------------------------------------------------------

/// What a Confirm does once confirmed
#[derive(Clone)]
pub(crate) enum Action {
    Upload { base: &'static str, id: i64, approve: bool },
    Report { id: i64, resolve: bool },
    Review { id: i64, hide: bool },
    Pull { id: String },
    Lift { id: String },
    Announce { title: String, body: String, link: String },
    Withdraw { id: i64 },
    Require { version: String, reason: String, plugins: bool },
    StopRequiring,
    Ban { user: String, reason: String, days: Option<u32> },
    Unban { user: String },
    StopSupporter { user: String },
    DeleteBadge { id: String },
}

/// common.tsx Confirm: says what a change does, asks first, and stays open with evi.rest's refusal
#[derive(Clone)]
pub(crate) struct Confirm {
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) confirm: String,
    pub(crate) danger: bool,
    pub(crate) note: Option<&'static str>,
    pub(crate) note_required: bool,
    /// PullDialog's "Take it out of the store too"
    pub(crate) remove: Option<bool>,
    pub(crate) action: Action,
}

impl Confirm {
    pub(crate) fn new(title: String, body: &str, confirm: &str, danger: bool, action: Action) -> Confirm {
        Confirm { title, body: body.to_string(), confirm: confirm.to_string(), danger, note: None, note_required: false, remove: None, action }
    }

    pub(crate) fn note(mut self, label: &'static str) -> Confirm {
        self.note = Some(label);
        self
    }
}

#[derive(Clone)]
pub(crate) enum Ask {
    Confirm(Confirm),
    /// Review's code view: (file name shown above it, text)
    Code { title: String, parts: Vec<(Option<&'static str>, String)>, truncated: bool },
    Person(Value),
    Badges,
}

/// A picked file, from the Windows file dialog's thread
pub(crate) type Picked = Arc<Mutex<Option<Result<Option<std::path::PathBuf>, String>>>>;

#[derive(Default)]
pub struct State {
    pub(crate) ask: Option<Ask>,
    /// A Confirm over the person or badges dialog
    pub(crate) over: Option<Confirm>,
    pub(crate) over_open: bool,
    /// The Confirm's write on its way, and evi.rest's refusal
    pub(crate) busy: Option<u64>,
    pub(crate) error: Option<String>,
    drawn: HashMap<&'static str, Instant>,
    /// The code view's laid-out text: (for which text and width, the layouts and their heights)
    code: Option<(String, f32, Vec<(windows::Win32::Graphics::DirectWrite::IDWriteTextLayout, f32)>)>,
    // Require an update
    req_seeded: bool,
    req_plugins: bool,
    req_problem: Option<String>,
    // Announcements
    pub(crate) ann_problem: Option<&'static str>,
    // People
    pub(crate) people_page: usize,
    pub(crate) people_q: String,
    pub(crate) people_typed: Option<(String, Instant)>,
    pub(crate) people_path: String,
    // The person dialog
    pub(crate) person_busy: Option<u64>,
    pub(crate) person_error: Option<String>,
    pub(crate) copied: Option<Instant>,
    pub(crate) give: String,
    pub(crate) duration: usize,
    pub(crate) ban_error: Option<String>,
    // The badges dialog
    pub(crate) editing: Option<String>,
    pub(crate) icon: Option<(Vec<u8>, String, &'static str)>,
    pub(crate) badge_error: Option<String>,
    pub(crate) badge_busy: Option<u64>,
    pub(crate) picked: Picked,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Tone {
    Success,
    Warning,
    Danger,
}

/// A piece of a row's title line (dl-row-title: wraps, items centred on each other)
pub(crate) enum Bit {
    Text(String, TextStyle),
    Badge(String, bool),
    Status(Tone, String, bool),
    /// Badge icons (urls) this big
    Icons(Vec<String>, f32),
}

/// A button in a row's controls
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Secondary,
    Accent,
    Danger,
}

// ---- the requests each confirmed change makes -----------------------------------------------------

fn requests(a: &Action, note: &str, remove: bool) -> Vec<(&'static str, String, Body)> {
    let one = |m: &'static str, p: String, b: Value| vec![(m, p, Body::Json(b))];
    match a {
        Action::Upload { base, id, approve: true } => one("POST", format!("/admin/{base}/{id}/approve"), json!({})),
        Action::Upload { base, id, approve: false } => one("POST", format!("/admin/{base}/{id}/reject"), json!({ "note": note })),
        Action::Report { id, resolve } => one("POST", format!("/admin/reports/{id}/{}", if *resolve { "resolve" } else { "dismiss" }), json!({ "note": note })),
        Action::Review { id, hide } => one("POST", format!("/admin/reviews/{id}/{}", if *hide { "hide" } else { "restore" }), json!({ "note": note })),
        // Phoenix's kill switch: only the plugin's Phoenix part, the desktop plugin stays
        Action::Pull { id } => one("POST", format!("/admin/phoenix/plugins/{id}/pull"), json!({ "reason": note, "remove": remove })),
        Action::Lift { id } => one("DELETE", format!("/admin/phoenix/plugins/{id}/pull"), json!({})),
        Action::Announce { title, body, link } => {
            let mut b = json!({ "title": title, "body": body });
            if !link.is_empty() {
                b["link"] = json!(link);
            }
            one("POST", "/admin/announcements".into(), b)
        }
        Action::Withdraw { id } => one("DELETE", format!("/admin/announcements/{id}"), json!({})),
        Action::Require { version, reason, plugins } => one("PUT", REQUIRED.into(), json!({ "version": version, "reason": reason, "forcePlugins": plugins })),
        Action::StopRequiring => one("DELETE", REQUIRED.into(), json!({})),
        Action::Ban { user, reason, days } => one("PUT", format!("/admin/users/{user}/ban"), json!({ "reason": reason, "days": days })),
        Action::Unban { user } => one("DELETE", format!("/admin/users/{user}/ban"), json!({})),
        Action::StopSupporter { user } => one("DELETE", format!("/admin/supporters/{user}"), json!({})),
        Action::DeleteBadge { id } => one("DELETE", format!("/admin/badges/{id}"), json!({})),
    }
}

impl Ui {
    // ---- opening and closing ------------------------------------------------------------------

    /// A tab drawn after being away (REOPEN): its lists load again, as each opening does in Evi
    pub(crate) fn dev_opened(&mut self, tab: &'static str) -> bool {
        let d = &mut self.tabs.developer;
        let fresh = d.drawn.get(tab).is_none_or(|t| t.elapsed() > REOPEN);
        d.drawn.insert(tab, Instant::now());
        fresh
    }

    pub(crate) fn dev_open(&mut self, ask: Ask) {
        let d = &mut self.tabs.developer;
        d.ask = Some(ask);
        d.over = None;
        d.over_open = false;
        d.busy = None;
        d.error = None;
        d.code = None;
        d.person_busy = None;
        d.person_error = None;
        d.ban_error = None;
        d.copied = None;
        d.give.clear();
        d.duration = 1;
        d.editing = None;
        d.icon = None;
        d.badge_error = None;
        d.badge_busy = None;
        for k in ["dev:note", "dev:ban-reason", "dev:badge-id", "dev:badge-name", "dev:badge-desc"] {
            self.text.remove(k);
        }
        self.text.insert("dev:days".into(), "30".into());
        self.anim.remove("dialog:scroll");
        self.anim.remove("dev:h");
        self.open_dialog(Dialog::Dev);
    }

    /// Asks before a change: over the person or badges dialog when one is open, else on its own
    pub(crate) fn dev_ask(&mut self, c: Confirm) {
        let over = self.dialog.is_some() && self.dialog_open && matches!(self.tabs.developer.ask, Some(Ask::Person(_)) | Some(Ask::Badges));
        if !over {
            self.dev_open(Ask::Confirm(c));
            return;
        }
        let d = &mut self.tabs.developer;
        d.over = Some(c);
        d.over_open = true;
        d.busy = None;
        d.error = None;
        self.text.remove("dev:note");
        self.anim.insert("dev:over".into(), 0.0);
        self.anim.remove("dev:over:scroll");
        self.anim.remove("dev:over:h");
        self.focus = None;
        self.menu = None;
    }

    /// What changes on the page after a confirmed change went through
    fn dev_after(&mut self, a: &Action) {
        match a {
            Action::Upload { .. } | Action::Report { .. } | Action::Review { .. } => {
                for p in REVIEW_PATHS {
                    reload(p);
                }
                reload(LIVE);
            }
            Action::Pull { .. } | Action::Lift { .. } => reload(HEALTH),
            Action::Announce { .. } => {
                for k in ["dev:ann-title", "dev:ann-body", "dev:ann-link"] {
                    self.text.remove(k);
                }
                reload(ANNOUNCEMENTS);
            }
            Action::Withdraw { .. } => reload(ANNOUNCEMENTS),
            Action::Require { .. } | Action::StopRequiring => reload(REQUIRED),
            Action::Ban { user, .. } | Action::Unban { user } | Action::StopSupporter { user } => {
                reload(&format!("/admin/users/{user}"));
                reload(&self.tabs.developer.people_path.clone());
            }
            Action::DeleteBadge { .. } => {
                reload(BADGES);
                reload(&self.tabs.developer.people_path.clone());
            }
        }
    }

    // ---- shared pieces ----------------------------------------------------------------------------

    /// Text, drawn only when told; returns (width, height)
    pub(crate) fn dev_text(&self, text: &str, x: f32, y: f32, w: f32, s: &TextStyle, wrap: bool, draw: bool) -> (f32, f32) {
        if draw {
            self.p.text(text, x, y, w, s, wrap)
        } else {
            let (_, tw, th) = self.p.layout(text, s, w, wrap);
            (tw, th)
        }
    }

    fn dev_badge_w(&self, label: &str) -> f32 {
        let label = label.to_uppercase();
        self.p.measure(&label, &ts(11.0, 600, self.c.default, 16.0)).ceil() + 12.0 + label.chars().count() as f32 * 0.22
    }

    fn dev_tone(&self, tone: Tone) -> (Colour, &'static str) {
        match tone {
            Tone::Success => (self.c.positive, "circleCheck"),
            Tone::Warning => (self.c.warning, "warning"),
            Tone::Danger => (self.c.critical, "circleError"),
        }
    }

    /// Evi's Status: an icon and words (12/16, 500), quiet keeps the words subtle; returns its width
    pub(crate) fn dev_status(&self, tone: Tone, text: &str, quiet: bool, x: f32, y: f32, draw: bool) -> f32 {
        let (colour, icon) = self.dev_tone(tone);
        let s = ts(12.0, 500, if quiet { self.c.subtle } else { colour }, 16.0);
        let tw = self.p.measure(text, &s).ceil();
        if draw {
            self.icon(icon, x, y + 1.0, 14.0, colour);
            self.p.text(text, x + 18.0, y, tw + 2.0, &s, false);
        }
        18.0 + tw
    }

    /// Lays bits out left to right, wrapping at `w`, each line's bits centred on each other; returns the height
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn dev_flow(&mut self, bits: &[Bit], x: f32, y: f32, w: f32, gx: f32, gy: f32, draw: bool) -> f32 {
        let sizes: Vec<(f32, f32)> = bits
            .iter()
            .map(|b| match b {
                Bit::Text(t, s) => {
                    let (_, tw, th) = self.p.layout(t, s, w, true);
                    (tw.ceil().min(w), th.max(s.line))
                }
                Bit::Badge(l, _) => (self.dev_badge_w(l), 16.0),
                Bit::Status(tone, t, q) => (self.dev_status(*tone, t, *q, 0.0, 0.0, false), 16.0),
                Bit::Icons(urls, size) => (urls.len() as f32 * (size + 2.0) - 2.0, *size),
            })
            .collect();
        // Lines: (first bit, past the last, height)
        let mut lines = Vec::new();
        let (mut start, mut lx, mut lh) = (0, 0.0, 0.0_f32);
        for (i, (bw, bh)) in sizes.iter().enumerate() {
            if i > start && lx + bw > w {
                lines.push((start, i, lh));
                start = i;
                lx = 0.0;
                lh = 0.0;
            }
            lx += bw + gx;
            lh = lh.max(*bh);
        }
        if start < bits.len() {
            lines.push((start, bits.len(), lh));
        }
        let mut ly = y;
        for (k, (a, b, lh)) in lines.iter().enumerate() {
            if k > 0 {
                ly += gy;
            }
            if draw {
                let mut bx = x;
                for i in *a..*b {
                    let (bw, bh) = sizes[i];
                    let by = ly + (lh - bh) / 2.0;
                    match &bits[i] {
                        Bit::Text(t, s) => {
                            self.p.text(t, bx, by, bw + 2.0, s, true);
                        }
                        Bit::Badge(l, warning) => {
                            self.badge(l, bx, by, *warning);
                        }
                        Bit::Status(tone, t, q) => {
                            self.dev_status(*tone, t, *q, bx, by, true);
                        }
                        Bit::Icons(urls, size) => {
                            for (j, u) in urls.iter().enumerate() {
                                self.general_picture(u, bx + j as f32 * (size + 2.0), by, *size);
                            }
                        }
                    }
                    bx += bw + gx;
                }
            }
            ly += lh;
        }
        ly - y
    }

    /// A row's text column: its title line, then lines of text (2 apart); returns the height
    pub(crate) fn dev_lines(&mut self, title: &[Bit], lines: &[(String, TextStyle)], x: f32, y: f32, w: f32, draw: bool) -> f32 {
        let mut h = self.dev_flow(title, x, y, w, 8.0, 4.0, draw);
        for (t, st) in lines {
            if t.is_empty() {
                continue;
            }
            // dl-row-desc: 72 characters at most
            let lw = if st.size >= 14.0 { w.min(560.0) } else { w };
            h += 2.0 + self.dev_text(t, x, y + h + 2.0, lw, st, true, draw).1;
        }
        h
    }

    /// The width a row's buttons take
    pub(crate) fn dev_buttons_w(&self, buttons: &[(&str, Kind)]) -> f32 {
        buttons.iter().map(|(l, _)| self.button_w(l, None)).sum::<f32>() + 12.0 * buttons.len().saturating_sub(1) as f32
    }

    /// A row's controls, left to right from `x`; returns the one clicked
    pub(crate) fn dev_buttons(&mut self, id: &str, buttons: &[(&str, Kind)], x: f32, y: f32) -> Option<usize> {
        let mut bx = x;
        let mut out = None;
        for (i, (label, kind)) in buttons.iter().enumerate() {
            let bid = format!("{id}:{i}");
            let clicked = match kind {
                Kind::Danger => self.danger_button(&bid, label, bx, y),
                k => self.button(&bid, label, None, bx, y, *k == Kind::Accent, false),
            };
            if clicked {
                out = Some(i);
            }
            bx += self.button_w(label, None) + 12.0;
        }
        out
    }

    /// dl-row-head: the text column (`text` lays it out at x, y, w) beside the buttons, centred on
    /// each other, at least 32 tall. Returns (height, the button clicked)
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn dev_row_head(&mut self, id: &str, buttons: &[(&str, Kind)], show: bool, x: f32, y: f32, w: f32, draw: bool, text: impl Fn(&mut Ui, f32, f32, f32, bool) -> f32) -> (f32, Option<usize>) {
        let bw = if buttons.is_empty() { 0.0 } else { self.dev_buttons_w(buttons) };
        let tw = if bw > 0.0 { w - bw - 16.0 } else { w };
        let th = text(self, x, 0.0, tw, false);
        let h = th.max(if bw > 0.0 { 34.0 } else { 32.0 });
        let mut clicked = None;
        if draw {
            text(self, x, y + (h - th) / 2.0, tw, true);
            if bw > 0.0 && show {
                clicked = self.dev_buttons(id, buttons, x + w - bw, y + (h - 34.0) / 2.0);
            }
        }
        (h, clicked)
    }

    /// Evi's List (dl-list): `row` lays a row's content out at (x, y, w) and returns its height,
    /// drawing only when told (with the row's whole box then); rows are measured, the group is
    /// drawn under them, then the rows. Returns the bottom.
    pub(crate) fn dev_list<T>(&mut self, items: &[T], x: f32, y: f32, w: f32, pad_y: f32, mut row: impl FnMut(&mut Ui, &T, f32, f32, f32, Option<Rect>) -> f32) -> f32 {
        let heights: Vec<f32> = items.iter().map(|it| row(self, it, x + 16.0, 0.0, w - 32.0, None) + pad_y * 2.0).collect();
        let total = heights.iter().sum::<f32>() + items.len().saturating_sub(1) as f32 + 2.0;
        if items.is_empty() {
            return y;
        }
        self.p.fill(Rect::new(x, y, w, total), 12.0, self.c.group);
        let mut ry = y + 1.0;
        for (i, it) in items.iter().enumerate() {
            if i > 0 {
                self.p.fill(Rect::new(x + 1.0, ry, w - 2.0, 1.0), 0.0, self.c.divider);
                ry += 1.0;
            }
            let h = heights[i];
            if ry + h >= self.view.y && ry <= self.view.bottom() {
                row(self, it, x + 16.0, ry + pad_y, w - 32.0, Some(Rect::new(x, ry, w, h)));
            }
            ry += h;
        }
        self.p.stroke(Rect::new(x, y, w, total), 12.0, 1.0, self.c.border_group);
        y + total
    }

    /// A Section's head (dl-section-head): the title and description, and an action `action_w` wide
    /// at its end, aligned to the head's bottom. Returns (where the action goes, the bottom)
    pub(crate) fn dev_head(&mut self, title: &str, desc: &str, x: f32, y: f32, w: f32, action_w: f32, action_h: f32) -> ((f32, f32), f32) {
        let bottom = self.adv_section_head(title, desc, x, y, w, action_w);
        let h = (bottom - y).max(action_h);
        ((x + w - action_w, y + h - action_h), y + h)
    }

    /// Notice tone="danger": the message on the critical background, maybe an action at its end
    pub(crate) fn dev_danger(&mut self, id: &str, message: &str, action: Option<&str>, x: f32, y: f32, w: f32, draw: bool) -> (f32, bool) {
        let bw = action.map_or(0.0, |a| self.button_w(a, None) + 12.0);
        let tx = x + 16.0 + 20.0 + 12.0;
        let tw = x + w - 16.0 - bw - tx;
        let s = ts(14.0, 400, self.c.default, 18.0);
        let th = self.p.layout(message, &s, tw, true).2.max(18.0);
        let h = if action.is_some() { (th + 24.0).max(50.0) } else { th + 24.0 };
        let mut clicked = false;
        if draw {
            let r = Rect::new(x, y, w, h);
            self.p.fill(r, 8.0, self.c.critical.alpha(0.1));
            self.p.stroke(r, 8.0, 1.0, self.c.critical);
            self.icon("circleError", x + 16.0, y + (h - 20.0) / 2.0, 20.0, self.c.critical);
            self.p.text(message, tx, y + (h - th) / 2.0, tw, &s, true);
            if let Some(a) = action {
                clicked = self.button(id, a, None, x + w - 16.0 - (bw - 12.0), y + (h - 34.0) / 2.0, false, false);
            }
        }
        (h, clicked)
    }

    /// common.tsx LoadError; returns (height, Try again pressed)
    pub(crate) fn dev_load_error(&mut self, id: &str, error: &str, x: f32, y: f32, w: f32) -> (f32, bool) {
        self.dev_danger(id, &format!("Couldn\u{2019}t load the numbers: {error}"), Some("Try again"), x, y, w, true)
    }

    /// The loading state the tabs share
    pub(crate) fn dev_loading(&mut self, icon: &str, x: f32, y: f32, w: f32) -> f32 {
        y + self.empty_state(icon, "Loading the numbers\u{2026}", "", None, x, y, w).0
    }

    /// Evi's TextField: the label, maybe a hint, then a one-line field 40 tall; returns the bottom
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn dev_field(&mut self, id: &str, label: &str, desc: &str, placeholder: &str, x: f32, y: f32, w: f32) -> f32 {
        let mut fy = y;
        if !label.is_empty() {
            self.p.text(label, x, fy, w, &ts(16.0, 500, self.c.strong, 20.0), false);
            fy += 20.0 + 8.0;
        }
        if !desc.is_empty() {
            fy += self.p.text(desc, x, fy, w, &ts(14.0, 400, self.c.subtle, 18.0), true).1 + 8.0;
        }
        self.field(id, placeholder, Rect::new(x, fy, w, 40.0), None);
        fy + 40.0
    }

    /// Evi's TextField with multiline: four rows tall at least, growing with its text; Enter starts
    /// a new line. Returns the bottom.
    pub(crate) fn dev_area(&mut self, id: &str, label: &str, desc: &str, x: f32, y: f32, w: f32) -> f32 {
        let mut fy = y;
        if !label.is_empty() {
            self.p.text(label, x, fy, w, &ts(16.0, 500, self.c.strong, 20.0), false);
            fy += 20.0 + 8.0;
        }
        if !desc.is_empty() {
            fy += self.p.text(desc, x, fy, w, &ts(14.0, 400, self.c.subtle, 18.0), true).1 + 8.0;
        }
        let focused = self.focus.as_deref() == Some(id);
        if focused && self.input.chars.contains(&'\r') {
            self.text.entry(id.to_string()).or_default().push('\n');
            self.caret_t = 0.0;
        }
        let value = self.text.get(id).cloned().unwrap_or_default();
        let style = ts(16.0, 400, self.c.strong, 20.0);
        let tw = w - 26.0;
        let th = if value.is_empty() { 20.0 } else { self.p.layout(&format!("{value}\u{200b}"), &style, tw, true).2 };
        let r = Rect::new(x, fy, w, (th + 20.0).max(4.0 * 20.0 + 20.0));
        let resp = self.hit(r);
        if resp.clicked {
            self.focus = Some(id.to_string());
            self.caret_t = 0.0;
        }
        let focused = self.focus.as_deref() == Some(id);
        if focused {
            self.focus_rect = Some(r);
        }
        self.p.fill(r, 8.0, self.c.input);
        self.p.stroke(r, 8.0, 1.0, if focused { self.c.focus } else { self.c.control });
        if !value.is_empty() {
            self.p.text(&value, x + 13.0, fy + 10.0, tw, &style, true);
        }
        if focused && (self.caret_t % 1.06) < 0.53 {
            // At the end of the text
            let (layout, _, _) = self.p.layout(&format!("{value}\u{200b}"), &style, tw, true);
            let (mut px, mut py) = (0.0f32, 0.0f32);
            let mut m = windows::Win32::Graphics::DirectWrite::DWRITE_HIT_TEST_METRICS::default();
            let end = format!("{value}\u{200b}").encode_utf16().count() as u32 - 1;
            unsafe {
                let _ = layout.HitTestTextPosition(end, false, &mut px, &mut py, &mut m);
            }
            let cy = fy + 10.0 + (py / 20.0).floor() * 20.0;
            self.p.fill(Rect::new(x + 13.0 + px, cy, 1.0, 20.0), 0.0, self.c.strong);
        }
        r.bottom()
    }

    /// A label (16/500) above a dropdown 40 tall, like Evi's Dropdown; returns (bottom, picked)
    pub(crate) fn dev_dropdown(&mut self, id: &str, label: &str, options: Vec<String>, selected: usize, x: f32, y: f32, w: f32) -> (f32, Option<usize>) {
        self.p.text(label, x, y, w, &ts(16.0, 500, self.c.strong, 20.0), false);
        let fy = y + 28.0;
        let picked = self.dropdown(id, options, selected, Rect::new(x, fy, w, 40.0));
        (fy + 40.0, picked)
    }

    /// Evi's tooltip: a small card above (x, y) centred on `cx`, kept inside the column
    pub(crate) fn dev_tooltip(&mut self, text: &str, cx: f32, y: f32, left: f32, right: f32) {
        let s = ts(14.0, 500, self.c.strong, 18.0);
        let tw = self.p.measure(text, &s).ceil() + 24.0;
        let tx = (cx - tw / 2.0).clamp(left, (right - tw).max(left));
        let r = Rect::new(tx, y - 8.0 - 34.0, tw, 34.0);
        for i in 0..4 {
            let f = i as f32;
            self.p.fill(Rect::new(r.x - f, r.y - f + 4.0, r.w + 2.0 * f, r.h + 2.0 * f), 8.0 + f, Colour([0.0, 0.0, 0.0, 0.05]));
        }
        self.p.fill(r, 8.0, self.c.popout);
        self.p.stroke(r, 8.0, 1.0, self.c.popout_border);
        self.p.text(text, tx + 12.0, r.y + 8.0, tw, &s, false);
    }

    /// The tab bar's pill (Evi's dl-tabbar-count): things waiting on you in a tab
    pub(crate) fn tab_count(&mut self, page: &str, tab: &str) -> u64 {
        if page != "developers" || tab != "review" {
            return 0;
        }
        let live = get(LIVE, self.data.read_only);
        live.value.map_or(0, |v| {
            let store = v.get("store").cloned().unwrap_or(Value::Null);
            (n(&store, "waiting") + n(&store, "reports")) as u64
        })
    }

    pub(crate) fn pill_w(&self, count: u64) -> f32 {
        (self.p.measure(&count.to_string(), &ts(12.0, 700, self.c.strong, 16.0)).ceil() + 10.0).max(16.0)
    }

    pub(crate) fn pill(&self, count: u64, x: f32, y: f32) {
        let w = self.pill_w(count);
        let s = ts(12.0, 700, Colour::hex("#ffffff"), 16.0);
        self.p.fill(Rect::new(x, y, w, 16.0), 8.0, self.c.danger);
        let tw = self.p.measure(&count.to_string(), &s);
        self.p.text(&count.to_string(), x + (w - tw) / 2.0, y, w, &s, false);
    }

    // ---- dialogs ----------------------------------------------------------------------------------

    /// The open dialog of the Developers page, and a Confirm over it when there is one
    pub(crate) fn dev_dialog(&mut self, window: Rect, t: f32) {
        let Some(ask) = self.tabs.developer.ask.clone() else {
            self.dialog = None;
            return;
        };
        // Escape with a Confirm over the dialog closes only the Confirm
        if self.tabs.developer.over_open && !self.dialog_open && self.input.chars.contains(&'\u{1b}') {
            self.dialog_open = true;
            self.tabs.developer.over_open = false;
        }
        let over_t = if self.tabs.developer.over.is_some() {
            let v = self.ease("dev:over", self.tabs.developer.over_open as u8 as f32, 0.2);
            if !self.tabs.developer.over_open && v <= 0.01 {
                self.tabs.developer.over = None;
                self.anim.remove("dev:over");
            }
            v
        } else {
            0.0
        };
        let mouse = self.mouse;
        let covered = self.tabs.developer.over.is_some();
        if covered {
            self.mouse = None;
        }
        let (w, title) = match &ask {
            Ask::Confirm(c) => (440.0, c.title.clone()),
            Ask::Code { title, .. } => (720.0, title.clone()),
            Ask::Person(_) => (640.0, "Person".to_string()),
            Ask::Badges => (640.0, "Badges".to_string()),
        };
        let r = self.dev_frame(window, w, &title, t, false, |ui, x, y, w| match &ask {
            Ask::Confirm(c) => ui.dev_confirm_body(c, false, x, y, w),
            Ask::Code { parts, truncated, .. } => ui.dev_code_body(parts, *truncated, x, y, w),
            Ask::Person(p) => ui.dev_person_body(p, x, y, w),
            Ask::Badges => ui.dev_badges_body(x, y, w),
        });
        if !covered && self.released && !self.clicked_any && !r.contains(self.press_at.0, self.press_at.1) && self.mouse.is_some_and(|(mx, my)| !r.contains(mx, my)) && self.menu.is_none() {
            self.close_dialog();
        }
        self.mouse = mouse;
        if let Some(c) = self.tabs.developer.over.clone() {
            self.p.fill(window, 0.0, Colour([0.0, 0.0, 0.0, 0.7 * over_t]));
            let r = self.dev_frame(window, 440.0, &c.title, over_t, true, |ui, x, y, w| ui.dev_confirm_body(&c, true, x, y, w));
            if self.released && !self.clicked_any && !r.contains(self.press_at.0, self.press_at.1) && self.mouse.is_some_and(|(mx, my)| !r.contains(mx, my)) {
                self.tabs.developer.over_open = false;
            }
        }
        // Answers come in on other threads
        if self.tabs.developer.busy.is_some() || self.tabs.developer.person_busy.is_some() || self.tabs.developer.badge_busy.is_some() {
            self.animating = true;
        }
    }

    /// A dialog `w` wide, centred, moving in and out like Discord's modals: its title, the close
    /// button, and `body` laid out under them (it returns its height), scrolled when it's taller than
    /// the window. Returns the dialog's box.
    fn dev_frame(&mut self, window: Rect, w: f32, title: &str, t: f32, over: bool, body: impl FnOnce(&mut Ui, f32, f32, f32) -> f32) -> Rect {
        let (key_h, key_s) = if over { ("dev:over:h", "dev:over:scroll") } else { ("dev:h", "dialog:scroll") };
        let w = w.min(window.w - 32.0);
        let content_h = *self.anim.get(key_h).unwrap_or(&120.0);
        let head = 16.0 + 24.0 + 16.0;
        let h = (head + content_h + 20.0).min(window.h - 48.0).min(if w > 600.0 { 820.0 } else { f32::MAX });
        let body_h = h - head - 20.0;
        let x = (window.x + (window.w - w) / 2.0).round();
        let y = (window.y + (window.h - h) / 2.0).round();
        let s = 0.95 + 0.05 * t;
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        unsafe {
            self.p.set_transform(&Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: cx - s * cx, M32: cy - s * cy });
            self.p.ctx.PushLayer(
                &windows::Win32::Graphics::Direct2D::D2D1_LAYER_PARAMETERS1 {
                    contentBounds: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F { left: x - 1.0, top: y - 1.0, right: x + w + 1.0, bottom: y + h + 1.0 },
                    opacity: t,
                    maskTransform: Matrix3x2::identity(),
                    ..Default::default()
                },
                None,
            );
        }
        let r = Rect::new(x, y, w, h);
        self.p.fill(r, 12.0, self.c.popout);
        self.p.stroke(r, 12.0, 1.0, self.c.popout_border);
        self.p.text(title, x + 16.0, y + 16.0, w - 32.0 - 40.0, &ts(20.0, 600, self.c.strong, 24.0), false);
        if self.icon_button(if over { "dev-over-close" } else { "dev-close" }, "close", x + w - 16.0 - 32.0 + 6.0, y + 12.0) {
            if over {
                self.tabs.developer.over_open = false;
            } else {
                self.close_dialog();
            }
        }
        let area = Rect::new(x, y + head - 4.0, w, body_h + 8.0);
        let max_scroll = (content_h - body_h).max(0.0);
        let mut scroll = *self.anim.get(key_s).unwrap_or(&0.0);
        if self.mouse.is_some_and(|(mx, my)| area.contains(mx, my)) && self.menu.is_none() {
            scroll -= self.input.wheel / 120.0 * 60.0;
        }
        scroll = scroll.clamp(0.0, max_scroll);
        self.anim.insert(key_s.into(), scroll);
        let saved_view = self.view;
        let saved_mouse = self.mouse;
        // Controls scrolled out of sight take no clicks
        if !self.mouse.is_some_and(|(mx, my)| area.contains(mx, my)) {
            self.mouse = None;
        }
        self.view = area;
        self.p.clip(area);
        let ch = body(self, x + 16.0, y + head - scroll, w - 32.0);
        self.p.unclip();
        self.view = saved_view;
        self.mouse = saved_mouse;
        // The box takes its new height on the next frame: ask for one
        if (ch - content_h).abs() > 0.5 {
            self.animating = true;
        }
        self.anim.insert(key_h.into(), ch);
        // The shadow of more below
        if scroll < max_scroll - 1.0 {
            self.p.fill(Rect::new(x + 1.0, y + h - 21.0, w - 2.0, 1.0), 0.0, self.c.divider);
        }
        unsafe {
            self.p.ctx.PopLayer();
            self.p.set_transform(&Matrix3x2::identity());
        }
        r
    }

    /// Confirm's form: what it does, maybe a note, its error, then the change and Cancel
    fn dev_confirm_body(&mut self, c: &Confirm, over: bool, x: f32, y: f32, w: f32) -> f32 {
        let preview = self.data.read_only;
        if let Some(id) = self.tabs.developer.busy {
            if let Some(r) = take(id) {
                self.tabs.developer.busy = None;
                match r {
                    Ok(_) => {
                        self.dev_after(&c.action);
                        if over {
                            self.tabs.developer.over_open = false;
                        } else {
                            self.close_dialog();
                        }
                    }
                    Err(e) => self.tabs.developer.error = Some(e),
                }
            }
        }
        let busy = self.tabs.developer.busy.is_some();
        let mut by = y;
        if !c.body.is_empty() {
            by += self.p.text(&c.body, x, by, w, &ts(14.0, 400, self.c.subtle, 18.0), true).1 + 20.0;
        }
        if let Some(label) = c.note {
            by = self.dev_area("dev:note", label, "", x, by, w) + 20.0;
        }
        if let Some(remove) = c.remove {
            let on = self.tabs.developer.over.as_ref().map_or(remove, |o| o.remove.unwrap_or(remove));
            let (h, clicked) = self.general_switch_row("dev:pull-remove", "Take it out of the store too", "It can\u{2019}t be installed, and its files aren\u{2019}t served.", on, x, by, w);
            if clicked {
                if let Some(Ask::Confirm(cc)) = self.tabs.developer.ask.as_mut() {
                    cc.remove = Some(!remove);
                }
            }
            by += h + 20.0;
        }
        if let Some(e) = self.tabs.developer.error.clone() {
            by += self.dev_danger("dev-confirm-error", &e, None, x, by, w, true).0 + 20.0;
        }
        let cw = self.button_w(&c.confirm, None);
        let pressed = if c.danger && !busy { self.danger_button("dev-confirm", &c.confirm, x, by) } else { self.button("dev-confirm", &c.confirm, None, x, by, true, busy) && !c.danger };
        if c.danger && busy {
            // A busy danger button: dimmed, no clicks
            self.p.fill(Rect::new(x, by, cw, 34.0), 8.0, self.c.danger.alpha(0.5));
            self.p.text(&c.confirm, x + 13.0, by + 8.0, cw, &ts(14.0, 500, Colour::hex("#ffffff").alpha(0.6), 18.0), false);
        }
        if self.button("dev-cancel", "Cancel", None, x + cw + 8.0, by, false, false) {
            if over {
                self.tabs.developer.over_open = false;
            } else {
                self.close_dialog();
            }
        }
        if pressed && !busy {
            let note = self.text.get("dev:note").map_or(String::new(), |s| s.trim().to_string());
            if c.note_required && note.is_empty() {
                self.tabs.developer.error = Some("Write a reason first.".into());
            } else {
                self.tabs.developer.error = None;
                let reqs = requests(&c.action, &note, c.remove.unwrap_or(false));
                self.tabs.developer.busy = Some(send(reqs, preview));
            }
        }
        by + 34.0 - y
    }

    /// Review's code view (CodeDialog): index.js (or the theme's CSS), and native.js under its own name
    fn dev_code_body(&mut self, parts: &[(Option<&'static str>, String)], truncated: bool, x: f32, y: f32, w: f32) -> f32 {
        let mut by = y;
        if truncated {
            by += self.p.text("Only the start is shown: it\u{2019}s longer than evi.rest shows.", x, by, w, &ts(12.0, 400, self.c.muted, 16.0), true).1 + 8.0;
        }
        let key: String = parts.iter().map(|p| p.1.len().to_string()).collect::<Vec<_>>().join(",");
        let fresh = self.tabs.developer.code.as_ref().is_none_or(|(k, cw, _)| *k != key || (*cw - w).abs() > 0.5);
        if fresh {
            let s = ts(12.0, 400, self.c.default, 18.0).mono();
            let layouts = parts
                .iter()
                .map(|(_, text)| {
                    // A very long file is laid out from its first 200 000 characters
                    let shown: String = if text.is_empty() { "Nothing yet".into() } else { text.chars().take(200_000).collect() };
                    let (l, _, h) = self.p.layout(&shown, &s, w - 24.0, true);
                    (l, h)
                })
                .collect();
            self.tabs.developer.code = Some((key, w, layouts));
        }
        let layouts: Vec<_> = self.tabs.developer.code.as_ref().map(|c| c.2.clone()).unwrap_or_default();
        for (i, ((name, _), (layout, h))) in parts.iter().zip(layouts).enumerate() {
            if i > 0 {
                by += 8.0;
            }
            if let Some(name) = name {
                self.p.text(name, x, by, w, &ts(14.0, 600, self.c.strong, 18.0), false);
                by += 18.0 + 8.0;
            }
            let r = Rect::new(x, by, w, h + 24.0);
            if r.bottom() >= self.view.y && r.y <= self.view.bottom() {
                self.p.fill(r, 8.0, self.c.group);
                self.p.draw_layout(&layout, x + 12.0, by + 12.0, self.c.default);
            }
            by += h + 24.0;
        }
        by - y
    }

    // ---- Overview ---------------------------------------------------------------------------------

    pub(crate) fn dev_overview(&mut self, x: f32, y: f32, w: f32) -> f32 {
        let preview = self.data.read_only;
        if self.dev_opened("overview") {
            reload(REQUIRED);
        }
        let live = get_every(LIVE, preview, EVERY);
        let Some(v) = live.value.clone() else {
            if let Some(e) = live.error {
                let (h, retry) = self.dev_load_error("dev-live-retry", &e, x, y, w);
                if retry {
                    reload(LIVE);
                }
                return y + h;
            }
            return self.dev_loading("analytics", x, y, w);
        };
        // An evi.rest from before it counted Evi for Phoenix apart answers with the desktop app's numbers
        if v.get("client").and_then(Value::as_str) != Some("phoenix") {
            let (h, _) = self.empty_state(
                "analytics",
                "evi.rest doesn\u{2019}t count Evi for Phoenix apart yet",
                "Once it does, who has Evi for Phoenix open shows here.",
                None,
                x,
                y,
                w,
            );
            return y + h;
        }
        // The live dot breathes and "updated" counts up, so frames keep coming while this is open
        self.animating = true;
        let at = n(&v, "at");
        let at = if at > 0.0 { at } else { crate::tabs::store::now_ms() };
        let now = v.get("now").cloned().unwrap_or(Value::Null);
        let today_v = v.get("today").cloned().unwrap_or(Value::Null);
        let people = v.get("people").cloned().unwrap_or(Value::Null);
        let store = v.get("store").cloned().unwrap_or(Value::Null);
        let mut hint: Option<(String, f32, f32)> = None;
        let mut y = y;

        // The four numbers (dl-dev-stats)
        let stats = [
            ("Online now", n(&now, "online"), format!("Evis with Discord open right now. Updated {}.", time_ago(at)), true),
            ("Today", n(&today_v, "active"), "Different people who had Discord open today".to_string(), false),
            ("Peak today", n(&today_v, "peak"), "The most online at once today".to_string(), false),
            ("Accounts", n(&people, "accounts"), format!("{} Evis linked to one", count(n(&people, "linked"))), false),
        ];
        let label_s = ts(12.0, 600, self.c.muted, 16.0);
        let big = ts(24.0, 600, self.c.strong, 30.0);
        let (mut sx, mut sy) = (x, y);
        for (name, value, tip, live) in &stats {
            let lx = if *live { 8.0 + 6.0 } else { 0.0 };
            let lw = self.p.measure(name, &label_s).ceil();
            let text = count(*value);
            let vw = self.p.measure(&text, &big).ceil();
            let sw = (lx + lw).max(vw);
            if sx > x && sx + sw > x + w {
                sx = x;
                sy += 50.0 + 16.0;
            }
            if *live {
                let (cx, cy) = (sx + 4.0, sy + 8.0);
                let phase = (self.dev_clock() % 2.0) / 2.0;
                let ring = 1.0 - (1.0 - phase).powi(3);
                self.p.circle(cx, cy, 4.0 * (1.0 + 1.6 * ring), self.c.positive.alpha(1.0 - ring));
                self.p.circle(cx, cy, 4.0, self.c.positive);
            }
            self.p.text(name, sx + lx, sy, lw + 4.0, &label_s, false);
            self.p.text(&text, sx, sy + 20.0, vw + 4.0, &big, false);
            if self.mouse.is_some_and(|(mx, my)| Rect::new(sx, sy, sw, 50.0).contains(mx, my)) {
                hint = Some((tip.clone(), sx + sw / 2.0, sy));
            }
            sx += sw + 48.0;
        }
        y = sy + 50.0;

        // What waits for review: one quiet line that goes to the Review tab
        let (waiting, reports) = (n(&store, "waiting"), n(&store, "reports"));
        if waiting + reports > 0.0 {
            y += 40.0 - 16.0;
            let r = Rect::new(x, y, w, 38.0);
            let resp = self.hit(r);
            let hover = self.ease("dev-waiting:h", resp.hover as u8 as f32, 0.15);
            self.p.fill(r, 8.0, self.c.group.mix(self.c.hover, hover));
            self.icon("bell", x + 12.0, y + 11.0, 16.0, self.c.default);
            let line = format!("Waiting for review: {} \u{b7} Open reports: {}", count(waiting), count(reports));
            self.p.text(&line, x + 12.0 + 16.0 + 10.0, y + 10.0, w - 76.0, &ts(14.0, 500, self.c.default, 18.0), false);
            self.icon("chevronRight", x + w - 12.0 - 16.0, y + 11.0, 16.0, self.c.default);
            if resp.clicked {
                self.tab.insert("developers", 2);
                self.focus = None;
                crate::render::wake();
            }
            y += 38.0;
        }

        // People per day
        y += 40.0;
        y = self.adv_section_head("People per day", "", x, y, w, 0.0) + 20.0;
        y = self.dev_daily(&v, at, x, y, w);

        // Evi versions online
        y += 40.0;
        y = self.adv_section_head("Evi versions online", "", x, y, w, 0.0) + 20.0;
        let versions: Vec<(String, f64)> = list(&now, "versions").iter().map(|d| (version_of(d), n(d, "count"))).collect();
        y = self.dev_versions(&versions, x, y, w);

        // Require an update
        y += 40.0;
        y = self.dev_require(x, y, w);

        // Most used plugins
        y += 40.0;
        y = self.adv_section_head("Most used plugins", "Installs that had it on, on the last full day", x, y, w, 0.0) + 20.0;
        let top: Vec<(String, f64)> = list(&v, "topPlugins")
            .iter()
            .map(|p| {
                let name = s(p, "name");
                (if name.is_empty() { s(p, "id") } else { name }, n(p, "installs"))
            })
            .collect();
        y = self.dev_top(&top, x, y, w);

        if let Some((t, cx, ty)) = hint {
            self.dev_tooltip(&t, cx, ty, x, x + w);
        }
        y
    }

    /// Seconds since this Ui started, for looping motion
    fn dev_clock(&mut self) -> f32 {
        let t = self.anim.get("dev:clock").copied().unwrap_or(0.0) + self.dt;
        self.anim.insert("dev:clock".into(), t % 3600.0);
        t
    }

    /// People per day (DailyChart): one bar a day since tracking began, today last
    fn dev_daily(&mut self, v: &Value, at: f64, x: f32, y: f32, w: f32) -> f32 {
        let today = day_of((at / 86_400_000.0).floor() as i64);
        let today_v = v.get("today").cloned().unwrap_or(Value::Null);
        let mut merged: Vec<(String, f64, f64)> = list(v, "days")
            .iter()
            .filter(|d| day_number(&s(d, "day")).is_some())
            .map(|d| {
                let day = s(d, "day");
                let (a, p) = (n(d, "active"), n(d, "peak"));
                if day == today {
                    (day, a.max(n(&today_v, "active")), p.max(n(&today_v, "peak")))
                } else {
                    (day, a, p)
                }
            })
            .collect();
        if !merged.iter().any(|d| d.0 == today) {
            merged.push((today.clone(), n(&today_v, "active"), n(&today_v, "peak")));
        }
        let tracked: Vec<&(String, f64, f64)> = merged.iter().filter(|d| d.1 > 0.0).collect();
        let since = tracked.first().map_or(today.clone(), |d| d.0.clone());
        let end = day_number(&today).unwrap_or(0);
        if tracked.len() < 2 {
            // dl-dev-placeholder: between two dashed lines
            let t = format!("Tracking since {}. The chart starts once there are two days.", day_label(&since));
            let s = ts(14.0, 400, self.c.muted, 18.0);
            let th = self.p.layout(&t, &s, w, true).2;
            self.dev_dashed(x, y, w);
            self.p.text(&t, x, y + 12.0, w, &s, true);
            self.dev_dashed(x, y + 12.0 + th + 12.0, w);
            return y + th + 24.0 + 1.0;
        }
        // From the first tracked day, at least two weeks wide so a few days don't make giant bars
        let span = ((end - day_number(&since).unwrap_or(end)) + 1).clamp(14, 30);
        let days: Vec<(String, f64, f64)> = (0..span)
            .map(|i| {
                let day = day_of(end - (span - 1 - i));
                merged.iter().find(|d| d.0 == day).cloned().unwrap_or((day, 0.0, 0.0))
            })
            .collect();
        let ch = 120.0;
        let max = days.iter().map(|d| d.1).fold(1.0, f64::max);
        let small = ts(12.0, 400, self.c.muted, 16.0);
        let col = w / days.len() as f32;
        let over = self.mouse.and_then(|(mx, my)| (my >= y && my <= y + ch && mx >= x && mx < x + w).then(|| ((mx - x) / col) as usize)).filter(|i| *i < days.len());
        // The bars, their rounded feet under the axis
        self.p.clip(Rect::new(x, y - 2.0, w, ch + 2.0));
        for (i, d) in days.iter().enumerate() {
            if d.1 <= 0.0 {
                continue;
            }
            let bw = (col - 2.0).clamp(1.0, 20.0);
            let bh = ((d.1 / max * 100.0).max(3.0) / 100.0) as f32 * ch;
            let bx = x + i as f32 * col + (col - bw) / 2.0;
            let dim = over.is_some_and(|o| o != i);
            self.p.fill(Rect::new(bx, y + ch - bh, bw, bh + 6.0), 4.0, self.c.brand.alpha(if dim { 0.45 } else { 1.0 }));
        }
        self.p.unclip();
        // The busiest day's count, on a faint dashed line at the top
        self.dev_dashed(x, y - 2.0, w);
        self.p.text(&count(max), x, y, 80.0, &small, false);
        self.p.fill(Rect::new(x, y + ch, w, 1.0), 0.0, self.c.divider);
        if let Some(i) = over {
            let d = &days[i];
            let t = format!("{}: {} people, {} at once", day_label(&d.0), count(d.1), count(d.2));
            let s = ts(12.0, 600, self.c.strong, 16.0);
            let tw = self.p.measure(&t, &s).ceil() + 16.0;
            let at = (i as f32 + 0.5) / days.len() as f32;
            let shift = (at * 200.0 - 50.0).clamp(0.0, 100.0) / 100.0;
            let r = Rect::new(x + at * w - tw * shift, y - 12.0, tw, 24.0);
            for k in 0..4 {
                let f = k as f32;
                self.p.fill(Rect::new(r.x - f, r.y - f + 4.0, r.w + 2.0 * f, r.h + 2.0 * f), 4.0 + f, Colour([0.0, 0.0, 0.0, 0.05]));
            }
            self.p.fill(r, 4.0, self.c.popout);
            self.p.text(&t, r.x + 8.0, r.y + 4.0, tw, &s, false);
        }
        let ay = y + ch + 1.0 + 8.0;
        self.p.text(&day_label(&days[0].0), x, ay, w / 2.0, &small, false);
        let tw = self.p.measure("Today", &small).ceil();
        self.p.text("Today", x + w - tw, ay, tw + 4.0, &small, false);
        ay + 16.0
    }

    /// A 1px dashed line in the divider colour
    fn dev_dashed(&self, x: f32, y: f32, w: f32) {
        let mut dx = 0.0;
        while dx < w {
            self.p.fill(Rect::new(x + dx, y, 3.0f32.min(w - dx), 1.0), 0.0, self.c.divider);
            dx += 6.0;
        }
    }

    /// Who's on which version (Versions): one bar split by version, the newest in Evi's colour, older ones paler
    fn dev_versions(&mut self, versions: &[(String, f64)], x: f32, y: f32, w: f32) -> f32 {
        let mut sorted: Vec<(String, f64)> = versions.iter().filter(|v| v.1 > 0.0).cloned().collect();
        let total: f64 = sorted.iter().map(|v| v.1).sum();
        if total <= 0.0 {
            return y + self.p.text("Nobody is online right now.", x, y, w, &ts(14.0, 400, self.c.muted, 18.0), true).1;
        }
        sorted.sort_by(|a, b| by_version(&a.0, &b.0));
        let colour = |name: &str, i: usize, c: &crate::ui::Dl| if name == "old" { c.interactive.alpha(0.5) } else { c.brand.alpha((1.0 - i as f32 * 0.22).max(0.3)) };
        // The stack: 8 tall, 2 between versions, each at least 4 wide, round only at its ends
        let gaps = 2.0 * (sorted.len() - 1) as f32;
        let room = w - gaps;
        let widths: Vec<f32> = sorted.iter().map(|v| (room * (v.1 / total) as f32).max(4.0)).collect();
        let scale = room / widths.iter().sum::<f32>();
        let mut bx = x;
        for (i, (name, _)) in sorted.iter().enumerate() {
            let bw = widths[i] * scale;
            self.p.clip(Rect::new(bx, y, bw, 8.0));
            self.p.fill(Rect::new(x, y, w, 8.0), 4.0, colour(name, i, &self.c));
            self.p.unclip();
            bx += bw + 2.0;
        }
        // The legend: wraps, 24 apart
        let mut ly = y + 8.0 + 12.0;
        let mut lx = x;
        let name_s = ts(14.0, 500, self.c.default, 18.0);
        let n_s = ts(14.0, 400, self.c.muted, 18.0);
        for (i, (name, c)) in sorted.iter().enumerate() {
            let label = if name == "old" { "Before 1.5.0" } else { name.as_str() };
            let tail = format!("{} \u{b7} {}%", count(*c), (c / total * 100.0).round());
            let nw = self.p.measure(label, &name_s).ceil();
            let tw = self.p.measure(&tail, &n_s).ceil();
            let iw = 8.0 + 8.0 + nw + 8.0 + tw;
            if lx > x && lx + iw > x + w {
                lx = x;
                ly += 18.0 + 8.0;
            }
            self.p.fill(Rect::new(lx, ly + 5.0, 8.0, 8.0), 2.0, colour(name, i, &self.c));
            self.p.text(label, lx + 16.0, ly, nw + 4.0, &name_s, false);
            self.p.text(&tail, lx + 16.0 + nw + 8.0, ly, tw + 4.0, &n_s, false);
            lx += iw + 24.0;
        }
        ly + 18.0
    }

    /// Most used plugins (TopPlugins): columns of rank, name and count, filled row by row
    fn dev_top(&mut self, top: &[(String, f64)], x: f32, y: f32, w: f32) -> f32 {
        if top.is_empty() {
            return y + self.p.text("Nothing yet", x, y, w, &ts(14.0, 400, self.c.muted, 18.0), true).1;
        }
        let cols = (((w + 32.0) / (240.0 + 32.0)).floor() as usize).max(1);
        let cw = (w - 32.0 * (cols - 1) as f32) / cols as f32;
        let row_h = 8.0 + 18.0 + 8.0 + 1.0;
        for (i, (name, installs)) in top.iter().enumerate() {
            let (c, r) = (i % cols, i / cols);
            let cx = x + c as f32 * (cw + 32.0);
            let cy = y + r as f32 * row_h;
            let rank = (i + 1).to_string();
            self.p.text(&rank, cx, cy + 8.0, 20.0, &ts(14.0, 400, self.c.muted, 18.0), false);
            let n_s = ts(14.0, 600, self.c.strong, 18.0);
            let num = count(*installs);
            let nw = self.p.measure(&num, &n_s).ceil();
            self.p.text(&num, cx + cw - nw, cy + 8.0, nw + 2.0, &n_s, false);
            let name_w = cw - 20.0 - 8.0 - 8.0 - nw;
            self.p.text_lines(name, cx + 28.0, cy + 8.0, name_w, &ts(14.0, 500, self.c.default, 18.0), 1);
            self.p.fill(Rect::new(cx, cy + row_h - 1.0, cw, 1.0), 0.0, self.c.divider);
        }
        y + top.len().div_ceil(cols) as f32 * row_h
    }

    // ---- Require an update (RequireUpdate.tsx) ---------------------------------------------------------

    fn dev_require(&mut self, x: f32, y: f32, w: f32) -> f32 {
        let preview = self.data.read_only;
        let title = "Require an update";
        let hint = "Everyone on an older Evi is told to update. Those with automatic updates on download it now and restart Discord once they\u{2019}re not in a call.";
        let state = get(REQUIRED, preview);
        if state.value.is_none() {
            if let Some(e) = state.error.clone() {
                let y = self.adv_section_head(title, "", x, y, w, 0.0) + 20.0;
                let (h, retry) = self.dev_load_error("dev-req-retry", &e, x, y, w);
                if retry {
                    reload(REQUIRED);
                }
                return y + h;
            }
        }
        let value = state.value.clone().unwrap_or_default();
        let latest = value.get("latest").and_then(Value::as_str).filter(|v| is_version(v)).map(str::to_string);
        let required = value.get("required").filter(|r| r.get("version").and_then(Value::as_str).is_some_and(is_version)).cloned();
        // The version starts as the latest release, once it's known
        if let Some(l) = &latest {
            if !self.tabs.developer.req_seeded {
                self.tabs.developer.req_seeded = true;
                if self.text.get("dev:req-version").is_none_or(|v| v.is_empty()) {
                    self.text.insert("dev:req-version".into(), l.clone());
                }
            }
        }
        let wanted = self.text.get("dev:req-version").map_or(String::new(), |v| v.trim().trim_start_matches('v').to_string());
        let below = if is_version(&wanted) {
            let desktop = get_every(LIVE_DESKTOP, preview, EVERY);
            let versions: Vec<(String, f64)> = desktop
                .value
                .map(|v| list(v.get("now").unwrap_or(&Value::Null), "versions").iter().map(|d| (version_of(d), n(d, "count"))).collect())
                .unwrap_or_default();
            Some(below_count(&versions, &wanted))
        } else {
            None
        };

        let mut y = self.adv_section_head(title, hint, x, y, w, 0.0) + 20.0;
        // What's required now
        if let Some(r) = &required {
            let version = s(r, "version");
            let mut meta = Vec::new();
            if n(r, "at") > 0.0 {
                meta.push(time_ago(n(r, "at")));
            }
            if r.get("forcePlugins").and_then(Value::as_bool) == Some(true) {
                meta.push("plugins too".to_string());
            }
            let reason = s(r, "reason");
            if !reason.is_empty() {
                meta.push(reason);
            }
            let bw = self.button_w("Stop requiring", None);
            let tw = w - 32.0 - bw - 16.0;
            let line = format!("Required: Evi {version}");
            let meta = meta.join(" \u{b7} ");
            let mh = if meta.is_empty() { 0.0 } else { 2.0 + self.p.layout(&meta, &ts(12.0, 400, self.c.muted, 16.0), tw, true).2 };
            let h = (18.0 + mh).max(34.0) + 24.0;
            self.adv_group(Rect::new(x, y, w, h));
            let ty = y + (h - 18.0 - mh) / 2.0;
            self.p.text(&line, x + 16.0, ty, tw, &ts(14.0, 600, self.c.strong, 18.0), false);
            if !meta.is_empty() {
                self.p.text(&meta, x + 16.0, ty + 20.0, tw, &ts(12.0, 400, self.c.muted, 16.0), true);
            }
            if self.danger_button("dev-req-stop", "Stop requiring", x + w - 16.0 - bw, y + (h - 34.0) / 2.0) {
                self.dev_ask(Confirm::new(format!("Stop requiring Evi {version}?"), "Evis that haven\u{2019}t updated yet aren\u{2019}t made to any more. Ones already downloading finish.", "Stop requiring", true, Action::StopRequiring));
            }
            y += h + 20.0;
        }
        // The version and what's known about it
        let fw = 220.0_f32.min(w);
        let bottom = self.dev_field("dev:req-version", "Version", "", "2.0.1", x, y, fw);
        let facts = match (&latest, state.loading) {
            (Some(l), _) => format!("Latest release: {l}"),
            (None, true) => "Loading the numbers\u{2026}".to_string(),
            (None, false) => "Couldn\u{2019}t check the latest release".to_string(),
        };
        let fx = x + fw + 16.0;
        let fs = ts(12.0, 400, self.c.muted, 16.0);
        let f1 = self.p.measure(&facts, &fs).ceil();
        self.p.text(&facts, fx, bottom - 10.0 - 16.0, f1 + 2.0, &fs, false);
        if let Some(b) = below {
            let t = format!("Older, online now: {}", count(b));
            self.p.text(&t, fx + f1 + 8.0, bottom - 10.0 - 16.0, w, &ts(12.0, 600, self.c.default, 16.0), false);
        }
        y = bottom + 20.0;
        y = self.dev_field("dev:req-reason", "Reason, shown to them", "", "Fixes plugin notifications", x, y, w) + 20.0;
        let plugins = self.tabs.developer.req_plugins;
        let (h, clicked) = self.general_switch_row(
            "dev:req-plugins",
            "Also update store plugins",
            "Only for people with plugin auto-update on. Updates that need more access still wait for each person\u{2019}s OK.",
            plugins,
            x,
            y,
            w,
        );
        if clicked {
            self.tabs.developer.req_plugins = !plugins;
        }
        y += h + 20.0;
        if let Some(p) = self.tabs.developer.req_problem.clone() {
            y += self.dev_danger("dev-req-problem", &p, None, x, y, w, true).0 + 20.0;
        }
        if self.button("dev-req-submit", "Require this version", None, x, y, true, false) {
            let reason = self.text.get("dev:req-reason").map_or(String::new(), |r| r.split_whitespace().collect::<Vec<_>>().join(" "));
            if !is_version(&wanted) || wanted.contains('-') || reason.chars().count() > 200 {
                self.tabs.developer.req_problem = Some("Give a released version, like 2.0.1.".into());
            } else {
                self.tabs.developer.req_problem = None;
                let body = format!(
                    "Online now on an older Evi: {}. Those with automatic updates on update right away (anyone in a call restarts after it ends); everyone else is asked.",
                    count(below.unwrap_or(0.0))
                );
                self.dev_ask(Confirm::new(format!("Require Evi {wanted}?"), &body, "Make them update", false, Action::Require { version: wanted.clone(), reason, plugins }));
            }
        }
        y + 34.0
    }

    // ---- Plugins: their Phoenix parts --------------------------------------------------------------

    /// Every plugin with a Phoenix part: what Phoenix installs reported about it this week, and
    /// Phoenix's kill switch (pulls.rs). The desktop plugins' health isn't here: Evi on the desktop
    /// app is going away, and a desktop plugin's patches say nothing about its Phoenix part.
    pub(crate) fn dev_plugins(&mut self, x: f32, y: f32, w: f32) -> f32 {
        let preview = self.data.read_only;
        if self.dev_opened("plugins") {
            reload(HEALTH);
        }
        let health = get(HEALTH, preview);
        if let Some(e) = health.error.clone() {
            let (h, retry) = self.dev_load_error("dev-health-retry", &e, x, y, w);
            if retry {
                reload(HEALTH);
            }
            return y + h;
        }
        let Some(v) = health.value.clone() else { return self.dev_loading("clock", x, y, w) };
        let pulls: Vec<(String, Value)> = match v.pointer("/pulls/pulled") {
            Some(Value::Object(m)) => m.iter().filter(|(_, p)| p.is_object()).map(|(k, p)| (k.clone(), p.clone())).collect(),
            _ => Vec::new(),
        };
        let q = self.text.get("dev:plugin-search").map_or(String::new(), |t| t.trim().to_lowercase());
        let mut plugins: Vec<Value> = list(&v, "plugins").into_iter().filter(|p| p.get("id").is_some_and(Value::is_string)).cloned().collect();
        plugins.retain(|p| q.is_empty() || s(p, "name").to_lowercase().contains(&q) || s(p, "id").contains(&q));
        // Broken first, then as the server sorts them (most reports, then name)
        plugins.sort_by_key(|p| (s(p, "state") != "broken") as u8);
        let mut y = y;

        if !pulls.is_empty() {
            y = self.adv_section_head("Turned off", "Plugins turned off on every Evi for Phoenix. Their desktop versions aren\u{2019}t affected.", x, y, w, 0.0) + 20.0;
            let mut lift = None;
            y = self.dev_list(&pulls, x, y, w, 12.0, |ui, (id, p), x, y, w, at| {
                let versions = match p.get("versions") {
                    Some(Value::String(a)) if a == "all" => "All versions".to_string(),
                    Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "),
                    _ => String::new(),
                };
                let mut title = vec![Bit::Text(id.clone(), ts(16.0, 600, ui.c.strong, 20.0)), Bit::Text(versions, ts(14.0, 400, ui.c.muted, 18.0))];
                if p.get("removed").and_then(Value::as_bool) == Some(true) {
                    title.push(Bit::Badge("Out of the store".into(), true));
                }
                let lines = [(s(p, "reason"), ts(14.0, 400, ui.c.subtle, 18.0)), (if n(p, "at") > 0.0 { time_ago(n(p, "at")) } else { String::new() }, ts(12.0, 400, ui.c.muted, 16.0))];
                let (h, clicked) = ui.dev_row_head(&format!("dev-lift:{id}"), &[("Turn back on", Kind::Secondary)], true, x, y, w, at.is_some(), |ui, x, y, w, draw| ui.dev_lines(&title, &lines, x, y, w, draw));
                if clicked.is_some() {
                    lift = Some(id.clone());
                }
                h
            });
            if let Some(id) = lift {
                self.dev_ask(Confirm::new(
                    format!("Turn {id} back on?"),
                    "Evi for Phoenix can run it again, and its Phoenix part is back in the store if it was taken out.",
                    "Turn back on",
                    false,
                    Action::Lift { id },
                ));
            }
            y += 40.0;
        }

        // Plugin health, with search at the head's end
        let sw = 300.0_f32.min(w);
        let ((ax, ay), bottom) = self.dev_head(
            "Plugin health",
            "Plugins with a Phoenix part, and what Phoenix installs reported about them this week. Broken ones first.",
            x,
            y,
            w,
            sw,
            40.0,
        );
        self.search("dev:plugin-search", "Search plugins", Rect::new(ax, ay, sw, 40.0));
        y = bottom + 20.0;
        if plugins.is_empty() {
            let title = if q.is_empty() { "No plugins have a Phoenix part yet" } else { "Nothing matches" };
            return y + self.empty_state("search", title, "", None, x, y, w).0;
        }
        let pulled: Vec<String> = pulls.iter().map(|p| p.0.clone()).collect();
        let mut pull = None;
        y = self.dev_list(&plugins, x, y, w, 12.0, |ui, p, x, y, w, at| {
            let id = s(p, "id");
            let name = {
                let n = s(p, "name");
                if n.is_empty() { id.clone() } else { n }
            };
            let reporting = n(p, "installsReporting");
            let installs = if reporting == 1.0 { "1 install".to_string() } else { format!("{} installs", count(reporting)) };
            let status = if s(p, "state") == "broken" {
                Bit::Status(Tone::Danger, format!("Broken on {installs}"), false)
            } else if reporting > 0.0 {
                Bit::Status(Tone::Warning, format!("{installs} reported trouble"), false)
            } else {
                Bit::Status(Tone::Success, "No trouble reported".into(), true)
            };
            let title = [Bit::Text(name.clone(), ts(16.0, 600, ui.c.strong, 20.0)), status];
            let version = s(p, "version");
            let mut meta = vec![if version.is_empty() { "Not in the store".to_string() } else { format!("Phoenix part v{version}") }];
            if n(p, "abi") > 0.0 {
                meta.push(format!("plugin API {}", n(p, "abi")));
            }
            if n(p, "lastReportAt") > 0.0 {
                meta.push(format!("Last report {}", time_ago(n(p, "lastReportAt"))));
            }
            let builds: Vec<&str> = list(p, "phoenixBuilds").iter().filter_map(|b| b.as_str()).collect();
            if !builds.is_empty() {
                meta.push(format!("Phoenix {}", builds.join(", ")));
            }
            let lines = [(meta.join(" \u{b7} "), ts(12.0, 400, ui.c.muted, 16.0))];
            // The kill switch on a plugin that works waits for the row to be pointed at
            let hovered = at.is_some_and(|r| ui.mouse.is_some_and(|(mx, my)| r.contains(mx, my)));
            let buttons: &[(&str, Kind)] = if pulled.contains(&id) { &[] } else { &[("Turn off on Phoenix", Kind::Danger)] };
            let (mut h, clicked) = ui.dev_row_head(&format!("dev-pull:{id}"), buttons, reporting > 0.0 || hovered, x, y, w, at.is_some(), |ui, x, y, w, draw| ui.dev_lines(&title, &lines, x, y, w, draw));
            if clicked.is_some() {
                pull = Some((id.clone(), name.clone()));
            }
            let problems = list(p, "problems");
            if !problems.is_empty() {
                h += 8.0 + ui.dev_problems(&problems, x, y + h + 8.0, w, at.is_some());
            }
            h
        });
        if let Some((id, name)) = pull {
            let mut c = Confirm::new(
                format!("Turn {name} off on Phoenix?"),
                "Every Evi for Phoenix stops it within seconds and tells people why. Its desktop version keeps running. You can turn it back on.",
                "Turn off on Phoenix",
                true,
                Action::Pull { id },
            )
            .note("Reason (people see it)");
            c.note_required = true;
            c.remove = Some(false);
            self.dev_ask(c);
        }
        y
    }

    /// What failed in a plugin as installs reported it (common.tsx Problems): the line their Evi
    /// sent, in code style, and how many sent it. Returns the height.
    pub(crate) fn dev_problems(&mut self, problems: &[&Value], x: f32, y: f32, w: f32, draw: bool) -> f32 {
        let code = ts(12.0, 400, self.c.default, 18.0).mono();
        let mut h = 0.0;
        for (i, p) in problems.iter().take(8).enumerate() {
            let detail = s(p, "detail");
            if detail.is_empty() {
                continue;
            }
            if i > 0 {
                h += 8.0;
            }
            let th = self.p.layout(&detail, &code, w - 24.0, true).2;
            if draw {
                let r = Rect::new(x, y + h, w, th + 16.0);
                self.p.fill(r, 8.0, self.c.critical.alpha(0.1));
                self.p.text(&detail, x + 12.0, y + h + 8.0, w - 24.0, &code, true);
            }
            h += th + 16.0 + 2.0;
            let installs = n(p, "installs");
            let t = if installs == 1.0 { "1 install".to_string() } else { format!("{} installs", count(installs)) };
            if draw {
                self.p.text(&t, x, y + h, w, &ts(12.0, 400, self.c.muted, 16.0), false);
            }
            h += 16.0;
        }
        h
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_sort_newest_first() {
        let mut v = vec!["0.1.0", "old", "0.1.10", "0.1.2", "0.2.0-beta.1", "0.2.0"];
        v.sort_by(|a, b| by_version(a, b));
        assert_eq!(v, ["0.2.0", "0.2.0-beta.1", "0.1.10", "0.1.2", "0.1.0", "old"]);
    }

    #[test]
    fn labels() {
        assert_eq!(day_label("2026-12-17"), "Dec 17");
        assert_eq!(count(1234567.0), "1,234,567");
    }

    #[test]
    fn days_round_trip() {
        for d in ["1970-01-01", "2024-02-29", "2026-12-17", "2027-01-01"] {
            assert_eq!(day_of(day_number(d).unwrap()), d);
        }
        assert_eq!(day_number("2026-12-17").unwrap() - day_number("2026-11-18").unwrap(), 29);
    }

    #[test]
    fn versions_like_evi() {
        assert!(is_version("2.0.1") && is_version("3.4.0-beta.2") && is_version("1"));
        assert!(!is_version("v2.0.1") && !is_version("2.0.x") && !is_version(""));
        let online = vec![("3.4.0".to_string(), 5.0), ("3.3.0".to_string(), 2.0), ("old".to_string(), 1.0), ("3.4.0-beta.1".to_string(), 4.0)];
        // A beta of the required version counts as there (shared/required.ts mustUpdate)
        assert_eq!(below_count(&online, "3.4.0"), 3.0);
        assert_eq!(below_count(&online, "3.3.0"), 1.0);
    }

    #[test]
    fn every_change_asks_evi_rest_as_electron_does() {
        let r = requests(&Action::Upload { base: "theme-submissions", id: 7, approve: false }, "Too dark", false);
        assert_eq!((r[0].0, r[0].1.as_str()), ("POST", "/admin/theme-submissions/7/reject"));
        assert!(matches!(&r[0].2, Body::Json(v) if v["note"] == "Too dark"));
        let r = requests(&Action::Pull { id: "fake-deafen".into() }, "Crashes", true);
        assert!(matches!(&r[0].2, Body::Json(v) if v["reason"] == "Crashes" && v["remove"] == true));
        let r = requests(&Action::Ban { user: "1".into(), reason: "spam".into(), days: None }, "", false);
        assert!(matches!(&r[0].2, Body::Json(v) if v["days"].is_null()));
        let r = requests(&Action::Announce { title: "Hi".into(), body: "".into(), link: "".into() }, "", false);
        assert!(matches!(&r[0].2, Body::Json(v) if v.get("link").is_none()));
        let r = requests(&Action::Lift { id: "x".into() }, "", false);
        assert!(matches!(&r[0].2, Body::Json(v) if v == &json!({})));
    }
}
