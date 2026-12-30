//! Who you are and which server each channel is in, from the gateway, for plugins' `me` and `here`.
//!
//! Phoenix can be signed in to several accounts at once: each has its own gateway session and READY.
//! `me` is the account Phoenix is showing (whose user panel it draws, pages.rs, matched against each
//! READY's user), or None while that's unclear.
//!
//! Phoenix's READY sends servers "lazy", without their channels (it keeps those in its own cache), so
//! the server of a channel is learned from what does name both: READY's `channel_updates` (channels
//! with news since Phoenix's cache) and every message, typing, reaction, voice and channel event.
//!
//! The gateway thread only copies the events this reads and hands them over; they're parsed on a
//! thread of their own, so Phoenix never waits on a READY being read.

use std::collections::HashMap;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, OnceLock, RwLock, RwLockReadGuard, TryLockError};

use serde::Deserialize;

use crate::log;

pub(crate) mod friends;
pub(crate) mod people;

struct User {
    id: String,
    /// Which READY named it (READY_SEQ), to find its gateway session's channel (inject.rs)
    seq: u64,
    /// Its username and display name, to tell which account Phoenix shows (never logged)
    names: Vec<String>,
    avatar: Option<String>,
}

#[derive(Default)]
struct State {
    /// Every signed-in account, in the order their READYs came
    users: Vec<User>,
    online: Option<std::collections::HashSet<u64>>,
    /// Channel (and thread) id -> its server's id
    guild_of: HashMap<u64, u64>,
    /// A 1:1 DM's channel id -> the person it's with
    dm_user: HashMap<u64, u64>,
    group_dms: std::collections::HashSet<u64>,
    /// Every account's servers, those no channel has been heard of in too
    servers: std::collections::HashSet<u64>,
}

static STATE: RwLock<Option<State>> = RwLock::new(None);

/// STATE to read, also after a panic under its lock (as `crate::lock`)
fn state() -> RwLockReadGuard<'static, Option<State>> {
    STATE.read().unwrap_or_else(|e| e.into_inner())
}

/// The same without waiting: None only while it's being written
fn try_state() -> Option<RwLockReadGuard<'static, Option<State>>> {
    try_read(&STATE)
}

/// Reads a lock without waiting (as `crate::try_lock`)
fn try_read<T>(l: &RwLock<T>) -> Option<RwLockReadGuard<'_, T>> {
    match l.try_read() {
        Ok(g) => Some(g),
        Err(TryLockError::Poisoned(e)) => Some(e.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

// Renderer callbacks must never wait on READY parsing.
// Updated by the pages worker and the READY worker, never by an inferred `me`.
static SHOWN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn confirmed() -> Option<u64> {
    std::num::NonZeroU64::new(SHOWN.load(std::sync::atomic::Ordering::Acquire)).map(|v| v.get())
}

// The pages worker and READY worker may race each other. An odd revision
// means the writer is publishing a transition. Readers on the UI thread
// simply skip a stale revision, including a quick A -> B -> A switch.
static PANEL_WRITE: Mutex<()> = Mutex::new(());
static REVISION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn revision() -> u64 {
    REVISION.load(std::sync::atomic::Ordering::SeqCst)
}

pub(crate) fn panel_snapshot() -> (u64, Option<u64>) {
    let _guard = PANEL_WRITE.lock().unwrap_or_else(|e| e.into_inner());
    (revision(), confirmed())
}

pub(crate) fn refresh_panel() {
    use std::sync::atomic::Ordering;
    {
        let _guard = PANEL_WRITE.lock().unwrap_or_else(|e| e.into_inner());
        let current = panel_account();
        if current == confirmed() { return; }
        REVISION.fetch_add(1, Ordering::SeqCst);
        crate::native_ui::labels::reset();
        SHOWN.store(current.unwrap_or_default(), Ordering::SeqCst);
        REVISION.fetch_add(1, Ordering::SeqCst);
    }
    crate::plugins::services::panel_changed();
}

static QUEUE: OnceLock<Mutex<Sender<(String, Vec<u8>, u64)>>> = OnceLock::new();
/// READYs so far, counted as each arrives (before Phoenix gets it)
pub static READY_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The number of the READY that last named this account
pub fn ready_seq_of(user: &str) -> Option<u64> {
    state().as_ref()?.users.iter().find(|u| u.id == user).map(|u| u.seq)
}

/// Events naming a channel by `id` (with its `guild_id`)
const CHANNELS: [&str; 5] = ["CHANNEL_CREATE", "CHANNEL_UPDATE", "CHANNEL_DELETE", "THREAD_CREATE", "THREAD_UPDATE"];
/// Events naming a channel by `channel_id` (with its `guild_id`)
const IN_CHANNEL: [&str; 6] = ["MESSAGE_CREATE", "MESSAGE_UPDATE", "MESSAGE_DELETE", "TYPING_START", "MESSAGE_REACTION_ADD", "VOICE_STATE_UPDATE"];

/// The account Phoenix's user panel shows, once its READY came. At startup the crash reporter can
/// name each account in turn: only the panel confirms a switch.
pub(crate) fn panel_account() -> Option<u64> {
    let shown = crate::pages::account();
    let g = state();
    g.as_ref()?.users.iter().any(|u| id(&u.id) == Some(shown)).then_some(shown)
}

/// (id, username, avatar)
pub(crate) fn signed_in() -> Vec<(u64, String, Option<String>)> {
    let g = state();
    g.iter().flat_map(|s| &s.users).filter_map(|u| Some((id(&u.id)?, u.names.first()?.clone(), u.avatar.clone()))).collect()
}

/// Your user id: the account Phoenix shows, once Discord has said
pub fn me() -> Option<String> {
    if let Some(id) = confirmed() { return Some(id.to_string()); }
    let g = state();
    let users = &g.as_ref()?.users;
    match users.len() {
        0 => None,
        1 => Some(users[0].id.clone()),
        _ => {
            let shown = crate::pages::account();
            let found = users.iter().find(|u| id(&u.id) == Some(shown)).map(|u| u.id.clone());
            let mut last = crate::lock(&LAST_ME);
            if let Some(id) = &found {
                *last = Some(id.clone());
            }
            // The panel is covered (settings, a profile page): the account it showed last. Your own
            // badge lists are asked for from there (2026-12-20: none of Evi's badges in them)
            found
                .or_else(|| last.clone().filter(|id| users.iter().any(|u| &u.id == id)))
                .or_else(|| crash_reporter_user().filter(|id| users.iter().any(|u| &u.id == id)))
        }
    }
}

/// The signed-in account when there's just one (never waits)
pub(crate) fn only_account() -> Option<u64> {
    let g = try_state()?;
    match g.as_ref()?.users.as_slice() {
        [one] => id(&one.id),
        _ => None,
    }
}

/// The account Phoenix started on, from its crash reporter's note (crashes/sentry-user: "<pid>
/// <user id> <n>", written for this run): before Evi has read the user panel, Phoenix already asks
/// for your badge list (2026-12-20)
fn crash_reporter_user() -> Option<String> {
    let text = std::fs::read_to_string(crate::sys::crash_reporter_note()?).ok()?;
    let mut parts = text.split_whitespace();
    let pid: u32 = parts.next()?.parse().ok()?;
    let id = parts.next()?;
    (pid == std::process::id() && id.bytes().all(|b| b.is_ascii_digit())).then(|| id.to_string())
}

/// The account `me` last saw on the user panel
static LAST_ME: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// A channel's server, None for a DM or a channel not heard of
pub fn is_guild(id: &str) -> bool {
    let Ok(id) = id.parse::<u64>() else { return false };
    state().as_ref().is_some_and(|s| s.servers.contains(&id) || s.guild_of.values().any(|g| *g == id))
}

/// Every server Evi has heard of, those of your other accounts too
pub(crate) fn servers() -> Vec<u64> {
    let state = state();
    let Some(s) = state.as_ref() else { return vec![] };
    let mut all: Vec<u64> = s.servers.iter().chain(s.guild_of.values()).copied().collect();
    all.sort_unstable();
    all.dedup();
    all
}

/// Every conversation, with one person or a group
pub(crate) fn dms() -> Vec<u64> {
    let state = state();
    state.as_ref().map(|s| s.dm_user.keys().chain(&s.group_dms).copied().collect()).unwrap_or_default()
}

/// Who a 1:1 DM is with, by its channel id
pub fn dm_user(channel: u64) -> Option<u64> {
    state().as_ref()?.dm_user.get(&channel).copied()
}

/// Only use this fallback on a Phoenix `close-dm` menu. Two accounts can
/// have a different conversation with the same recipient.
pub(crate) fn unique_dm(user: u64) -> Option<u64> {
    let state = try_state()?;
    let state = state.as_ref()?;
    let mut ids = state.dm_user.iter().filter_map(|(&id, &u)| (u == user && !state.guild_of.contains_key(&id)).then_some(id));
    let id = ids.next()?;
    ids.next().is_none().then_some(id)
}

pub(crate) fn private_channel(channel: u64, user: Option<u64>) -> bool {
    try_state().is_some_and(|state| state.as_ref().is_some_and(|s| {
        channel != 0 && !s.guild_of.contains_key(&channel) && match user {
            Some(id) => s.dm_user.get(&channel) == Some(&id),
            None => s.group_dms.contains(&channel) || s.dm_user.contains_key(&channel),
        }
    }))
}

/// Whether `user` is someone you have a 1:1 DM with
pub fn is_dm_user(user: u64) -> bool {
    state().as_ref().is_some_and(|s| s.dm_user.values().any(|u| *u == user))
}

pub fn guild_of(channel: &str) -> Option<String> {
    let id: u64 = channel.parse().ok()?;
    state().as_ref()?.guild_of.get(&id).map(|g| g.to_string())
}

/// A gateway message on its way to Phoenix (gateway.rs), with its event name
pub fn seen(event: &str, buf: &[u8]) {
    if !(people::EXTRA.contains(&event) || friends::wants(event) || event == "READY" || event == "GUILD_CREATE" || event == "THREAD_LIST_SYNC" || CHANNELS.contains(&event) || IN_CHANNEL.contains(&event)) {
        return;
    }
    let seq = if event == "READY" { READY_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1 } else { 0 };
    let q = QUEUE.get_or_init(|| {
        let (tx, rx) = channel::<(String, Vec<u8>, u64)>();
        std::thread::Builder::new()
            .name("evi discord".into())
            .spawn(move || {
                for (event, buf, seq) in rx {
                    people::read(&event, &buf);
                    if let Err(e) = read(&event, &buf, seq) {
                        log(&format!("plugins: couldn't read {event}: {e}"));
                    }
                }
            })
            .expect("thread");
        Mutex::new(tx)
    });
    let _ = crate::lock(q).send((event.to_string(), buf.to_vec(), seq));
}

#[derive(Deserialize)]
struct Msg<T> {
    d: T,
}

#[derive(Deserialize)]
struct Obj {
    id: String,
}

#[derive(Deserialize)]
struct ReadyUser {
    id: String,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    global_name: Option<String>,
    #[serde(default)]
    avatar: Option<String>,
}

#[derive(Deserialize)]
struct Ready {
    user: ReadyUser,
    #[serde(default)]
    guilds: Vec<Guild>,
    #[serde(default)]
    private_channels: Vec<Channel>,
}

#[derive(Deserialize)]
struct Guild {
    id: String,
    #[serde(default)]
    channels: Vec<Obj>,
    #[serde(default)]
    threads: Vec<Obj>,
    /// Lazy servers (Phoenix's READY): channels with news since the client's cache
    #[serde(default)]
    channel_updates: Vec<Obj>,
}

#[derive(Deserialize)]
struct Channel {
    id: String,
    #[serde(default)]
    guild_id: Option<String>,
    #[serde(default, rename = "type")]
    kind: Option<u64>,
    /// Who a DM is with: ids (Phoenix's READY) or users (channel events)
    #[serde(default)]
    recipient_ids: Option<Vec<String>>,
    #[serde(default)]
    recipients: Option<Vec<Obj>>,
}

impl Channel {
    /// (channel, the person) for a 1:1 DM
    fn dm(&self) -> Option<(u64, u64)> {
        if self.kind != Some(1) {
            return None;
        }
        let user = match (&self.recipient_ids, &self.recipients) {
            (Some(ids), Some(us)) if ids.len() == 1 && us.len() == 1 && ids[0] == us[0].id => id(&ids[0]),
            (Some(ids), None) if ids.len() == 1 => id(&ids[0]),
            (None, Some(us)) if us.len() == 1 => id(&us[0].id),
            _ => None,
        };
        Some((id(&self.id)?, user?))
    }
}

#[derive(Deserialize)]
struct InChannel {
    #[serde(default)]
    channel_id: Option<String>,
    #[serde(default)]
    guild_id: Option<String>,
}

#[derive(Deserialize, Default)]
struct Logout {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    user: Option<Obj>,
}

#[derive(Deserialize)]
struct ThreadSync {
    guild_id: String,
    #[serde(default)]
    threads: Vec<Obj>,
}

pub(crate) fn id(s: &str) -> Option<u64> {
    if s.starts_with('0') || s.len() > 20 || !s.bytes().all(|b| b.is_ascii_digit()) { return None; }
    s.parse().ok()
}

/// Optional corroboration for an already rendered channel. Never wait for a
/// READY parse on the UI thread or expose an unobserved channel this way.
pub(crate) fn known_guild(channel: u64) -> Option<u64> {
    try_state()?.as_ref()?.guild_of.get(&channel).copied()
}

fn add_guild(map: &mut HashMap<u64, u64>, g: &Guild) -> usize {
    let Some(gid) = id(&g.id) else { return 0 };
    let mut n = 0;
    for c in g.channels.iter().chain(&g.threads).chain(&g.channel_updates) {
        if let Some(cid) = id(&c.id) {
            map.insert(cid, gid);
            n += 1;
        }
    }
    n
}

fn with(f: impl FnOnce(&mut State)) {
    let mut g = STATE.write().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(State::default))
}

fn pair(channel: Option<&str>, guild: Option<&str>) {
    if let (Some(cid), Some(gid)) = (channel.and_then(id), guild.and_then(id)) {
        with(|s| {
            s.guild_of.insert(cid, gid);
        });
    }
}

fn read(event: &str, buf: &[u8], seq: u64) -> Result<(), String> {
    let e = |e: serde_json::Error| e.to_string();
    match event {
        "LOGOUT" => {
            let uid = serde_json::from_slice::<Msg<Logout>>(buf)
                .ok()
                .and_then(|m| m.d.user_id.or_else(|| m.d.user.map(|u| u.id)));
            with(|s| {
                if let Some(ref uid) = uid {
                    s.users.retain(|x| &x.id != uid);
                } else {
                    s.users.clear();
                }
                s.online = None;
                if s.users.is_empty() {
                    s.guild_of.clear();
                    s.dm_user.clear();
                    s.group_dms.clear();
                    s.servers.clear();
                }
            });
            {
                let mut last = crate::lock(&LAST_ME);
                if uid.is_none() || *last == uid {
                    *last = None;
                }
            }
            refresh_panel();
        }
        "READY" => {
            let r: Msg<Ready> = serde_json::from_slice(buf).map_err(e)?;
            let u = r.d.user;
            let avatar = u.avatar;
            let names = [u.username, u.global_name].into_iter().flatten().collect();
            let mut channels = 0;
            let mut accounts = 0;
            with(|s| {
                for g in &r.d.guilds {
                    channels += add_guild(&mut s.guild_of, g);
                    s.servers.extend(id(&g.id));
                }
                for (c, u) in r.d.private_channels.iter().filter_map(Channel::dm) {
                    s.dm_user.insert(c, u);
                }
                s.group_dms.extend(r.d.private_channels.iter().filter(|c| c.kind == Some(3) && c.guild_id.is_none()).filter_map(|c| id(&c.id)));
                // A reconnect's READY replaces its own account's; another account's is added
                s.online = None;
                s.users.retain(|x| x.id != u.id);
                s.users.push(User { id: u.id, seq, names, avatar });
                accounts = s.users.len();
            });
            refresh_panel();
            let dms = r.d.private_channels.iter().filter_map(Channel::dm).count();
            log(&format!("plugins: READY for account {accounts}: {channels} channels in {} servers, {dms} of {} DMs with one person", r.d.guilds.len(), r.d.private_channels.len()));
        }
        _ if friends::EVENTS.contains(&event) => friends::read(event, buf)?,
        "GUILD_CREATE" => {
            let g: Msg<Guild> = serde_json::from_slice(buf).map_err(e)?;
            with(|s| {
                add_guild(&mut s.guild_of, &g.d);
                s.servers.extend(id(&g.d.id));
            });
        }
        "THREAD_LIST_SYNC" => {
            let t: Msg<ThreadSync> = serde_json::from_slice(buf).map_err(e)?;
            if let Some(gid) = id(&t.d.guild_id) {
                with(|s| {
                    for th in &t.d.threads {
                        if let Some(cid) = id(&th.id) {
                            s.guild_of.insert(cid, gid);
                        }
                    }
                });
            }
        }
        _ if CHANNELS.contains(&event) => {
            let c: Msg<Channel> = serde_json::from_slice(buf).map_err(e)?;
            pair(Some(&c.d.id), c.d.guild_id.as_deref());
            if let Some(ch) = id(&c.d.id) {
                with(|s| {
                    if event == "CHANNEL_DELETE" || c.d.kind.is_some() || c.d.guild_id.is_some() {
                        s.group_dms.remove(&ch);
                    }
                    if event == "CHANNEL_DELETE" {
                        s.dm_user.remove(&ch);
                    } else if c.d.kind == Some(3) && c.d.guild_id.is_none() {
                        s.dm_user.remove(&ch);
                        s.group_dms.insert(ch);
                    } else if let Some((_, user)) = c.d.dm() {
                        s.dm_user.insert(ch, user);
                    } else if c.d.kind.is_some_and(|kind| kind != 1) || c.d.recipient_ids.is_some() || c.d.recipients.is_some() {
                        s.dm_user.remove(&ch);
                    }
                });
            }
        }
        _ if IN_CHANNEL.contains(&event) => {
            let c: Msg<InChannel> = serde_json::from_slice(buf).map_err(e)?;
            pair(c.d.channel_id.as_deref(), c.d.guild_id.as_deref());
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn fixture_id(name: &str) -> Option<u64> {
    let g = state();
    id(&g.as_ref()?.users.iter().find(|u| u.names.iter().any(|n| n == name))?.id)
}

/// For a test that goes by nobody being signed in: no other test signs in while this is held
#[cfg(test)]
pub(crate) fn fixture_alone() -> std::sync::MutexGuard<'static, ()> {
    let alone = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
    fixture_nobody();
    alone
}

/// Nobody was ever signed in, as other tests expect
#[cfg(test)]
pub(crate) fn fixture_nobody() {
    crate::pages::fixture_panel(None, None);
    *STATE.write().unwrap() = None;
    REVISION.store(0, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(test)]
pub(crate) fn fixture_accounts() {
    crate::pages::fixture_panel(None, None);
    for (name, id) in [("first", 101), ("second", 102)] {
        let ready = serde_json::json!({"t":"READY", "d":{
            "user":{"id":id.to_string(), "username":name},
            "guilds":[{"id":"12","channels":[{"id":"14"},{"id":"16"}]}],
            "private_channels":[{"id":"19","type":1,"recipient_ids":["42"]},{"id":"20","type":3}]
        }});
        read("READY", &serde_json::to_vec(&ready).unwrap(), id).unwrap();
    }
    crate::pages::fixture_panel(Some("first"), Some(("14", false)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_ids_only() {
        for bad in ["", "0", "00", "01", "-2", "+1", " 1", "1 ", "18446744073709551616"] { assert_eq!(id(bad), None); }
        assert_eq!(id("18446744073709551615"), Some(u64::MAX));
    }

    #[test]
    fn ready_and_after() {
        let _guard = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        crate::pages::fixture_panel(None, None);
        let ready = br#"{"t":"READY","s":1,"op":0,"d":{"v":9,"user":{"id":"42","username":"x"},"guilds":[{"id":"7","channels":[{"id":"70","type":0},{"id":"71"}],"threads":[{"id":"72"}]},{"id":"8","lazy":true,"channel_updates":[{"id":"82","last_message_id":"1"}]}],"private_channels":[{"id":"99"},{"id":"97","type":1,"recipient_ids":["501"]},{"id":"96","type":3,"recipient_ids":["1","2"]}]}}"#;
        read("READY", ready, 1).unwrap();
        assert_eq!(me().as_deref(), Some("42"));
        assert_eq!(guild_of("71").as_deref(), Some("7"));
        assert_eq!(guild_of("72").as_deref(), Some("7"));
        assert_eq!(guild_of("82").as_deref(), Some("8"));
        assert_eq!(guild_of("99"), None);
        assert_eq!(dm_user(97), Some(501));
        assert_eq!(dm_user(96), None);
        assert!(private_channel(96, None));
        assert!(!private_channel(96, Some(501)));
        assert!(!private_channel(71, None));
        assert_eq!(unique_dm(501), Some(97));
        read("CHANNEL_CREATE", br#"{"d":{"id":"95","type":1,"recipient_ids":["501"]}}"#, 0).unwrap();
        assert_eq!(unique_dm(501), None);
        read("CHANNEL_DELETE", br#"{"d":{"id":"95"}}"#, 0).unwrap();
        assert_eq!(unique_dm(501), Some(97));
        read("GUILD_CREATE", br#"{"t":"GUILD_CREATE","d":{"id":"8","channels":[{"id":"80"}]}}"#, 0).unwrap();
        assert_eq!(guild_of("80").as_deref(), Some("8"));
        read("THREAD_CREATE", br#"{"t":"THREAD_CREATE","d":{"id":"81","guild_id":"8","parent_id":"80"}}"#, 0).unwrap();
        assert_eq!(guild_of("81").as_deref(), Some("8"));
        read("CHANNEL_CREATE", br#"{"t":"CHANNEL_CREATE","d":{"id":"98","type":1,"recipients":[{"id":"500"}]}}"#, 0).unwrap();
        assert_eq!(guild_of("98"), None);
        assert_eq!(dm_user(98), Some(500));
        assert!(is_dm_user(500));
        read("CHANNEL_UPDATE", br#"{"d":{"id":"98","type":1}}"#, 0).unwrap();
        assert_eq!(dm_user(98), Some(500));
        read("CHANNEL_UPDATE", br#"{"d":{"id":"98","type":1,"recipient_ids":["500","501"]}}"#, 0).unwrap();
        assert_eq!(dm_user(98), None);
        read("CHANNEL_DELETE", br#"{"d":{"id":"97"}}"#, 0).unwrap();
        assert_eq!(dm_user(97), None);
        read("THREAD_LIST_SYNC", br#"{"t":"THREAD_LIST_SYNC","d":{"guild_id":"7","threads":[{"id":"73"}]}}"#, 0).unwrap();
        assert_eq!(guild_of("73").as_deref(), Some("7"));
        // A message names its channel and server; a forward's reference to another channel doesn't count
        read("MESSAGE_CREATE", br#"{"t":"MESSAGE_CREATE","d":{"id":"5","channel_id":"90","guild_id":"9","message_reference":{"channel_id":"91","guild_id":"6"},"content":"\"guild_id\":\"1\""}}"#, 0).unwrap();
        assert_eq!(guild_of("90").as_deref(), Some("9"));
        assert_eq!(guild_of("91"), None);
        // Every server is known, one Phoenix sent no channels for too
        read("GUILD_CREATE", br#"{"d":{"id":"6"}}"#, 0).unwrap();
        assert_eq!(servers(), [6, 7, 8, 9]);
        assert!(is_guild("6") && !is_guild("5"));
        assert_eq!(dms(), [96]);
        // A second account: both kept, so `me` asks which one Phoenix shows
        read("READY", br#"{"t":"READY","d":{"user":{"id":"43","username":"y"},"guilds":[]}}"#, 2).unwrap();
        assert_eq!(STATE.read().unwrap().as_ref().unwrap().users.len(), 2);
        assert_eq!(guild_of("71").as_deref(), Some("7"));
        // Logging out a specific account removes only that account; bare LOGOUT clears all
        read("LOGOUT", br#"{"t":"LOGOUT","d":{"user_id":"43"}}"#, 0).unwrap();
        assert_eq!(STATE.read().unwrap().as_ref().unwrap().users.len(), 1);
        assert_eq!(me().as_deref(), Some("42"));
        read("LOGOUT", br#"{"t":"LOGOUT","d":{}}"#, 0).unwrap();
        assert!(STATE.read().unwrap().as_ref().unwrap().users.is_empty());
        assert_eq!(me(), None);
        assert_eq!(confirmed(), None);
    }
}
