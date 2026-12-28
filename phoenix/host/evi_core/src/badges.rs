//! Evi badges on Phoenix's profiles, as Evi on Discord's desktop app shows them.
//!
//! evi.rest serves who has which badge (GET /v1/badges: badges, users, supporters, prefs); it's
//! fetched at start and again whenever evi.rest's event stream says it changed (stream.rs), with a
//! check every few minutes besides. Each badge's picture is fetched once and kept as a data: URL.
//!
//! Phoenix reads a profile (GET /users/{id}/profile) from its JSON in one function,
//! `fn(out, json: &[u8])`, which turns it into text and deserializes Phoenix's `UserProfile` from it.
//! Evi hooks that function and adds the person's Evi badges to the JSON's `badges` before Phoenix
//! reads it: data, not drawing code. Phoenix's own `ProfileBadge` has `icon_src`, a picture's full
//! URL (used as it is, instead of a hash on Discord's CDN), and draws them as its own badges.
//!
//! Each person's badges come in their own order (prefs.order), in front of Discord's; the ones they
//! hid (prefs.hidden; "supporter" for every supporter level) aren't added.
//!
//! Finding it in each Phoenix build: the text "struct UserProfile with " (serde's message for a
//! profile with too few fields) is used by UserProfile's map visitor, through a &str in a table;
//! the visitor's one caller is the deserializer over text, whose one caller is the function hooked.
//! Phoenix 2.0.102203 has no such function any more, for profiles or anything else: one function
//! reads every answer, and Evi hooks that (seeds.rs).
//!
//! Phoenix's badge directory ("Your badges", with levels and progress) is another request,
//! GET /users/{id}/badges?with_progress (or /users/@me/badges), read by a function of the same shape
//! into `BadgesResponse { badges: Vec<Badge> }`. Its answer doesn't say whose it is, so Evi also hooks
//! the small function that writes the request's path (`/users/@me/badges` or `/users/{id}/badges`) and
//! notes who was asked for. Evi's entries are made as Evi on Discord's desktop app makes them
//! (badgeSettings.ts toEntry): a supporter is one badge whose levels are its tiers, with progress to
//! the next. Phoenix's `badge_id` is a u32, so Evi's badges are numbers from 4,000,000,000 up, the same
//! for a badge every time. Found from "struct Badge with " (Badge's visitor), up its callers to the
//! reader-shaped functions (the list's is 6 calls up, a single badge's 2).
//!
//! Hiding and ordering them: Phoenix saves the directory's order and hidden badges with
//! PATCH /users/@me/badges/settings, each list made from a `&[u32]` by one small function called
//! twice (after the keys "display_order" and "hidden_badges"). Discord refuses ids that aren't its
//! own, and the whole save with them, so Evi takes its numbers out there and saves them to evi.rest
//! (PUT /v1/me/badges, as the desktop app does). Which list a call is: its return address.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use retour::GenericDetour;
use serde_json::{json, Value};

use crate::{lock, log};
use crate::scan::Image;

mod seeds;
pub use seeds::{Kind, Seeds};

/// Each person's badges, as Phoenix's JSON wants them, keyed by Discord id
static BY_USER: RwLock<Option<HashMap<String, Vec<Value>>>> = RwLock::new(None);
/// Profiles Evi added badges to, for the log
static ADDED: AtomicUsize = AtomicUsize::new(0);
const MAX_KEPT: usize = 64;

thread_local! {
    /// The JSON Phoenix read with Evi's badges in it, kept in a bounded ring. Each thread's own: another
    /// thread's changes must not free what this one is still reading.
    static KEPT: RefCell<VecDeque<Box<[u8]>>> = const { RefCell::new(VecDeque::new()) };
}

/// Keeps `new`, and says where it is
fn keep(new: Vec<u8>) -> (*const u8, usize) {
    let new = new.into_boxed_slice();
    let at = (new.as_ptr(), new.len());
    KEPT.with_borrow_mut(|k| {
        while k.len() >= MAX_KEPT {
            k.pop_front();
        }
        k.push_back(new);
    });
    at
}

/// The JSON Phoenix reads: what `change` makes of it, or the one that came (also when Evi panics)
pub(crate) fn instead(json: *const u8, len: usize, change: impl FnOnce() -> Option<(*const u8, usize)>) -> (*const u8, usize) {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(change)).ok().flatten().unwrap_or((json, len))
}

static STARTED: AtomicU64 = AtomicU64::new(0);

type ReadFn = unsafe extern "C" fn(*mut c_void, *const u8, usize) -> *mut c_void;
static HOOK: OnceLock<GenericDetour<ReadFn>> = OnceLock::new();

const NEEDLE: &[u8] = b"struct UserProfile with ";
/// A check at least this often, in case evi.rest's event stream is down
const CHECK_EVERY: Duration = Duration::from_secs(5 * 60);

const LEVELS: [(&str, &str); 8] = [
    ("supporter-bronze", "Bronze"),
    ("supporter-silver", "Silver"),
    ("supporter-gold", "Gold"),
    ("supporter-emerald", "Emerald"),
    ("supporter-sapphire", "Sapphire"),
    ("supporter-amethyst", "Amethyst"),
    ("supporter-ruby", "Ruby"),
    ("supporter-prismatic", "Prismatic"),
];

fn is_discord_id(s: &str) -> bool {
    (17..=20).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

/// What hiding and ordering go by: "supporter" for every supporter level
fn key(id: &str) -> &str {
    if id.starts_with("supporter-") {
        "supporter"
    } else {
        id
    }
}

pub(crate) fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// A picture's type from its first bytes (evi.rest's are PNGs)
fn mime(b: &[u8]) -> Option<&'static str> {
    match b {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xff, 0xd8, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        _ => None,
    }
}

/// The badge's name and line as Evi words them (a supporter's level says since when)
fn wording(id: &str, info: &Value, since: Option<u64>) -> (String, String) {
    if id == "plugin-author" {
        return ("Plugin Author".into(), "Made a plugin you can install from the Evi store.".into());
    }
    if let Some((_, level)) = LEVELS.iter().find(|l| l.0 == id) {
        let line = match since {
            Some(ms) => format!("Supporting Evi since {}", crate::util::format_day(crate::util::local_day(ms as f64))),
            None => "Supports Evi. The badge levels up the longer they do.".into(),
        };
        return (format!("{level} Supporter"), line);
    }
    let s = |k: &str| info.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    (s("name"), s("description"))
}

/// evi.rest's list as each person's badges for Phoenix's JSON
fn build(doc: &Value, icons: &HashMap<String, String>) -> HashMap<String, Vec<Value>> {
    let empty = serde_json::Map::new();
    let badges = doc.get("badges").and_then(Value::as_object).unwrap_or(&empty);
    let mut out = HashMap::new();
    for (user, ids) in doc.get("users").and_then(Value::as_object).unwrap_or(&empty) {
        if !is_discord_id(user) {
            continue;
        }
        let prefs = doc.pointer(&format!("/prefs/{user}"));
        let hidden: Vec<&str> = prefs.and_then(|p| p.get("hidden")).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
        let order: Vec<&str> = prefs.and_then(|p| p.get("order")).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
        let since = doc.pointer(&format!("/supporters/{user}")).and_then(Value::as_u64);
        let mut list: Vec<(i64, usize, Value)> = Vec::new();
        for (i, id) in ids.as_array().into_iter().flatten().filter_map(Value::as_str).take(20).enumerate() {
            let (Some(info), k) = (badges.get(id), key(id)) else { continue };
            if hidden.contains(&k) {
                continue;
            }
            let Some(icon) = info.get("icon").and_then(Value::as_str).and_then(|u| icons.get(u)) else { continue };
            let (name, line) = wording(id, info, since);
            if name.trim().is_empty() {
                continue;
            }
            // Phoenix shows a badge's description as its tooltip ("name" isn't one of its fields): as on
            // desktop, a supporter's says since when, the rest their name
            let description = if k == "supporter" && since.is_some() { line } else { name };
            let at = order.iter().position(|o| *o == k).map_or(-1, |p| p as i64);
            list.push((at, i, json!({ "id": format!("evi-{id}"), "description": description, "icon": "", "icon_src": icon })));
        }
        list.sort_by_key(|b| (b.0, b.1));
        if !list.is_empty() {
            out.insert(user.clone(), list.into_iter().map(|b| b.2).collect());
        }
    }
    out
}

/// Fetches the list and its pictures, again when evi.rest says it changed; once, on a thread of its own
pub fn start() {
    if STARTED.swap(1, Ordering::SeqCst) != 0 {
        return;
    }
    std::thread::spawn(|| {
        let agent = crate::net::agent();
        let url = format!("{}/badges", crate::net::api_base());
        let mut icons: HashMap<String, String> = HashMap::new();
        let mut etag = String::new();
        let mut seen = u64::MAX;
        let mut last: Option<Instant> = None;
        loop {
            let changed = crate::stream::BADGES_CHANGED.load(Ordering::SeqCst);
            if changed == seen && last.is_some_and(|t| t.elapsed() < CHECK_EVERY) {
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
            seen = changed;
            last = Some(Instant::now());
            let mut r = agent.get(&url).set("Accept", "application/json");
            if !etag.is_empty() {
                r = r.set("If-None-Match", &etag);
            }
            let resp = match r.call() {
                Ok(resp) if resp.status() == 304 => continue,
                Ok(resp) => resp,
                Err(e) => {
                    log(&format!("badges: couldn't load Evi's badges: {e}"));
                    continue;
                }
            };
            let tag = resp.header("ETag").unwrap_or("").to_string();
            let Ok(doc) = resp.into_json::<Value>() else {
                log("badges: evi.rest's badges came without JSON");
                continue;
            };
            // Each picture once (its URL changes with it)
            let urls: Vec<String> = doc.get("badges").and_then(Value::as_object).into_iter().flatten().filter_map(|(_, b)| b.get("icon").and_then(Value::as_str).map(String::from)).collect();
            for u in urls {
                if icons.contains_key(&u) || !u.starts_with("https://") {
                    continue;
                }
                let got = agent.get(&u).call().map_err(|e| e.to_string()).and_then(|r| {
                    let mut b = Vec::new();
                    std::io::Read::read_to_end(&mut std::io::Read::take(r.into_reader(), 512 * 1024), &mut b).map_err(|e| e.to_string())?;
                    Ok(b)
                });
                match got {
                    Ok(b) => match mime(&b) {
                        Some(m) => {
                            icons.insert(u, format!("data:{m};base64,{}", base64(&b)));
                        }
                        None => log("badges: a badge's picture isn't one Phoenix shows"),
                    },
                    Err(e) => log(&format!("badges: a badge's picture didn't load: {e}")),
                }
            }
            let by = build(&doc, &icons);
            log(&format!("badges: {} people have Evi badges ({} pictures)", by.len(), icons.len()));
            *BY_USER.write().unwrap_or_else(|e| e.into_inner()) = Some(by);
            *DOC.write().unwrap_or_else(|e| e.into_inner()) = Some(doc);
            etag = tag;
        }
    });
}

/// The person's profile JSON with their Evi badges added, or None (no badges, or not a profile)
fn with_badges(json: &[u8]) -> Option<Vec<u8>> {
    // A profile always says whose it is near the start: a quick look before reading it all
    let head = &json[..json.len().min(4096)];
    if !head.windows(4).any(|w| w == b"\"id\"") {
        return None;
    }
    let plugins = crate::plugins::any();
    if !plugins && BY_USER.read().unwrap_or_else(|e| e.into_inner()).as_ref().is_none_or(HashMap::is_empty) {
        return None;
    }
    let mut v: Value = serde_json::from_slice(json).ok()?;
    let id = v.pointer("/user/id").and_then(Value::as_str)?;
    // Don't hold the badge list across plugin calls.
    let ours = BY_USER.read().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|by| by.get(id)).cloned().unwrap_or_default();
    let mut extra = Vec::new();
    if let Some(user) = id.parse::<u64>().ok().filter(|u| *u != 0 && plugins) {
        let row = crate::plugins::people::row(user, evi_plugin::Place::Profile);
        extra = profile_marks(&row);
    }
    merge_badges(&mut v, ours, extra)?;
    serde_json::to_vec(&v).ok()
}

fn profile_marks(row: &evi_plugin::InlineRow<crate::plugins::people::Mark>) -> Vec<Value> {
    let mut badges = Vec::new();
    // Phoenix lays out the strip. Limit the plugin share to four whole badges.
    let mut slots = 4.0;
    row.insert(evi_plugin::Slot::ProfileBadges, &mut slots, 1.0, 0.0, |mark| {
        let Some(src) = mark.data_url() else { return };
        badges.push(json!({
            "id": format!("evi-plugin-{}", badges.len()), "description": mark.tip,
            "icon": "", "icon_src": src,
        }));
    });
    badges
}

fn merge_badges(v: &mut Value, ours: Vec<Value>, extra: Vec<Value>) -> Option<()> {
    if ours.is_empty() && extra.is_empty() {
        return None;
    }
    let list = v.as_object_mut()?.entry("badges").or_insert_with(|| Value::Array(Vec::new())).as_array_mut()?;
    list.retain(|b| !b.get("id").and_then(Value::as_str).is_some_and(|i| i.starts_with("evi-")));
    list.splice(0..0, ours);
    list.extend(extra);
    Some(())
}

/// A profile's JSON with the person's Evi badges in it, when there are any
unsafe fn profile_text(json: *const u8, len: usize) -> Option<(*const u8, usize)> {
    if json.is_null() || len == 0 || len >= 16 * 1024 * 1024 {
        return None;
    }
    let new = with_badges(std::slice::from_raw_parts(json, len))?;
    if ADDED.fetch_add(1, Ordering::Relaxed) < 3 {
        log("badges: Evi's badges added to a profile");
    }
    Some(keep(new))
}

unsafe extern "C" fn read_hook(out: *mut c_void, json: *const u8, len: usize) -> *mut c_void {
    let (json, len) = instead(json, len, || profile_text(json, len));
    HOOK.get().unwrap().call(out, json, len)
}

/// How this Phoenix reads its answers' JSON
pub enum Way {
    /// A function for each type; this is the profile's
    Readers(usize),
    /// One function for every type (from 2.0.102203 on)
    Seeds(Seeds),
}

impl Way {
    /// Where profiles are read
    pub fn profiles(&self) -> Result<Vec<usize>, String> {
        match self {
            Way::Readers(f) => Ok(vec![*f]),
            Way::Seeds(s) => s.of(Kind::Profile),
        }
    }

    /// Where the badge directory and single badges are read
    pub fn badges(&self, img: &Image) -> Result<Vec<usize>, String> {
        match self {
            Way::Readers(f) => find_readers(img, *f),
            Way::Seeds(s) => s.of(Kind::Badges),
        }
    }
}

/// The older way first: the other is looked for only where there's no profile reader
pub fn find(img: &Image) -> Result<Way, String> {
    match find_reader(img) {
        Ok(f) => Ok(Way::Readers(f)),
        Err(old) => seeds::find(img).map(Way::Seeds).map_err(|e| format!("{old}; {e}")),
    }
}

/// The function Phoenix reads a profile's JSON with
fn find_reader(img: &Image) -> Result<usize, String> {
    let s = img.find_rdata(NEEDLE).ok_or("no \"struct UserProfile with\" text")?;
    // A &str to it: (ptr, len) in a table
    let entries: Vec<usize> = img.find_qwords(s as u64).into_iter().filter(|e| unsafe { std::ptr::read((e + 8) as *const usize) }.wrapping_sub(NEEDLE.len()) < 16).collect();
    let mut visitors: Vec<usize> = entries.iter().filter_map(|&e| img.find_lea(e)).filter_map(|at| img.function_start(at)).collect();
    visitors.dedup();
    let [visitor] = visitors[..] else { return Err(format!("{} profile readers", visitors.len())) };
    let one_caller = |f: usize, what: &str| -> Result<usize, String> {
        match img.find_calls(f)[..] {
            [c] => img.function_start(c).ok_or_else(|| format!("{what}: no function")),
            ref l => Err(format!("{what}: {} callers", l.len())),
        }
    };
    let text = one_caller(visitor, "the profile deserializer")?;
    let read = one_caller(text, "the profile reader")?;
    // The reader is small: text from the bytes, then the deserializer
    let (start, end) = img.function_bounds(read).ok_or("no bounds")?;
    if end - start > 0x100 {
        return Err(format!("the profile reader is {} bytes, not a small one", end - start));
    }
    reader_shape(img, read).map(|_| read)
}

/// The profile reader's first bytes before Evi's hook replaced them (`reader_shape` compares with them)
static PROFILE_HEAD: OnceLock<(usize, [u8; 0x20])> = OnceLock::new();

pub unsafe fn install(img: &Image) -> Result<(), String> {
    // On its own: the list Phoenix has kept can hold Evi's badges even when Evi can't add them now,
    // and Discord refuses a save with their numbers in it
    if let Err(e) = install_save(img) {
        log(&format!("badges: hiding and ordering Evi's badges isn't saved: {e}"));
    }
    let way = find(img)?;
    let profiles = install_profiles(img, &way);
    if let Err(e) = install_directory(img, &way) {
        log(&format!("badges: Evi's badges aren't in Phoenix's badge list: {e}"));
    }
    profiles
}

unsafe fn install_profiles(img: &Image, way: &Way) -> Result<(), String> {
    match way {
        Way::Readers(f) => {
            let _ = PROFILE_HEAD.set((*f, std::ptr::read(*f as *const [u8; 0x20])));
            crate::hook::install(&HOOK, std::mem::transmute::<usize, ReadFn>(*f), read_hook)?;
        }
        Way::Seeds(s) => s.install(Kind::Profile)?,
    }
    log(&format!("badges: reading profiles at {}", offsets(img, &way.profiles()?)));
    Ok(())
}

/// Places in Phoenix, for the log
pub fn offsets(img: &Image, at: &[usize]) -> String {
    at.iter().map(|a| format!("{:#x}", a - img.base)).collect::<Vec<_>>().join(", ")
}

// ---- Saving the directory's order and hidden badges

type ListFn = unsafe extern "C" fn(*mut c_void, *const u32, *const u32) -> *mut c_void;
static LIST_HOOK: OnceLock<GenericDetour<ListFn>> = OnceLock::new();
/// Where the "display_order" and "hidden_badges" calls return to
static ORDER_RET: AtomicUsize = AtomicUsize::new(0);
static HIDDEN_RET: AtomicUsize = AtomicUsize::new(0);
/// What goes to evi.rest next: (order, hidden), sent together a moment after the save
static PENDING: Mutex<(Option<Vec<Value>>, Option<Vec<Value>>)> = Mutex::new((None, None));
static SENDING: AtomicUsize = AtomicUsize::new(0);
const SETTINGS_PATH: &[u8] = b"/users/@me/badges/settings\x00";
/// "display_" and "hidden_b", as the code writes them (8 bytes at a time)
const DISPLAY_IMM: u64 = u64::from_le_bytes(*b"display_");
const HIDDEN_IMM: u64 = u64::from_le_bytes(*b"hidden_b");

/// Evi's badge numbers back to their keys (the ones evi.rest knows, "supporter" for every level)
fn keys_by_number(doc: &Value) -> HashMap<u64, String> {
    let mut m = HashMap::from([(badge_number("supporter") as u64, "supporter".to_string())]);
    for id in doc.get("badges").and_then(Value::as_object).into_iter().flatten().map(|(id, _)| id) {
        m.insert(badge_number(key(id)) as u64, key(id).to_string());
    }
    m
}

/// A list Phoenix saves, as evi.rest's prefs: the order keeps Discord's numbers (as positions), hidden only ours
fn to_prefs(list: &[u32], hidden: bool, keys: &HashMap<u64, String>) -> Vec<Value> {
    list.iter().filter_map(|&n| match keys.get(&(n as u64)) {
        Some(k) => Some(json!(k)),
        None if n >= FIRST_ID || hidden => None,
        None => Some(json!(n)),
    }).collect()
}

/// Whether a saved list has one of Evi's badges: those go by their key, Discord's by their number
fn names_ours(list: &Option<Vec<Value>>) -> bool {
    list.iter().flatten().any(Value::is_string)
}

/// After the save: one PUT with what it held (both lists come in the same moment)
fn send_soon() {
    if SENDING.swap(1, Ordering::SeqCst) != 0 {
        return;
    }
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(400));
        let (order, hidden) = std::mem::take(&mut *lock(&PENDING));
        SENDING.store(0, Ordering::SeqCst);
        // A list that didn't have Evi's badges says nothing about them: what evi.rest has stays
        if !names_ours(&order) && !names_ours(&hidden) {
            return;
        }
        let Some(me) = crate::discord::me() else { return };
        let mut body = json!({ "userId": me });
        if let Some(o) = &order {
            body["order"] = json!(o);
        }
        if let Some(h) = &hidden {
            body["hidden"] = json!(h);
        }
        // Shown right away (Phoenix reads the list again after saving), then evi.rest's answer
        {
            let mut g = DOC.write().unwrap_or_else(|e| e.into_inner());
            if let Some(doc) = g.as_mut() {
                if let Some(prefs) = doc.as_object_mut().map(|o| o.entry("prefs").or_insert_with(|| json!({}))) {
                    let mine = prefs.as_object_mut().map(|p| p.entry(me.clone()).or_insert_with(|| json!({})));
                    if let Some(mine) = mine {
                        if let Some(o) = &order {
                            mine["order"] = json!(o);
                        }
                        if let Some(h) = &hidden {
                            mine["hidden"] = json!(h);
                        }
                    }
                }
            }
        }
        match crate::net::api_request("PUT", "/me/badges", Some(body)) {
            Ok(_) => {
                log("badges: your Evi badges' order and hidden ones saved");
                crate::stream::BADGES_CHANGED.fetch_add(1, Ordering::SeqCst);
            }
            Err(e) => log(&format!("badges: couldn't save your Evi badges: {e}")),
        }
    });
}

unsafe extern "C" fn list_hook(out: *mut c_void, begin: *const u32, end: *const u32, ret: usize) -> *mut c_void {
    let orig = LIST_HOOK.get().unwrap();
    let which = if ret == ORDER_RET.load(Ordering::Relaxed) {
        Some(false)
    } else if ret == HIDDEN_RET.load(Ordering::Relaxed) {
        Some(true)
    } else {
        None
    };
    let n = if begin.is_null() || end < begin { 0 } else { end.offset_from(begin) as usize };
    let (Some(hidden), true) = (which, n < 4096) else { return orig.call(out, begin, end) };
    let list = std::slice::from_raw_parts(begin, n);
    let theirs: Vec<u32> = list.iter().copied().filter(|&id| id < FIRST_ID).collect();
    // Only when Evi's badges are in play (as on desktop): a Discord-only save leaves evi.rest alone
    let doc = DOC.read().unwrap_or_else(|e| e.into_inner()).clone();
    let me = crate::discord::me();
    let has_ours = me.as_ref().zip(doc.as_ref()).is_some_and(|(me, d)| d.pointer(&format!("/users/{me}")).and_then(Value::as_array).is_some_and(|a| !a.is_empty()));
    if let (Some(doc), true) = (doc.as_ref(), has_ours || theirs.len() != n) {
        let prefs = to_prefs(list, hidden, &keys_by_number(doc));
        let mut p = lock(&PENDING);
        if hidden { p.1 = Some(prefs) } else { p.0 = Some(prefs) }
        drop(p);
        send_soon();
    }
    if theirs.len() == n {
        return orig.call(out, begin, end);
    }
    let r = theirs.as_ptr_range();
    orig.call(out, r.start, r.end)
}

/// Passes where the call returns to (the caller's [rsp]) as a 4th argument
#[unsafe(naked)]
unsafe extern "C" fn list_entry(_out: *mut c_void, _begin: *const u32, _end: *const u32) -> *mut c_void {
    core::arch::naked_asm!("mov r9, [rsp]", "jmp {hook}", hook = sym list_hook)
}

unsafe fn install_save(img: &Image) -> Result<(), String> {
    let (f, order, hidden) = find_save(img)?;
    ORDER_RET.store(order + 5, Ordering::SeqCst);
    HIDDEN_RET.store(hidden + 5, Ordering::SeqCst);
    let d = GenericDetour::<ListFn>::new(std::mem::transmute::<usize, ListFn>(f), list_entry).map_err(|e| format!("hook: {e}"))?;
    let _ = LIST_HOOK.set(d);
    LIST_HOOK.get().ok_or("hook: not kept")?.enable().map_err(|e| e.to_string())?;
    log(&format!("badges: Phoenix's badge settings lists made at {:#x} (order {:#x}, hidden {:#x})", f - img.base, order - img.base, hidden - img.base));
    Ok(())
}

/// The function making the badge settings' lists, and its "display_order" and "hidden_badges" calls
pub fn find_save(img: &Image) -> Result<(usize, usize, usize), String> {
    let s = img.find_rdata(SETTINGS_PATH).ok_or("no /users/@me/badges/settings")?;
    let at = img.find_lea(s).ok_or("nothing uses /users/@me/badges/settings")?;
    let (start, end) = img.function_bounds(at).ok_or("no bounds")?;
    let code = unsafe { std::slice::from_raw_parts(start as *const u8, end - start) };
    // The two calls: each after its key's first 8 bytes (mov reg, imm64) and `lea r8,[base+index*4]`
    let imm_before = |site: usize, imm: u64| -> bool {
        let from = site.saturating_sub(0x60).max(start) - start;
        code[from..site - start].windows(8).any(|w| u64::from_le_bytes(w.try_into().unwrap()) == imm)
    };
    let lea_end_before = |site: usize| -> bool {
        let from = site.saturating_sub(0x20).max(start) - start;
        // REX.W+R, 8D, modrm r8 with a SIB, SIB scale 4
        code[from..site - start].windows(4).any(|w| (0x4C..=0x4F).contains(&w[0]) && w[1] == 0x8D && w[2] == 0x04 && (w[3] & 0xC0) == 0x80)
    };
    let mut sites: Vec<(usize, usize)> = Vec::new();
    for i in 0..code.len().saturating_sub(5) {
        if code[i] != 0xE8 {
            continue;
        }
        let site = start + i;
        let target = img.rel32_target(site + 1);
        if !img.contains(target) || !lea_end_before(site) {
            continue;
        }
        sites.push((site, target));
    }
    let order = sites.iter().find(|(s, _)| imm_before(*s, DISPLAY_IMM)).ok_or("no display_order list")?;
    let hidden = sites.iter().find(|(s, _)| imm_before(*s, HIDDEN_IMM)).ok_or("no hidden_badges list")?;
    if order.1 != hidden.1 {
        return Err("the two lists are made by different functions".into());
    }
    let f = order.1;
    let (fs, fe) = img.function_bounds(f).ok_or("no list function bounds")?;
    if fs != f || fe - fs > 0x100 {
        return Err("the list function isn't the small one expected".into());
    }
    Ok((f, order.0, hidden.0))
}

// ---- Phoenix's badge directory

/// evi.rest's last list: the directory's entries are made when Phoenix reads it (they count days)
static DOC: RwLock<Option<Value>> = RwLock::new(None);
/// Whose badges Phoenix asked for last: ME for /users/@me/badges, NOBODY before it has asked
static ASKED: AtomicU64 = AtomicU64::new(NOBODY);
const ME: u64 = 0;
const NOBODY: u64 = u64::MAX;
static DIR_ADDED: AtomicUsize = AtomicUsize::new(0);
static ONE_READ: AtomicUsize = AtomicUsize::new(0);

type PathFn = unsafe extern "C" fn(*mut c_void, usize, u64) -> *mut c_void;
static PATH_HOOK: OnceLock<GenericDetour<PathFn>> = OnceLock::new();
static READERS: [OnceLock<GenericDetour<ReadFn>>; 4] = [const { OnceLock::new() }; 4];

/// The first number of Evi's badges: Discord's are small
const FIRST_ID: u32 = 4_000_000_000;
const MYTHIC: u64 = 5;
/// Bronze and Silver common, up to Ruby and Prismatic mythic (Discord's rarities 1, 2, 3, 5)
const LEVEL_RARITY: [u64; 8] = [1, 1, 2, 2, 3, 3, 5, 5];
/// Days of support each level needs (shared/supporter.ts)
const LEVEL_DAYS: [u64; 8] = [0, 30, 60, 90, 120, 150, 180, 365];
const DAY_MS: u64 = 86_400_000;
const SUPPORTER_LINE: &str = "Supports Evi. The badge levels up the longer they do.";
/// `/users/{id}/badges`: Rust's format pieces for the path of someone else's badges
const PATH_PIECES: &[u8] = b"\x07/users/\xc0\x07/badges\x00";
const BADGE_NEEDLE: &[u8] = b"struct Badge with ";

/// The same number for the same badge every time (FNV-1a of its key)
fn badge_number(key: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in key.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    FIRST_ID + h % 290_000_000
}

/// "2026-07-01T10:00:00.000Z"
pub(crate) fn iso(ms: u64) -> String {
    let days = (ms / DAY_MS) as i64;
    let rem = ms % DAY_MS;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z", rem / 3_600_000, rem / 60_000 % 60, rem / 1000 % 60, rem % 1000)
}

/// "3 months", "1 year" (30-day months, as the levels)
fn span(days: u64) -> String {
    let (n, unit) = if days < 365 { ((days as f64 / 30.0).round() as u64, "month") } else { ((days as f64 / 365.0).round() as u64, "year") };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Ours among Discord's in the person's order (shared/badges.ts arrange): `order` holds Evi's keys
/// and Discord's badge numbers
fn arrange(theirs: Vec<Value>, ours: Vec<(String, Value)>, order: &[Value]) -> Vec<Value> {
    if ours.is_empty() {
        return theirs;
    }
    let pos_of_ours = |k: &str| order.iter().position(|o| o.as_str() == Some(k)).map_or(-1, |p| p as i64);
    let mut pending: Vec<(i64, usize, Value)> = ours.into_iter().enumerate().map(|(i, (k, v))| (pos_of_ours(&k), i, v)).collect();
    pending.sort_by_key(|p| (p.0, p.1));
    let mut pending = std::collections::VecDeque::from(pending);
    let mut out = Vec::new();
    for item in theirs {
        let pos = item.get("badge_id").and_then(Value::as_u64).and_then(|n| order.iter().position(|o| o.as_u64() == Some(n)));
        if let Some(pos) = pos {
            while pending.front().is_some_and(|p| p.0 < pos as i64) {
                out.push(pending.pop_front().unwrap().2);
            }
        }
        out.push(item);
    }
    out.extend(pending.into_iter().map(|p| p.2));
    out
}

/// The person's Evi badges as entries of Phoenix's badge directory (badgeSettings.ts toEntry), with
/// each one's key. Yours include the ones you hid (marked hidden), as on desktop; others' don't.
fn directory(doc: &Value, user: &str, mine: bool, now: u64) -> Vec<(String, Value)> {
    let empty = serde_json::Map::new();
    let badges = doc.get("badges").and_then(Value::as_object).unwrap_or(&empty);
    let Some(ids) = doc.pointer(&format!("/users/{user}")).and_then(Value::as_array) else { return Vec::new() };
    let prefs = doc.pointer(&format!("/prefs/{user}"));
    let hidden: Vec<&str> = prefs.and_then(|p| p.get("hidden")).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    let since = doc.pointer(&format!("/supporters/{user}")).and_then(Value::as_u64);
    let icon = |id: &str| badges.get(id).and_then(|b| b.get("icon")).and_then(Value::as_str).filter(|u| u.starts_with("https://")).map(String::from);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for id in ids.iter().filter_map(Value::as_str).take(20) {
        let k = key(id);
        let is_hidden = hidden.contains(&k);
        if (is_hidden && !mine) || seen.contains(k) {
            continue;
        }
        let (Some(info), Some(pic)) = (badges.get(id), icon(id)) else { continue };
        seen.insert(k);
        let mut e = json!({
            "badge_id": badge_number(k), "owned": true, "hidden": is_hidden, "is_earnable": false,
            "simple_icon_url": pic, "simple_icon_raster_url": pic, "complex_icon_static_url": pic, "progress": [],
        });
        let o = e.as_object_mut().unwrap();
        if k == "supporter" {
            let since = since.unwrap_or(now);
            let days = now.saturating_sub(since) / DAY_MS;
            let cur = LEVEL_DAYS.iter().rposition(|&d| days >= d).unwrap_or(0);
            let next = LEVEL_DAYS.iter().position(|&d| d > days);
            let tiers: Vec<Value> = LEVELS.iter().enumerate().map(|(t, (level, name))| {
                let mut tier = json!({
                    "key": level, "name": name, "owned": days >= LEVEL_DAYS[t], "rarity": LEVEL_RARITY[t],
                    "milestone_text": if LEVEL_DAYS[t] == 0 { "Support Evi".to_string() } else { format!("{} of support", span(LEVEL_DAYS[t])) },
                    "requirements": [{ "threshold": LEVEL_DAYS[t] }],
                });
                if let Some(p) = icon(level) {
                    tier["simple_icon_url"] = json!(p);
                    tier["complex_icon_static_url"] = json!(p);
                }
                tier
            }).collect();
            let obtained: serde_json::Map<String, Value> = LEVELS.iter().zip(LEVEL_DAYS).filter(|(_, d)| days >= *d).map(|((level, _), d)| (level.to_string(), json!(iso(since + d * DAY_MS)))).collect();
            o.insert("name".into(), json!("Evi Supporter"));
            o.insert("description".into(), json!(SUPPORTER_LINE));
            o.insert("info_label".into(), json!(SUPPORTER_LINE));
            o.insert("rarity".into(), json!(LEVEL_RARITY[cur]));
            o.insert("tiers".into(), Value::Array(tiers));
            o.insert("current_tier".into(), json!(LEVELS[cur].0));
            if let Some(n) = next {
                o.insert("next_tier".into(), json!(LEVELS[n].0));
                o.insert("progress".into(), json!([{ "current": days, "threshold": LEVEL_DAYS[n] }]));
            }
            o.insert("obtained_at".into(), json!(iso(since)));
            o.insert("tier_obtained_at".into(), Value::Object(obtained));
        } else {
            let (name, line) = wording(id, info, None);
            if name.trim().is_empty() {
                continue;
            }
            o.insert("name".into(), json!(name));
            o.insert("description".into(), json!(line));
            if !line.is_empty() {
                o.insert("info_label".into(), json!(line));
            }
            o.insert("rarity".into(), json!(MYTHIC));
            o.insert("tiers".into(), json!([]));
        }
        out.push((k.to_string(), e));
    }
    out
}

/// What a plugin puts on the person's profile, as entries of the directory (badgeSettings.ts
/// pluginEntry). They say how someone is right now, so they're shown, never earned, and their numbers
/// are nobody's when the order is saved (`to_prefs`)
fn plugin_entries(plugin: &str, name: &str, marks: &[Value]) -> Vec<Value> {
    marks.iter().enumerate().map(|(i, b)| {
        let (tip, pic) = (&b["description"], &b["icon_src"]);
        json!({
            "badge_id": badge_number(&format!("plugin:{plugin}:{i}")), "owned": true, "hidden": false, "is_earnable": false,
            "name": tip, "description": tip, "info_label": format!("Shown by {name}, an Evi plugin"), "rarity": 1,
            "simple_icon_url": pic, "simple_icon_raster_url": pic, "complex_icon_static_url": pic, "tiers": [], "progress": [],
        })
    }).collect()
}

fn by_plugins(user: &str) -> Vec<Value> {
    let Some(id) = user.parse::<u64>().ok().filter(|u| *u != 0 && crate::plugins::any()) else { return Vec::new() };
    let mut names: Option<HashMap<String, String>> = None;
    let mut out = Vec::new();
    for (plugin, row) in crate::plugins::people::on_profile(id) {
        let marks = profile_marks(&row);
        if marks.is_empty() {
            continue;
        }
        let names = names.get_or_insert_with(|| crate::plugins::installed().into_iter().map(|p| (p.id, p.name)).collect());
        out.extend(plugin_entries(&plugin, names.get(&plugin).filter(|n| !n.is_empty()).unwrap_or(&plugin), &marks));
    }
    out
}

/// The directory's JSON with the person's Evi badges in it and after them what plugins show, or None
/// (not the directory, or nothing to add)
fn with_directory(json: &[u8], asked: u64, me: Option<String>, now: u64) -> Option<Vec<u8>> {
    let mut v: Value = serde_json::from_slice(json).ok()?;
    let obj = v.as_object_mut()?;
    if obj.contains_key("badge_id") {
        // One badge's details: Discord's own (it doesn't know Evi's)
        if ONE_READ.fetch_add(1, Ordering::Relaxed) < 3 {
            log("badges: Phoenix read one badge's details");
        }
        return None;
    }
    let theirs = obj.get_mut("badges")?.as_array_mut()?;
    // A profile's badges have "id"; the directory's "badge_id"
    if !theirs.iter().all(|b| b.get("badge_id").is_some()) {
        return None;
    }
    let user = match asked {
        ME => match me.clone() {
            Some(me) => me,
            None => {
                log("badges: your badge list, but Evi doesn't know which of your accounts it is");
                return None;
            }
        },
        NOBODY => return None,
        id => id.to_string(),
    };
    let mine = me.as_deref() == Some(user.as_str());
    // Don't hold the badge list across plugin calls
    let plugins = by_plugins(&user);
    let g = DOC.read().unwrap_or_else(|e| e.into_inner());
    let doc = g.as_ref().unwrap_or(&Value::Null);
    let ours = directory(doc, &user, mine, now);
    if ours.is_empty() && plugins.is_empty() {
        return None;
    }
    let n = ours.len();
    let order: Vec<Value> = doc.pointer(&format!("/prefs/{user}/order")).and_then(Value::as_array).cloned().unwrap_or_default();
    let theirs: Vec<Value> = std::mem::take(theirs).into_iter().filter(|b| b.get("badge_id").and_then(Value::as_u64).is_none_or(|id| id < FIRST_ID as u64)).collect();
    let mut list = arrange(theirs, ours, &order);
    list.extend(plugins);
    obj.insert("badges".into(), Value::Array(list));
    if DIR_ADDED.fetch_add(1, Ordering::Relaxed) < 5 {
        log(&format!("badges: {n} Evi badges added to {} badge list", if mine { "your" } else { "someone's" }));
    }
    serde_json::to_vec(&v).ok()
}

/// The badge directory's JSON with Evi's badges in it, when there are any
unsafe fn directory_text(json: *const u8, len: usize) -> Option<(*const u8, usize)> {
    if json.is_null() || len == 0 || len >= 16 * 1024 * 1024 {
        return None;
    }
    let asked = ASKED.load(Ordering::SeqCst);
    with_directory(std::slice::from_raw_parts(json, len), asked, crate::discord::me(), now_ms()).map(keep)
}

unsafe fn dir_read(slot: usize, out: *mut c_void, json: *const u8, len: usize) -> *mut c_void {
    let (json, len) = instead(json, len, || directory_text(json, len));
    READERS[slot].get().unwrap().call(out, json, len)
}

macro_rules! reader_hooks {
    ($($name:ident = $slot:expr),*) => {
        $(unsafe extern "C" fn $name(out: *mut c_void, json: *const u8, len: usize) -> *mut c_void { dir_read($slot, out, json, len) })*
        const READER_HOOKS: [ReadFn; 4] = [$($name),*];
    };
}
reader_hooks!(dir_read_0 = 0, dir_read_1 = 1, dir_read_2 = 2, dir_read_3 = 3);

/// The path of a badges request: `tag` 1 is someone's (`id`), else yours
unsafe extern "C" fn path_hook(out: *mut c_void, tag: usize, id: u64) -> *mut c_void {
    ASKED.store(if tag == 1 { id } else { ME }, Ordering::SeqCst);
    PATH_HOOK.get().unwrap().call(out, tag, id)
}

/// The function writing a badges request's path, from its `/users/{}/badges` pieces
pub fn find_path(img: &Image) -> Result<usize, String> {
    let s = img.find_rdata(PATH_PIECES).ok_or("no /users/{}/badges path")?;
    let at = img.find_lea(s).ok_or("nothing writes the /users/{}/badges path")?;
    let f = img.function_start(at).ok_or("no function")?;
    let (start, end) = img.function_bounds(f).ok_or("no bounds")?;
    if end - start > 0x200 {
        return Err(format!("the badges path writer is {} bytes, not a small one", end - start));
    }
    Ok(f)
}

/// Phoenix's readers of badge JSON (the directory's list and a single badge): functions shaped as the
/// profile reader `profile` is, up Badge's visitor's callers
fn find_readers(img: &Image, profile: usize) -> Result<Vec<usize>, String> {
    let s = img.find_rdata(BADGE_NEEDLE).ok_or("no \"struct Badge with\" text")?;
    let entries: Vec<usize> = img.find_qwords(s as u64).into_iter().filter(|e| unsafe { std::ptr::read((e + 8) as *const usize) }.wrapping_sub(BADGE_NEEDLE.len()) < 16).collect();
    let mut visitors: Vec<usize> = entries.iter().filter_map(|&e| img.find_lea(e)).filter_map(|at| img.function_start(at)).collect();
    visitors.dedup();
    let [visitor] = visitors[..] else { return Err(format!("{} badge visitors", visitors.len())) };
    let is_reader = reader_shape(img, profile)?;
    let mut readers = Vec::new();
    let mut seen = HashSet::from([visitor]);
    let mut level = vec![visitor];
    for _ in 0..8 {
        let mut next = Vec::new();
        for f in level {
            for c in img.find_calls(f) {
                let Some(g) = img.function_start(c) else { continue };
                if !seen.insert(g) || seen.len() > 40 {
                    continue;
                }
                if is_reader(g) {
                    if g != profile {
                        readers.push(g);
                    }
                } else {
                    next.push(g);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        level = next;
    }
    match readers.len() {
        0 => Err("no badge readers".into()),
        n if n > READERS.len() => Err(format!("{n} badge readers")),
        _ => Ok(readers),
    }
}

/// Whether a function is a JSON reader shaped as the profile reader `profile` is: its first bytes,
/// up to its call turning the bytes into text, to the same function
/// Any small function that starts by calling the text function the profile reader calls (its
/// first call, in its first 0x20 bytes): readers of other types, whose prologue saves other
/// registers (Phoenix 101989's message history reader pushes one register fewer)
pub fn text_reader(img: &Image, profile: usize) -> Result<impl Fn(usize) -> bool + '_, String> {
    let shape: [u8; 0x20] = match PROFILE_HEAD.get() {
        Some((at, head)) if *at == profile => *head,
        _ => unsafe { std::ptr::read(profile as *const [u8; 0x20]) },
    };
    let call = shape.iter().position(|&b| b == 0xE8).filter(|&i| (8..=0x18).contains(&i)).ok_or("the profile reader isn't the shape expected")?;
    let text_fn = img.rel32_target(profile + call + 1);
    Ok(move |f: usize| {
        if !img.function_bounds(f).is_some_and(|(a, b)| a == f && b - a <= 0x100) {
            return false;
        }
        let b = unsafe { std::slice::from_raw_parts(f as *const u8, 0x20) };
        (5..0x1b).find(|&i| b[i] == 0xE8 && img.rel32_target(f + i + 1) == text_fn).is_some()
    })
}

fn reader_shape(img: &Image, profile: usize) -> Result<impl Fn(usize) -> bool + '_, String> {
    // Once hooked, its first bytes are a jump to Evi: the ones from before
    let shape: [u8; 0x20] = match PROFILE_HEAD.get() {
        Some((at, head)) if *at == profile => *head,
        _ => unsafe { std::ptr::read(profile as *const [u8; 0x20]) },
    };
    let call = shape.iter().position(|&b| b == 0xE8).filter(|&i| (8..=0x18).contains(&i)).ok_or("the profile reader isn't the shape expected")?;
    let text_fn = img.rel32_target(profile + call + 1);
    Ok(move |f: usize| {
        let b = unsafe { std::slice::from_raw_parts(f as *const u8, call + 5) };
        b[..call] == shape[..call] && b[call] == 0xE8 && img.rel32_target(f + call + 1) == text_fn
    })
}

unsafe fn install_directory(img: &Image, way: &Way) -> Result<(), String> {
    let readers = way.badges(img)?;
    let path = find_path(img)?;
    crate::hook::install(&PATH_HOOK, std::mem::transmute::<usize, PathFn>(path), path_hook).map_err(|e| format!("path {e}"))?;
    match way {
        Way::Readers(_) => {
            for (i, &r) in readers.iter().enumerate() {
                crate::hook::install(&READERS[i], std::mem::transmute::<usize, ReadFn>(r), READER_HOOKS[i]).map_err(|e| format!("reader {e}"))?;
            }
        }
        Way::Seeds(s) => s.install(Kind::Badges)?,
    }
    log(&format!("badges: Phoenix's badge list read at {}, its path at {:#x}", offsets(img, &readers), path - img.base));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes() {
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"M"), "TQ==");
    }

    #[test]
    fn a_list_without_ours_is_not_saved() {
        let keys = HashMap::from([(FIRST_ID as u64, "developer".to_string())]);
        let list = |l: &[u32], hidden| Some(to_prefs(l, hidden, &keys));
        assert!(names_ours(&list(&[3, FIRST_ID, 5], false)));
        assert!(names_ours(&list(&[FIRST_ID], true)));
        assert!(!names_ours(&list(&[3, 5], false)) && !names_ours(&list(&[], true)) && !names_ours(&None));
    }

    #[test]
    fn builds_in_their_order_without_hidden() {
        let doc = json!({
            "badges": {
                "developer": {"name": "Evi Developer", "description": "Makes Evi", "icon": "https://evi.rest/badges/developer.png"},
                "supporter-gold": {"name": "Gold Supporter", "description": "", "icon": "https://evi.rest/badges/gold.png"},
                "plugin-author": {"name": "Plugin Author", "description": "", "icon": "https://evi.rest/badges/pa.png"}
            },
            "users": {"405352176098213888": ["developer", "supporter-gold", "plugin-author"], "12": ["developer"]},
            "prefs": {"405352176098213888": {"order": ["plugin-author", 3, "developer"], "hidden": ["supporter"]}}
        });
        let icons: HashMap<String, String> = ["developer.png", "gold.png", "pa.png"].iter().map(|n| (format!("https://evi.rest/badges/{n}"), format!("data:image/png;base64,{n}"))).collect();
        let by = build(&doc, &icons);
        assert_eq!(by.len(), 1, "not a Discord id: left out");
        let ids: Vec<&str> = by["405352176098213888"].iter().map(|b| b["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["evi-plugin-author", "evi-developer"]);
        assert_eq!(by["405352176098213888"][0]["icon_src"], "data:image/png;base64,pa.png");
    }

    pub fn doc() -> Value {
        json!({
            "badges": {
                "developer": {"name": "Evi Developer", "description": "Makes Evi", "icon": "https://evi.rest/badges/developer.png"},
                "supporter-bronze": {"name": "Bronze Supporter", "description": "", "icon": "https://evi.rest/badges/bronze.png"},
                "supporter-gold": {"name": "Gold Supporter", "description": "", "icon": "https://evi.rest/badges/gold.png"},
                "plugin-author": {"name": "Plugin Author", "description": "", "icon": "https://evi.rest/badges/pa.png"}
            },
            "users": {"405352176098213888": ["developer", "supporter-gold", "plugin-author"]},
            "supporters": {"405352176098213888": 1_751_364_000_000u64},
            "prefs": {"405352176098213888": {"order": ["plugin-author", 3, "developer"], "hidden": ["supporter"]}}
        })
    }

    #[test]
    fn numbers_stay_the_same_and_dont_clash() {
        let keys = ["developer", "supporter", "plugin-author", "early-supporter", "translator", "contributor", "staff"];
        let n: HashSet<u32> = keys.iter().map(|k| badge_number(k)).collect();
        assert_eq!(n.len(), keys.len());
        assert!(n.iter().all(|&n| n >= FIRST_ID));
        assert_eq!(badge_number("developer"), badge_number("developer"));
    }

    #[test]
    fn dates() {
        assert_eq!(iso(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso(1_751_364_000_123), "2025-07-01T10:00:00.123Z");
        assert_eq!(iso(1_709_164_800_000), "2024-02-29T00:00:00.000Z");
        assert_eq!(span(30), "1 month");
        assert_eq!(span(180), "6 months");
        assert_eq!(span(365), "1 year");
    }

    #[test]
    fn directory_entries_as_on_desktop() {
        let d = doc();
        // 100 days in: Emerald (90), Sapphire (120) next
        let now = 1_751_364_000_000u64 + 100 * DAY_MS + 5;
        let mine = directory(&d, "405352176098213888", true, now);
        let keys: Vec<&str> = mine.iter().map(|e| e.0.as_str()).collect();
        assert_eq!(keys, ["developer", "supporter", "plugin-author"]);
        let s = &mine[1].1;
        assert_eq!(s["hidden"], true, "yours: shown, marked hidden");
        assert_eq!(s["current_tier"], "supporter-emerald");
        assert_eq!(s["next_tier"], "supporter-sapphire");
        assert_eq!(s["progress"], json!([{"current": 100, "threshold": 120}]));
        assert_eq!(s["tiers"].as_array().unwrap().len(), 8);
        assert_eq!(s["tiers"][2]["milestone_text"], "2 months of support");
        assert_eq!(s["tiers"][0]["simple_icon_url"], "https://evi.rest/badges/bronze.png");
        assert!(s["tiers"][3].get("simple_icon_url").is_none(), "no picture for Emerald in this list");
        assert_eq!(s["tier_obtained_at"].as_object().unwrap().len(), 4);
        assert_eq!(mine[0].1["name"], "Evi Developer");
        assert_eq!(mine[0].1["rarity"], 5);
        let theirs = directory(&d, "405352176098213888", false, now);
        assert_eq!(theirs.len(), 2, "someone else's: the hidden one left out");
    }

    #[test]
    fn adds_to_the_directory_in_their_order() {
        *DOC.write().unwrap_or_else(|e| e.into_inner()) = Some(doc());
        let list = br#"{"badges":[{"badge_id":1,"name":"Nitro"},{"badge_id":3,"name":"Quest"}]}"#;
        let me = Some("405352176098213888".to_string());
        let v: Value = serde_json::from_slice(&with_directory(list, ME, me.clone(), now_ms()).unwrap()).unwrap();
        let ids: Vec<u64> = v["badges"].as_array().unwrap().iter().map(|b| b["badge_id"].as_u64().unwrap()).collect();
        let (pa, dev, sup) = (badge_number("plugin-author") as u64, badge_number("developer") as u64, badge_number("supporter") as u64);
        // order: plugin-author, Discord's 3, developer (supporter isn't in it: before plugin-author)
        assert_eq!(ids, [1, sup, pa, 3, dev]);
        assert!(with_directory(list, NOBODY, me.clone(), now_ms()).is_none(), "nobody asked: as it is");
        assert!(with_directory(br#"{"badge_id":1}"#, ME, me.clone(), now_ms()).is_none());
        assert!(with_directory(br#"{"badges":[{"id":"premium"}]}"#, ME, me, now_ms()).is_none(), "a profile's badges");
    }

    #[test]
    fn plugins_badges_are_shown_but_not_saved() {
        let mut row = evi_plugin::InlineRow::new(evi_plugin::Place::Profile);
        for tip in ["Their time: 14:05", "Online on desktop"] {
            row.push(&evi_plugin::ui_line(&["at", "profile_badges", "Clock", "icon-muted", tip]), crate::plugins::people::Mark::named);
        }
        let list = plugin_entries("timezones", "Timezones", &profile_marks(&row));
        assert_eq!(list.len(), 2);
        assert_eq!(list[1]["name"], "Online on desktop");
        assert_eq!(list[0]["info_label"], "Shown by Timezones, an Evi plugin");
        assert!(list[0]["simple_icon_url"].as_str().unwrap().starts_with("data:image/png"));
        let ids: Vec<u32> = list.iter().map(|b| b["badge_id"].as_u64().unwrap() as u32).collect();
        assert!(ids[0] != ids[1] && ids.iter().all(|&n| n >= FIRST_ID), "taken out of what Discord is sent");
        assert!(to_prefs(&ids, false, &keys_by_number(&doc())).is_empty(), "and out of what evi.rest is");
    }

    #[test]
    fn saves_ours_as_keys() {
        let d = doc();
        let keys = keys_by_number(&d);
        let (pa, sup) = (badge_number("plugin-author"), badge_number("supporter"));
        assert_eq!(to_prefs(&[pa, 3, sup, 4_200_000_000], false, &keys), vec![json!("plugin-author"), json!(3), json!("supporter")]);
        assert_eq!(to_prefs(&[7, sup], true, &keys), vec![json!("supporter")], "hidden: ours only");
    }

    #[test]
    fn profile_marks_follow_native_badges_once() {
        let mut row = evi_plugin::InlineRow::new(evi_plugin::Place::Profile);
        for name in ["Missing", "Clock", "Heart", "Star", "Bell", "Clock"] {
            row.push(&evi_plugin::ui_line(&["at", "profile_badges", name, "icon-muted", name]), crate::plugins::people::Mark::named);
        }
        let mut v = json!({"badges": [{"id": "premium"}], "other": 5});
        for _ in 0..2 {
            merge_badges(&mut v, vec![json!({"id": "evi-developer"})], profile_marks(&row)).unwrap();
            let list = v["badges"].as_array().unwrap();
            assert_eq!(list.len(), 6);
            assert_eq!(list[0]["id"], "evi-developer");
            assert_eq!(list[1]["id"], "premium");
            assert_eq!(list[2]["description"], "Clock");
            assert_eq!(list[5]["description"], "Bell");
            assert!(list[2]["icon_src"].as_str().unwrap().starts_with("data:image/png;base64,iVBOR"));
            assert_eq!(v["other"], 5);
        }
    }

    #[test]
    #[ignore = "needs EVI_PLUGIN pointing at the people example"]
    fn profile_through_sample_dll() {
        let _guard = lock(&crate::data::TEST_APPDATA);
        let dll = std::env::var_os("EVI_PLUGIN").unwrap();
        let input = br#"{"user":{"id":"42"},"badges":[{"id":"premium"}]}"#;
        crate::plugins::load("people-example", std::path::Path::new(&dll)).unwrap();
        assert!(with_badges(input).is_none());
        crate::plugins::people::sample_presence();
        let result = with_badges(input);
        let other = with_badges(br#"{"user":{"id":"43"}}"#);
        crate::plugins::unload("people-example");
        let v: Value = serde_json::from_slice(&result.unwrap()).unwrap();
        assert_eq!(v["badges"][0]["id"], "premium");
        assert_eq!(v["badges"][1]["description"], "Desktop");
        assert_eq!(v["badges"][2]["description"], "Mobile");
        assert!(other.is_none());
        assert!(with_badges(input).is_none());
    }

    #[test]
    fn adds_to_the_profile() {
        let doc = json!({
            "badges": {"developer": {"name": "Evi Developer", "description": "", "icon": "https://x/d.png"}},
            "users": {"405352176098213888": ["developer"]}
        });
        let icons = HashMap::from([("https://x/d.png".to_string(), "data:image/png;base64,AA".to_string())]);
        *BY_USER.write().unwrap_or_else(|e| e.into_inner()) = Some(build(&doc, &icons));
        let profile = br#"{"user":{"id":"405352176098213888","username":"a"},"badges":[{"id":"premium","description":"Nitro","icon":"abc"}]}"#;
        let v: Value = serde_json::from_slice(&with_badges(profile).unwrap()).unwrap();
        assert_eq!(v["badges"][0]["id"], "evi-developer");
        assert_eq!(v["badges"][1]["id"], "premium");
        assert!(with_badges(br#"{"user":{"id":"1"},"badges":[]}"#).is_none(), "someone without Evi badges: Phoenix's JSON as it is");
    }
}
