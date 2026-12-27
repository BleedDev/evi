//! Your custom status, set for a plugin and given back afterwards.
//!
//! Discord keeps it in your synced settings (`/users/@me/settings-proto/1`, protobuf): field 11 is
//! everything about your status, and its field 2 is the custom one. A write replaces the whole of
//! field 11, so the rest of it (online, do not disturb, what's shown of games) goes back byte for
//! byte as Discord last sent it.
//!
//! What your own status was before a plugin's first write is kept on disk per plugin and account, so
//! it comes back when the plugin lets go, stops, or starts again after Discord closed mid-song.
//!
//! Discord takes about five saves of your settings at once and then one every 12 s, too few for a
//! status that changes with every line of a song. So a plugin's status goes into Phoenix's own copy
//! of your settings, as an event, and out with your presence (presence.rs), as when Discord's own
//! client changes it. The save follows now and then, for your other devices.
use super::rest::{self, HttpError};
use crate::plugins::services::rest::Request;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::{Condvar, Mutex, MutexGuard},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const STATUS_FIELD: u32 = 11;
const CUSTOM_FIELD: u32 = 2;
/// How long Discord's last answer is trusted without an event saying otherwise
const FRESH: Duration = Duration::from_secs(600);
/// How many of a plugin's last texts are known as its own: more than go by between two saves
const REMEMBERED: usize = 64;
/// How often a status that keeps changing is saved. Discord allows one every 12 s, and your own
/// changes to settings need some of that too.
const SAVE_EVERY: Duration = Duration::from_secs(20);
/// After a save that failed, twice as long each time
const RETRY_FIRST: Duration = Duration::from_secs(30);
const RETRY_MOST: Duration = Duration::from_secs(300);
/// Phoenix hears of a save as an event of its own
const ECHO: Duration = Duration::from_millis(700);

/// One custom status, as Discord stores it
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Custom {
    pub(crate) text: String,
    pub(crate) emoji_id: u64,
    pub(crate) emoji_name: String,
    pub(crate) expires_at_ms: u64,
}

impl Custom {
    fn is_empty(&self) -> bool {
        self.text.is_empty() && self.emoji_id == 0 && self.emoji_name.is_empty()
    }

    /// Still up: something to show, and not run out
    fn live(self, now: u64) -> Option<Self> {
        (!self.is_empty() && (self.expires_at_ms == 0 || self.expires_at_ms > now)).then_some(self)
    }

    fn same(&self, other: &Self) -> bool {
        self.text == other.text && self.emoji_name == other.emoji_name && self.emoji_id == other.emoji_id
    }
}

struct Field<'a> {
    number: u32,
    wire: u8,
    /// The field with its tag, as it was
    whole: &'a [u8],
    /// The bytes inside a length-delimited field, or the fixed or varint bytes
    inner: &'a [u8],
}

fn varint(b: &[u8], at: &mut usize) -> Option<u64> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *b.get(*at)?;
        *at += 1;
        v |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(v);
        }
    }
    None
}

fn push_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn push_bytes(out: &mut Vec<u8>, number: u32, bytes: &[u8]) {
    push_varint(out, u64::from(number) << 3 | 2);
    push_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

fn push_fixed64(out: &mut Vec<u8>, number: u32, v: u64) {
    push_varint(out, u64::from(number) << 3 | 1);
    out.extend_from_slice(&v.to_le_bytes());
}

/// Every field in order, or `None` for bytes that aren't a protobuf message
fn fields(b: &[u8]) -> Option<Vec<Field<'_>>> {
    let (mut at, mut out) = (0, Vec::new());
    while at < b.len() {
        let start = at;
        let tag = varint(b, &mut at)?;
        let (number, wire) = (u32::try_from(tag >> 3).ok()?, (tag & 7) as u8);
        if number == 0 {
            return None;
        }
        let from;
        let len = match wire {
            0 => {
                from = at;
                varint(b, &mut at)?;
                at - from
            }
            1 | 5 => {
                from = at;
                if wire == 1 { 8 } else { 4 }
            }
            2 => {
                let len = usize::try_from(varint(b, &mut at)?).ok()?;
                from = at;
                len
            }
            _ => return None,
        };
        let end = from.checked_add(len)?;
        let inner = b.get(from..end)?;
        at = end;
        out.push(Field { number, wire, whole: &b[start..end], inner });
    }
    Some(out)
}

/// The status part of a whole settings message, empty when there's none
fn status_of(settings: &[u8]) -> Option<Vec<u8>> {
    let all = fields(settings)?;
    Some(all.iter().rev().find(|f| f.number == STATUS_FIELD && f.wire == 2).map_or_else(Vec::new, |f| f.inner.to_vec()))
}

/// The custom status in the status part. `None` when the bytes aren't laid out as this file knows
/// them: then nothing is written.
fn custom_of(status: &[u8]) -> Option<Custom> {
    let mut custom = Custom::default();
    for f in fields(status)? {
        match (f.number, f.wire) {
            // Online, idle, ... in a wrapper message of its own. Anything else there means Discord
            // moved things around, and writing would break your settings.
            (1, 2) => {
                let shown = fields(f.inner)?;
                let ok = shown.iter().all(|s| {
                    s.number == 1 && matches!(s.inner, b"" | b"online" | b"idle" | b"dnd" | b"invisible" | b"offline" | b"unknown")
                });
                if !ok {
                    return None;
                }
            }
            (1, _) => return None,
            (CUSTOM_FIELD, 2) => {
                for c in fields(f.inner)? {
                    match (c.number, c.wire) {
                        (1, 2) => custom.text = std::str::from_utf8(c.inner).ok()?.into(),
                        (2, 1) => custom.emoji_id = u64::from_le_bytes(c.inner.try_into().ok()?),
                        (3, 2) => custom.emoji_name = std::str::from_utf8(c.inner).ok()?.into(),
                        (4, 1) => custom.expires_at_ms = u64::from_le_bytes(c.inner.try_into().ok()?),
                        (1..=4, _) => return None,
                        _ => {}
                    }
                }
            }
            (CUSTOM_FIELD, _) => return None,
            _ => {}
        }
    }
    Some(custom)
}

/// The status part with another custom status in it, and everything else as it was
fn with_custom(status: &[u8], custom: Option<&Custom>, now: u64) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(status.len() + 160);
    let mut message = Vec::new();
    if let Some(c) = custom {
        if !c.text.is_empty() {
            push_bytes(&mut message, 1, c.text.as_bytes());
        }
        if c.emoji_id != 0 {
            push_fixed64(&mut message, 2, c.emoji_id);
        }
        if !c.emoji_name.is_empty() {
            push_bytes(&mut message, 3, c.emoji_name.as_bytes());
        }
        if c.expires_at_ms != 0 {
            push_fixed64(&mut message, 4, c.expires_at_ms);
        }
        push_fixed64(&mut message, 5, now);
    }
    let mut placed = custom.is_none();
    for f in fields(status)? {
        if !placed && f.number >= CUSTOM_FIELD {
            push_bytes(&mut out, CUSTOM_FIELD, &message);
            placed = true;
        }
        if f.number != CUSTOM_FIELD {
            out.extend_from_slice(f.whole);
        }
    }
    if !placed {
        push_bytes(&mut out, CUSTOM_FIELD, &message);
    }
    Some(out)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Owner {
    written: VecDeque<Custom>,
    /// Your own status from before, `None` when you had none
    saved: Option<Custom>,
    /// When the last write runs out by itself (0 = never)
    until: u64,
    /// The line of another running plugin that this one wrote over, `None` when it was over none
    under: Option<Custom>,
}

impl Owner {
    fn wrote(&self, c: &Custom) -> bool {
        self.written.iter().any(|w| w.same(c))
    }

    /// What's up: the plugin's own even when it ran out meanwhile, since no newer one was saved
    fn up(&self, custom: Custom, now: u64) -> Option<Custom> {
        if self.wrote(&custom) { Some(custom) } else { custom.live(now) }
    }

    /// Before writing `next` over `current`: whose is it, and what's to be given back later
    fn before_write(&mut self, current: Option<&Custom>, next: &Custom, now: u64) {
        match current {
            Some(c) if self.wrote(c) => {}
            Some(c) => self.saved = Some(c.clone()),
            // Gone though it hadn't run out: you cleared it, so there's nothing to give back
            None if self.until == 0 || self.until > now => self.saved = None,
            None => {}
        }
        self.written.retain(|w| !w.same(next));
        self.written.push_back(next.clone());
        while self.written.len() > REMEMBERED {
            self.written.pop_front();
        }
        self.until = next.expires_at_ms;
    }

    /// What to write to give your status back; `None` when what's up is already yours
    fn give_back(&self, current: Option<&Custom>, now: u64) -> Option<Option<Custom>> {
        let saved = self.saved.clone().and_then(|s| s.live(now));
        match current {
            Some(c) if self.wrote(c) => Some(saved),
            Some(_) => None,
            None if self.until != 0 && self.until <= now => saved.map(Some),
            None => None,
        }
    }
}

/// By `plugin@account`
type Owners = BTreeMap<String, Owner>;

fn owner_key(plugin: &str, account: u64) -> String {
    format!("{plugin}@{account}")
}

/// Whether `c` is what `o` set last
fn newest(o: &Owner, c: &Custom) -> bool {
    o.written.back().is_some_and(|w| w.same(c))
}

/// Whether `c` is what another plugin than `key` set last on `account`: that one's to take down,
/// also when `key` inherited the line or set the same
fn other_newest(owners: &Owners, key: &str, account: u64, c: &Custom) -> bool {
    let of_account = owner_key("", account);
    owners.iter().any(|(k, o)| k != key && k.ends_with(&of_account) && newest(o, c))
}

/// Before `key` writes over `current`: notes whether that's another running plugin's. Over its own
/// line, also one that ran out by itself, what's below stays the same. Goes before `before_write`,
/// while `until` is still that of the line before.
fn note_under(owners: &mut Owners, key: &str, account: u64, current: Option<&Custom>, now: u64) {
    let covered = current.filter(|c| other_newest(owners, key, account, c)).cloned();
    let owner = owners.entry(key.to_owned()).or_default();
    let keeps = match current {
        Some(c) => owner.wrote(c),
        None => owner.until != 0 && owner.until <= now,
    };
    if covered.is_some() || !keeps {
        owner.under = covered;
    }
}

/// What to write when the plugin of `key` lets go: the running plugin's line it wrote over, or else
/// your status. `None` when what's up isn't its to take down.
fn restore_target(owners: &Owners, key: &str, account: u64, owner: &Owner, current: Option<&Custom>, now: u64) -> Option<Option<Custom>> {
    if current.is_some_and(|c| other_newest(owners, key, account, c)) {
        return None;
    }
    let under = owner.under.clone().and_then(|u| u.live(now)).filter(|u| other_newest(owners, key, account, u));
    let ran_out = current.is_none() && owner.until != 0 && owner.until <= now;
    match owner.give_back(current, now) {
        Some(back) => Some(under.or(back)),
        // You have none to give back, but the line below is still wanted
        None if ran_out => under.map(Some),
        None => None,
    }
}

/// `gone` lets go of `account`. Whoever wrote over one of its lines holds that line as your status:
/// they get yours instead, and know the lines of `gone` as a plugin's, since Discord may still have
/// one of them until the next save lands.
fn hand_over(owners: &mut Owners, account: u64, gone: &Owner) {
    let of_account = owner_key("", account);
    let lasts: Vec<(String, Custom)> =
        owners.iter().filter(|(key, _)| key.ends_with(&of_account)).filter_map(|(key, o)| Some((key.clone(), o.written.back()?.clone()))).collect();
    for (key, o) in owners.iter_mut().filter(|(key, _)| key.ends_with(&of_account)) {
        // `gone` may only have inherited the line below: it stays while the one that set it runs
        let still_set = |u: &Custom| lasts.iter().any(|(k, last)| k != key && last.same(u));
        if o.under.as_ref().is_some_and(|u| gone.wrote(u) && !still_set(u)) {
            // Not its own line, nor one that's nobody's by now
            o.under = gone.under.clone().filter(still_set);
        }
        let Some(theirs) = o.saved.clone().filter(|s| gone.wrote(s)) else { continue };
        // As the oldest, so none of its own newest is forgotten for them. The one it wrote over
        // always gets a place, the others only what's left.
        if !o.wrote(&theirs) {
            while o.written.len() >= REMEMBERED {
                o.written.pop_front();
            }
            o.written.push_front(theirs);
        }
        for line in gone.written.iter().rev() {
            if o.written.len() >= REMEMBERED {
                break;
            }
            if !o.wrote(line) {
                o.written.push_front(line.clone());
            }
        }
        // Two that wrote over each other: its own line isn't yours
        o.saved = gone.saved.clone().filter(|s| !o.wrote(s));
    }
}

fn owners_file() -> PathBuf {
    // Tests never touch the real one: it holds your own status
    let data = if cfg!(test) { std::env::temp_dir().join(format!("evi-custom-status-{}", std::process::id())) } else { crate::data::dir() };
    data.join("phoenix-data").join("custom-status.json")
}

fn load_owners() -> Owners {
    std::fs::read_to_string(owners_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// A write that isn't kept isn't sent either: your own status could be lost
fn save_owners(owners: &Owners) -> Result<(), String> {
    let file = owners_file();
    let _ = file.parent().map(std::fs::create_dir_all);
    let text = serde_json::to_string(owners).expect("custom statuses");
    crate::data::write_atomic(&file, &text).map_err(|e| format!("couldn't note your own status first, so nothing was sent: {e}"))
}

/// Why your status wasn't read or saved
#[derive(Debug)]
enum Fault {
    /// It isn't stored as this file knows it
    Layout,
    /// The plugin stopped, or you no longer let it change your status
    Stopped,
    /// You set or cleared your status by hand after the plugin's was shown
    ChangedByUser,
    Http(HttpError),
}

impl From<HttpError> for Fault {
    fn from(e: HttpError) -> Self {
        Self::Http(e)
    }
}

impl From<Fault> for String {
    fn from(fault: Fault) -> Self {
        match fault {
            Fault::Layout => "this Discord version stores your status differently; nothing was changed".into(),
            Fault::Stopped => "the plugin stopped".into(),
            Fault::ChangedByUser => "you changed your status meanwhile, so it was left alone".into(),
            Fault::Http(e) => e.to_string(),
        }
    }
}

impl Fault {
    /// For the log, without Discord's words
    fn brief(self) -> String {
        match self {
            Self::Http(HttpError { status: Some(status), .. }) => format!("HTTP {status}"),
            Self::Stopped => "the plugin stopped or may no longer change it".into(),
            other => other.into(),
        }
    }
}

struct Known {
    account: u64,
    at: Instant,
    status: Vec<u8>,
}

/// The newest status part, from an answer or an event. Held for moments only: events come in on
/// Discord's own thread.
static KNOWN: Mutex<(u64, Option<Known>)> = Mutex::new((0, None));
/// One read and write at a time, with the owners it's done for
static OWNERS: Mutex<Option<Owners>> = Mutex::new(None);

fn known() -> MutexGuard<'static, (u64, Option<Known>)> {
    KNOWN.lock().unwrap_or_else(|e| e.into_inner())
}

/// Keeps an answer, unless an event said something newer while it was on its way
fn keep(account: u64, events: u64, status: &[u8]) {
    let mut k = known();
    if k.0 == events {
        k.1 = Some(Known { account, at: Instant::now(), status: status.to_vec() });
    }
}

fn unix_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// The status part in an answer from `/users/@me/settings-proto/1`
fn status_in(answer: &Value) -> Option<Vec<u8>> {
    status_of(&crate::secret::unb64(answer["settings"].as_str()?)?)
}

/// A settings message with only the status part in it
fn settings_with(status: &[u8]) -> String {
    let mut settings = Vec::with_capacity(status.len() + 4);
    push_bytes(&mut settings, STATUS_FIELD, status);
    crate::secret::b64(&settings)
}

const ANSWER_WITHIN: Duration = Duration::from_secs(15);

fn request(method: &'static str, body: Option<Value>) -> Request {
    Request { method, path: "/users/@me/settings-proto/1".into(), query: Vec::new(), body: body.map(|b| b.to_string().into_bytes()), reason: None }
}

fn read(account: u64) -> Result<Vec<u8>, Fault> {
    let events = {
        let k = known();
        if let Some(known) = k.1.as_ref().filter(|k| k.account == account && k.at.elapsed() < FRESH) {
            return Ok(known.status.clone());
        }
        k.0
    };
    let answer = rest::ask_json(Some(account), request("GET", None), ANSWER_WITHIN)?;
    let status = status_in(&answer).ok_or(Fault::Layout)?;
    keep(account, events, &status);
    Ok(status)
}

fn write(account: u64, status: &[u8]) -> Result<(), Fault> {
    let events = known().0;
    match rest::ask(Some(account), request("PATCH", Some(json!({ "settings": settings_with(status) }))), ANSWER_WITHIN) {
        Ok(answer) => {
            // It's saved, whether or not the answer can be read
            let answer: Value = serde_json::from_slice(&answer.body).unwrap_or_default();
            match status_in(&answer).filter(|s| !s.is_empty()) {
                Some(now) => keep(account, events, &now),
                None => known().1 = None,
            }
            Ok(())
        }
        Err(e) => {
            // Refused is refused: what's known still holds, and asking again would wait for as long
            // as Discord refuses. Anything else may or may not have arrived.
            if !e.status.is_some_and(|s| (400..500).contains(&s)) {
                known().1 = None;
            }
            Err(e.into())
        }
    }
}

/// `USER_SETTINGS_PROTO_UPDATE`, from any of your devices, Discord itself or a write from here
pub(crate) fn seen(payload: &[u8]) {
    let Ok(v) = serde_json::from_slice::<Value>(payload) else { return };
    let d = if v["d"].is_object() { &v["d"] } else { &v };
    if d["settings"]["type"].as_u64().is_some_and(|t| t != 1) {
        return;
    }
    let settings = d["settings"]["proto"].as_str().and_then(crate::secret::unb64);
    let status = settings.as_deref().and_then(status_of);
    let mut k = known();
    match status {
        // Something else changed: a partial update only holds the parts that did
        Some(s) if s.is_empty() => {}
        Some(s) => {
            k.0 += 1;
            if let Some(known) = &mut k.1 {
                (known.at, known.status) = (Instant::now(), s);
            }
        }
        None => {
            k.0 += 1;
            k.1 = None;
        }
    }
}

/// Runs what changes another part of the status, such as online or idle, through Phoenix. A write from
/// here replaces all of it, so none starts before Discord has told of the change.
pub(crate) fn beside<T>(change: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let _writing = OWNERS.lock().unwrap_or_else(|e| e.into_inner());
    let _one = saving();
    let events = known().0;
    let done = change()?;
    let told = (0..60).any(|_| {
        std::thread::sleep(Duration::from_millis(50));
        known().0 != events
    });
    if !told {
        forget();
    }
    Ok(done)
}

/// What Discord last said may be out of date: it's asked again before the next save
pub(crate) fn forget() {
    let mut k = known();
    k.0 += 1;
    k.1 = None;
}

/// Another account, or none. Waits for no request.
pub(crate) fn reset() {
    forget();
    saves().reset();
    super::presence::try_again();
}

/// Into Phoenix's own copy of your settings, and out with your presence. False when this build or
/// this moment can't: then only a save shows it.
fn show(account: u64, status: &[u8]) -> bool {
    if !super::presence::available() || !crate::inject::ready() {
        return false;
    }
    let event = json!({ "settings": { "proto": settings_with(status), "type": 1 }, "partial": true });
    match crate::inject::dispatch(Some(&account.to_string()), "USER_SETTINGS_PROTO_UPDATE", &event.to_string()) {
        Ok(()) => {
            super::presence::changed(account);
            true
        }
        Err(e) => {
            crate::log(&format!("custom_status: Phoenix didn't take it: {e}"));
            false
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Want {
    account: u64,
    custom: Custom,
    plugin: String,
    /// What was up when it was set, `None` for nothing
    over: Option<Custom>,
    /// The plugin's own texts by then. A copy: the saver may not take OWNERS, which others hold
    /// while they wait for SAVING.
    written: VecDeque<Custom>,
}

impl Want {
    /// Whether `custom` is what this was set over. One that ran out since is as good as none.
    fn was_over(&self, custom: &Custom, now: u64) -> bool {
        match (self.over.clone().and_then(|o| o.live(now)), custom.clone().live(now)) {
            (Some(over), Some(custom)) => over.same(&custom),
            (None, None) => true,
            _ => false,
        }
    }

    /// The status part with this in it. Not when what's up is neither the plugin's nor what this was
    /// set over: then you set or cleared it by hand, and that stays.
    fn put_into(&self, status: &[u8], now: u64) -> Result<Vec<u8>, Fault> {
        let up = custom_of(status).ok_or(Fault::Layout)?;
        let own = !up.is_empty() && self.written.iter().any(|w| w.same(&up));
        if !own && !self.was_over(&up, now) {
            return Err(Fault::ChangedByUser);
        }
        with_custom(status, Some(&self.custom), now).ok_or(Fault::Layout)
    }
}

struct Saves {
    /// What should be saved: the newest that was shown
    want: Option<Want>,
    /// Goes up whenever `want` changes, also when only the end time did or it's dropped
    rev: u64,
    /// The saver runs
    waiting: bool,
    /// No save before this
    due: Option<Instant>,
    /// Failed tries in a row
    tries: u32,
}

/// Held for moments only, never while something is asked or waited for
static SAVES: Mutex<Saves> = Mutex::new(Saves { want: None, rev: 0, waiting: false, due: None, tries: 0 });
/// `want` or `due` changed
static CHANGED: Condvar = Condvar::new();
/// One save at a time. Taken after OWNERS, never before it.
static SAVING: Mutex<()> = Mutex::new(());

fn saves() -> MutexGuard<'static, Saves> {
    SAVES.lock().unwrap_or_else(|e| e.into_inner())
}

fn saving() -> MutexGuard<'static, ()> {
    SAVING.lock().unwrap_or_else(|e| e.into_inner())
}

impl Saves {
    fn put(&mut self, want: Option<Want>) {
        self.want = want;
        self.rev += 1;
        CHANGED.notify_all();
    }

    fn reset(&mut self) {
        (self.due, self.tries) = (None, 0);
        self.put(None);
    }

    /// Drops what ran out, and what isn't for the account that's shown. With none shown for a moment
    /// it's kept: a real switch resets everything.
    fn drop_stale(&mut self, shown: Option<u64>, now_ms: u64) {
        let stale = |w: &Want| shown.is_some_and(|a| a != w.account) || w.custom.clone().live(now_ms).is_none();
        if self.want.as_ref().is_some_and(stale) {
            self.put(None);
        }
    }

    /// `saved` went over `before`. A newer one that was set over the same is over `saved` now, which
    /// isn't your doing even when another plugin set it.
    fn landed(&mut self, saved: &Want, before: &Custom, now_ms: u64) {
        if let Some(w) = self.want.as_mut().filter(|w| w.account == saved.account && w.was_over(before, now_ms)) {
            w.over = Some(saved.custom.clone());
        }
    }

    /// Drops what's wanted, except a status another plugin has up on `account`. True when there's one.
    fn drop_unless_anothers(&mut self, plugin: &str, account: u64, now_ms: u64) -> bool {
        let anothers = self.want.as_ref().is_some_and(|w| w.account == account && w.plugin != plugin && w.custom.clone().live(now_ms).is_some());
        if !anothers {
            self.put(None);
        }
        anothers
    }

    fn next_due(&self, now: Instant) -> Instant {
        self.due.map_or(now, |due| due.max(now))
    }

    fn failed(&mut self, after: Option<Duration>, now: Instant) -> Instant {
        let wait = RETRY_FIRST.saturating_mul(1 << self.tries.min(16)).min(RETRY_MOST).max(after.unwrap_or_default());
        self.tries = self.tries.saturating_add(1);
        self.due = Some(now + wait);
        now + wait
    }

    /// When the next save may be, after one that ended like this
    fn ended(&mut self, outcome: Outcome, now: Instant) {
        match outcome {
            Outcome::Retry { after } => {
                self.failed(after, now);
            }
            Outcome::Saved | Outcome::GiveUp => (self.due, self.tries) = (Some(now + SAVE_EVERY), 0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Saved,
    /// Worth another try, not before `after`
    Retry { after: Option<Duration> },
    GiveUp,
}

impl Outcome {
    fn of(result: &Result<(), Fault>) -> Self {
        match result {
            Ok(()) => Self::Saved,
            Err(Fault::Layout | Fault::Stopped | Fault::ChangedByUser) => Self::GiveUp,
            Err(Fault::Http(e)) => match e.status {
                None | Some(429 | 500..=599) => Self::Retry { after: e.retry_after_ms.map(Duration::from_millis) },
                Some(_) => Self::GiveUp,
            },
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Next {
    Again(Instant),
    Done,
}

/// What the saver does after a try to save `tried_rev`. Called with the lock held that it's told
/// `waiting` under, so a status set meanwhile is either seen here or starts a saver of its own; and
/// after `drop_stale`, so what's wanted is still worth saving.
fn after_save(s: &mut Saves, tried_rev: u64, outcome: Outcome, now: Instant) -> Next {
    if s.want.is_some() {
        match outcome {
            Outcome::Retry { after } => return Next::Again(s.failed(after, now)),
            // A newer one, which this says nothing about
            Outcome::Saved | Outcome::GiveUp if s.rev != tried_rev => {
                s.tries = 0;
                return Next::Again(s.next_due(now));
            }
            Outcome::Saved | Outcome::GiveUp => s.put(None),
        }
    }
    (s.waiting, s.tries) = (false, 0);
    Next::Done
}

/// Has the saver running for what's wanted. False when it can't be started.
fn start_saver() -> bool {
    if std::mem::replace(&mut saves().waiting, true) {
        return true;
    }
    let started = std::thread::Builder::new().name("evi-status-save".into()).spawn(saver).is_ok();
    if !started {
        saves().waiting = false;
    }
    started
}

/// Waits until a save is due. False when there's nothing left to save: the saver ends.
fn wait_until_due() -> bool {
    let mut s = saves();
    loop {
        if s.want.is_none() {
            (s.waiting, s.tries) = (false, 0);
            return false;
        }
        let left = s.next_due(Instant::now()).saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        s = CHANGED.wait_timeout(s, left).unwrap_or_else(|e| e.into_inner()).0;
    }
}

/// Saves what's shown whenever it's due, as it is by then, until there's nothing newer
fn saver() {
    while wait_until_due() {
        let one = saving();
        let shown = crate::discord::confirmed();
        let picked = {
            let mut s = saves();
            s.drop_stale(shown, unix_ms());
            s.want.clone().map(|w| (s.rev, w))
        };
        let Some((tried_rev, want)) = picked else { continue };
        let result = save(&want);
        let mut outcome = Outcome::of(&result);
        // Discord answered. A failed try is counted below, once it's known what's wanted by then.
        if matches!(result, Ok(()) | Err(Fault::Http(_))) && !matches!(outcome, Outcome::Retry { .. }) {
            note_end(want.account, outcome);
        }
        drop(one);
        if outcome == Outcome::Saved {
            // The save comes back as an event with the line it held, over one that was shown since
            std::thread::sleep(ECHO);
        }

        let _one = saving();
        let shown = crate::discord::confirmed();
        if outcome == Outcome::Saved {
            let newer = {
                let mut s = saves();
                s.drop_stale(shown, unix_ms());
                s.want.clone().filter(|w| s.rev != tried_rev && shown == Some(w.account))
            };
            if let Some(newer) = newer {
                show_again(&newer);
            }
        }
        let next = {
            let mut s = saves();
            s.drop_stale(shown, unix_ms());
            if s.want.as_ref().is_some_and(|w| w.account != want.account) {
                // Set after a switch: what happened to the other account's holds nothing up
                (s.due, outcome) = (None, Outcome::GiveUp);
            }
            after_save(&mut s, tried_rev, outcome, Instant::now())
        };
        if let Err(fault) = result {
            let why = fault.brief();
            crate::log(&match next {
                Next::Again(at) => format!("custom_status: not saved ({why}), will retry in {} s", at.saturating_duration_since(Instant::now()).as_secs()),
                Next::Done => format!("custom_status: not saved ({why})"),
            });
        }
    }
}

fn save(want: &Want) -> Result<(), Fault> {
    let allowed = || crate::plugins::services::may_change_status(&want.plugin).then_some(()).ok_or(Fault::Stopped);
    // With no account shown for a moment there's no yes to look up either: Discord isn't asked
    if crate::discord::confirmed().is_none() {
        return Err(HttpError { status: None, code: None, retry_after_ms: None, message: "no account is shown".into() }.into());
    }
    allowed()?;
    let status = read(want.account)?;
    let bytes = want.put_into(&status, unix_ms())?;
    // Discord may have taken a while to answer
    allowed()?;
    write(want.account, &bytes)?;
    if let Some(before) = custom_of(&status) {
        saves().landed(want, &before, unix_ms());
    }
    Ok(())
}

fn show_again(want: &Want) {
    if !crate::plugins::services::may_change_status(&want.plugin) {
        return;
    }
    let status = known().1.as_ref().filter(|k| k.account == want.account).map(|k| k.status.clone());
    // Changed by hand meanwhile: it isn't shown, and the save it still waits for gives up
    if let Some(bytes) = status.and_then(|s| want.put_into(&s, unix_ms()).ok()) {
        show(want.account, &bytes);
    }
}

/// Spaces the saves after this one, unless you switched accounts meanwhile: the limits are each account's own
fn note_end(account: u64, outcome: Outcome) {
    let mut s = saves();
    if crate::discord::confirmed().is_none_or(|a| a == account) {
        s.ended(outcome, Instant::now());
    }
}

/// Writes at once instead of what waits to be saved, which can't land on top of it. Only with
/// SAVING held.
fn save_now(account: u64, status: &[u8]) -> Result<(), Fault> {
    saves().put(None);
    let result = write(account, status);
    note_end(account, Outcome::of(&result));
    result
}

fn shown(c: Option<&Custom>) -> Value {
    c.map_or(Value::Null, |c| {
        json!({
            "text": c.text,
            "emoji_name": c.emoji_name,
            "emoji_id": if c.emoji_id == 0 { Value::Null } else { json!(c.emoji_id.to_string()) },
            "expires_at_ms": c.expires_at_ms,
        })
    })
}

/// Puts a plugin's status up, after noting what was there. `live` in the answer: it was shown at
/// once and is saved later, so the next may follow as soon as there is one.
pub(crate) fn set(plugin: &str, account: u64, next: Custom, alive: impl Fn() -> bool) -> Result<Value, String> {
    let mut guard = OWNERS.lock().unwrap_or_else(|e| e.into_inner());
    let owners = guard.get_or_insert_with(load_owners);
    let status = read(account)?;
    let now = unix_ms();
    let custom = custom_of(&status).ok_or(Fault::Layout)?;
    let bytes = with_custom(&status, Some(&next), now).ok_or(Fault::Layout)?;
    // Its plugin was turned off or the account changed while Discord answered
    if !alive() {
        return Err(Fault::Stopped.into());
    }
    let key = owner_key(plugin, account);
    let current = owners.entry(key.clone()).or_default().up(custom, now);
    note_under(owners, &key, account, current.as_ref(), now);
    let owner = owners.entry(key).or_default();
    owner.before_write(current.as_ref(), &next, now);
    let saved = owner.saved.clone();
    let want = Want { account, custom: next, plugin: plugin.into(), over: current, written: owner.written.clone() };
    save_owners(owners)?;
    // Wanted before it's shown: a save under way then shows it again over its own echo
    saves().put(Some(want));
    let live = show(account, &bytes);
    if !(live && start_saver()) {
        let _one = saving();
        save_now(account, &bytes)?;
    }
    Ok(json!({ "saved": shown(saved.as_ref()), "live": live }))
}

/// Takes the custom status away, whoever set it
pub(crate) fn clear(plugin: &str, account: u64) -> Result<Value, String> {
    let mut guard = OWNERS.lock().unwrap_or_else(|e| e.into_inner());
    let owners = guard.get_or_insert_with(load_owners);
    saves().put(None);
    // A save under way ends first, or it would land on top
    let _one = saving();
    let status = read(account)?;
    let none = with_custom(&status, None, unix_ms()).ok_or(Fault::Layout)?;
    let up = custom_of(&status).ok_or(Fault::Layout)?;
    show(account, &none);
    if !up.is_empty() {
        save_now(account, &none)?;
    }
    owners.remove(&owner_key(plugin, account));
    let _ = save_owners(owners);
    Ok(json!({ "restored": Value::Null }))
}

/// Gives your own status back, unless what's up is yours already. Free when the plugin set nothing.
pub(crate) fn restore(plugin: &str, account: u64) -> Result<Value, String> {
    Ok(put_back(plugin, account)?)
}

fn put_back(plugin: &str, account: u64) -> Result<Value, Fault> {
    let mut guard = OWNERS.lock().unwrap_or_else(|e| e.into_inner());
    let owners = guard.get_or_insert_with(load_owners);
    let key = owner_key(plugin, account);
    let Some(owner) = owners.get(&key) else {
        return Ok(json!({ "restored": Value::Null, "changed": false }));
    };
    // Another plugin's is up and waits to be saved: there's nothing of this one's to take down
    let anothers = saves().drop_unless_anothers(plugin, account, unix_ms());
    if anothers {
        if let Some(gone) = owners.remove(&key) {
            hand_over(owners, account, &gone);
        }
        let _ = save_owners(owners);
        return Ok(json!({ "restored": Value::Null, "changed": false }));
    }
    // A save under way ends first, or it would land on top
    let _one = saving();
    let status = read(account)?;
    let now = unix_ms();
    let current = owner.up(custom_of(&status).ok_or(Fault::Layout)?, now);
    let back = restore_target(owners, &key, account, owner, current.as_ref(), now);
    match &back {
        Some(custom) => {
            let bytes = with_custom(&status, custom.as_ref(), now).ok_or(Fault::Layout)?;
            show(account, &bytes);
            save_now(account, &bytes)?;
        }
        // What Discord has stays: yours, when this one's was only shown, or another plugin's
        None => {
            show(account, &status);
        }
    }
    if let Some(gone) = owners.remove(&key) {
        hand_over(owners, account, &gone);
    }
    let _ = save_owners(owners);
    Ok(json!({ "restored": shown(back.as_ref().and_then(Option::as_ref)), "changed": back.is_some() }))
}

/// A plugin was turned off. Its DLL is going away, so this is on the core's own thread.
pub(crate) fn plugin_stopped(plugin: &str) {
    if cfg!(test) || !rest::available() {
        return;
    }
    let Some(account) = crate::discord::confirmed() else { return };
    let plugin = plugin.to_owned();
    let _ = std::thread::Builder::new().name("evi-status-back".into()).spawn(move || {
        for _ in 0..3 {
            // Back on already: it looks after its status itself
            if crate::discord::confirmed() != Some(account) || crate::plugins::any_running(&plugin) {
                return;
            }
            let Err(fault) = put_back(&plugin, account) else { return };
            let wait = match &fault {
                Fault::Http(e) => e.retry_after_ms.unwrap_or(5_000).clamp(1_000, 60_000),
                _ => 5_000,
            };
            crate::log(&format!("custom_status: {plugin}'s status isn't back yet: {}", fault.brief()));
            std::thread::sleep(Duration::from_millis(wait));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000_000;
    /// For tests of what's kept for the whole program
    static ALONE: Mutex<()> = Mutex::new(());

    fn c(text: &str, expires_at_ms: u64) -> Custom {
        Custom { text: text.into(), emoji_name: "🎶".into(), emoji_id: 0, expires_at_ms }
    }

    /// Do not disturb, a custom status, "show the game" and a field this file doesn't know
    fn status(custom: Option<&Custom>) -> Vec<u8> {
        let mut plain = Vec::new();
        push_bytes(&mut plain, 1, b"\x0a\x03dnd");
        push_bytes(&mut plain, 3, b"\x08\x01");
        push_fixed64(&mut plain, 4, 77);
        push_varint(&mut plain, 9 << 3);
        push_varint(&mut plain, 300);
        with_custom(&plain, custom, NOW).unwrap()
    }

    #[test]
    fn only_the_custom_part_changes() {
        let mine = Custom { text: "busy ✨".into(), emoji_id: 1234567890123456789, emoji_name: "cat".into(), expires_at_ms: NOW + 5 };
        let before = status(Some(&mine));
        assert_eq!(custom_of(&before), Some(mine.clone()));
        let after = with_custom(&before, Some(&c("la la", NOW + 60_000)), NOW).unwrap();
        assert_eq!(custom_of(&after), Some(c("la la", NOW + 60_000)));
        assert_eq!(with_custom(&after, Some(&mine), NOW).unwrap(), before, "back to the same bytes");
        assert_eq!(with_custom(&before, None, NOW).unwrap(), status(None));
        let rest = |b: &[u8]| fields(b).unwrap().iter().filter(|f| f.number != 2).map(|f| f.whole.to_vec()).collect::<Vec<_>>();
        assert_eq!(rest(&before), rest(&after));
        assert_eq!(rest(&before).len(), 4);
        assert_eq!(fields(&after).unwrap().iter().filter(|f| f.number == 2).count(), 1);
    }

    #[test]
    fn a_layout_that_isnt_known_is_left_alone() {
        assert_eq!(custom_of(b"\x0a\x05\x0a\x03huh"), None, "not a status");
        assert_eq!(custom_of(b"\x08\x01"), None, "not a wrapper");
        assert_eq!(custom_of(b"\x10\x01"), None, "custom status as a number");
        assert_eq!(custom_of(b"\x12\x7f"), None, "cut off");
        assert_eq!(custom_of(b""), Some(Custom::default()));
        assert!(fields(&[0xff; 12]).is_none());
        assert!(status_of(&[0x5a, 0x02, 0x00]).is_none());
    }

    #[test]
    fn finds_the_status_among_other_settings() {
        let s = status(Some(&c("hi", 0)));
        let mut settings = Vec::new();
        push_bytes(&mut settings, 1, b"\x08\x02");
        push_bytes(&mut settings, STATUS_FIELD, &s);
        push_bytes(&mut settings, 13, b"\x08\x01");
        assert_eq!(status_of(&settings), Some(s.clone()));
        assert_eq!(status_in(&json!({ "settings": crate::secret::b64(&settings) })), Some(s));
        assert_eq!(status_of(b"\x0a\x02\x08\x02"), Some(Vec::new()));
    }

    #[test]
    fn your_own_status_comes_back() {
        let mine = c("on holiday", 0);
        let mut o = Owner::default();
        o.before_write(Some(&mine), &c("line 1", NOW + 60_000), NOW);
        o.before_write(Some(&c("line 1", NOW + 60_000)), &c("line 2", NOW + 63_000), NOW + 3_000);
        assert_eq!(o.saved, Some(mine.clone()));
        assert_eq!(o.give_back(Some(&c("line 2", NOW + 63_000)), NOW + 4_000), Some(Some(mine.clone())));
        // Discord closed mid-song and the line ran out
        assert_eq!(o.give_back(None, NOW + 100_000), Some(Some(mine.clone())));
        o.before_write(None, &c("line 3", NOW + 200_000), NOW + 100_000);
        assert_eq!(o.saved, Some(mine));
    }

    #[test]
    fn a_status_you_set_or_clear_meanwhile_wins() {
        let mut o = Owner::default();
        o.before_write(Some(&c("old", 0)), &c("line 1", NOW + 60_000), NOW);
        assert_eq!(o.give_back(Some(&c("new", 0)), NOW), None);
        assert_eq!(o.give_back(None, NOW), None, "cleared by hand");
        o.before_write(Some(&c("new", 0)), &c("line 2", NOW + 60_000), NOW);
        assert_eq!(o.saved, Some(c("new", 0)));
        o.before_write(None, &c("line 3", NOW + 60_000), NOW + 1);
        assert_eq!(o.saved, None);
        assert_eq!(o.give_back(Some(&c("line 3", 0)), NOW), Some(None), "only taken down");
    }

    #[test]
    fn a_saved_status_that_ran_out_isnt_put_back() {
        let mut o = Owner::default();
        o.before_write(Some(&c("until noon", NOW + 10)), &c("line", NOW + 60_000), NOW);
        assert_eq!(o.give_back(Some(&c("line", NOW + 60_000)), NOW + 20), Some(None));
        assert_eq!(c("x", NOW).live(NOW), None);
        assert_eq!(Custom::default().live(NOW), None);
    }

    #[test]
    fn a_line_that_ran_out_unsaved_is_still_the_plugins() {
        let mine = c("on holiday", 0);
        let mut o = Owner::default();
        o.before_write(Some(&mine), &c("line 1", NOW + 60_000), NOW);
        // Discord refused to save for over a minute, while lines went on being shown
        let now = NOW + 70_000;
        let up = o.up(c("line 1", NOW + 60_000), now);
        o.before_write(up.as_ref(), &c("line 9", now + 60_000), now);
        assert_eq!(o.saved, Some(mine.clone()));
        let up = o.up(c("line 1", NOW + 60_000), now);
        assert_eq!(o.give_back(up.as_ref(), now), Some(Some(mine)));
        assert_eq!(o.up(c("someone's", NOW), now), None, "another's that ran out is gone");
    }

    #[test]
    fn a_line_only_shown_leaves_yours_where_it_is() {
        let mine = c("on holiday", 0);
        let mut o = Owner::default();
        o.before_write(Some(&mine), &c("line 1", NOW + 60_000), NOW);
        assert_eq!(o.give_back(Some(&mine), NOW + 1_000), None);
    }

    const ME: u64 = 5;

    fn want(text: &str, expires_at_ms: u64) -> Option<Want> {
        Some(Want { account: ME, custom: c(text, expires_at_ms), plugin: "lyrics".into(), over: None, written: VecDeque::new() })
    }

    /// "line 2" waits to be saved, set over `over`. The plugin wrote "line 1" before it.
    fn pending(over: Option<Custom>) -> Want {
        Want { over, written: [c("line 1", 0), c("line 2", 0)].into(), ..want("line 2", 0).unwrap() }
    }

    /// What the saver would send when Discord tells of `up` while `want` waits, and what comes of it
    fn saver_after(want: &Want, up: Option<&Custom>, now: u64) -> (Result<Option<Custom>, Fault>, Next, bool) {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let events = known().0;
        keep(ME, events, &status(want.over.as_ref()));
        let event = json!({ "d": { "settings": { "proto": settings_with(&status(up)), "type": 1 }, "partial": true } });
        seen(&serde_json::to_vec(&event).unwrap());
        let sent = read(ME).and_then(|s| want.put_into(&s, now));
        reset();
        let mut s = Saves { want: Some(want.clone()), rev: 1, waiting: true, due: None, tries: 0 };
        let outcome = match &sent {
            Ok(_) => Outcome::Saved,
            Err(Fault::ChangedByUser) => Outcome::of(&Err(Fault::ChangedByUser)),
            Err(other) => panic!("{other:?}"),
        };
        let next = after_save(&mut s, 1, outcome, Instant::now());
        (sent.map(|b| custom_of(&b)), next, s.want.is_none())
    }

    #[test]
    fn a_status_set_by_hand_ends_the_pending_save() {
        for over in [None, Some(c("line 1", NOW + 60_000)), Some(c("on holiday", 0))] {
            let (sent, next, dropped) = saver_after(&pending(over), Some(&c("In a meeting", 0)), NOW + 10_000);
            assert!(matches!(sent, Err(Fault::ChangedByUser)));
            assert!(next == Next::Done && dropped, "not tried again");
        }
        assert!(!Fault::ChangedByUser.brief().contains("retry"));
    }

    #[test]
    fn a_status_cleared_by_hand_ends_the_pending_save() {
        for over in [c("line 1", NOW + 60_000), c("line 1", 0), c("on holiday", 0)] {
            let (sent, next, dropped) = saver_after(&pending(Some(over)), None, NOW + 10_000);
            assert!(matches!(sent, Err(Fault::ChangedByUser)));
            assert!(next == Next::Done && dropped);
        }
    }

    #[test]
    fn a_status_that_ran_out_by_itself_doesnt_stop_the_save() {
        for over in [Some(c("line 1", NOW + 5_000)), Some(c("until noon", NOW + 5_000)), None] {
            let (sent, ..) = saver_after(&pending(over), None, NOW + 10_000);
            assert_eq!(sent.unwrap(), Some(c("line 2", 0)));
        }
    }

    #[test]
    fn the_plugins_own_echo_doesnt_stop_the_save() {
        let (line, mine) = (c("line 1", NOW + 60_000), c("on holiday", 0));
        for (over, up) in [(Some(&line), &line), (Some(&mine), &line), (None, &line), (Some(&mine), &mine)] {
            let (sent, ..) = saver_after(&pending(over.cloned()), Some(up), NOW + 10_000);
            assert_eq!(sent.unwrap(), Some(c("line 2", 0)));
        }
        // Its line ran out before Discord took the next
        let (sent, ..) = saver_after(&pending(Some(mine)), Some(&line), NOW + 70_000);
        assert!(sent.is_ok());
    }

    #[test]
    fn a_save_that_lands_is_what_the_newer_one_is_over() {
        let first = Want { plugin: "game".into(), custom: c("playing", NOW + 5_000), ..want("", 0).unwrap() };
        let mut s = under_way().0;
        s.put(Some(pending(None)));
        s.landed(&first, &Custom::default(), NOW);
        let newer = s.want.clone().unwrap();
        assert!(newer.put_into(&status(Some(&first.custom)), NOW).is_ok(), "another plugin's isn't yours");
        assert!(matches!(newer.put_into(&status(None), NOW), Err(Fault::ChangedByUser)), "cleared");
        assert!(newer.put_into(&status(None), NOW + 5_000).is_ok(), "ran out");
        // Set over what you had set since the save: it stays over that
        s.put(Some(pending(Some(c("In a meeting", 0)))));
        s.landed(&first, &Custom::default(), NOW);
        assert_eq!(s.want, Some(pending(Some(c("In a meeting", 0)))));
    }

    #[test]
    fn stopping_one_plugin_keeps_anothers_pending_status() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let (mine, a1, b1) = (c("on holiday", 0), c("a1", 0), c("b1", 0));
        let (mut a, mut b) = (Owner::default(), Owner::default());
        a.before_write(Some(&mine), &a1, NOW);
        b.before_write(Some(&a1), &b1, NOW);
        let pending = Want { account: ME, custom: b1.clone(), plugin: "b".into(), over: Some(a1.clone()), written: b.written.clone() };
        *OWNERS.lock().unwrap_or_else(|e| e.into_inner()) = Some(Owners::from([(owner_key("a", ME), a.clone()), (owner_key("b", ME), b.clone())]));
        let events = known().0;
        keep(ME, events, &status(Some(&a1)));
        saves().put(Some(pending.clone()));
        let rev = saves().rev;

        let answer = put_back("a", ME).unwrap();
        assert_eq!(answer, json!({ "restored": null, "changed": false }));
        let kept = {
            let s = saves();
            (s.want.clone(), s.rev)
        };
        assert_eq!(kept, (Some(pending), rev), "still to be saved");
        assert_eq!(read(ME).unwrap(), status(Some(&a1)), "nothing was written");
        let left = load_owners();
        assert_eq!(OWNERS.lock().unwrap_or_else(|e| e.into_inner()).as_ref(), Some(&left));
        assert_eq!(left.len(), 1);
        let b = &left[&owner_key("b", ME)];
        assert_eq!(b.saved, Some(mine.clone()), "yours, not the stopped plugin's");
        assert!(b.wrote(&a1) && b.wrote(&b1));
        assert_eq!(b.give_back(Some(&a1), NOW), Some(Some(mine.clone())), "before its save lands");
        assert_eq!(b.give_back(Some(&b1), NOW), Some(Some(mine)), "and after");

        // Its own is dropped, and so is another plugin's that ran out
        let mut s = saves();
        assert!(!s.drop_unless_anothers("b", ME, NOW) && s.want.is_none());
        s.put(want("line 1", NOW));
        assert!(!s.drop_unless_anothers("b", ME, NOW) && s.want.is_none());
        drop(s);

        *OWNERS.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let _ = std::fs::remove_dir_all(owners_file().parent().and_then(|p| p.parent()).unwrap());
        reset();
    }

    #[test]
    fn stopping_one_plugin_hands_yours_to_the_one_that_landed() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        // You had one, or none
        for mine in [Some(c("on holiday", 0)), None] {
            reset();
            let (a1, b1) = (c("a1", 0), c("b1", 0));
            let (mut a, mut b) = (Owner::default(), Owner::default());
            a.before_write(mine.as_ref(), &a1, NOW);
            b.before_write(Some(&a1), &b1, NOW);
            *OWNERS.lock().unwrap_or_else(|e| e.into_inner()) = Some(Owners::from([(owner_key("a", ME), a), (owner_key("b", ME), b)]));
            let events = known().0;
            keep(ME, events, &status(Some(&b1)));

            assert_eq!(put_back("a", ME).unwrap(), json!({ "restored": null, "changed": false }));
            assert_eq!(read(ME).unwrap(), status(Some(&b1)), "the other's stays up");
            let left = load_owners();
            assert_eq!(OWNERS.lock().unwrap_or_else(|e| e.into_inner()).as_ref(), Some(&left));
            assert_eq!(left.len(), 1);
            assert_eq!(left[&owner_key("b", ME)].give_back(Some(&b1), NOW), Some(mine));
        }
        *OWNERS.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let _ = std::fs::remove_dir_all(owners_file().parent().and_then(|p| p.parent()).unwrap());
        reset();
    }

    #[test]
    fn stopping_a_plugin_with_an_inherited_line_leaves_the_running_ones_status_up() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let (mine, working, song) = (c("mine", 0), c("Working", 0), c("song", 0));
        *OWNERS.lock().unwrap_or_else(|e| e.into_inner()) = Some(Owners::new());
        // A status that's saved already: nothing waits
        let sets = |plugin: &str, over: &Custom, line: &Custom| {
            let mut owners = OWNERS.lock().unwrap_or_else(|e| e.into_inner());
            writes(owners.as_mut().unwrap(), plugin, Some(over), line, NOW);
            let events = known().0;
            keep(ME, events, &status(Some(line)));
        };
        let owner = |plugin: &str| OWNERS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().unwrap().get(&owner_key(plugin, ME)).cloned();
        let untouched = json!({ "restored": null, "changed": false });

        sets("a", &mine, &working);
        sets("b", &working, &song);
        assert_eq!(put_back("a", ME).unwrap(), untouched);
        let inherited = Owner { written: [working.clone(), song.clone()].into(), saved: Some(mine.clone()), until: 0, under: None };
        assert_eq!(owner("b"), Some(inherited));
        // On again, with the line the other one inherited
        sets("a", &song, &working);
        assert_eq!(owner("a").unwrap().saved, Some(song.clone()));

        assert!(saves().want.is_none());
        assert_eq!(put_back("b", ME).unwrap(), untouched);
        assert_eq!(read(ME).unwrap(), status(Some(&working)), "the running one's stays up");
        assert_eq!(owner("b"), None);
        let a = Owner { written: [song, working.clone()].into(), saved: Some(mine.clone()), until: 0, under: None };
        assert_eq!(owner("a"), Some(a.clone()), "yours, and its own line is still its newest");
        assert_eq!(load_owners(), Owners::from([(owner_key("a", ME), a.clone())]));
        assert_eq!(a.give_back(Some(&working), NOW), Some(Some(mine)));

        *OWNERS.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let _ = std::fs::remove_dir_all(owners_file().parent().and_then(|p| p.parent()).unwrap());
        reset();
    }

    /// What `set` notes when `plugin` writes `line` over `over`
    fn writes(owners: &mut Owners, plugin: &str, over: Option<&Custom>, line: &Custom, now: u64) {
        let key = owner_key(plugin, ME);
        note_under(owners, &key, ME, over, now);
        owners.get_mut(&key).unwrap().before_write(over, line, now);
    }

    /// What `put_back` would write when `plugin` stops while `up` is up
    fn target(owners: &Owners, plugin: &str, up: Option<&Custom>, now: u64) -> Option<Option<Custom>> {
        let key = owner_key(plugin, ME);
        restore_target(owners, &key, ME, &owners[&key], up, now)
    }

    fn leaves(owners: &mut Owners, plugin: &str) {
        let gone = owners.remove(&owner_key(plugin, ME)).unwrap();
        hand_over(owners, ME, &gone);
    }

    /// "a" set `working` over yours, "b" "song" over that, and "a" stopped and set `working` again
    fn a_is_back(mine: Option<&Custom>, working: &Custom) -> Owners {
        let (mut owners, song) = (Owners::new(), c("song", 0));
        writes(&mut owners, "a", mine, working, NOW);
        writes(&mut owners, "b", Some(working), &song, NOW);
        assert_eq!(owners[&owner_key("b", ME)].under.as_ref(), Some(working));
        assert_eq!(target(&owners, "a", Some(&song), NOW), None);
        leaves(&mut owners, "a");
        let b = &owners[&owner_key("b", ME)];
        assert_eq!((b.saved.as_ref(), &b.under), (mine, &None));
        writes(&mut owners, "a", Some(&song), working, NOW);
        owners
    }

    #[test]
    fn a_running_plugins_line_comes_back_from_under_an_inherited_one() {
        let (mine, working, song2) = (c("mine", 0), c("Working", 0), c("song2", 0));
        let mut owners = a_is_back(Some(&mine), &working);
        writes(&mut owners, "b", Some(&working), &song2, NOW);
        let b = &owners[&owner_key("b", ME)];
        assert_eq!((&b.saved, &b.under), (&Some(mine.clone()), &Some(working.clone())));
        // Over its own line, what's below stays
        let mut later = owners.clone();
        writes(&mut later, "b", Some(&song2), &c("song3", 0), NOW);
        assert_eq!(target(&later, "b", Some(&c("song3", 0)), NOW), Some(Some(working.clone())));
        // The other one stopped first
        let mut alone = owners.clone();
        leaves(&mut alone, "a");
        assert_eq!(alone[&owner_key("b", ME)].under, None);
        assert_eq!(target(&alone, "b", Some(&song2), NOW), Some(Some(mine.clone())));

        assert_eq!(target(&owners, "b", Some(&song2), NOW), Some(Some(working.clone())), "not yours over the running one's");
        leaves(&mut owners, "b");
        assert_eq!(owners[&owner_key("a", ME)].saved, Some(mine.clone()));
        assert_eq!(target(&owners, "a", Some(&working), NOW), Some(Some(mine)));
    }

    #[test]
    fn a_status_set_by_hand_over_a_plugins_is_what_comes_back() {
        let (manual, song2) = (c("manual", 0), c("song2", 0));
        let mut owners = a_is_back(Some(&c("mine", 0)), &c("Working", 0));
        writes(&mut owners, "b", Some(&manual), &song2, NOW);
        let b = &owners[&owner_key("b", ME)];
        assert_eq!((&b.saved, &b.under), (&Some(manual.clone()), &None));
        assert_eq!(target(&owners, "b", Some(&song2), NOW), Some(Some(manual)));
    }

    #[test]
    fn a_plugins_line_that_ran_out_below_isnt_put_back() {
        let (mine, working, song2) = (c("mine", 0), c("Working", NOW + 10), c("song2", 0));
        let mut owners = a_is_back(Some(&mine), &working);
        writes(&mut owners, "b", Some(&working), &song2, NOW);
        assert_eq!(target(&owners, "b", Some(&song2), NOW), Some(Some(working)));
        assert_eq!(target(&owners, "b", Some(&song2), NOW + 10), Some(Some(mine)));
    }

    #[test]
    fn a_line_below_outlasts_one_that_ran_out_and_was_replaced() {
        let (mine, working, song2, song3) = (c("mine", 0), c("Working", 0), c("song2", NOW + 10), c("song3", 0));
        let mut owners = a_is_back(Some(&mine), &working);
        writes(&mut owners, "b", Some(&working), &song2, NOW);
        writes(&mut owners, "b", None, &song3, NOW + 10);
        let b = &owners[&owner_key("b", ME)];
        assert_eq!((&b.saved, &b.under), (&Some(mine), &Some(working.clone())));
        assert_eq!(target(&owners, "b", Some(&song3), NOW + 10), Some(Some(working)));
    }

    #[test]
    fn a_line_below_comes_back_after_one_that_ran_out_though_you_had_none() {
        let (working, song2) = (c("Working", 0), c("song2", NOW + 10));
        let mut owners = a_is_back(None, &working);
        writes(&mut owners, "b", Some(&working), &song2, NOW);
        assert_eq!(owners[&owner_key("b", ME)].saved, None);
        assert_eq!(target(&owners, "b", None, NOW + 10), Some(Some(working)));
        // The other one stopped first: nothing's left to put up
        leaves(&mut owners, "a");
        assert_eq!(target(&owners, "b", None, NOW + 10), None);
    }

    #[test]
    fn a_line_below_stays_away_after_you_cleared_the_one_over_it() {
        let (working, song2, song3) = (c("Working", 0), c("song2", NOW + 10), c("song3", 0));
        let mut owners = a_is_back(Some(&c("mine", 0)), &working);
        writes(&mut owners, "b", Some(&working), &song2, NOW);
        assert_eq!(target(&owners, "b", None, NOW + 9), None, "cleared by hand");
        writes(&mut owners, "b", None, &song3, NOW + 9);
        let b = &owners[&owner_key("b", ME)];
        assert_eq!((&b.saved, &b.under), (&None, &None));
        assert_eq!(target(&owners, "b", Some(&song3), NOW + 9), Some(None));
    }

    #[test]
    fn a_line_below_is_handed_down_while_its_plugin_runs() {
        let (mine, working, song2, c1) = (c("mine", 0), c("Working", 0), c("song2", 0), c("c1", 0));
        // "c" over "b" over "a", where "b" inherited "a"'s line, and "c" may have too
        for c_inherited in [false, true] {
            let mut owners = a_is_back(Some(&mine), &working);
            if c_inherited {
                owners.entry(owner_key("c", ME)).or_default().written.push_back(working.clone());
            }
            writes(&mut owners, "b", Some(&working), &song2, NOW);
            writes(&mut owners, "c", Some(&song2), &c1, NOW);
            leaves(&mut owners, "b");
            assert_eq!(target(&owners, "c", Some(&c1), NOW), Some(Some(working.clone())), "inherited: {c_inherited}");
        }
        // "c" straight over "a": that "b" stops, which only inherited the line, changes nothing
        let mut owners = a_is_back(Some(&mine), &working);
        writes(&mut owners, "c", Some(&working), &c1, NOW);
        leaves(&mut owners, "b");
        assert_eq!(target(&owners, "c", Some(&c1), NOW), Some(Some(working)));
    }

    #[test]
    fn stopping_one_of_two_plugins_with_the_same_status_leaves_it_up() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let (mine, working) = (c("mine", 0), c("Working", 0));
        let mut owners = Owners::new();
        writes(&mut owners, "a", Some(&mine), &working, NOW);
        writes(&mut owners, "b", Some(&working), &working, NOW);
        *OWNERS.lock().unwrap_or_else(|e| e.into_inner()) = Some(owners);
        let events = known().0;
        keep(ME, events, &status(Some(&working)));

        assert_eq!(put_back("a", ME).unwrap(), json!({ "restored": null, "changed": false }));
        assert_eq!(read(ME).unwrap(), status(Some(&working)), "the other one still wants it");
        let left = load_owners();
        assert_eq!(OWNERS.lock().unwrap_or_else(|e| e.into_inner()).as_ref(), Some(&left));
        assert_eq!(left.len(), 1);
        assert_eq!(left[&owner_key("b", ME)].saved, Some(mine.clone()));
        assert_eq!(target(&left, "b", Some(&working), NOW), Some(Some(mine)));

        *OWNERS.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let _ = std::fs::remove_dir_all(owners_file().parent().and_then(|p| p.parent()).unwrap());
        reset();
    }

    #[test]
    fn owners_noted_by_an_older_evi_are_read() {
        let old = r#"{"b@5":{"written":[{"text":"song","emoji_id":0,"emoji_name":"","expires_at_ms":0}],"saved":{"text":"mine","emoji_id":0,"emoji_name":"","expires_at_ms":0},"until":7}}"#;
        let owners: Owners = serde_json::from_str(old).unwrap();
        let b = &owners[&owner_key("b", ME)];
        assert_eq!((b.written.len(), b.saved.as_ref().unwrap().text.as_str(), b.until, &b.under), (1, "mine", 7, &None));
    }

    #[test]
    fn yours_is_handed_down_a_chain_of_plugins() {
        let (mine, a1, b1, c1) = (c("on holiday", 0), c("a1", 0), c("b1", 0), c("c1", 0));
        let chain = [("a", &mine, &a1), ("b", &a1, &b1), ("c", &b1, &c1)];
        for order in [["a", "b"], ["b", "a"]] {
            let mut owners = Owners::new();
            for (plugin, over, line) in chain {
                owners.entry(owner_key(plugin, ME)).or_default().before_write(Some(over), line, NOW);
            }
            for plugin in order {
                let gone = owners.remove(&owner_key(plugin, ME)).unwrap();
                hand_over(&mut owners, ME, &gone);
            }
            let last = &owners[&owner_key("c", ME)];
            for up in [&a1, &b1, &c1] {
                assert_eq!(last.give_back(Some(up), NOW), Some(Some(mine.clone())), "{order:?}, {} is up", up.text);
            }
        }
    }

    #[test]
    fn a_handover_keeps_the_newest_lines_and_other_owners() {
        let line = |plugin: &str, i: usize| c(&format!("{plugin}{i}"), 0);
        let mine = c("on holiday", 0);
        let (mut a, mut b) = (Owner::default(), Owner::default());
        a.before_write(Some(&mine), &line("a", 0), NOW);
        for i in 1..REMEMBERED {
            a.before_write(Some(&line("a", i - 1)), &line("a", i), NOW);
        }
        let last = line("a", REMEMBERED - 1);
        b.before_write(Some(&last), &line("b", 0), NOW);
        let elsewhere = b.clone();
        for i in 1..REMEMBERED {
            b.before_write(Some(&line("b", i - 1)), &line("b", i), NOW);
        }
        let mut by_hand = Owner::default();
        by_hand.before_write(Some(&c("In a meeting", 0)), &line("d", 0), NOW);
        // The account "15" ends like "5" does
        let mut owners = Owners::from([(owner_key("b", ME), b), (owner_key("b", 15), elsewhere.clone()), (owner_key("d", ME), by_hand.clone())]);
        hand_over(&mut owners, ME, &a);
        let b = &owners[&owner_key("b", ME)];
        assert_eq!((b.written.len(), &b.saved), (REMEMBERED, &Some(mine)));
        assert!(b.wrote(&last) && (1..REMEMBERED).all(|i| b.wrote(&line("b", i))));
        assert_eq!(b.written.back(), Some(&line("b", REMEMBERED - 1)));
        assert_eq!(owners[&owner_key("b", 15)], elsewhere);
        assert_eq!(owners[&owner_key("d", ME)], by_hand, "what you set since is yours");

        // Each wrote over the other: neither's line is taken for yours
        let (mut a, mut b) = (Owner::default(), Owner::default());
        b.before_write(Some(&line("a", 0)), &line("b", 0), NOW);
        a.before_write(None, &line("a", 0), NOW);
        a.before_write(Some(&line("b", 0)), &line("a", 1), NOW);
        let mut owners = Owners::from([(owner_key("b", ME), b)]);
        hand_over(&mut owners, ME, &a);
        assert_eq!(owners[&owner_key("b", ME)].saved, None);
    }

    /// The saver is saving "line 1": what's to be saved, and the `rev` it took
    fn under_way() -> (Saves, u64) {
        let mut s = Saves { want: None, rev: 0, waiting: true, due: None, tries: 0 };
        s.put(want("line 1", 0));
        let rev = s.rev;
        (s, rev)
    }

    fn http(status: Option<u16>, retry_after_ms: Option<u64>) -> Outcome {
        Outcome::of(&Err(Fault::Http(HttpError { status, code: None, retry_after_ms, message: String::new() })))
    }

    const AGAIN: Outcome = Outcome::Retry { after: None };

    #[test]
    fn set_during_a_save_is_saved_next() {
        let ((mut s, tried), now) = (under_way(), Instant::now());
        s.put(want("line 2", 0));
        s.ended(Outcome::Saved, now);
        assert_eq!(after_save(&mut s, tried, Outcome::Saved, now + ECHO), Next::Again(now + SAVE_EVERY));
        assert!(s.waiting && s.want == want("line 2", 0));
        // Its turn came long ago
        let later = now + SAVE_EVERY * 2;
        assert_eq!(after_save(&mut s, tried, Outcome::Saved, later), Next::Again(later));
        assert!(SAVE_EVERY > Duration::from_secs(12), "what Discord allows");
    }

    #[test]
    fn same_text_with_a_new_expiry_is_saved() {
        let ((mut s, tried), now) = (under_way(), Instant::now());
        s.put(want("line 1", NOW + 60_000));
        assert_eq!(after_save(&mut s, tried, Outcome::Saved, now), Next::Again(now));
        assert_eq!(s.want, want("line 1", NOW + 60_000));
    }

    #[test]
    fn transport_429_and_5xx_are_retried() {
        let now = Instant::now();
        for (outcome, wait) in [
            (http(None, None), RETRY_FIRST),
            (http(Some(500), None), RETRY_FIRST),
            (http(Some(503), Some(2_000)), RETRY_FIRST),
            (http(Some(429), None), RETRY_FIRST),
            (http(Some(429), Some(90_000)), Duration::from_secs(90)),
            // Longer than Evi would wait by itself
            (http(Some(429), Some(900_000)), Duration::from_secs(900)),
        ] {
            let (mut s, tried) = under_way();
            assert_eq!(after_save(&mut s, tried, outcome, now), Next::Again(now + wait), "{outcome:?}");
            assert_eq!(s.due, Some(now + wait));
            assert!(s.waiting && s.want == want("line 1", 0));
        }
        // A newer one waits as long, and the waits grow up to a limit
        let (mut s, tried) = under_way();
        s.put(want("line 2", 0));
        for secs in [30, 60, 120, 240, 300, 300] {
            assert_eq!(after_save(&mut s, tried, AGAIN, now), Next::Again(now + Duration::from_secs(secs)));
        }
        s.ended(Outcome::Saved, now);
        assert_eq!(after_save(&mut s, tried, AGAIN, now), Next::Again(now + RETRY_FIRST), "starts over after a save");
    }

    #[test]
    fn refused_or_unknown_layout_is_not_retried() {
        for outcome in [http(Some(400), None), http(Some(401), None), http(Some(403), Some(1_000)), http(Some(404), None), Outcome::of(&Err(Fault::Layout)), Outcome::of(&Err(Fault::Stopped))] {
            let (mut s, tried) = under_way();
            assert_eq!(outcome, Outcome::GiveUp);
            assert_eq!(after_save(&mut s, tried, outcome, Instant::now()), Next::Done);
            assert!(!s.waiting && s.want.is_none());
        }
    }

    #[test]
    fn newer_status_survives_a_refused_save() {
        let ((mut s, tried), now) = (under_way(), Instant::now());
        s.put(want("line 2", 0));
        assert_eq!(after_save(&mut s, tried, Outcome::GiveUp, now), Next::Again(now));
        assert!(s.waiting && s.want == want("line 2", 0));
    }

    #[test]
    fn clear_during_a_save_ends_it() {
        for outcome in [Outcome::Saved, AGAIN, Outcome::GiveUp] {
            let (mut s, tried) = under_way();
            s.put(None);
            assert_eq!(after_save(&mut s, tried, outcome, Instant::now()), Next::Done);
            assert!(!s.waiting && s.want.is_none() && s.due.is_none());
        }
    }

    #[test]
    fn account_change_or_expiry_drops_it() {
        let after = |shown, now_ms| {
            let (mut s, tried) = under_way();
            s.put(want("line 2", NOW + 1_000));
            s.drop_stale(shown, now_ms);
            let next = after_save(&mut s, tried, AGAIN, Instant::now());
            (next == Next::Done, s.want.is_none(), s.waiting)
        };
        assert_eq!(after(Some(ME), NOW), (false, false, true));
        assert_eq!(after(None, NOW), (false, false, true), "none shown for a moment");
        assert_eq!(after(Some(ME + 1), NOW), (true, true, false));
        assert_eq!(after(Some(ME), NOW + 1_000), (true, true, false));
    }

    #[test]
    fn finished_save_clears_waiting() {
        let (mut s, tried) = under_way();
        assert_eq!(after_save(&mut s, tried, Outcome::Saved, Instant::now()), Next::Done);
        assert!(!s.waiting && s.want.is_none());
        assert_ne!(s.rev, tried, "dropping it is a change too");
    }

    #[test]
    fn direct_write_drops_the_pending_one() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let tried = {
            let mut s = saves();
            s.put(want("line 1", 0));
            s.rev
        };
        let one = saving();
        // Without Phoenix it isn't sent, and what waited is gone all the same
        assert!(matches!(save_now(ME, &status(None)), Err(Fault::Http(_))));
        drop(one);
        let mut s = saves();
        assert!(s.want.is_none() && s.rev != tried);
        for outcome in [Outcome::Saved, AGAIN] {
            assert_eq!(after_save(&mut s, tried, outcome, Instant::now()), Next::Done, "nor does a save under way bring it back");
        }
        s.reset();
        let now = Instant::now();
        s.ended(Outcome::Saved, now);
        assert_eq!(s.due, Some(now + SAVE_EVERY), "the next save keeps its distance");
        s.reset();
    }

    #[test]
    fn reset_forgets_due() {
        let ((mut s, tried), now) = (under_way(), Instant::now());
        after_save(&mut s, tried, http(Some(429), Some(900_000)), now);
        s.reset();
        assert!(s.want.is_none() && s.due.is_none() && s.rev != tried);
        // The next account's first isn't held up
        s.put(want("line 1", 0));
        assert_eq!(s.next_due(now), now);
        assert_eq!(s.tries, 0);
    }

    #[test]
    fn nothing_starts_with_an_owner_that_never_wrote() {
        let mut o = Owner::default();
        o.before_write(None, &c("line", NOW + 1), NOW);
        assert_eq!(o.saved, None);
        for i in 0..100 {
            o.before_write(Some(&c("line", NOW + 1)), &c(&format!("line {i}"), NOW + 1), NOW);
        }
        assert_eq!(o.written.len(), REMEMBERED);
    }

    #[test]
    fn events_replace_what_was_known() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let s = |custom: &Custom| {
            let mut settings = Vec::new();
            push_bytes(&mut settings, STATUS_FIELD, &status(Some(custom)));
            crate::secret::b64(&settings)
        };
        reset();
        let events = known().0;
        keep(5, events, &status(None));
        seen(&serde_json::to_vec(&json!({ "t": "USER_SETTINGS_PROTO_UPDATE", "d": { "settings": { "proto": s(&c("phone", 0)), "type": 1 }, "partial": true } })).unwrap());
        assert_eq!(read(5).ok().and_then(|b| custom_of(&b)), Some(c("phone", 0)));
        // An answer that was on its way meanwhile is older
        keep(5, events, &status(None));
        assert_eq!(read(5).ok().and_then(|b| custom_of(&b)), Some(c("phone", 0)));
        // Another settings type, and an update about something else
        seen(&serde_json::to_vec(&json!({ "d": { "settings": { "proto": s(&c("no", 0)), "type": 2 } } })).unwrap());
        seen(&serde_json::to_vec(&json!({ "d": { "settings": { "proto": crate::secret::b64(b"\x0a\x02\x08\x02"), "type": 1 } } })).unwrap());
        assert_eq!(read(5).ok().and_then(|b| custom_of(&b)), Some(c("phone", 0)));
        assert!(read(6).is_err(), "not another account's");
        // A new session: it may have changed while there was none (this one is nobody's)
        assert!(crate::plugins::gateway(&mut br#"{"t":"READY","d":{}}"#.to_vec()).is_none());
        assert!(read(5).is_err());
        let events = known().0;
        keep(5, events, &status(None));
        assert!(read(5).is_ok());
        reset();
        assert!(read(5).is_err());
    }
}
