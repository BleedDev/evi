//! Your custom status, set for a plugin and given back afterwards.
//!
//! Discord keeps it in your synced settings (`/users/@me/settings-proto/1`, protobuf): field 11 is
//! everything about your status, and its field 2 is the custom one. A write replaces the whole of
//! field 11, so the rest of it (online, do not disturb, what's shown of games) goes back byte for
//! byte as Discord last sent it.
//!
//! What your own status was before a plugin's first write is kept on disk per plugin and account, so
//! it comes back when the plugin lets go, stops, or starts again after Discord closed mid-song.
use super::rest;
use crate::plugins::services::rest::Request;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::{mpsc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const STATUS_FIELD: u32 = 11;
const CUSTOM_FIELD: u32 = 2;
/// How long Discord's last answer is trusted without an event saying otherwise
const FRESH: Duration = Duration::from_secs(60);
/// How many of a plugin's last texts are known as its own
const REMEMBERED: usize = 32;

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
}

impl Owner {
    fn wrote(&self, c: &Custom) -> bool {
        self.written.iter().any(|w| w.same(c))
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

fn owners_file() -> PathBuf {
    crate::data::dir().join("phoenix-data").join("custom-status.json")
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

const UNKNOWN_LAYOUT: &str = "this Discord version stores your status differently; nothing was changed";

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

fn known() -> std::sync::MutexGuard<'static, (u64, Option<Known>)> {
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

const PATH: &str = "/users/@me/settings-proto/1";
const ANSWER_WITHIN: Duration = Duration::from_secs(15);

/// Reads your settings from Discord, or changes them to what's in `change`: Discord's answer
fn ask(account: u64, change: Option<Value>) -> Result<Value, String> {
    // The request is made by the client of the account shown
    if crate::discord::confirmed() != Some(account) {
        return Err("you switched accounts".into());
    }
    let (tx, rx) = mpsc::sync_channel(1);
    let request = Request {
        method: if change.is_some() { "PATCH" } else { "GET" },
        path: PATH.into(),
        query: Vec::new(),
        body: change.map(|c| c.to_string().into_bytes()),
        reason: None,
    };
    rest::start(request, Box::new(move |answer| drop(tx.send(answer)))).map_err(|_| "Phoenix can't ask Discord now, nothing was sent")?;
    let answer = rx.recv_timeout(ANSWER_WITHIN).map_err(|_| "Discord didn't answer in time")??;
    let body: Value = serde_json::from_slice(&answer.body).unwrap_or_default();
    if (200..300).contains(&answer.status) {
        return Ok(body);
    }
    let retry = body["retry_after"].as_f64().map_or(String::new(), |s| format!(" (retry_after_ms={})", (s * 1000.0).ceil()));
    Err(format!("HTTP {}: {}{retry}", answer.status, body["message"].as_str().unwrap_or("Discord refused")))
}

fn read(account: u64) -> Result<Vec<u8>, String> {
    let events = {
        let k = known();
        if let Some(known) = k.1.as_ref().filter(|k| k.account == account && k.at.elapsed() < FRESH) {
            return Ok(known.status.clone());
        }
        k.0
    };
    let status = status_in(&ask(account, None)?).ok_or(UNKNOWN_LAYOUT)?;
    keep(account, events, &status);
    Ok(status)
}

fn write(account: u64, status: &[u8]) -> Result<(), String> {
    let mut settings = Vec::with_capacity(status.len() + 4);
    push_bytes(&mut settings, STATUS_FIELD, status);
    let events = known().0;
    match ask(account, Some(json!({ "settings": crate::secret::b64(&settings) }))) {
        Ok(answer) => {
            match status_in(&answer).filter(|s| !s.is_empty()) {
                Some(now) => keep(account, events, &now),
                None => known().1 = None,
            }
            Ok(())
        }
        Err(e) => {
            // It may or may not have arrived
            known().1 = None;
            Err(e)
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
    let events = known().0;
    let done = change()?;
    let told = (0..60).any(|_| {
        std::thread::sleep(Duration::from_millis(50));
        known().0 != events
    });
    if !told {
        reset();
    }
    Ok(done)
}

/// Another account, or none
pub(crate) fn reset() {
    let mut k = known();
    k.0 += 1;
    k.1 = None;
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

/// Puts a plugin's status up, after noting what was there
pub(crate) fn set(plugin: &str, account: u64, next: Custom, alive: impl Fn() -> bool) -> Result<Value, String> {
    let mut guard = OWNERS.lock().unwrap_or_else(|e| e.into_inner());
    let owners = guard.get_or_insert_with(load_owners);
    let status = read(account)?;
    let now = unix_ms();
    let current = custom_of(&status).ok_or(UNKNOWN_LAYOUT)?.live(now);
    let bytes = with_custom(&status, Some(&next), now).ok_or(UNKNOWN_LAYOUT)?;
    // Its plugin was turned off or the account changed while Discord answered
    if !alive() {
        return Err("the plugin stopped".into());
    }
    let owner = owners.entry(owner_key(plugin, account)).or_default();
    owner.before_write(current.as_ref(), &next, now);
    let saved = owner.saved.clone();
    save_owners(owners)?;
    write(account, &bytes)?;
    Ok(json!({ "saved": shown(saved.as_ref()) }))
}

/// Takes the custom status away, whoever set it
pub(crate) fn clear(plugin: &str, account: u64) -> Result<Value, String> {
    let mut guard = OWNERS.lock().unwrap_or_else(|e| e.into_inner());
    let owners = guard.get_or_insert_with(load_owners);
    let status = read(account)?;
    if !custom_of(&status).ok_or(UNKNOWN_LAYOUT)?.is_empty() {
        write(account, &with_custom(&status, None, unix_ms()).ok_or(UNKNOWN_LAYOUT)?)?;
    }
    owners.remove(&owner_key(plugin, account));
    let _ = save_owners(owners);
    Ok(json!({ "restored": Value::Null }))
}

/// Gives your own status back, unless what's up is yours already. Free when the plugin set nothing.
pub(crate) fn restore(plugin: &str, account: u64) -> Result<Value, String> {
    let mut guard = OWNERS.lock().unwrap_or_else(|e| e.into_inner());
    let owners = guard.get_or_insert_with(load_owners);
    let key = owner_key(plugin, account);
    let Some(owner) = owners.get(&key) else {
        return Ok(json!({ "restored": Value::Null, "changed": false }));
    };
    let status = read(account)?;
    let now = unix_ms();
    let current = custom_of(&status).ok_or(UNKNOWN_LAYOUT)?.live(now);
    let back = owner.give_back(current.as_ref(), now);
    if let Some(custom) = &back {
        write(account, &with_custom(&status, custom.as_ref(), now).ok_or(UNKNOWN_LAYOUT)?)?;
    }
    owners.remove(&key);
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
            match restore(&plugin, account) {
                Ok(_) => return,
                Err(e) => {
                    crate::log(&format!("custom_status: {plugin}'s status isn't back yet: {e}"));
                    std::thread::sleep(Duration::from_secs(5));
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000_000;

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
        reset();
        assert!(read(5).is_err());
    }
}
