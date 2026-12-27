//! Bounded, account-scoped in-memory store updated from live Discord gateway events.
//!
//! Overlays volatile and recently updated entities on top of `cache.sqlite`, records tombstones
//! for live deletions so stale SQLite rows are never resurrected, and emits coalesced
//! `(StoreDomain, Vec<u64>, bool /* reset */)` deltas for `Resource::StoreSubscribe` fan-out.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::sync::{LazyLock, Mutex, RwLock};
use std::time::Instant;

use evi_plugin::extensions::stores::{
    Activity, ChannelSummary, ClientStatus, CustomStatus, DraftState, GuildSummary, MemberSummary,
    Presence, QuestSummary, ReadState, Relationship, Session, StoreDomain, UserGuildSetting,
    UserSettings, UserSummary, VoiceState,
};
use serde_json::Value;

use super::own_voice::{self, Choice, Own};
use super::{
    merge_channel, merge_guild, merge_member, merge_quest, merge_read_state, merge_relationship,
    merge_user, merge_user_settings, opt_str, parse_activities, parse_channel, parse_client_status,
    parse_guild, parse_member, parse_presence, parse_quest, parse_read_state, parse_relationship,
    parse_session, parse_snowflake, parse_user, parse_user_guild_setting, parse_user_settings,
    parse_voice_state,
};

const MAX_USERS: usize = 8_192;
const MAX_GUILDS: usize = 512;
const MAX_CHANNELS: usize = 16_384;
const MAX_MEMBERS: usize = 16_384;
const MAX_READ_STATES: usize = 16_384;
const MAX_RELATIONSHIPS: usize = 4_096;
const MAX_PRESENCES: usize = 4_096;
const MAX_SESSIONS: usize = 32;
const MAX_USER_GUILD_SETTINGS: usize = 512;
const MAX_VOICE_STATES: usize = 2_048;
const MAX_QUESTS: usize = 128;
const MAX_DRAFTS: usize = 512;
const MAX_TOMBSTONES: usize = 4_096;
const MAX_DELTA_IDS: usize = 256;

const ALL_DOMAINS: [StoreDomain; 14] = [
    StoreDomain::Users,
    StoreDomain::Guilds,
    StoreDomain::Channels,
    StoreDomain::Members,
    StoreDomain::ReadStates,
    StoreDomain::Relationships,
    StoreDomain::Presences,
    StoreDomain::UserSettings,
    StoreDomain::UserGuildSettings,
    StoreDomain::Activities,
    StoreDomain::Quests,
    StoreDomain::Sessions,
    StoreDomain::VoiceStates,
    StoreDomain::Drafts,
];

/// Fixed-capacity map with deterministic FIFO eviction.
pub(super) struct BoundedMap<K, V> {
    entries: HashMap<K, V>,
    order: VecDeque<K>,
    cap: usize,
}

impl<K: Eq + Hash + Clone, V> BoundedMap<K, V> {
    fn new(cap: usize) -> Self {
        Self { entries: HashMap::new(), order: VecDeque::new(), cap }
    }

    fn get(&self, key: &K) -> Option<&V> {
        self.entries.get(key)
    }

    fn insert(&mut self, key: K, value: V) {
        if self.entries.contains_key(&key) {
            self.entries.insert(key, value);
            return;
        }
        while self.entries.len() >= self.cap {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.entries.remove(&oldest);
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, value);
        if self.order.len() > self.cap.saturating_mul(2).max(16) {
            let entries = &self.entries;
            self.order.retain(|k| entries.contains_key(k));
        }
    }

    fn remove(&mut self, key: &K) -> Option<V> {
        self.entries.remove(key)
    }

    fn retain(&mut self, mut keep: impl FnMut(&K, &mut V) -> bool) {
        self.entries.retain(|k, v| keep(k, v));
        let entries = &self.entries;
        self.order.retain(|k| entries.contains_key(k));
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    pub(super) fn values(&self) -> impl Iterator<Item = &V> {
        self.entries.values()
    }
}

/// Fixed-capacity set with FIFO eviction for live deletion tombstones.
pub(super) struct BoundedSet<K> {
    items: HashSet<K>,
    order: VecDeque<K>,
    cap: usize,
}

impl<K: Eq + Hash + Clone> BoundedSet<K> {
    fn new(cap: usize) -> Self {
        Self { items: HashSet::new(), order: VecDeque::new(), cap }
    }

    pub(super) fn contains(&self, key: &K) -> bool {
        self.items.contains(key)
    }

    fn insert(&mut self, key: K) {
        if self.items.contains(&key) {
            return;
        }
        while self.items.len() >= self.cap {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.items.remove(&oldest);
        }
        self.order.push_back(key.clone());
        self.items.insert(key);
    }

    fn remove(&mut self, key: &K) {
        self.items.remove(key);
    }

    fn clear(&mut self) {
        self.items.clear();
        self.order.clear();
    }
}

pub(super) struct LiveStore {
    pub(super) account: Option<u64>,
    /// Running plugins that use the store. At 0 nothing is parsed or kept.
    used_by: usize,
    users: BoundedMap<u64, UserSummary>,
    guilds: BoundedMap<u64, GuildSummary>,
    channels: BoundedMap<u64, ChannelSummary>,
    members: BoundedMap<(u64, u64), MemberSummary>,
    read_states: BoundedMap<u64, ReadState>,
    relationships: BoundedMap<u64, Relationship>,
    presences: BoundedMap<u64, Presence>,
    sessions: Vec<Session>,
    user_settings: Option<UserSettings>,
    user_guild_settings: BoundedMap<u64, UserGuildSetting>,
    voice_states: BoundedMap<u64, VoiceState>,
    quests: BoundedMap<String, QuestSummary>,
    drafts: BoundedMap<u64, DraftState>,
    deleted_guilds: BoundedSet<u64>,
    deleted_channels: BoundedSet<u64>,
    deleted_relationships: BoundedSet<u64>,
    deleted_members: BoundedSet<(u64, u64)>,
}

impl Default for LiveStore {
    fn default() -> Self {
        Self {
            account: None,
            used_by: 0,
            users: BoundedMap::new(MAX_USERS),
            guilds: BoundedMap::new(MAX_GUILDS),
            channels: BoundedMap::new(MAX_CHANNELS),
            members: BoundedMap::new(MAX_MEMBERS),
            read_states: BoundedMap::new(MAX_READ_STATES),
            relationships: BoundedMap::new(MAX_RELATIONSHIPS),
            presences: BoundedMap::new(MAX_PRESENCES),
            sessions: Vec::new(),
            user_settings: None,
            user_guild_settings: BoundedMap::new(MAX_USER_GUILD_SETTINGS),
            voice_states: BoundedMap::new(MAX_VOICE_STATES),
            quests: BoundedMap::new(MAX_QUESTS),
            drafts: BoundedMap::new(MAX_DRAFTS),
            deleted_guilds: BoundedSet::new(MAX_TOMBSTONES),
            deleted_channels: BoundedSet::new(MAX_TOMBSTONES),
            deleted_relationships: BoundedSet::new(MAX_TOMBSTONES),
            deleted_members: BoundedSet::new(MAX_TOMBSTONES),
        }
    }
}

/// The store of the account Phoenix shows.
static LIVE: LazyLock<RwLock<LiveStore>> = LazyLock::new(Default::default);
/// Locked before `LIVE`.
static ACCOUNTS: LazyLock<Mutex<Accounts>> = LazyLock::new(Default::default);

const MAX_BACKGROUND: usize = 4;

/// Gateway events don't name their account, but each account has a connection of its own and only
/// `READY` says whose it is.
#[derive(Default)]
struct Accounts {
    connections: HashMap<usize, u64>,
    background: HashMap<u64, LiveStore>,
    /// Your own voice states, read whether or not a plugin uses the store: Discord doesn't repeat
    /// them for one that starts after you joined
    own_voice: Own,
    /// Accounts whose own status is Do Not Disturb, read whether or not a plugin uses the store
    do_not_disturb: HashSet<u64>,
}

#[derive(serde::Deserialize)]
struct ReadyFrame {
    d: ReadyBody,
}

#[derive(serde::Deserialize)]
struct ReadyBody {
    user: ReadyUser,
    session_id: Option<String>,
    sessions: Option<Vec<OwnSession>>,
}

#[derive(serde::Deserialize)]
struct SessionsFrame {
    d: Vec<OwnSession>,
}

#[derive(serde::Deserialize)]
struct OwnSession {
    session_id: Option<String>,
    status: Option<String>,
}

#[derive(serde::Deserialize)]
struct ReadyUser {
    id: String,
}

fn ready_account(bytes: &[u8]) -> Option<(u64, ReadyBody)> {
    let ready = serde_json::from_slice::<ReadyFrame>(bytes).ok()?.d;
    Some((ready.user.id.parse().ok().filter(|&id| id != 0)?, ready))
}

fn logged_out(bytes: &[u8]) -> Option<u64> {
    let frame: Value = serde_json::from_slice(bytes).ok()?;
    frame.pointer("/d/user_id").or_else(|| frame.pointer("/d/user/id")).and_then(parse_snowflake)
}

impl Accounts {
    fn signed_in(&mut self, connection: usize, account: u64, session: Option<String>) {
        self.connections.retain(|_, a| *a != account);
        self.connections.insert(connection, account);
        own_voice::asked(|asked| self.own_voice.signed_in(account, session, asked, Instant::now()));
    }

    /// Your own join or leave, when that's what this `VOICE_STATE_UPDATE` is
    fn note_own_voice(&mut self, connection: usize, bytes: &[u8]) -> Option<Choice> {
        let named = |id: String| bytes.windows(id.len()).any(|w| w == id.as_bytes());
        if !self.connections.values().any(|a| named(a.to_string())) {
            return None;
        }
        let frame: Value = serde_json::from_slice(bytes).ok()?;
        let d = frame.get("d")?;
        let state = parse_voice_state(d, None)?;
        // Another account in the same server hears of it too, but not where you went from there
        if self.connections.get(&connection).is_some_and(|a| *a != state.user_id) {
            return None;
        }
        own_voice::asked(|asked| self.own_voice.update(state, d["session_id"].as_str(), asked, Instant::now()))
    }

    fn give_own_voice(&self, store: &mut LiveStore) {
        if let Some(own) = store.account.and_then(|a| self.own_voice.state(a)) {
            store.voice_states.insert(own.user_id, own.clone());
        }
    }

    fn is_anothers(&self, connection: usize, shown: Option<u64>) -> bool {
        self.connections.get(&connection).is_some_and(|account| Some(*account) != shown)
    }

    /// Everyone's when the logout doesn't say whose it is
    fn forget(&mut self, account: Option<u64>) {
        self.background.retain(|a, _| account.is_some_and(|out| *a != out));
        self.connections.retain(|_, a| account.is_some_and(|out| *a != out));
        self.own_voice.retain(|a| account.is_some_and(|out| a != out));
        self.do_not_disturb.retain(|a| account.is_some_and(|out| *a != out));
    }

    fn sessions(&mut self, account: u64, sessions: &[OwnSession]) {
        if sessions.iter().any(|s| s.status.as_deref() == Some("dnd")) {
            self.do_not_disturb.insert(account);
        } else {
            self.do_not_disturb.remove(&account);
        }
    }

    /// Puts `shown`'s store in `live` and keeps the one that was there
    fn show(&mut self, live: &mut LiveStore, shown: Option<u64>) {
        let Some(shown) = shown.filter(|&s| live.account != Some(s)) else { return };
        let mut next = self.background.remove(&shown).unwrap_or_default();
        next.used_by = live.used_by;
        next.account = Some(shown);
        self.give_own_voice(&mut next);
        let before = std::mem::replace(live, next);
        if let Some(account) = before.account.filter(|_| self.background.len() < MAX_BACKGROUND) {
            self.background.insert(account, before);
        }
    }

    fn observe(&mut self, live: &mut LiveStore, connection: usize, event: &str, bytes: &[u8], shown: Option<u64>) -> Vec<(StoreDomain, Vec<u64>, bool)> {
        if event == "READY" {
            if let Some((account, ready)) = ready_account(bytes) {
                self.signed_in(connection, account, ready.session_id);
                self.sessions(account, &ready.sessions.unwrap_or_default());
                crate::log(&format!("stores: accounts with a connection of their own: {}", self.connections.len()));
            }
        }
        if event == "LOGOUT" {
            self.forget(logged_out(bytes));
        }
        if event == "SESSIONS_REPLACE" {
            if let Ok(SessionsFrame { d }) = serde_json::from_slice(bytes) {
                // A resumed connection isn't known, but its session is the one it had
                let its = |s: &OwnSession| self.own_voice.with_session(s.session_id.as_deref()?);
                if let Some(account) = self.connections.get(&connection).copied().or_else(|| d.iter().find_map(its)) {
                    self.sessions(account, &d);
                }
            }
        }
        if live.used_by == 0 {
            return Vec::new();
        }
        self.show(live, shown);
        let account = self.connections.get(&connection).copied();
        let Some(other) = account.filter(|&a| live.account.is_some_and(|l| l != a)) else {
            return live.observe_event(event, bytes, shown);
        };
        if self.background.len() < MAX_BACKGROUND || self.background.contains_key(&other) {
            self.background.entry(other).or_default().observe_event(event, bytes, Some(other));
        }
        Vec::new()
    }
}

pub(super) fn read_guard() -> Option<std::sync::RwLockReadGuard<'static, LiveStore>> {
    LIVE.read().ok()
}

fn with_accounts<T>(f: impl FnOnce(&mut Accounts, &mut LiveStore) -> T) -> T {
    let mut accounts = ACCOUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let mut live = LIVE.write().unwrap_or_else(|e| e.into_inner());
    f(&mut accounts, &mut live)
}

/// The voice channel you just joined or left yourself on the account shown, when that's what this
/// `VOICE_STATE_UPDATE` is
pub(crate) fn voice_picked(connection: usize, bytes: &[u8]) -> Option<Value> {
    let choice = ACCOUNTS.lock().unwrap_or_else(|e| e.into_inner()).note_own_voice(connection, bytes)?;
    let shown = crate::discord::me().and_then(|me| crate::discord::id(&me));
    (shown == Some(choice.account)).then(|| choice.data())
}

/// The voice channel `account` is in from this Phoenix
pub(crate) fn own_channel(account: u64) -> Option<u64> {
    ACCOUNTS.lock().unwrap_or_else(|e| e.into_inner()).own_voice.channel(account)
}

/// Whether `account` was taken out of `channel` here within the last few minutes, by a moderator or a
/// lost connection, and you've picked nothing since
pub(crate) fn just_in(account: u64, channel: u64) -> bool {
    ACCOUNTS.lock().unwrap_or_else(|e| e.into_inner()).own_voice.just_in(account, channel, Instant::now())
}

/// Whether this account's own status is Do Not Disturb
pub(crate) fn do_not_disturb(account: u64) -> bool {
    ACCOUNTS.lock().unwrap_or_else(|e| e.into_inner()).do_not_disturb.contains(&account)
}

/// While no account is confirmed the last one's store stays; readers check whose it is.
pub(crate) fn show_account() {
    let shown = crate::discord::confirmed();
    with_accounts(|accounts, live| {
        if live.used_by != 0 {
            accounts.show(live, shown);
        }
    });
}

/// Whether a gateway connection is another account's than the one shown. Not when it's not known.
/// Whether this is one of the accounts signed in here
pub(crate) fn signed_in(user: u64) -> bool {
    ACCOUNTS.lock().unwrap_or_else(|e| e.into_inner()).connections.values().any(|a| *a == user)
}

pub(crate) fn is_anothers(connection: usize) -> bool {
    let shown = crate::discord::confirmed();
    ACCOUNTS.lock().unwrap_or_else(|e| e.into_inner()).is_anothers(connection, shown)
}

/// A plugin uses the store from now on (`host::Uses`).
pub(crate) fn start_use() {
    let shown = crate::discord::confirmed();
    with_accounts(|accounts, live| {
        live.start_use(shown);
        accounts.give_own_voice(live);
    });
}

/// That plugin stopped.
pub(crate) fn end_use() {
    with_accounts(|accounts, live| {
        live.end_use();
        if live.used_by == 0 {
            accounts.background = HashMap::new();
        }
    });
}

/// Observe one raw gateway dispatch frame (`{"t": "...", "d": ...}`) and return coalesced store deltas.
pub(crate) fn observe(connection: usize, event: &str, bytes: &[u8]) -> Vec<(StoreDomain, Vec<u64>, bool)> {
    if !is_tracked_event(event) {
        return Vec::new();
    }
    let shown = crate::discord::confirmed();
    with_accounts(|accounts, live| accounts.observe(live, connection, event, bytes, shown))
}

fn is_tracked_event(event: &str) -> bool {
    matches!(
        event,
        "READY"
            | "READY_SUPPLEMENTAL"
            | "LOGOUT"
            | "PRESENCE_UPDATE"
            | "PRESENCES_REPLACE"
            | "SESSIONS_REPLACE"
            | "MESSAGE_ACK"
            | "CHANNEL_CREATE"
            | "CHANNEL_UPDATE"
            | "CHANNEL_DELETE"
            | "THREAD_CREATE"
            | "THREAD_UPDATE"
            | "THREAD_DELETE"
            | "THREAD_LIST_SYNC"
            | "GUILD_CREATE"
            | "INITIAL_GUILD"
            | "PASSIVE_UPDATE_V2"
            | "GUILD_UPDATE"
            | "GUILD_DELETE"
            | "GUILD_MEMBER_UPDATE"
            | "GUILD_MEMBER_REMOVE"
            | "GUILD_MEMBERS_CHUNK"
            | "GUILD_MEMBER_LIST_UPDATE"
            | "RELATIONSHIP_ADD"
            | "RELATIONSHIP_REMOVE"
            | "USER_UPDATE"
            | "USER_SETTINGS_UPDATE"
            | "USER_GUILD_SETTINGS_UPDATE"
            | "VOICE_STATE_UPDATE"
            | "QUESTS_USER_STATUS_UPDATE"
    )
}

struct DeltaCollector {
    resets: HashSet<StoreDomain>,
    ids: HashMap<StoreDomain, BTreeSet<u64>>,
    touched: Vec<StoreDomain>,
}

impl DeltaCollector {
    fn new() -> Self {
        Self { resets: HashSet::new(), ids: HashMap::new(), touched: Vec::new() }
    }

    fn note_domain(&mut self, domain: StoreDomain) {
        if !self.touched.contains(&domain) {
            self.touched.push(domain);
        }
    }

    fn reset(&mut self, domain: StoreDomain) {
        self.note_domain(domain);
        self.resets.insert(domain);
        self.ids.remove(&domain);
    }

    fn push(&mut self, domain: StoreDomain, id: u64) {
        self.note_domain(domain);
        if self.resets.contains(&domain) {
            return;
        }
        let set = self.ids.entry(domain).or_default();
        if id != 0 {
            set.insert(id);
            if set.len() > MAX_DELTA_IDS {
                self.resets.insert(domain);
                self.ids.remove(&domain);
            }
        }
    }

    fn touch(&mut self, domain: StoreDomain) {
        self.note_domain(domain);
        self.ids.entry(domain).or_default();
    }

    fn finish(mut self) -> Vec<(StoreDomain, Vec<u64>, bool)> {
        self.touched
            .into_iter()
            .map(|domain| {
                if self.resets.contains(&domain) {
                    (domain, Vec::new(), true)
                } else {
                    let ids = self
                        .ids
                        .remove(&domain)
                        .map(|s| s.into_iter().collect())
                        .unwrap_or_default();
                    (domain, ids, false)
                }
            })
            .collect()
    }
}

impl LiveStore {
    /// The first use starts empty: `cache.sqlite` answers for what came before it.
    fn start_use(&mut self, account: Option<u64>) {
        if self.used_by == 0 {
            self.reset_for(account);
        }
        self.used_by += 1;
    }

    /// After the last use the maps are dropped, not cleared, so their memory goes too.
    fn end_use(&mut self) {
        self.used_by = self.used_by.saturating_sub(1);
        if self.used_by == 0 {
            *self = Self::default();
        }
    }

    pub(super) fn reset_for(&mut self, account: Option<u64>) {
        self.clear_all();
        self.account = account;
    }

    fn clear_all(&mut self) {
        self.users.clear();
        self.guilds.clear();
        self.channels.clear();
        self.members.clear();
        self.read_states.clear();
        self.relationships.clear();
        self.presences.clear();
        self.sessions.clear();
        self.user_settings = None;
        self.user_guild_settings.clear();
        self.voice_states.clear();
        self.quests.clear();
        self.drafts.clear();
        self.deleted_guilds.clear();
        self.deleted_channels.clear();
        self.deleted_relationships.clear();
        self.deleted_members.clear();
    }

    pub(super) fn matches_account(&self, account: u64) -> bool {
        self.account.is_none_or(|a| a == account)
    }

    // ---- Readers --------------------------------------------------------------------------------

    pub(super) fn user(&self, id: u64) -> Option<UserSummary> {
        self.users.get(&id).cloned()
    }

    pub(super) fn guild(&self, id: u64) -> Option<GuildSummary> {
        if self.deleted_guilds.contains(&id) {
            return None;
        }
        self.guilds.get(&id).cloned()
    }

    pub(super) fn guilds(&self) -> impl Iterator<Item = &GuildSummary> {
        self.guilds
            .values()
            .filter(|g| !self.deleted_guilds.contains(&g.id))
    }

    pub(super) fn channel(&self, id: u64) -> Option<ChannelSummary> {
        if self.deleted_channels.contains(&id) {
            return None;
        }
        let ch = self.channels.get(&id)?;
        if ch.guild_id.is_some_and(|g| self.deleted_guilds.contains(&g)) {
            return None;
        }
        Some(ch.clone())
    }

    pub(super) fn channels(&self) -> impl Iterator<Item = &ChannelSummary> {
        self.channels.values().filter(|c| {
            !self.deleted_channels.contains(&c.id)
                && !c.guild_id.is_some_and(|g| self.deleted_guilds.contains(&g))
        })
    }

    pub(super) fn member(&self, guild_id: u64, user_id: u64) -> Option<MemberSummary> {
        if self.deleted_guilds.contains(&guild_id)
            || self.deleted_members.contains(&(guild_id, user_id))
        {
            return None;
        }
        self.members.get(&(guild_id, user_id)).cloned()
    }

    pub(super) fn members_in_guild(&self, guild_id: u64) -> Vec<MemberSummary> {
        if self.deleted_guilds.contains(&guild_id) {
            return Vec::new();
        }
        self.members
            .values()
            .filter(|m| {
                m.guild_id == guild_id && !self.deleted_members.contains(&(guild_id, m.user_id))
            })
            .cloned()
            .collect()
    }

    pub(super) fn read_state(&self, channel_id: u64) -> Option<ReadState> {
        if self.deleted_channels.contains(&channel_id) {
            return None;
        }
        self.read_states.get(&channel_id).cloned()
    }

    pub(super) fn read_states(&self) -> impl Iterator<Item = &ReadState> {
        self.read_states
            .values()
            .filter(|r| !self.deleted_channels.contains(&r.channel_id))
    }

    pub(super) fn relationship(&self, user_id: u64) -> Option<Relationship> {
        if self.deleted_relationships.contains(&user_id) {
            return None;
        }
        self.relationships.get(&user_id).cloned()
    }

    pub(super) fn relationships(&self) -> impl Iterator<Item = &Relationship> {
        self.relationships
            .values()
            .filter(|r| !self.deleted_relationships.contains(&r.user_id))
    }

    pub(super) fn presence(&self, user_id: u64) -> Option<Presence> {
        self.presences.get(&user_id).cloned()
    }

    pub(super) fn presences(&self) -> impl Iterator<Item = &Presence> {
        self.presences.values()
    }

    pub(super) fn sessions(&self) -> Vec<Session> {
        self.sessions.clone()
    }

    pub(super) fn user_settings(&self) -> Option<UserSettings> {
        self.user_settings.clone()
    }

    pub(super) fn user_guild_setting(&self, guild_id: Option<u64>) -> Option<UserGuildSetting> {
        self.user_guild_settings.get(&guild_id.unwrap_or(0)).cloned()
    }

    pub(super) fn user_guild_settings(&self) -> impl Iterator<Item = &UserGuildSetting> {
        self.user_guild_settings.values()
    }

    pub(super) fn voice_state(&self, user_id: u64) -> Option<VoiceState> {
        self.voice_states.get(&user_id).cloned()
    }

    pub(super) fn voice_states(&self, guild: Option<u64>) -> Vec<VoiceState> {
        self.voice_states
            .values()
            .filter(|vs| guild.is_none_or(|g| vs.guild_id == Some(g)))
            .cloned()
            .collect()
    }

    pub(super) fn quests(&self) -> Vec<QuestSummary> {
        self.quests.values().cloned().collect()
    }

    pub(super) fn draft(&self, channel_id: u64) -> Option<DraftState> {
        if self.deleted_channels.contains(&channel_id) {
            return None;
        }
        self.drafts.get(&channel_id).cloned()
    }

    pub(super) fn is_guild_deleted(&self, guild_id: u64) -> bool {
        self.deleted_guilds.contains(&guild_id)
    }

    pub(super) fn is_channel_deleted(&self, channel_id: u64) -> bool {
        self.deleted_channels.contains(&channel_id)
    }

    pub(super) fn is_relationship_deleted(&self, user_id: u64) -> bool {
        self.deleted_relationships.contains(&user_id)
    }

    pub(super) fn is_member_deleted(&self, guild_id: u64, user_id: u64) -> bool {
        self.deleted_guilds.contains(&guild_id)
            || self.deleted_members.contains(&(guild_id, user_id))
    }

    /// Synthesize a `CustomStatus` from self's type-4 activity when settings lack one.
    pub(super) fn custom_status_from_activities(&self, account: u64) -> Option<CustomStatus> {
        let from_act = |a: &Activity| -> Option<CustomStatus> {
            if a.kind != 4 {
                return None;
            }
            let cs = CustomStatus {
                text: a.state.clone(),
                emoji_name: a.emoji_name.clone(),
                emoji_id: a.emoji_id,
                expires_at_ms: a.end_ms,
            };
            (!cs.is_empty()).then_some(cs)
        };
        if let Some(p) = self.presences.get(&account) {
            if let Some(cs) = p.activities.iter().find_map(from_act) {
                return Some(cs);
            }
        }
        self.sessions
            .iter()
            .flat_map(|s| s.activities.iter())
            .find_map(from_act)
    }

    // ---- Upsert helpers -------------------------------------------------------------------------

    fn upsert_user(&mut self, user: UserSummary) -> u64 {
        let id = user.id;
        let merged = match self.users.get(&id).cloned() {
            Some(base) => merge_user(base, user),
            None => user,
        };
        self.users.insert(id, merged);
        id
    }

    fn upsert_guild(&mut self, guild: GuildSummary) -> u64 {
        let id = guild.id;
        self.deleted_guilds.remove(&id);
        let merged = match self.guilds.get(&id).cloned() {
            Some(base) => merge_guild(base, guild),
            None => guild,
        };
        self.guilds.insert(id, merged);
        id
    }

    fn upsert_channel(&mut self, channel: ChannelSummary) -> u64 {
        let id = channel.id;
        self.deleted_channels.remove(&id);
        let merged = match self.channels.get(&id).cloned() {
            Some(base) => merge_channel(base, channel),
            None => channel,
        };
        self.channels.insert(id, merged);
        id
    }

    fn upsert_read_state(&mut self, rs: ReadState) -> u64 {
        let id = rs.channel_id;
        let merged = match self.read_states.get(&id).cloned() {
            Some(base) => merge_read_state(base, rs),
            None => rs,
        };
        self.read_states.insert(id, merged);
        id
    }

    fn upsert_relationship(&mut self, rel: Relationship) -> u64 {
        let id = rel.user_id;
        self.deleted_relationships.remove(&id);
        if let Some(ref u) = rel.user {
            self.upsert_user(u.clone());
        }
        let merged = match self.relationships.get(&id).cloned() {
            Some(base) => merge_relationship(base, rel),
            None => rel,
        };
        self.relationships.insert(id, merged);
        id
    }

    fn apply_presence_value(&mut self, v: &Value, fallback_uid: Option<u64>, deltas: &mut DeltaCollector) {
        let Some(uid) = v
            .get("user_id")
            .and_then(parse_snowflake)
            .or_else(|| v.pointer("/user/id").and_then(parse_snowflake))
            .or(fallback_uid)
        else {
            return;
        };
        if let Some(u) = v
            .get("user")
            .filter(|u| u.get("username").and_then(Value::as_str).is_some_and(|s| !s.is_empty()))
            .and_then(|u| parse_user(u, Some(uid)))
        {
            self.upsert_user(u);
            deltas.push(StoreDomain::Users, uid);
        }
        let has_client_status = v.get("client_status").is_some_and(Value::is_object);
        let has_activities = v.get("activities").is_some_and(Value::is_array);
        let status_opt = opt_str(v.get("status"));
        let existing = self.presences.get(&uid).cloned();
        let next = match existing {
            Some(mut prev) => {
                if let Some(ref st) = status_opt {
                    prev.status = st.clone();
                    if matches!(st.as_str(), "offline" | "invisible") && !has_client_status {
                        prev.client_status = ClientStatus::default();
                    }
                }
                if has_client_status {
                    prev.client_status = v
                        .get("client_status")
                        .map(parse_client_status)
                        .unwrap_or_default();
                }
                if has_activities {
                    prev.activities = v
                        .get("activities")
                        .map(parse_activities)
                        .unwrap_or_default();
                }
                if prev.status.is_empty() && prev.client_status.is_online() {
                    prev.status = "online".into();
                }
                prev
            }
            None => {
                let Some(parsed) = parse_presence(v, Some(uid)) else {
                    return;
                };
                parsed
            }
        };
        self.presences.insert(uid, next);
        deltas.push(StoreDomain::Presences, uid);
        if has_activities || status_opt.as_deref().is_some_and(|s| matches!(s, "offline" | "invisible")) {
            deltas.push(StoreDomain::Activities, uid);
        }
    }

    fn apply_voice_state_value(&mut self, v: &Value, fallback_guild: Option<u64>, deltas: &mut DeltaCollector) {
        let Some(vs) = parse_voice_state(v, fallback_guild) else {
            return;
        };
        let uid = vs.user_id;
        if let Some(member) = v.get("member") {
            self.apply_member_value(member, vs.guild_id, deltas);
        }
        if vs.channel_id.is_some() {
            self.voice_states.insert(uid, vs);
        } else {
            self.voice_states.remove(&uid);
        }
        deltas.push(StoreDomain::VoiceStates, uid);
    }

    fn apply_guild_body(&mut self, g: &Value, deltas: &mut DeltaCollector) {
        let Some(guild) = parse_guild(g, None) else {
            return;
        };
        let gid = self.upsert_guild(guild);
        deltas.push(StoreDomain::Guilds, gid);

        for list_key in ["channels", "threads", "channel_updates"] {
            if let Some(arr) = g.get(list_key).and_then(Value::as_array) {
                for ch_val in arr {
                    if let Some(ch) = parse_channel(ch_val, None, Some(gid)) {
                        let cid = self.upsert_channel(ch);
                        deltas.push(StoreDomain::Channels, cid);
                    }
                }
            }
        }
        if let Some(arr) = g.get("members").and_then(Value::as_array) {
            for m_val in arr {
                self.apply_member_value(m_val, Some(gid), deltas);
            }
        }
        if let Some(arr) = g.get("presences").and_then(Value::as_array) {
            for p_val in arr {
                self.apply_presence_value(p_val, None, deltas);
            }
        }
        if let Some(arr) = g.get("voice_states").and_then(Value::as_array) {
            for vs_val in arr {
                self.apply_voice_state_value(vs_val, Some(gid), deltas);
            }
        }
    }

    fn apply_member_value(
        &mut self,
        v: &Value,
        fallback_guild: Option<u64>,
        deltas: &mut DeltaCollector,
    ) {
        if let Some(user_obj) = v.get("user") {
            if let Some(u) = parse_user(user_obj, None) {
                let uid = self.upsert_user(u);
                deltas.push(StoreDomain::Users, uid);
            }
        }
        let Some(member) = parse_member(v, fallback_guild, None) else {
            return;
        };
        let key = (member.guild_id, member.user_id);
        let uid = member.user_id;
        let explicit_nick = v.get("nick").is_some();
        let explicit_roles = v.get("roles").is_some_and(Value::is_array);
        let explicit_avatar = v.get("avatar").is_some();
        let explicit_cdu = v.get("communication_disabled_until").is_some();
        self.deleted_members.remove(&key);
        let merged = match self.members.get(&key).cloned() {
            Some(base) => {
                let mut m = merge_member(base, member.clone());
                if explicit_nick {
                    m.nick = member.nick;
                }
                if explicit_roles {
                    m.roles = member.roles;
                }
                if explicit_avatar {
                    m.avatar = member.avatar;
                }
                if explicit_cdu {
                    m.communication_disabled_until = member.communication_disabled_until;
                }
                m
            }
            None => member,
        };
        self.members.insert(key, merged);
        deltas.push(StoreDomain::Members, uid);

        if let Some(p_val) = v.get("presence") {
            let explicit_uid = p_val
                .get("user_id")
                .and_then(parse_snowflake)
                .or_else(|| p_val.pointer("/user/id").and_then(parse_snowflake));
            // Only apply an embedded presence if it belongs to this member.
            if explicit_uid.is_none_or(|puid| puid == uid) {
                self.apply_presence_value(p_val, Some(uid), deltas);
            }
        }
    }

    // ---- Main event dispatch --------------------------------------------------------------------

    pub(super) fn observe_event(
        &mut self,
        event: &str,
        bytes: &[u8],
        confirmed: Option<u64>,
    ) -> Vec<(StoreDomain, Vec<u64>, bool)> {
        let Ok(root) = serde_json::from_slice::<Value>(bytes) else {
            return Vec::new();
        };
        let d = root.get("d").unwrap_or(&Value::Null);
        let mut deltas = DeltaCollector::new();

        match event {
            "LOGOUT" => {
                let uid = d
                    .get("user_id")
                    .and_then(parse_snowflake)
                    .or_else(|| d.pointer("/user/id").and_then(parse_snowflake));
                let affects_us = uid.is_none()
                    || uid == self.account
                    || uid == confirmed
                    || self.account.is_none();
                if affects_us {
                    self.reset_for(None);
                    for domain in ALL_DOMAINS {
                        deltas.reset(domain);
                    }
                }
            }

            "READY" => {
                let ready_uid = d.pointer("/user/id").and_then(parse_snowflake);
                // Do not let a background account's READY overwrite the confirmed account's store.
                if confirmed.is_some_and(|active| ready_uid != Some(active)) {
                    return Vec::new();
                }
                self.reset_for(ready_uid.or(confirmed));
                if let Some(u) = d.get("user").and_then(|u| parse_user(u, ready_uid)) {
                    self.upsert_user(u);
                    deltas.reset(StoreDomain::Users);
                }
                if let Some(arr) = d.get("users").and_then(Value::as_array) {
                    for u_val in arr {
                        if let Some(u) = parse_user(u_val, None) {
                            self.upsert_user(u);
                        }
                    }
                    deltas.reset(StoreDomain::Users);
                }
                if let Some(arr) = d.get("guilds").and_then(Value::as_array) {
                    for g in arr {
                        self.apply_guild_body(g, &mut deltas);
                    }
                    deltas.reset(StoreDomain::Guilds);
                    deltas.reset(StoreDomain::Channels);
                }
                if let Some(arr) = d.get("private_channels").and_then(Value::as_array) {
                    for c in arr {
                        if let Some(recs) = c.get("recipients").and_then(Value::as_array) {
                            for u_val in recs {
                                if let Some(u) = parse_user(u_val, None) {
                                    self.upsert_user(u);
                                }
                            }
                        }
                        if let Some(ch) = parse_channel(c, None, None) {
                            self.upsert_channel(ch);
                        }
                    }
                    deltas.reset(StoreDomain::Channels);
                }
                if let Some(entries) = d
                    .pointer("/read_state/entries")
                    .or_else(|| d.get("read_state"))
                    .and_then(Value::as_array)
                {
                    for rs_val in entries {
                        if let Some(rs) = parse_read_state(rs_val, None) {
                            self.upsert_read_state(rs);
                        }
                    }
                    deltas.reset(StoreDomain::ReadStates);
                }
                if let Some(arr) = d.get("relationships").and_then(Value::as_array) {
                    for r_val in arr {
                        if let Some(rel) = parse_relationship(r_val, None) {
                            self.upsert_relationship(rel);
                        }
                    }
                    deltas.reset(StoreDomain::Relationships);
                }
                if let Some(arr) = d.get("presences").and_then(Value::as_array) {
                    for p_val in arr {
                        self.apply_presence_value(p_val, None, &mut deltas);
                    }
                    deltas.reset(StoreDomain::Presences);
                }
                if let Some(arr) = d.get("sessions").and_then(Value::as_array) {
                    self.sessions = arr.iter().take(MAX_SESSIONS).filter_map(parse_session).collect();
                    deltas.reset(StoreDomain::Sessions);
                    deltas.reset(StoreDomain::Activities);
                }
                if let Some(settings_val) = d.get("user_settings") {
                    if let Some(parsed) = parse_user_settings(settings_val) {
                        self.user_settings = Some(parsed);
                        deltas.reset(StoreDomain::UserSettings);
                    }
                }
                if let Some(entries) = d
                    .pointer("/user_guild_settings/entries")
                    .or_else(|| d.get("user_guild_settings"))
                    .and_then(Value::as_array)
                {
                    for gs_val in entries {
                        if let Some(gs) = parse_user_guild_setting(gs_val, None) {
                            self.user_guild_settings.insert(gs.guild_id.unwrap_or(0), gs);
                        }
                    }
                    deltas.reset(StoreDomain::UserGuildSettings);
                }
            }

            "READY_SUPPLEMENTAL" => {
                if let Some(friends) = d.pointer("/merged_presences/friends").and_then(Value::as_array) {
                    for p in friends {
                        self.apply_presence_value(p, None, &mut deltas);
                    }
                }
                if let Some(guild_pres) = d.pointer("/merged_presences/guilds").and_then(Value::as_array) {
                    for list in guild_pres {
                        if let Some(arr) = list.as_array() {
                            for p in arr {
                                self.apply_presence_value(p, None, &mut deltas);
                            }
                        }
                    }
                }
                if let Some(guilds) = d.get("guilds").and_then(Value::as_array) {
                    for g in guilds {
                        let gid = g.get("id").and_then(parse_snowflake);
                        if let Some(vs_arr) = g.get("voice_states").and_then(Value::as_array) {
                            for vs in vs_arr {
                                self.apply_voice_state_value(vs, gid, &mut deltas);
                            }
                        }
                    }
                }
                if let Some(merged_members) = d.get("merged_members").and_then(Value::as_array) {
                    let guild_ids: Vec<Option<u64>> = d
                        .get("guilds")
                        .and_then(Value::as_array)
                        .map(|arr| arr.iter().map(|g| g.get("id").and_then(parse_snowflake)).collect())
                        .unwrap_or_default();
                    for (idx, list) in merged_members.iter().enumerate() {
                        let fallback_gid = guild_ids.get(idx).copied().flatten();
                        if let Some(arr) = list.as_array() {
                            for m in arr {
                                self.apply_member_value(m, fallback_gid, &mut deltas);
                            }
                        }
                    }
                }
            }

            "PRESENCE_UPDATE" => {
                self.apply_presence_value(d, None, &mut deltas);
            }

            "PRESENCES_REPLACE" => {
                if let Some(arr) = d.as_array() {
                    for p in arr {
                        self.apply_presence_value(p, None, &mut deltas);
                    }
                }
            }

            "SESSIONS_REPLACE" => {
                if let Some(arr) = d.as_array() {
                    self.sessions = arr.iter().take(MAX_SESSIONS).filter_map(parse_session).collect();
                    deltas.touch(StoreDomain::Sessions);
                    if let Some(uid) = self.account.or(confirmed) {
                        deltas.push(StoreDomain::Activities, uid);
                    } else {
                        deltas.touch(StoreDomain::Activities);
                    }
                }
            }

            "MESSAGE_ACK" => {
                if let Some(cid) = d.get("channel_id").and_then(parse_snowflake) {
                    let mut rs = self.read_states.get(&cid).cloned().unwrap_or(ReadState {
                        channel_id: cid,
                        ..Default::default()
                    });
                    if let Some(mid) = d.get("message_id").and_then(parse_snowflake) {
                        rs.last_message_id = Some(mid);
                    }
                    rs.mention_count = d
                        .get("mention_count")
                        .and_then(Value::as_u64)
                        .map_or(0, |n| n.min(u32::MAX as u64) as u32);
                    if let Some(flags) = d.get("flags").and_then(Value::as_u64) {
                        rs.flags = flags;
                    }
                    self.read_states.insert(cid, rs);
                    deltas.push(StoreDomain::ReadStates, cid);
                }
            }

            "CHANNEL_CREATE" | "CHANNEL_UPDATE" | "THREAD_CREATE" | "THREAD_UPDATE" => {
                if let Some(recs) = d.get("recipients").and_then(Value::as_array) {
                    for u_val in recs {
                        if let Some(u) = parse_user(u_val, None) {
                            let uid = self.upsert_user(u);
                            deltas.push(StoreDomain::Users, uid);
                        }
                    }
                }
                if let Some(ch) = parse_channel(d, None, None) {
                    let cid = self.upsert_channel(ch);
                    deltas.push(StoreDomain::Channels, cid);
                }
            }

            "CHANNEL_DELETE" | "THREAD_DELETE" => {
                if let Some(cid) = d.get("id").and_then(parse_snowflake) {
                    self.channels.remove(&cid);
                    self.read_states.remove(&cid);
                    self.drafts.remove(&cid);
                    self.deleted_channels.insert(cid);
                    deltas.push(StoreDomain::Channels, cid);
                }
            }

            "THREAD_LIST_SYNC" => {
                let gid = d.get("guild_id").and_then(parse_snowflake);
                if let Some(arr) = d.get("threads").and_then(Value::as_array) {
                    for th in arr {
                        if let Some(ch) = parse_channel(th, None, gid) {
                            let cid = self.upsert_channel(ch);
                            deltas.push(StoreDomain::Channels, cid);
                        }
                    }
                }
            }

            "GUILD_CREATE" => {
                self.apply_guild_body(d, &mut deltas);
            }

            "INITIAL_GUILD" => {
                if let (Some(gid), Some(states)) = (d.get("id").and_then(parse_snowflake), d.get("voice_states").and_then(Value::as_array)) {
                    self.voice_states.retain(|_, vs| vs.guild_id != Some(gid));
                    deltas.reset(StoreDomain::VoiceStates);
                    for vs in states {
                        self.apply_voice_state_value(vs, Some(gid), &mut deltas);
                    }
                }
            }

            // Voice in servers you haven't opened only comes in these
            "PASSIVE_UPDATE_V2" => {
                if let Some(gid) = d.get("guild_id").and_then(parse_snowflake) {
                    for gone in d.get("removed_voice_states").and_then(Value::as_array).into_iter().flatten() {
                        let user = parse_snowflake(gone).or_else(|| gone.get("user_id").and_then(parse_snowflake));
                        if let Some(uid) = user.filter(|u| self.voice_states.get(u).is_some_and(|vs| vs.guild_id == Some(gid))) {
                            self.voice_states.remove(&uid);
                            deltas.push(StoreDomain::VoiceStates, uid);
                        }
                    }
                    for m in d.get("updated_members").and_then(Value::as_array).into_iter().flatten() {
                        self.apply_member_value(m, Some(gid), &mut deltas);
                    }
                    for vs in d.get("updated_voice_states").and_then(Value::as_array).into_iter().flatten() {
                        self.apply_voice_state_value(vs, Some(gid), &mut deltas);
                    }
                }
            }

            "GUILD_UPDATE" => {
                if let Some(guild) = parse_guild(d, None) {
                    let gid = self.upsert_guild(guild);
                    deltas.push(StoreDomain::Guilds, gid);
                }
            }

            "GUILD_DELETE" => {
                if let Some(gid) = d.get("id").and_then(parse_snowflake) {
                    self.guilds.remove(&gid);
                    self.deleted_guilds.insert(gid);
                    self.channels.retain(|_, c| c.guild_id != Some(gid));
                    self.members.retain(|(g, _), _| *g != gid);
                    self.voice_states.retain(|_, vs| vs.guild_id != Some(gid));
                    deltas.push(StoreDomain::Guilds, gid);
                    deltas.reset(StoreDomain::Channels);
                }
            }

            "GUILD_MEMBER_UPDATE" => {
                self.apply_member_value(d, None, &mut deltas);
            }

            "GUILD_MEMBER_REMOVE" => {
                let gid = d.get("guild_id").and_then(parse_snowflake);
                let uid = d
                    .pointer("/user/id")
                    .and_then(parse_snowflake)
                    .or_else(|| d.get("user_id").and_then(parse_snowflake));
                if let (Some(g), Some(u)) = (gid, uid) {
                    self.members.remove(&(g, u));
                    self.deleted_members.insert((g, u));
                    deltas.push(StoreDomain::Members, u);
                }
            }

            "GUILD_MEMBERS_CHUNK" => {
                let gid = d.get("guild_id").and_then(parse_snowflake);
                if let Some(arr) = d.get("members").and_then(Value::as_array) {
                    for m in arr {
                        self.apply_member_value(m, gid, &mut deltas);
                    }
                }
                if let Some(arr) = d.get("presences").and_then(Value::as_array) {
                    for p in arr {
                        self.apply_presence_value(p, None, &mut deltas);
                    }
                }
            }

            "GUILD_MEMBER_LIST_UPDATE" => {
                let gid = d.get("guild_id").and_then(parse_snowflake);
                if let Some(ops) = d.get("ops").and_then(Value::as_array) {
                    for op in ops {
                        if let Some(item_member) = op.pointer("/item/member") {
                            self.apply_member_value(item_member, gid, &mut deltas);
                        }
                        if let Some(items) = op.get("items").and_then(Value::as_array) {
                            for item in items {
                                if let Some(member) = item.get("member") {
                                    self.apply_member_value(member, gid, &mut deltas);
                                }
                            }
                        }
                    }
                }
            }

            "RELATIONSHIP_ADD" => {
                if let Some(rel) = parse_relationship(d, None) {
                    let had_user = rel.user.is_some();
                    let uid = self.upsert_relationship(rel);
                    deltas.push(StoreDomain::Relationships, uid);
                    if had_user {
                        deltas.push(StoreDomain::Users, uid);
                    }
                }
            }

            "RELATIONSHIP_REMOVE" => {
                let uid = d
                    .get("id")
                    .and_then(parse_snowflake)
                    .or_else(|| d.get("user_id").and_then(parse_snowflake))
                    .or_else(|| d.pointer("/user/id").and_then(parse_snowflake));
                if let Some(uid) = uid {
                    self.relationships.remove(&uid);
                    self.deleted_relationships.insert(uid);
                    deltas.push(StoreDomain::Relationships, uid);
                }
            }

            "USER_UPDATE" => {
                if let Some(u) = parse_user(d, None) {
                    let uid = self.upsert_user(u);
                    deltas.push(StoreDomain::Users, uid);
                }
            }

            "USER_SETTINGS_UPDATE" => {
                if let Some(parsed) = parse_user_settings(d) {
                    let explicit_cs = d.get("custom_status").is_some()
                        || d.pointer("/status/custom_status").is_some();
                    let explicit_suppress = d.get("suppress_notifications").is_some()
                        || d.pointer("/notifications/suppress_notifications").is_some();
                    let merged = match self.user_settings.take() {
                        Some(base) => {
                            let mut m = merge_user_settings(base, parsed.clone());
                            if explicit_cs {
                                m.custom_status = parsed.custom_status;
                            }
                            if explicit_suppress {
                                m.suppress_notifications = parsed.suppress_notifications;
                            }
                            m
                        }
                        None => parsed,
                    };
                    self.user_settings = Some(merged);
                    if let Some(uid) = self.account.or(confirmed) {
                        deltas.push(StoreDomain::UserSettings, uid);
                    } else {
                        deltas.touch(StoreDomain::UserSettings);
                    }
                }
            }

            "USER_GUILD_SETTINGS_UPDATE" => {
                if let Some(gs) = parse_user_guild_setting(d, None) {
                    let gid = gs.guild_id;
                    self.user_guild_settings.insert(gid.unwrap_or(0), gs);
                    if let Some(g) = gid {
                        deltas.push(StoreDomain::UserGuildSettings, g);
                    } else {
                        deltas.touch(StoreDomain::UserGuildSettings);
                    }
                }
            }

            "VOICE_STATE_UPDATE" => {
                self.apply_voice_state_value(d, None, &mut deltas);
            }

            "QUESTS_USER_STATUS_UPDATE" => {
                if let Some(quest) = parse_quest(d) {
                    let qid = quest.id.clone();
                    let merged = match self.quests.get(&qid).cloned() {
                        Some(base) => merge_quest(base, quest),
                        None => quest,
                    };
                    self.quests.insert(qid.clone(), merged);
                    if let Some(num) = qid.parse::<u64>().ok().filter(|&n| n != 0) {
                        deltas.push(StoreDomain::Quests, num);
                    } else {
                        deltas.touch(StoreDomain::Quests);
                    }
                }
            }

            _ => {}
        }

        deltas.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_only_while_a_plugin_uses_it() {
        let mut s = LiveStore::default();
        s.start_use(Some(1));
        s.start_use(Some(1));
        s.observe_event("USER_UPDATE", br#"{"t":"USER_UPDATE","d":{"id":"1","username":"a"}}"#, Some(1));
        assert!(s.user(1).is_some());
        s.end_use();
        assert!(s.user(1).is_some(), "another plugin still uses it");
        s.end_use();
        assert!(s.user(1).is_none() && s.users.entries.capacity() == 0);
        s.start_use(Some(2));
        assert_eq!((s.account, s.used_by), (Some(2), 1));
    }

    fn ready(account: u64, guild: u64) -> Vec<u8> {
        format!(r#"{{"t":"READY","d":{{"user":{{"id":"{account}"}},"guilds":[{{"id":"{guild}","name":"g{guild}"}}]}}}}"#).into_bytes()
    }

    fn already_in_voice(guild: u64, user: u64) -> Vec<u8> {
        format!(r#"{{"t":"READY_SUPPLEMENTAL","d":{{"guilds":[{{"id":"{guild}","voice_states":[{{"user_id":"{user}","channel_id":"5"}}]}}]}}}}"#).into_bytes()
    }

    #[test]
    fn two_accounts_sign_in_before_one_is_shown() {
        const A: usize = 0xa0;
        const B: usize = 0xb0;
        for shown in [1, 2] {
            let (mut accounts, mut live) = (Accounts::default(), LiveStore::default());
            live.start_use(None);
            for (connection, event, bytes) in [
                (A, "READY", ready(1, 10)),
                (B, "READY", ready(2, 20)),
                (A, "READY_SUPPLEMENTAL", already_in_voice(10, 101)),
                (B, "READY_SUPPLEMENTAL", already_in_voice(20, 201)),
            ] {
                accounts.observe(&mut live, connection, event, &bytes, None);
            }
            accounts.show(&mut live, Some(shown));
            let has = |live: &LiveStore, a: u64| (live.guild(a * 10).is_some(), live.voice_state(a * 100 + 1).is_some());
            assert_eq!(live.account, Some(shown));
            assert_eq!(has(&live, shown), (true, true), "the shown account's data is there");
            assert_eq!(has(&live, 3 - shown), (false, false), "the other account's isn't");

            let changed = accounts.observe(&mut live, if shown == 1 { B } else { A }, "USER_UPDATE", br#"{"d":{"id":"77"}}"#, Some(shown));
            assert!(changed.is_empty() && live.user(77).is_none(), "the other account's events stay out");

            accounts.show(&mut live, None);
            assert_eq!(live.account, Some(shown), "an unread panel throws nothing away");
            accounts.show(&mut live, Some(3 - shown));
            assert_eq!(has(&live, 3 - shown), (true, true), "switching brings the other's data");
            assert!(live.user(77).is_some() && live.used_by == 1);
            accounts.show(&mut live, Some(shown));
            assert_eq!(has(&live, shown), (true, true), "and switching back keeps it");

            let other = 3 - shown;
            accounts.observe(&mut live, 0, "LOGOUT", format!(r#"{{"d":{{"user_id":"{other}"}}}}"#).as_bytes(), Some(shown));
            assert!(accounts.background.is_empty() && !accounts.connections.values().any(|a| *a == other));
            assert_eq!(has(&live, shown), (true, true), "the other account logging out leaves this one alone");
        }
    }

    #[test]
    fn do_not_disturb_is_each_accounts_own() {
        let (mut accounts, mut live) = (Accounts::default(), LiveStore::default());
        let status = |s: &str| format!(r#"{{"t":"SESSIONS_REPLACE","d":[{{"session_id":"all","status":"{s}"}},{{"session_id":"x"}}]}}"#).into_bytes();
        let ready_on_dnd = br#"{"t":"READY","d":{"user":{"id":"1"},"sessions":[{"status":"dnd"}]}}"#;
        accounts.observe(&mut live, 1, "READY", ready_on_dnd, None);
        accounts.observe(&mut live, 2, "READY", &ready(2, 20), None);
        assert_eq!(accounts.do_not_disturb, HashSet::from([1]));
        accounts.observe(&mut live, 2, "SESSIONS_REPLACE", &status("dnd"), None);
        accounts.observe(&mut live, 1, "SESSIONS_REPLACE", &status("online"), None);
        assert_eq!(accounts.do_not_disturb, HashSet::from([2]));
        accounts.observe(&mut live, 1, "READY", br#"{"t":"READY","d":{"user":{"id":"1"},"session_id":"x"}}"#, None);
        accounts.observe(&mut live, 3, "SESSIONS_REPLACE", &status("dnd"), None);
        assert_eq!(accounts.do_not_disturb, HashSet::from([1, 2]), "after a resume");
        accounts.observe(&mut live, 3, "SESSIONS_REPLACE", &status("idle"), None);
        accounts.observe(&mut live, 2, "LOGOUT", br#"{"d":{"user_id":"2"}}"#, None);
        assert!(accounts.do_not_disturb.is_empty());
    }

    #[test]
    fn a_reconnect_replaces_its_own_connection() {
        let (mut accounts, mut live) = (Accounts::default(), LiveStore::default());
        accounts.observe(&mut live, 1, "READY", &ready(1, 10), None);
        assert!(live.guild(10).is_none(), "nothing is kept while no plugin uses it");
        accounts.observe(&mut live, 2, "READY", &ready(1, 10), None);
        assert_eq!(accounts.connections, HashMap::from([(2, 1)]));
        assert_eq!([(1, 3), (2, 1), (2, 3)].map(|(c, shown)| accounts.is_anothers(c, Some(shown))), [false, false, true]);
    }

    #[test]
    fn a_store_that_starts_late_has_your_own_voice_state() {
        let (mut accounts, mut live) = (Accounts::default(), LiveStore::default());
        let update = |user: u64, guild: u64, channel: &str| format!(r#"{{"t":"VOICE_STATE_UPDATE","d":{{"guild_id":"{guild}","user_id":"{user}","channel_id":{channel}}}}}"#).into_bytes();
        for (connection, event, bytes) in [
            (1, "READY", ready(101, 10)),
            (2, "READY", ready(102, 10)),
            (1, "VOICE_STATE_UPDATE", update(101, 10, r#""5""#)),
            (1, "VOICE_STATE_UPDATE", update(303, 10, r#""5""#)),
            // From server 10 to 11, which the other account isn't in
            (1, "VOICE_STATE_UPDATE", update(101, 11, r#""6""#)),
            (2, "VOICE_STATE_UPDATE", update(101, 10, "null")),
        ] {
            accounts.observe(&mut live, connection, event, &bytes, Some(102));
            accounts.note_own_voice(connection, &bytes);
        }
        assert!(live.voice_states(None).is_empty(), "nothing is kept in it while no plugin uses it");

        live.start_use(Some(102));
        accounts.give_own_voice(&mut live);
        assert!(live.voice_states(None).is_empty(), "the other account's isn't yours");
        accounts.show(&mut live, Some(101));
        assert_eq!(live.voice_state(101).and_then(|v| v.channel_id), Some(6));

        // A resumed connection isn't known until its next READY
        accounts.note_own_voice(3, &update(101, 11, "null"));
        assert!(accounts.own_voice.state(101).is_none());
    }

    #[test]
    fn voice_in_servers_you_havent_opened() {
        let mut live = LiveStore::default();
        live.reset_for(Some(1));
        let mut voice = |event: &str, d: &str| {
            assert!(is_tracked_event(event));
            live.observe_event(event, format!(r#"{{"t":"{event}","d":{d}}}"#).as_bytes(), Some(1));
            [202, 203].map(|u| live.voice_state(u).and_then(|v| v.channel_id))
        };
        assert_eq!(voice("INITIAL_GUILD", r#"{"id":"10","voice_states":[{"user_id":"202","channel_id":"100"}]}"#), [Some(100), None]);
        assert_eq!(voice("PASSIVE_UPDATE_V2", r#"{"guild_id":"10","updated_voice_states":[{"user_id":"203","channel_id":"102"}],"updated_members":[{"nick":"Ann","roles":[],"user":{"id":"203","username":"five"}}]}"#), [Some(100), Some(102)]);
        assert_eq!(voice("PASSIVE_UPDATE_V2", r#"{"guild_id":"11","removed_voice_states":["202"]}"#), [Some(100), Some(102)], "another server's");
        assert_eq!(voice("PASSIVE_UPDATE_V2", r#"{"guild_id":"10","removed_voice_states":["202"]}"#), [None, Some(102)]);
        assert_eq!(voice("INITIAL_GUILD", r#"{"id":"10","voice_states":[{"user_id":"202","channel_id":"103"}]}"#), [Some(103), None], "all there are in it");
        voice("VOICE_STATE_UPDATE", r#"{"guild_id":"10","channel_id":"104","user_id":"204","member":{"nick":"Zed","roles":[],"user":{"id":"204","username":"four"}}}"#);
        assert_eq!([203, 204].map(|u| live.member(10, u).and_then(|m| m.nick)), [Some("Ann".into()), Some("Zed".into())]);
        assert_eq!(live.user(204).map(|u| u.username), Some("four".into()));
    }
}
