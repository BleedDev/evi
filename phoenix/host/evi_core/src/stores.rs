//! Account-scoped Native Stores engine combining Phoenix's `cache.sqlite` with a live gateway mirror.
//!
//! All reads are scoped strictly to the currently confirmed Phoenix account (`discord::confirmed()`),
//! verified against `discord::revision()` before and after reading so an account transition never
//! leaks cross-account data. Live gateway updates take precedence over SQLite, and live deletions
//! tombstone stale SQLite rows.

use std::collections::{BTreeMap, HashSet};
use std::num::NonZeroU64;

use evi_plugin::extensions::{
    stores::{
        Activity, BatchEntityLookup, ChannelOverride, ChannelSummary, ClientStatus, CustomStatus,
        DraftState, EntityKind, EntityLookup, GuildSummary, MemberSummary, Presence,
        QuestRewardSummary, QuestSummary, QuestTaskSummary, ReadState, Relationship, Session,
        StoreDomain, StoreKind, UserGuildSetting, UserSettings, UserSummary, VoiceState,
        MAX_PRESENCE_IDS,
    },
    Error,
};
use serde_json::{json, Value};

pub(crate) mod live;
mod own_voice;
pub(crate) mod sqlite;

use live::LiveStore;
use sqlite::{SqliteReader, SqliteStore, MAX_SQLITE_GUILDS, MAX_SQLITE_MEMBERS};

// ---- Public host entrypoints --------------------------------------------------------------------

/// Look up a single account-scoped entity, serialized as JSON (`null` when missing).
pub(crate) fn entity(lookup: &EntityLookup) -> Result<Value, Error> {
    lookup.validate().map_err(Error::Invalid)?;
    let (rev, account) = confirmed_snapshot()?;
    let store = SqliteStore::for_account(account);
    let reader = store.as_ref().and_then(SqliteStore::open);
    let live = live::read_guard().ok_or(Error::Refused)?;
    let out = with_roles(entity_with(account, reader.as_ref(), &live, lookup)?, reader.as_ref(), lookup);
    verify_revision(rev)?;
    Ok(out)
}

/// Look up a batch of account-scoped entities in request order (`Vec<Option<Value>>`).
pub(crate) fn entities(batch: &BatchEntityLookup) -> Result<Value, Error> {
    batch.validate().map_err(Error::Invalid)?;
    let (rev, account) = confirmed_snapshot()?;
    let store = SqliteStore::for_account(account);
    let reader = store.as_ref().and_then(SqliteStore::open);
    let live = live::read_guard().ok_or(Error::Refused)?;
    let out = entities_with(account, reader.as_ref(), &live, batch)?;
    verify_revision(rev)?;
    Ok(out)
}

/// Read a bounded, account-scoped snapshot of a Phoenix store domain.
pub(crate) fn snapshot(kind: &StoreKind) -> Result<Value, Error> {
    kind.validate().map_err(Error::Invalid)?;
    let (rev, account) = confirmed_snapshot()?;
    let store = SqliteStore::for_account(account);
    let reader = store.as_ref().and_then(SqliteStore::open);
    let live = live::read_guard().ok_or(Error::Refused)?;
    let out = snapshot_with(account, reader.as_ref(), &live, kind)?;
    verify_revision(rev)?;
    Ok(out)
}

/// Backs `Host::lookup` (`h_lookup`) for `"guild"`, `"channel"`, `"user"`, `"member"`, and
/// `"voice_state"`, merging live + SQLite before falling back to `native_ui::labels`.
pub(crate) fn legacy_lookup(kind: &str, id: &str) -> Option<String> {
    let rev = crate::discord::revision();
    if rev % 2 != 0 {
        return None;
    }
    let account = crate::discord::confirmed()?;
    let store = SqliteStore::for_account(account);
    let reader = store.as_ref().and_then(SqliteStore::open);
    let live = live::read_guard()?;
    let found = legacy_lookup_with(account, reader.as_ref(), &live, kind, id);
    drop(live);
    drop(reader);
    if rev != crate::discord::revision() {
        return None;
    }
    found.or_else(|| crate::native_ui::labels::lookup(kind, id))
}

/// Discord's language, as "en-US"
pub(crate) fn language() -> Option<String> {
    let account = crate::discord::confirmed()?;
    let store = SqliteStore::for_account(account);
    let reader = store.as_ref().and_then(SqliteStore::open);
    let live = live::read_guard()?;
    resolve_user_settings(account, reader.as_ref(), &live).locale
}

/// Their nickname in the server they're in voice in, or else their own name
pub(crate) fn person_name(user: u64) -> Option<String> {
    let rev = crate::discord::revision();
    let account = crate::discord::confirmed().filter(|_| rev % 2 == 0)?;
    let store = SqliteStore::for_account(account);
    let reader = store.as_ref().and_then(SqliteStore::open);
    let live = live::read_guard()?;
    let name = person_name_with(account, reader.as_ref(), &live, user);
    (rev == crate::discord::revision()).then_some(name)?
}

fn person_name_with(account: u64, reader: Option<&SqliteReader>, live: &LiveStore, user: u64) -> Option<String> {
    let guild = live.matches_account(account).then(|| live.voice_state(user)).flatten().and_then(|v| v.guild_id);
    let nick = guild.and_then(|g| resolve_member(account, reader, live, g, user)?.nick);
    nick.or_else(|| Some(resolve_user(account, reader, live, user, guild)?.display_name().to_string())).filter(|n| !n.trim().is_empty())
}

/// Whether Discord shows ids
pub(crate) fn developer_mode() -> bool {
    let store = crate::discord::confirmed().and_then(SqliteStore::for_account);
    store.as_ref().and_then(SqliteStore::open).is_some_and(|r| r.developer_mode())
}

/// Where someone is in voice, by what Discord sent the account shown
pub(crate) fn voice_channel(user: u64) -> Option<u64> {
    let account = crate::discord::confirmed()?;
    let live = live::read_guard()?;
    live.matches_account(account).then(|| live.voice_state(user)).flatten()?.channel_id
}

/// Feed a gateway dispatch frame into the live store and return coalesced change deltas.
pub(crate) fn observe_gateway(connection: usize, event: &str, bytes: &[u8]) -> Vec<(StoreDomain, Vec<u64>, bool)> {
    live::observe(connection, event, bytes)
}

pub(crate) use live::{do_not_disturb, end_use, is_anothers, just_in, own_channel, signed_in, start_use, voice_picked};
pub(crate) use own_voice::{asks as voice_asks, hears_asks as hears_voice_asks};

/// Bring the shown account's live store to the front on account change / panel switch.
pub(crate) fn on_account_changed() {
    live::show_account();
}

fn confirmed_snapshot() -> Result<(u64, u64), Error> {
    let rev = crate::discord::revision();
    if rev % 2 != 0 {
        return Err(Error::Refused);
    }
    let account = crate::discord::confirmed().ok_or(Error::Refused)?;
    Ok((rev, account))
}

fn verify_revision(rev: u64) -> Result<(), Error> {
    if rev == crate::discord::revision() {
        Ok(())
    } else {
        Err(Error::Refused)
    }
}

// ---- Merged query execution (live overlays SQLite) ----------------------------------------------

fn to_json<T: serde::Serialize>(val: &T) -> Result<Value, Error> {
    serde_json::to_value(val).map_err(|e| Error::Failed(e.to_string()))
}

fn resolve_user(
    account: u64,
    reader: Option<&SqliteReader>,
    live: &LiveStore,
    id: u64,
    guild: Option<u64>,
) -> Option<UserSummary> {
    let live_u = live.matches_account(account).then(|| live.user(id)).flatten();
    let sql_u = reader.and_then(|r| r.user(id, guild));
    match (sql_u, live_u) {
        (Some(base), Some(overlay)) => Some(merge_user(base, overlay)),
        (None, Some(u)) | (Some(u), None) => Some(u),
        (None, None) => None,
    }
}

fn resolve_guild(
    account: u64,
    reader: Option<&SqliteReader>,
    live: &LiveStore,
    id: u64,
) -> Option<GuildSummary> {
    let active = live.matches_account(account);
    if active && live.is_guild_deleted(id) {
        return None;
    }
    let live_g = active.then(|| live.guild(id)).flatten();
    let sql_g = reader.and_then(|r| r.guild(id));
    match (sql_g, live_g) {
        (Some(base), Some(overlay)) => Some(merge_guild(base, overlay)),
        (None, Some(g)) | (Some(g), None) => Some(g),
        (None, None) => None,
    }
}

fn resolve_channel(
    account: u64,
    reader: Option<&SqliteReader>,
    live: &LiveStore,
    id: u64,
) -> Option<ChannelSummary> {
    let active = live.matches_account(account);
    if active && live.is_channel_deleted(id) {
        return None;
    }
    let live_c = active.then(|| live.channel(id)).flatten();
    let sql_c = reader.and_then(|r| r.channel(id));
    let mut ch = match (sql_c, live_c) {
        (Some(base), Some(overlay)) => merge_channel(base, overlay),
        (None, Some(c)) | (Some(c), None) => c,
        (None, None) => return None,
    };
    if ch.guild_id.is_some_and(|g| active && live.is_guild_deleted(g)) {
        return None;
    }
    if ch.guild_id.is_none() && !ch.is_dm() {
        ch.guild_id = crate::discord::known_guild(id);
    }
    Some(ch)
}

fn resolve_member(
    account: u64,
    reader: Option<&SqliteReader>,
    live: &LiveStore,
    guild_id: u64,
    user_id: u64,
) -> Option<MemberSummary> {
    let active = live.matches_account(account);
    if active && live.is_member_deleted(guild_id, user_id) {
        return None;
    }
    let live_m = active.then(|| live.member(guild_id, user_id)).flatten();
    let sql_m = reader.and_then(|r| r.member(guild_id, user_id));
    match (sql_m, live_m) {
        (Some(base), Some(overlay)) => Some(merge_member(base, overlay)),
        (None, Some(m)) | (Some(m), None) => Some(m),
        (None, None) => None,
    }
}

fn resolve_read_state(
    account: u64,
    reader: Option<&SqliteReader>,
    live: &LiveStore,
    channel_id: u64,
) -> Option<ReadState> {
    let active = live.matches_account(account);
    if active && live.is_channel_deleted(channel_id) {
        return None;
    }
    let live_rs = active.then(|| live.read_state(channel_id)).flatten();
    let sql_rs = reader.and_then(|r| r.read_state(channel_id));
    match (sql_rs, live_rs) {
        (Some(base), Some(overlay)) => Some(merge_read_state(base, overlay)),
        (None, Some(rs)) | (Some(rs), None) => Some(rs),
        (None, None) => None,
    }
}

fn resolve_relationship(
    account: u64,
    reader: Option<&SqliteReader>,
    live: &LiveStore,
    user_id: u64,
) -> Option<Relationship> {
    let active = live.matches_account(account);
    if active && live.is_relationship_deleted(user_id) {
        return None;
    }
    let live_r = active.then(|| live.relationship(user_id)).flatten();
    let sql_r = reader.and_then(|r| r.relationship(user_id));
    let mut rel = match (sql_r, live_r) {
        (Some(base), Some(overlay)) => merge_relationship(base, overlay),
        (None, Some(r)) | (Some(r), None) => r,
        (None, None) => return None,
    };
    if rel.user.is_none() {
        rel.user = resolve_user(account, reader, live, rel.user_id, None);
    }
    Some(rel)
}

fn resolve_presence(
    account: u64,
    reader: Option<&SqliteReader>,
    live: &LiveStore,
    user_id: u64,
) -> Option<Presence> {
    let live_p = live.matches_account(account).then(|| live.presence(user_id)).flatten();
    if live_p.is_some() {
        return live_p;
    }
    reader.and_then(|r| r.presence(user_id))
}

fn resolve_user_settings(
    account: u64,
    reader: Option<&SqliteReader>,
    live: &LiveStore,
) -> UserSettings {
    let active = live.matches_account(account);
    let sql_s = reader.and_then(SqliteReader::user_settings);
    let live_s = active.then(|| live.user_settings()).flatten();
    let mut settings = match (sql_s, live_s) {
        (Some(base), Some(overlay)) => merge_user_settings(base, overlay),
        (None, Some(s)) | (Some(s), None) => s,
        (None, None) => UserSettings::default(),
    };
    if settings.custom_status.as_ref().is_none_or(CustomStatus::is_empty) && active {
        settings.custom_status = live.custom_status_from_activities(account);
    }
    settings
}

fn resolve_user_guild_setting(
    account: u64,
    reader: Option<&SqliteReader>,
    live: &LiveStore,
    guild_id: Option<u64>,
) -> Option<UserGuildSetting> {
    let live_gs = live
        .matches_account(account)
        .then(|| live.user_guild_setting(guild_id))
        .flatten();
    if live_gs.is_some() {
        return live_gs;
    }
    reader.and_then(|r| r.user_guild_setting(guild_id))
}

fn resolve_draft(
    account: u64,
    reader: Option<&SqliteReader>,
    live: &LiveStore,
    channel_id: u64,
) -> Option<DraftState> {
    let active = live.matches_account(account);
    if active && live.is_channel_deleted(channel_id) {
        return None;
    }
    let live_d = active.then(|| live.draft(channel_id)).flatten();
    if live_d.is_some() {
        return live_d;
    }
    reader.and_then(|r| r.draft(channel_id))
}

/// A server can have hundreds, too many for a batch
fn with_roles(mut entity: Value, reader: Option<&SqliteReader>, lookup: &EntityLookup) -> Value {
    if lookup.kind == EntityKind::Guild {
        if let (Some(fields), Some(roles)) = (entity.as_object_mut(), reader.and_then(|r| r.guild_roles(lookup.id.get()))) {
            fields.insert("roles".into(), roles.into());
        }
    }
    entity
}

fn entity_with(
    account: u64,
    reader: Option<&SqliteReader>,
    live: &LiveStore,
    lookup: &EntityLookup,
) -> Result<Value, Error> {
    lookup.validate().map_err(Error::Invalid)?;
    let id = lookup.id.get();
    let active = live.matches_account(account);
    match lookup.kind {
        EntityKind::User => to_json(&resolve_user(account, reader, live, id, lookup.guild.map(NonZeroU64::get))),
        EntityKind::Guild => {
            let mut guild = to_json(&resolve_guild(account, reader, live, id))?;
            if let (Some(fields), Some(standing)) = (guild.as_object_mut(), reader.and_then(|r| r.guild_standing(id))) {
                fields.extend(standing);
            }
            Ok(guild)
        }
        EntityKind::Channel => {
            let channel = resolve_channel(account, reader, live, id);
            let permissions = channel.as_ref().and_then(|c| {
                // A thread goes by its channel's rules
                let ruled_by = if c.is_thread() { c.parent_id? } else { id };
                reader?.channel_permissions(c.guild_id?, ruled_by, account)
            });
            let mut channel = to_json(&channel)?;
            if let (Some(fields), Some(p)) = (channel.as_object_mut(), permissions) {
                fields.insert("permissions".into(), p.to_string().into());
            }
            Ok(channel)
        }
        EntityKind::Member => {
            let gid = lookup
                .guild
                .ok_or_else(|| Error::Invalid("member lookup requires guild id".into()))?
                .get();
            to_json(&resolve_member(account, reader, live, gid, id))
        }
        EntityKind::ReadState => to_json(&resolve_read_state(account, reader, live, id)),
        EntityKind::Relationship => to_json(&resolve_relationship(account, reader, live, id)),
        EntityKind::Presence => to_json(&resolve_presence(account, reader, live, id)),
        EntityKind::VoiceState => {
            let vs = active.then(|| live.voice_state(id)).flatten();
            to_json(&vs)
        }
        EntityKind::UserGuildSetting => {
            to_json(&resolve_user_guild_setting(account, reader, live, Some(id)))
        }
        EntityKind::Draft => to_json(&resolve_draft(account, reader, live, id)),
        _ => Err(Error::Unsupported),
    }
}

fn entities_with(
    account: u64,
    reader: Option<&SqliteReader>,
    live: &LiveStore,
    batch: &BatchEntityLookup,
) -> Result<Value, Error> {
    batch.validate().map_err(Error::Invalid)?;
    let mut out = Vec::with_capacity(batch.items.len());
    for item in &batch.items {
        out.push(entity_with(account, reader, live, item)?);
    }
    Ok(Value::Array(out))
}

fn snapshot_with(
    account: u64,
    reader: Option<&SqliteReader>,
    live: &LiveStore,
    kind: &StoreKind,
) -> Result<Value, Error> {
    kind.validate().map_err(Error::Invalid)?;
    let active = live.matches_account(account);
    match kind {
        StoreKind::Guilds => {
            let mut by_id: BTreeMap<u64, GuildSummary> = BTreeMap::new();
            if let Some(r) = reader {
                for g in r.guilds() {
                    if !(active && live.is_guild_deleted(g.id)) {
                        by_id.insert(g.id, g);
                    }
                }
            }
            if active {
                for g in live.guilds() {
                    match by_id.remove(&g.id) {
                        Some(base) => {
                            by_id.insert(g.id, merge_guild(base, g.clone()));
                        }
                        None => {
                            by_id.insert(g.id, g.clone());
                        }
                    }
                }
            }
            let list: Vec<GuildSummary> = by_id.into_values().take(MAX_SQLITE_GUILDS).collect();
            to_json(&list)
        }

        StoreKind::Channels { guild, include_threads } => {
            let guild_id = (*guild).map(NonZeroU64::get);
            let mut by_id: BTreeMap<u64, ChannelSummary> = BTreeMap::new();
            if let Some(r) = reader {
                for c in r.channels(guild_id, *include_threads) {
                    if active
                        && (live.is_channel_deleted(c.id)
                            || c.guild_id.is_some_and(|g| live.is_guild_deleted(g)))
                    {
                        continue;
                    }
                    by_id.insert(c.id, c);
                }
            }
            if active {
                for c in live.channels() {
                    if guild_id.is_some_and(|gid| c.guild_id != Some(gid)) {
                        continue;
                    }
                    if !*include_threads && c.is_thread() {
                        continue;
                    }
                    match by_id.remove(&c.id) {
                        Some(base) => {
                            by_id.insert(c.id, merge_channel(base, c.clone()));
                        }
                        None => {
                            by_id.insert(c.id, c.clone());
                        }
                    }
                }
            }
            let mut list: Vec<ChannelSummary> = by_id.into_values().collect();
            list.sort_by_key(|c| (c.guild_id.unwrap_or(0), c.position.unwrap_or(i32::MAX), c.id));
            to_json(&list)
        }

        StoreKind::Users { user_ids } => {
            let mut seen = HashSet::with_capacity(user_ids.len());
            let mut out = Vec::with_capacity(user_ids.len());
            for uid in user_ids {
                let id = uid.get();
                if seen.insert(id) {
                    if let Some(u) = resolve_user(account, reader, live, id, None) {
                        out.push(u);
                    }
                }
            }
            to_json(&out)
        }

        StoreKind::Members { guild, user_ids } => {
            let gid = guild.get();
            if active && live.is_guild_deleted(gid) {
                return to_json(&Vec::<MemberSummary>::new());
            }
            if !user_ids.is_empty() {
                let mut seen = HashSet::with_capacity(user_ids.len());
                let mut out = Vec::with_capacity(user_ids.len());
                for uid in user_ids {
                    let id = uid.get();
                    if seen.insert(id) {
                        if let Some(m) = resolve_member(account, reader, live, gid, id) {
                            out.push(m);
                        }
                    }
                }
                return to_json(&out);
            }
            let mut by_id: BTreeMap<u64, MemberSummary> = BTreeMap::new();
            if let Some(r) = reader {
                for m in r.members_in_guild(gid, &[]) {
                    if !(active && live.is_member_deleted(gid, m.user_id)) {
                        by_id.insert(m.user_id, m);
                    }
                }
            }
            if active {
                for m in live.members_in_guild(gid) {
                    match by_id.remove(&m.user_id) {
                        Some(base) => {
                            by_id.insert(m.user_id, merge_member(base, m));
                        }
                        None => {
                            by_id.insert(m.user_id, m);
                        }
                    }
                }
            }
            let list: Vec<MemberSummary> = by_id.into_values().take(MAX_SQLITE_MEMBERS).collect();
            to_json(&list)
        }

        StoreKind::ReadStates => {
            let mut by_id: BTreeMap<u64, ReadState> = BTreeMap::new();
            if let Some(r) = reader {
                for rs in r.read_states() {
                    if !(active && live.is_channel_deleted(rs.channel_id)) {
                        by_id.insert(rs.channel_id, rs);
                    }
                }
            }
            if active {
                for rs in live.read_states() {
                    match by_id.remove(&rs.channel_id) {
                        Some(base) => {
                            by_id.insert(rs.channel_id, merge_read_state(base, rs.clone()));
                        }
                        None => {
                            by_id.insert(rs.channel_id, rs.clone());
                        }
                    }
                }
            }
            let list: Vec<ReadState> = by_id.into_values().collect();
            to_json(&list)
        }

        StoreKind::Relationships => {
            let mut by_id: BTreeMap<u64, Relationship> = BTreeMap::new();
            if let Some(r) = reader {
                for rel in r.relationships() {
                    if !(active && live.is_relationship_deleted(rel.user_id)) {
                        by_id.insert(rel.user_id, rel);
                    }
                }
            }
            if active {
                for rel in live.relationships() {
                    match by_id.remove(&rel.user_id) {
                        Some(base) => {
                            by_id.insert(rel.user_id, merge_relationship(base, rel.clone()));
                        }
                        None => {
                            by_id.insert(rel.user_id, rel.clone());
                        }
                    }
                }
            }
            let mut list: Vec<Relationship> = by_id.into_values().collect();
            for rel in &mut list {
                if rel.user.is_none() {
                    rel.user = resolve_user(account, reader, live, rel.user_id, None);
                }
            }
            to_json(&list)
        }

        StoreKind::Presences { user_ids } => {
            if !user_ids.is_empty() {
                let mut seen = HashSet::with_capacity(user_ids.len());
                let mut out = Vec::with_capacity(user_ids.len());
                for uid in user_ids {
                    let id = uid.get();
                    if seen.insert(id) {
                        if let Some(p) = resolve_presence(account, reader, live, id) {
                            out.push(p);
                        }
                    }
                }
                return to_json(&out);
            }
            let mut by_id: BTreeMap<u64, Presence> = BTreeMap::new();
            if let Some(r) = reader {
                for p in r.presences(&[]) {
                    by_id.insert(p.user_id, p);
                }
            }
            if active {
                for p in live.presences() {
                    by_id.insert(p.user_id, p.clone());
                }
            }
            let list: Vec<Presence> = by_id.into_values().take(MAX_PRESENCE_IDS).collect();
            to_json(&list)
        }

        StoreKind::Sessions => {
            let mut list = if active { live.sessions() } else { Vec::new() };
            list.sort_by(|a, b| b.active.cmp(&a.active).then_with(|| a.session_id.cmp(&b.session_id)));
            to_json(&list)
        }

        StoreKind::Activities { user_id } => {
            let target = (*user_id).map(NonZeroU64::get).unwrap_or(account);
            let mut out: Vec<Activity> = resolve_presence(account, reader, live, target)
                .map(|p| p.activities)
                .unwrap_or_default();
            if target == account && active {
                let mut sessions = live.sessions();
                sessions.sort_by(|a, b| b.active.cmp(&a.active));
                for sess in sessions {
                    for act in sess.activities {
                        if !out.contains(&act) {
                            out.push(act);
                        }
                    }
                }
            }
            to_json(&out)
        }

        StoreKind::UserSettings => to_json(&resolve_user_settings(account, reader, live)),

        StoreKind::CustomStatus => {
            let cs = resolve_user_settings(account, reader, live)
                .custom_status
                .filter(|c| !c.is_empty());
            to_json(&cs)
        }

        StoreKind::UserGuildSettings { guild } => {
            if let Some(gid) = guild {
                let list: Vec<UserGuildSetting> =
                    resolve_user_guild_setting(account, reader, live, Some(gid.get()))
                        .into_iter()
                        .collect();
                return to_json(&list);
            }
            let mut by_id: BTreeMap<u64, UserGuildSetting> = BTreeMap::new();
            if let Some(r) = reader {
                for gs in r.user_guild_settings() {
                    by_id.insert(gs.guild_id.unwrap_or(0), gs);
                }
            }
            if active {
                for gs in live.user_guild_settings() {
                    by_id.insert(gs.guild_id.unwrap_or(0), gs.clone());
                }
            }
            let list: Vec<UserGuildSetting> = by_id.into_values().collect();
            to_json(&list)
        }

        StoreKind::Quests => {
            let mut by_id: BTreeMap<String, QuestSummary> = BTreeMap::new();
            if let Some(native) = crate::native_ui::quests::read_live_quests() {
                for q in native {
                    by_id.insert(q.id.clone(), q);
                }
            }
            if active {
                for q in live.quests() {
                    match by_id.remove(&q.id) {
                        Some(base) => {
                            by_id.insert(q.id.clone(), merge_quest(base, q));
                        }
                        None => {
                            by_id.insert(q.id.clone(), q);
                        }
                    }
                }
            }
            let list: Vec<QuestSummary> = by_id.into_values().collect();
            to_json(&list)
        }

        StoreKind::VoiceStates { guild } => {
            let mut list = if active {
                live.voice_states((*guild).map(NonZeroU64::get))
            } else {
                Vec::new()
            };
            list.sort_by_key(|v| v.user_id);
            to_json(&list)
        }

        StoreKind::Draft { channel } => {
            to_json(&resolve_draft(account, reader, live, channel.get()))
        }

        _ => Err(Error::Unsupported),
    }
}

fn legacy_lookup_with(
    account: u64,
    reader: Option<&SqliteReader>,
    live: &LiveStore,
    kind: &str,
    id: &str,
) -> Option<String> {
    let active = live.matches_account(account);
    match kind {
        "guild" => {
            let gid = crate::discord::id(id)?;
            let g = resolve_guild(account, reader, live, gid)?;
            let mut obj = json!({
                "id": g.id.to_string(),
                "name": g.name,
            });
            if let Some(icon) = g.icon {
                obj["icon"] = json!(icon);
            }
            if let Some(owner) = g.owner_id {
                obj["owner_id"] = json!(owner.to_string());
            }
            if let Some(count) = g.member_count {
                obj["member_count"] = json!(count);
            }
            if let Some(joined) = g.joined_at {
                obj["joined_at"] = json!(joined);
            }
            if let Some(perms) = g.permissions {
                obj["permissions"] = json!(perms);
            }
            Some(obj.to_string())
        }
        "channel" => {
            let cid = crate::discord::id(id)?;
            let ch = resolve_channel(account, reader, live, cid)?;
            let name = ch.name.clone().or_else(|| {
                if ch.is_dm() && ch.recipient_ids.len() == 1 {
                    resolve_user(account, reader, live, ch.recipient_ids[0], None)
                        .map(|u| u.display_name().to_owned())
                } else {
                    None
                }
            });
            let mut obj = json!({
                "id": ch.id.to_string(),
                "type": ch.kind,
                "dm": ch.is_dm(),
                "nsfw": ch.nsfw,
                "archived": ch.archived,
                "locked": ch.locked,
            });
            if let Some(name) = name {
                obj["name"] = json!(name);
            }
            if let Some(gid) = ch.guild_id {
                obj["guild_id"] = json!(gid.to_string());
            }
            if let Some(pid) = ch.parent_id {
                obj["parent_id"] = json!(pid.to_string());
            }
            if let Some(topic) = ch.topic {
                obj["topic"] = json!(topic);
            }
            if let Some(pos) = ch.position {
                obj["position"] = json!(pos);
            }
            if let Some(last) = ch.last_message_id {
                obj["last_message_id"] = json!(last.to_string());
            }
            if !ch.recipient_ids.is_empty() {
                obj["recipient_ids"] = json!(ch
                    .recipient_ids
                    .iter()
                    .map(|r| r.to_string())
                    .collect::<Vec<_>>());
            }
            Some(obj.to_string())
        }
        "user" => {
            let uid = crate::discord::id(id)?;
            let u = resolve_user(account, reader, live, uid, None)?;
            let mut obj = json!({
                "id": u.id.to_string(),
                "username": u.username,
                "display_name": u.display_name(),
                "bot": u.bot,
                "system": u.system,
                "public_flags": u.public_flags,
            });
            if let Some(gn) = u.global_name {
                obj["global_name"] = json!(gn);
            }
            if let Some(disc) = u.discriminator {
                obj["discriminator"] = json!(disc);
            }
            if let Some(av) = u.avatar {
                obj["avatar"] = json!(av);
            }
            Some(obj.to_string())
        }
        "member" => {
            let (g_str, u_str) = id.split_once('/').or_else(|| id.split_once(':'))?;
            let (gid, uid) = (crate::discord::id(g_str)?, crate::discord::id(u_str)?);
            let m = resolve_member(account, reader, live, gid, uid)?;
            let mut obj = json!({
                "guild_id": m.guild_id.to_string(),
                "user_id": m.user_id.to_string(),
                "roles": m.roles.iter().map(|r| r.to_string()).collect::<Vec<_>>(),
            });
            if let Some(nick) = m.nick {
                obj["nick"] = json!(nick);
            }
            if let Some(av) = m.avatar {
                obj["avatar"] = json!(av);
            }
            if let Some(joined) = m.joined_at {
                obj["joined_at"] = json!(joined);
            }
            if let Some(cdu) = m.communication_disabled_until {
                obj["communication_disabled_until"] = json!(cdu);
            }
            if let Some(perms) = m.permissions {
                obj["permissions"] = json!(perms);
            }
            Some(obj.to_string())
        }
        "voice_state" => {
            let uid = crate::discord::id(id)?;
            let vs = active.then(|| live.voice_state(uid)).flatten()?;
            let mut obj = json!({
                "user_id": vs.user_id.to_string(),
                "mute": vs.mute,
                "deaf": vs.deaf,
                "self_mute": vs.self_mute,
                "self_deaf": vs.self_deaf,
                "self_stream": vs.self_stream,
                "self_video": vs.self_video,
                "suppress": vs.suppress,
            });
            if let Some(gid) = vs.guild_id {
                obj["guild_id"] = json!(gid.to_string());
            }
            if let Some(cid) = vs.channel_id {
                obj["channel_id"] = json!(cid.to_string());
            }
            Some(obj.to_string())
        }
        _ => None,
    }
}

// ---- Shared tolerant JSON parsers & struct mergers ----------------------------------------------

pub(super) fn parse_snowflake(v: &Value) -> Option<u64> {
    match v {
        Value::String(s) => s.trim().parse::<u64>().ok().filter(|&n| n != 0),
        Value::Number(n) => n.as_u64().filter(|&n| n != 0),
        _ => None,
    }
}

pub(super) fn parse_u64_lenient(v: &Value) -> Option<u64> {
    match v {
        Value::Number(n) => n.as_u64().or_else(|| n.as_f64().filter(|f| *f >= 0.0).map(|f| f as u64)),
        Value::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
}

pub(super) fn parse_key_u64(k: &str) -> Option<u64> {
    let trimmed = k.trim().trim_start_matches('0');
    if trimmed.is_empty() || trimmed.len() > 20 || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    trimmed.parse::<u64>().ok().filter(|&n| n != 0)
}

pub(super) fn opt_str(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn parse_snowflake_vec(v: Option<&Value>) -> Vec<u64> {
    let Some(arr) = v.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter().filter_map(parse_snowflake).collect()
}

pub(super) fn parse_user(v: &Value, fallback_id: Option<u64>) -> Option<UserSummary> {
    let obj = v.as_object()?;
    let id = obj.get("id").and_then(parse_snowflake).or(fallback_id)?;
    Some(UserSummary {
        id,
        username: obj
            .get("username")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        global_name: opt_str(obj.get("global_name")),
        discriminator: opt_str(obj.get("discriminator")),
        avatar: opt_str(obj.get("avatar")),
        bot: obj.get("bot").and_then(Value::as_bool).unwrap_or(false),
        system: obj.get("system").and_then(Value::as_bool).unwrap_or(false),
        public_flags: obj
            .get("public_flags")
            .or_else(|| obj.get("flags"))
            .and_then(parse_u64_lenient)
            .unwrap_or(0),
    })
}

pub(super) fn merge_user(base: UserSummary, overlay: UserSummary) -> UserSummary {
    UserSummary {
        id: overlay.id,
        username: if overlay.username.is_empty() { base.username } else { overlay.username },
        global_name: overlay.global_name.or(base.global_name),
        discriminator: overlay.discriminator.or(base.discriminator),
        avatar: overlay.avatar.or(base.avatar),
        bot: overlay.bot || base.bot,
        system: overlay.system || base.system,
        public_flags: if overlay.public_flags != 0 { overlay.public_flags } else { base.public_flags },
    }
}

pub(super) fn parse_guild(v: &Value, fallback_id: Option<u64>) -> Option<GuildSummary> {
    let obj = v.as_object()?;
    let props = obj.get("properties").and_then(Value::as_object);
    let field = |k: &str| props.and_then(|p| p.get(k)).or_else(|| obj.get(k));
    let id = obj
        .get("id")
        .and_then(parse_snowflake)
        .or_else(|| props.and_then(|p| p.get("id")).and_then(parse_snowflake))
        .or(fallback_id)?;
    Some(GuildSummary {
        id,
        name: field("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        icon: opt_str(field("icon")),
        owner_id: field("owner_id").and_then(parse_snowflake),
        member_count: obj
            .get("member_count")
            .or_else(|| field("member_count"))
            .and_then(parse_u64_lenient)
            .map(|n| n.min(u32::MAX as u64) as u32),
        joined_at: opt_str(obj.get("joined_at").or_else(|| field("joined_at"))),
        permissions: opt_str(obj.get("permissions").or_else(|| field("permissions"))),
    })
}

pub(super) fn merge_guild(base: GuildSummary, overlay: GuildSummary) -> GuildSummary {
    GuildSummary {
        id: overlay.id,
        name: if overlay.name.is_empty() { base.name } else { overlay.name },
        icon: overlay.icon.or(base.icon),
        owner_id: overlay.owner_id.or(base.owner_id),
        member_count: overlay.member_count.or(base.member_count),
        joined_at: overlay.joined_at.or(base.joined_at),
        permissions: overlay.permissions.or(base.permissions),
    }
}

pub(super) fn parse_channel(
    v: &Value,
    fallback_id: Option<u64>,
    fallback_guild: Option<u64>,
) -> Option<ChannelSummary> {
    let obj = v.as_object()?;
    let id = obj.get("id").and_then(parse_snowflake).or(fallback_id)?;
    let kind = obj
        .get("type")
        .or_else(|| obj.get("kind"))
        .and_then(parse_u64_lenient)
        .unwrap_or(0)
        .min(u16::MAX as u64) as u16;
    let mut recipient_ids = parse_snowflake_vec(obj.get("recipient_ids"));
    if recipient_ids.is_empty() {
        if let Some(arr) = obj.get("recipients").and_then(Value::as_array) {
            recipient_ids = arr
                .iter()
                .filter_map(|u| u.get("id").and_then(parse_snowflake))
                .collect();
        }
    }
    let guild_id = obj
        .get("guild_id")
        .and_then(parse_snowflake)
        .or_else(|| if matches!(kind, 1 | 3) { None } else { fallback_guild });
    let meta = obj.get("thread_metadata").and_then(Value::as_object);
    let archived = meta
        .and_then(|m| m.get("archived"))
        .or_else(|| obj.get("archived"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let locked = meta
        .and_then(|m| m.get("locked"))
        .or_else(|| obj.get("locked"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(ChannelSummary {
        id,
        kind,
        guild_id,
        parent_id: obj.get("parent_id").and_then(parse_snowflake),
        name: opt_str(obj.get("name")),
        topic: opt_str(obj.get("topic")),
        position: obj
            .get("position")
            .and_then(Value::as_i64)
            .and_then(|n| i32::try_from(n).ok()),
        last_message_id: obj.get("last_message_id").and_then(parse_snowflake),
        recipient_ids,
        nsfw: obj.get("nsfw").and_then(Value::as_bool).unwrap_or(false),
        archived,
        locked,
    })
}

pub(super) fn merge_channel(base: ChannelSummary, overlay: ChannelSummary) -> ChannelSummary {
    ChannelSummary {
        id: overlay.id,
        kind: if overlay.kind != 0 { overlay.kind } else { base.kind },
        guild_id: overlay.guild_id.or(base.guild_id),
        parent_id: overlay.parent_id.or(base.parent_id),
        name: overlay.name.or(base.name),
        topic: overlay.topic.or(base.topic),
        position: overlay.position.or(base.position),
        last_message_id: overlay.last_message_id.or(base.last_message_id),
        recipient_ids: if overlay.recipient_ids.is_empty() {
            base.recipient_ids
        } else {
            overlay.recipient_ids
        },
        nsfw: overlay.nsfw,
        archived: overlay.archived,
        locked: overlay.locked,
    }
}

pub(super) fn parse_member(
    v: &Value,
    fallback_guild: Option<u64>,
    fallback_user: Option<u64>,
) -> Option<MemberSummary> {
    let obj = v.as_object()?;
    let guild_id = obj
        .get("guild_id")
        .and_then(parse_snowflake)
        .or(fallback_guild)?;
    let user_id = obj
        .get("user_id")
        .and_then(parse_snowflake)
        .or_else(|| obj.get("user").and_then(|u| u.get("id")).and_then(parse_snowflake))
        .or(fallback_user)?;
    Some(MemberSummary {
        guild_id,
        user_id,
        nick: opt_str(obj.get("nick")),
        avatar: opt_str(obj.get("avatar")),
        roles: parse_snowflake_vec(obj.get("roles")),
        joined_at: opt_str(obj.get("joined_at")),
        communication_disabled_until: opt_str(obj.get("communication_disabled_until")),
        permissions: opt_str(obj.get("permissions")),
    })
}

pub(super) fn merge_member(base: MemberSummary, overlay: MemberSummary) -> MemberSummary {
    MemberSummary {
        guild_id: overlay.guild_id,
        user_id: overlay.user_id,
        nick: overlay.nick.or(base.nick),
        avatar: overlay.avatar.or(base.avatar),
        roles: if overlay.roles.is_empty() { base.roles } else { overlay.roles },
        joined_at: overlay.joined_at.or(base.joined_at),
        communication_disabled_until: overlay
            .communication_disabled_until
            .or(base.communication_disabled_until),
        permissions: overlay.permissions.or(base.permissions),
    }
}

pub(super) fn parse_read_state(v: &Value, fallback_channel: Option<u64>) -> Option<ReadState> {
    let obj = v.as_object()?;
    let channel_id = obj
        .get("channel_id")
        .or_else(|| obj.get("id"))
        .and_then(parse_snowflake)
        .or(fallback_channel)?;
    Some(ReadState {
        channel_id,
        last_message_id: obj.get("last_message_id").and_then(parse_snowflake),
        mention_count: obj
            .get("mention_count")
            .and_then(parse_u64_lenient)
            .unwrap_or(0)
            .min(u32::MAX as u64) as u32,
        last_pin_timestamp: opt_str(obj.get("last_pin_timestamp")),
        flags: obj.get("flags").and_then(parse_u64_lenient).unwrap_or(0),
    })
}

pub(super) fn merge_read_state(base: ReadState, overlay: ReadState) -> ReadState {
    ReadState {
        channel_id: overlay.channel_id,
        last_message_id: overlay.last_message_id.or(base.last_message_id),
        mention_count: overlay.mention_count,
        last_pin_timestamp: overlay.last_pin_timestamp.or(base.last_pin_timestamp),
        flags: if overlay.flags != 0 { overlay.flags } else { base.flags },
    }
}

pub(super) fn parse_relationship(v: &Value, fallback_user: Option<u64>) -> Option<Relationship> {
    let obj = v.as_object()?;
    let user_id = obj
        .get("user_id")
        .or_else(|| obj.get("id"))
        .and_then(parse_snowflake)
        .or_else(|| obj.get("user").and_then(|u| u.get("id")).and_then(parse_snowflake))
        .or(fallback_user)?;
    let kind = obj
        .get("type")
        .or_else(|| obj.get("kind"))
        .and_then(parse_u64_lenient)
        .unwrap_or(0)
        .min(u8::MAX as u64) as u8;
    let user = obj.get("user").and_then(|u| parse_user(u, Some(user_id)));
    Some(Relationship {
        user_id,
        kind,
        nickname: opt_str(obj.get("nickname")),
        since: opt_str(obj.get("since")),
        user,
    })
}

pub(super) fn merge_relationship(base: Relationship, overlay: Relationship) -> Relationship {
    Relationship {
        user_id: overlay.user_id,
        kind: if overlay.kind != 0 { overlay.kind } else { base.kind },
        nickname: overlay.nickname.or(base.nickname),
        since: overlay.since.or(base.since),
        user: match (base.user, overlay.user) {
            (Some(b), Some(o)) => Some(merge_user(b, o)),
            (None, Some(u)) | (Some(u), None) => Some(u),
            (None, None) => None,
        },
    }
}

pub(super) fn parse_client_status(v: &Value) -> ClientStatus {
    let Some(obj) = v.as_object() else {
        return ClientStatus::default();
    };
    ClientStatus {
        desktop: opt_str(obj.get("desktop")),
        mobile: opt_str(obj.get("mobile")),
        web: opt_str(obj.get("web")),
        embedded: opt_str(obj.get("embedded")),
    }
}

pub(super) fn parse_activity(v: &Value) -> Option<Activity> {
    let obj = v.as_object()?;
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let kind = obj
        .get("type")
        .or_else(|| obj.get("kind"))
        .and_then(parse_u64_lenient)
        .unwrap_or(0)
        .min(u8::MAX as u64) as u8;
    Some(Activity {
        name,
        kind,
        application_id: obj.get("application_id").and_then(parse_snowflake),
        details: opt_str(obj.get("details")),
        state: opt_str(obj.get("state")),
        url: opt_str(obj.get("url")),
        sync_id: opt_str(obj.get("sync_id")),
        start_ms: v
            .pointer("/timestamps/start")
            .or_else(|| obj.get("start_ms"))
            .and_then(parse_u64_lenient),
        end_ms: v
            .pointer("/timestamps/end")
            .or_else(|| obj.get("end_ms"))
            .and_then(parse_u64_lenient),
        large_text: opt_str(v.pointer("/assets/large_text").or_else(|| obj.get("large_text"))),
        small_text: opt_str(v.pointer("/assets/small_text").or_else(|| obj.get("small_text"))),
        emoji_name: opt_str(v.pointer("/emoji/name").or_else(|| obj.get("emoji_name"))),
        emoji_id: v
            .pointer("/emoji/id")
            .or_else(|| obj.get("emoji_id"))
            .and_then(parse_snowflake),
    })
}

pub(super) fn parse_activities(v: &Value) -> Vec<Activity> {
    let Some(arr) = v.as_array() else {
        return Vec::new();
    };
    arr.iter().take(32).filter_map(parse_activity).collect()
}

pub(super) fn parse_presence(v: &Value, fallback_user: Option<u64>) -> Option<Presence> {
    let obj = v.as_object()?;
    let user_id = obj
        .get("user_id")
        .and_then(parse_snowflake)
        .or_else(|| obj.get("user").and_then(|u| u.get("id")).and_then(parse_snowflake))
        .or(fallback_user)?;
    let client_status = obj
        .get("client_status")
        .map(parse_client_status)
        .unwrap_or_default();
    let mut status = opt_str(obj.get("status")).unwrap_or_default();
    if status.is_empty() && client_status.is_online() {
        status = "online".into();
    }
    let activities = obj.get("activities").map(parse_activities).unwrap_or_default();
    Some(Presence { user_id, status, client_status, activities })
}

pub(super) fn parse_session(v: &Value) -> Option<Session> {
    let obj = v.as_object()?;
    let session_id = opt_str(obj.get("session_id")).unwrap_or_default();
    let status = opt_str(obj.get("status")).unwrap_or_default();
    let client = opt_str(v.pointer("/client_info/client").or_else(|| obj.get("client")))
        .unwrap_or_default();
    let os = opt_str(v.pointer("/client_info/os").or_else(|| obj.get("os")));
    let active = obj.get("active").and_then(Value::as_bool).unwrap_or(false);
    let activities = obj.get("activities").map(parse_activities).unwrap_or_default();
    Some(Session { session_id, status, client, os, active, activities })
}

fn parse_custom_status(v: &Value) -> Option<CustomStatus> {
    let obj = v.as_object()?;
    let cs = CustomStatus {
        text: opt_str(obj.get("text")),
        emoji_name: opt_str(obj.get("emoji_name")),
        emoji_id: obj.get("emoji_id").and_then(parse_snowflake),
        expires_at_ms: obj
            .get("expires_at_ms")
            .or_else(|| obj.get("expires_at"))
            .and_then(parse_u64_lenient),
    };
    (!cs.is_empty()).then_some(cs)
}

pub(super) fn parse_user_settings(v: &Value) -> Option<UserSettings> {
    let obj = v.as_object()?;
    let status_node = obj.get("status");
    let status = match status_node {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(Value::Object(m)) => opt_str(m.get("status")),
        _ => None,
    };
    let custom_status = obj
        .get("custom_status")
        .or_else(|| status_node.and_then(|s| s.get("custom_status")))
        .and_then(parse_custom_status);
    let show_current_game = obj
        .get("show_current_game")
        .or_else(|| status_node.and_then(|s| s.get("show_current_game")))
        .and_then(Value::as_bool);
    let inline_embed_media = obj
        .get("inline_embed_media")
        .or_else(|| v.pointer("/text_and_images/inline_embed_media"))
        .and_then(Value::as_bool);
    let locale = opt_str(obj.get("locale").or_else(|| v.pointer("/localization/locale")));
    let render_reactions = obj
        .get("render_reactions")
        .or_else(|| v.pointer("/text_and_images/render_reactions"))
        .and_then(Value::as_bool);
    let suppress_notifications = obj
        .get("suppress_notifications")
        .or_else(|| v.pointer("/notifications/suppress_notifications"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let any_field = status.is_some()
        || custom_status.is_some()
        || show_current_game.is_some()
        || inline_embed_media.is_some()
        || locale.is_some()
        || render_reactions.is_some()
        || obj.contains_key("suppress_notifications")
        || v.pointer("/notifications/suppress_notifications").is_some()
        || obj.contains_key("custom_status");
    any_field.then_some(UserSettings {
        status,
        custom_status,
        show_current_game,
        inline_embed_media,
        locale,
        render_reactions,
        suppress_notifications,
    })
}

pub(super) fn merge_user_settings(base: UserSettings, overlay: UserSettings) -> UserSettings {
    UserSettings {
        status: overlay.status.or(base.status),
        custom_status: overlay.custom_status.or(base.custom_status),
        show_current_game: overlay.show_current_game.or(base.show_current_game),
        inline_embed_media: overlay.inline_embed_media.or(base.inline_embed_media),
        locale: overlay.locale.or(base.locale),
        render_reactions: overlay.render_reactions.or(base.render_reactions),
        suppress_notifications: overlay.suppress_notifications || base.suppress_notifications,
    }
}

pub(super) fn parse_user_guild_setting(
    v: &Value,
    fallback_guild: Option<u64>,
) -> Option<UserGuildSetting> {
    let obj = v.as_object()?;
    let guild_id = obj
        .get("guild_id")
        .and_then(parse_snowflake)
        .or(fallback_guild);
    let channel_overrides = obj
        .get("channel_overrides")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|o| {
                    let o = o.as_object()?;
                    let channel_id = o.get("channel_id").and_then(parse_snowflake)?;
                    Some(ChannelOverride {
                        channel_id,
                        muted: o.get("muted").and_then(Value::as_bool).unwrap_or(false),
                        message_notifications: o
                            .get("message_notifications")
                            .and_then(parse_u64_lenient)
                            .unwrap_or(0)
                            .min(u8::MAX as u64) as u8,
                        collapsed: o.get("collapsed").and_then(Value::as_bool).unwrap_or(false),
                        flags: o.get("flags").and_then(parse_u64_lenient).unwrap_or(0),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(UserGuildSetting {
        guild_id,
        muted: obj.get("muted").and_then(Value::as_bool).unwrap_or(false),
        suppress_everyone: obj
            .get("suppress_everyone")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        suppress_roles: obj
            .get("suppress_roles")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        message_notifications: obj
            .get("message_notifications")
            .and_then(parse_u64_lenient)
            .unwrap_or(0)
            .min(u8::MAX as u64) as u8,
        flags: obj.get("flags").and_then(parse_u64_lenient).unwrap_or(0),
        channel_overrides,
    })
}

pub(super) fn parse_voice_state(v: &Value, fallback_guild: Option<u64>) -> Option<VoiceState> {
    let obj = v.as_object()?;
    let user_id = obj
        .get("user_id")
        .and_then(parse_snowflake)
        .or_else(|| v.pointer("/member/user/id").and_then(parse_snowflake))?;
    Some(VoiceState {
        user_id,
        guild_id: obj.get("guild_id").and_then(parse_snowflake).or(fallback_guild),
        channel_id: obj.get("channel_id").and_then(parse_snowflake),
        mute: obj.get("mute").and_then(Value::as_bool).unwrap_or(false),
        deaf: obj.get("deaf").and_then(Value::as_bool).unwrap_or(false),
        self_mute: obj.get("self_mute").and_then(Value::as_bool).unwrap_or(false),
        self_deaf: obj.get("self_deaf").and_then(Value::as_bool).unwrap_or(false),
        self_stream: obj.get("self_stream").and_then(Value::as_bool).unwrap_or(false),
        self_video: obj.get("self_video").and_then(Value::as_bool).unwrap_or(false),
        suppress: obj.get("suppress").and_then(Value::as_bool).unwrap_or(false),
    })
}

/// Minimal ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SS...`) parser returning Unix seconds.
pub(crate) fn parse_iso_secs(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let num = |start: usize, len: usize| std::str::from_utf8(b.get(start..start + len)?).ok()?.parse::<i64>().ok();
    let y = num(0, 4)?;
    let m = num(5, 2)?;
    let d = num(8, 2)?;
    let hh = num(11, 2)?;
    let mm = num(14, 2)?;
    let ss = num(17, 2)?;
    if !(1970..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 59 {
        return None;
    }
    // Howard Hinnant's civil-from-days inverse.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days.checked_mul(86_400)?.checked_add(hh * 3_600 + mm * 60 + ss)?;
    u64::try_from(secs).ok()
}

pub(super) fn parse_quest(v: &Value) -> Option<QuestSummary> {
    let obj = v.as_object()?;
    let us = obj.get("user_status").and_then(Value::as_object);
    let id = opt_str(
        us.and_then(|u| u.get("quest_id"))
            .or_else(|| obj.get("quest_id"))
            .or_else(|| obj.get("id")),
    )?;
    let name = opt_str(
        v.pointer("/config/messages/quest_name")
            .or_else(|| obj.get("name")),
    )
    .unwrap_or_default();
    let application_id = v
        .pointer("/config/application/id")
        .or_else(|| obj.get("application_id"))
        .and_then(parse_snowflake);
    let application_name = opt_str(
        v.pointer("/config/application/name")
            .or_else(|| obj.get("application_name")),
    );

    let mut task_name = opt_str(obj.get("task_name"));
    let mut target_seconds = obj
        .get("target_seconds")
        .and_then(parse_u64_lenient)
        .unwrap_or(0);
    let stream_progress_seconds = obj
        .get("stream_progress_seconds")
        .or_else(|| us.and_then(|u| u.get("stream_progress_seconds")))
        .and_then(parse_u64_lenient)
        .unwrap_or(0);
    let mut progress_seconds = obj
        .get("progress_seconds")
        .and_then(parse_u64_lenient)
        .unwrap_or(stream_progress_seconds);

    let mut tasks_by_name: BTreeMap<String, QuestTaskSummary> = BTreeMap::new();
    let task_cfg = v
        .pointer("/config/task_config_v2")
        .or_else(|| v.pointer("/config/task_config"));
    let join_operator = task_cfg
        .and_then(|tc| opt_str(tc.get("join_operator")))
        .or_else(|| opt_str(obj.get("join_operator")));
    if let Some(cfg_tasks) = task_cfg.and_then(|tc| tc.get("tasks")).and_then(Value::as_object) {
        for (k, entry) in cfg_tasks {
            let event_name = opt_str(entry.get("event_name")).unwrap_or_else(|| k.clone());
            let target = entry.get("target").and_then(parse_u64_lenient).unwrap_or(0);
            if task_name.is_none() {
                task_name = Some(event_name.clone());
            }
            if target_seconds == 0 && target > 0 {
                target_seconds = target;
            }
            tasks_by_name.insert(
                event_name.clone(),
                QuestTaskSummary { event_name, target_seconds: target, progress_seconds: 0, completed_at: None },
            );
        }
    }
    if let Some(progress_map) = us
        .and_then(|u| u.get("progress"))
        .or_else(|| obj.get("progress"))
        .and_then(Value::as_object)
    {
        for (k, entry) in progress_map {
            let event_name = opt_str(entry.get("event_name")).unwrap_or_else(|| k.clone());
            let val = entry.get("value").and_then(parse_u64_lenient).unwrap_or(0);
            let target = entry.get("target").and_then(parse_u64_lenient).unwrap_or(0);
            let completed_at = entry.get("completed_at").and_then(|cv| {
                cv.as_u64().or_else(|| cv.as_str().and_then(parse_iso_secs))
            });
            if task_name.is_none() {
                task_name = Some(event_name.clone());
            }
            progress_seconds = progress_seconds.max(val);
            if target > 0 {
                target_seconds = target_seconds.max(target);
            }
            let slot = tasks_by_name.entry(event_name.clone()).or_insert_with(|| QuestTaskSummary {
                event_name,
                target_seconds: target,
                progress_seconds: val,
                completed_at,
            });
            slot.progress_seconds = slot.progress_seconds.max(val);
            if target > 0 {
                slot.target_seconds = slot.target_seconds.max(target);
            }
            slot.completed_at = completed_at.or(slot.completed_at);
        }
    }
    let mut rewards = Vec::new();
    if let Some(arr) = v
        .pointer("/config/rewards_config/rewards")
        .or_else(|| obj.get("rewards"))
        .and_then(Value::as_array)
    {
        for r in arr {
            let kind = r
                .get("type")
                .or_else(|| r.get("kind"))
                .and_then(parse_u64_lenient)
                .unwrap_or(0)
                .min(u8::MAX as u64) as u8;
            let orb_quantity = r.get("orb_quantity").and_then(parse_u64_lenient);
            let rname = opt_str(
                r.pointer("/messages/name")
                    .or_else(|| r.get("name")),
            )
            .unwrap_or_default();
            let name_with_article = opt_str(
                r.pointer("/messages/name_with_article")
                    .or_else(|| r.get("name_with_article")),
            );
            rewards.push(QuestRewardSummary { kind, orb_quantity, name: rname, name_with_article });
        }
    }
    let starts_at = v
        .pointer("/config/starts_at")
        .or_else(|| obj.get("starts_at"))
        .and_then(|sv| sv.as_u64().or_else(|| sv.as_str().and_then(parse_iso_secs)));
    let excluded = obj.get("excluded").and_then(Value::as_bool).unwrap_or(false);
    let cta_link = opt_str(
        v.pointer("/config/cta_config/link")
            .or_else(|| obj.get("cta_link")),
    );

    Some(QuestSummary {
        id,
        name,
        application_id,
        application_name,
        task_name,
        target_seconds,
        progress_seconds,
        starts_at,
        enrolled_at: opt_str(
            us.and_then(|u| u.get("enrolled_at"))
                .or_else(|| obj.get("enrolled_at")),
        ),
        completed_at: opt_str(
            us.and_then(|u| u.get("completed_at"))
                .or_else(|| obj.get("completed_at")),
        ),
        claimed_at: opt_str(
            us.and_then(|u| u.get("claimed_at"))
                .or_else(|| obj.get("claimed_at")),
        ),
        expires_at: opt_str(
            v.pointer("/config/expires_at")
                .or_else(|| obj.get("expires_at")),
        ),
        tasks: tasks_by_name.into_values().collect(),
        rewards,
        stream_progress_seconds,
        excluded,
        join_operator,
        cta_link,
    })
}

pub(super) fn merge_quest(base: QuestSummary, overlay: QuestSummary) -> QuestSummary {
    let tasks = if overlay.tasks.is_empty() { base.tasks } else { overlay.tasks };
    let rewards = if overlay.rewards.is_empty() { base.rewards } else { overlay.rewards };
    QuestSummary {
        id: overlay.id,
        name: if overlay.name.is_empty() { base.name } else { overlay.name },
        application_id: overlay.application_id.or(base.application_id),
        application_name: overlay.application_name.or(base.application_name),
        task_name: overlay.task_name.or(base.task_name),
        target_seconds: if overlay.target_seconds != 0 {
            overlay.target_seconds
        } else {
            base.target_seconds
        },
        progress_seconds: overlay.progress_seconds.max(base.progress_seconds),
        starts_at: overlay.starts_at.or(base.starts_at),
        enrolled_at: overlay.enrolled_at.or(base.enrolled_at),
        completed_at: overlay.completed_at.or(base.completed_at),
        claimed_at: overlay.claimed_at.or(base.claimed_at),
        expires_at: overlay.expires_at.or(base.expires_at),
        tasks,
        rewards,
        stream_progress_seconds: overlay.stream_progress_seconds.max(base.stream_progress_seconds),
        excluded: overlay.excluded || base.excluded,
        join_operator: overlay.join_operator.or(base.join_operator),
        cta_link: overlay.cta_link.or(base.cta_link),
    }
}

pub(super) fn parse_draft(v: &Value, fallback_channel: Option<u64>) -> Option<DraftState> {
    if let Value::String(s) = v {
        let channel_id = fallback_channel?;
        return (!s.is_empty()).then(|| DraftState {
            channel_id,
            content: s.clone(),
            reply_message_id: None,
            reply_mention_author: None,
        });
    }
    let obj = v.as_object()?;
    let channel_id = obj
        .get("channel_id")
        .and_then(parse_snowflake)
        .or(fallback_channel)?;
    let content = obj
        .get("content")
        .or_else(|| obj.get("draft"))
        .or_else(|| obj.get("text"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let reply_message_id = obj
        .get("reply_message_id")
        .or_else(|| v.pointer("/reply/message_id"))
        .or_else(|| v.pointer("/message_reference/message_id"))
        .and_then(parse_snowflake);
    let reply_mention_author = obj
        .get("reply_mention_author")
        .or_else(|| v.pointer("/reply/mention_author"))
        .or_else(|| obj.get("should_mention"))
        .and_then(Value::as_bool);
    if content.is_empty() && reply_message_id.is_none() {
        return None;
    }
    Some(DraftState { channel_id, content, reply_message_id, reply_mention_author })
}

// ---- Unit tests ---------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn nz(v: u64) -> NonZeroU64 {
        NonZeroU64::new(v).unwrap()
    }

    struct TempStore {
        root: PathBuf,
    }

    impl TempStore {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(1);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "evi-stores-test-{tag}-{}-{n}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            Self { root }
        }

        fn create_db(&self, account: u64, populate: impl FnOnce(&Connection)) -> SqliteStore {
            let dir = self.root.join(account.to_string());
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("cache.sqlite");
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "PRAGMA journal_mode = WAL;
                 CREATE TABLE users (k TEXT PRIMARY KEY NOT NULL, v BLOB NOT NULL);
                 CREATE TABLE guild_properties (k TEXT PRIMARY KEY NOT NULL, v BLOB NOT NULL);
                 CREATE TABLE channels (k TEXT PRIMARY KEY NOT NULL, v BLOB NOT NULL);
                 CREATE TABLE roles (k TEXT PRIMARY KEY NOT NULL, v BLOB NOT NULL);
                 CREATE TABLE members (k TEXT PRIMARY KEY NOT NULL, v BLOB NOT NULL);
                 CREATE TABLE read_states (k TEXT PRIMARY KEY NOT NULL, v BLOB NOT NULL);
                 CREATE TABLE relationships (k TEXT PRIMARY KEY NOT NULL, v BLOB NOT NULL);
                 CREATE TABLE presences (k TEXT PRIMARY KEY NOT NULL, v BLOB NOT NULL);
                 CREATE TABLE user_settings_proto (k TEXT PRIMARY KEY NOT NULL, v BLOB NOT NULL);
                 CREATE TABLE user_guild_settings (k TEXT PRIMARY KEY NOT NULL, v BLOB NOT NULL);
                 CREATE TABLE drafts (k TEXT PRIMARY KEY NOT NULL, v BLOB NOT NULL);
                 CREATE TABLE message_windows (k TEXT PRIMARY KEY NOT NULL, v BLOB NOT NULL);",
            )
            .unwrap();
            populate(&conn);
            drop(conn);
            SqliteStore::from_path(path)
        }
    }

    impl Drop for TempStore {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn put(conn: &Connection, table: &str, key: &str, val: Value) {
        let sql = format!("INSERT INTO \"{table}\" (k, v) VALUES (?1, ?2)");
        conn.execute(&sql, rusqlite::params![key, val.to_string().into_bytes()])
            .unwrap();
    }

    fn pad(id: u64) -> String {
        format!("{id:020}")
    }

    fn seed_fixture(conn: &Connection) {
        put(
            conn,
            "users",
            &pad(101),
            json!({"id":"101","username":"alice","global_name":"Alice","avatar":"av1","public_flags":64}),
        );
        put(
            conn,
            "users",
            &pad(202),
            json!({"id":"202","username":"bob","global_name":"Bob","bot":false}),
        );
        put(
            conn,
            "guild_properties",
            &pad(10),
            json!({"id":"10","name":"Workshop","icon":"ic10","owner_id":"101","member_count":42,"joined_at":"2025-01-01T00:00:00Z"}),
        );
        put(
            conn,
            "channels",
            &format!("{}:{}", pad(10), pad(100)),
            json!({"id":"100","type":0,"guild_id":"10","name":"general","topic":"Welcome","position":1,"last_message_id":"9001","nsfw":false}),
        );
        put(
            conn,
            "channels",
            &format!("{}:{}", pad(10), pad(101)),
            json!({"id":"101","type":11,"guild_id":"10","parent_id":"100","name":"thread-1","thread_metadata":{"archived":false,"locked":true}}),
        );
        put(
            conn,
            "channels",
            &format!("{}:{}", pad(0), pad(102)),
            json!({"id":"102","type":1,"recipient_ids":["202"],"last_message_id":"9002"}),
        );
        put(
            conn,
            "roles",
            &format!("{}:{}", pad(10), pad(500)),
            json!({"id":"500","name":"Maintainer","color":12345}),
        );
        put(
            conn,
            "members",
            &format!("{}:{}", pad(10), pad(202)),
            json!({"guild_id":"10","user_id":"202","nick":"Bobby","roles":["500"],"joined_at":"2025-02-01T00:00:00Z"}),
        );
        put(
            conn,
            "read_states",
            &pad(100),
            json!({"id":"100","last_message_id":"9000","mention_count":3,"flags":1}),
        );
        put(
            conn,
            "relationships",
            &pad(202),
            json!({"id":"202","type":1,"nickname":"Bestie","since":"2024-05-01T00:00:00Z"}),
        );
        put(
            conn,
            "presences",
            &pad(202),
            json!({"user_id":"202","status":"idle","client_status":{"desktop":"idle"},"activities":[{"name":"Rust","type":0,"details":"Coding"}]}),
        );
        put(
            conn,
            "user_settings_proto",
            "preloaded",
            json!({
                "status": {
                    "status": "dnd",
                    "custom_status": { "text": "Building stores", "emoji_name": "hammer", "expires_at_ms": 1800000000000u64 },
                    "show_current_game": true
                },
                "text_and_images": { "inline_embed_media": true, "render_reactions": true },
                "localization": { "locale": "en-US" },
                "notifications": { "suppress_notifications": true }
            }),
        );
        put(
            conn,
            "user_guild_settings",
            &pad(10),
            json!({
                "guild_id": "10",
                "muted": true,
                "suppress_everyone": true,
                "suppress_roles": false,
                "message_notifications": 1,
                "flags": 2,
                "channel_overrides": [{"channel_id":"100","muted":true,"message_notifications":2,"collapsed":false,"flags":0}]
            }),
        );
        put(
            conn,
            "drafts",
            &pad(100),
            json!({"channel_id":"100","content":"hello draft","reply":{"message_id":"9001","mention_author":false}}),
        );
        put(
            conn,
            "message_windows",
            &pad(100),
            json!([{"oldest_id":"8000","newest_id":"9001"}]),
        );
    }

    #[test]
    fn sqlite_reads_all_tables_and_entities_while_writer_open() {
        let tmp = TempStore::new("full");
        let store = tmp.create_db(101, seed_fixture);
        // Keep a writer handle open (just like live Phoenix WAL) while reading.
        let _phoenix = Connection::open(tmp.root.join("101").join("cache.sqlite")).unwrap();
        let reader = store.open().unwrap();
        let live = LiveStore::default();

        // Roles & message_windows direct SQLite helpers
        assert_eq!(reader.roles_for_guild(10).len(), 1);
        assert_eq!(reader.message_windows(100).len(), 1);

        // Every EntityLookup kind (SQLite-backed)
        let u: UserSummary = serde_json::from_value(
            entity_with(101, Some(&reader), &live, &EntityLookup::new(EntityKind::User, nz(202))).unwrap(),
        )
        .unwrap();
        assert_eq!(u.username, "bob");
        assert_eq!(u.display_name(), "Bob");

        let g: GuildSummary = serde_json::from_value(
            entity_with(101, Some(&reader), &live, &EntityLookup::new(EntityKind::Guild, nz(10))).unwrap(),
        )
        .unwrap();
        assert_eq!(g.name, "Workshop");
        assert_eq!(g.member_count, Some(42));

        let ch: ChannelSummary = serde_json::from_value(
            entity_with(101, Some(&reader), &live, &EntityLookup::new(EntityKind::Channel, nz(100))).unwrap(),
        )
        .unwrap();
        assert_eq!(ch.name.as_deref(), Some("general"));
        assert_eq!(ch.guild_id, Some(10));

        let m: MemberSummary = serde_json::from_value(
            entity_with(101, Some(&reader), &live, &EntityLookup::member(nz(10), nz(202))).unwrap(),
        )
        .unwrap();
        assert_eq!(m.nick.as_deref(), Some("Bobby"));
        assert_eq!(m.roles, vec![500]);

        let rs: ReadState = serde_json::from_value(
            entity_with(101, Some(&reader), &live, &EntityLookup::new(EntityKind::ReadState, nz(100))).unwrap(),
        )
        .unwrap();
        assert_eq!(rs.mention_count, 3);
        assert_eq!(rs.last_message_id, Some(9000));

        let rel: Relationship = serde_json::from_value(
            entity_with(101, Some(&reader), &live, &EntityLookup::new(EntityKind::Relationship, nz(202))).unwrap(),
        )
        .unwrap();
        assert!(rel.is_friend());
        assert_eq!(rel.user.as_ref().map(|x| x.username.as_str()), Some("bob"));

        let pr: Presence = serde_json::from_value(
            entity_with(101, Some(&reader), &live, &EntityLookup::new(EntityKind::Presence, nz(202))).unwrap(),
        )
        .unwrap();
        assert_eq!(pr.status, "idle");
        assert_eq!(pr.activities.len(), 1);

        // Missing VoiceState serializes as JSON null
        assert_eq!(
            entity_with(101, Some(&reader), &live, &EntityLookup::new(EntityKind::VoiceState, nz(202))).unwrap(),
            Value::Null
        );

        let gs: UserGuildSetting = serde_json::from_value(
            entity_with(
                101,
                Some(&reader),
                &live,
                &EntityLookup::new(EntityKind::UserGuildSetting, nz(10)),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(gs.muted && gs.suppress_everyone);
        assert_eq!(gs.channel_overrides.len(), 1);

        let draft: DraftState = serde_json::from_value(
            entity_with(101, Some(&reader), &live, &EntityLookup::new(EntityKind::Draft, nz(100))).unwrap(),
        )
        .unwrap();
        assert_eq!(draft.content, "hello draft");
        assert_eq!(draft.reply_message_id, Some(9001));
        assert_eq!(draft.reply_mention_author, Some(false));

        // Validation failure: Member without guild
        assert!(matches!(
            entity_with(101, Some(&reader), &live, &EntityLookup::new(EntityKind::Member, nz(202))),
            Err(Error::Invalid(_))
        ));

        // BatchEntityLookup preserves order and mixes hits & nulls
        let batch = BatchEntityLookup {
            items: vec![
                EntityLookup::new(EntityKind::Guild, nz(10)),
                EntityLookup::new(EntityKind::User, nz(99999)),
                EntityLookup::member(nz(10), nz(202)),
            ],
        };
        let arr = entities_with(101, Some(&reader), &live, &batch)
            .unwrap()
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(arr.len(), 3);
        assert_eq!(arr[0]["name"], "Workshop");
        assert_eq!(arr[1], Value::Null);
        assert_eq!(arr[2]["nick"], "Bobby");
    }

    #[test]
    fn every_store_kind_and_gateway_overlay_precedence() {
        let tmp = TempStore::new("overlay");
        let store = tmp.create_db(101, seed_fixture);
        let reader = store.open().unwrap();
        let mut live = LiveStore::default();
        live.reset_for(Some(101));

        // Live gateway updates override SQLite & populate volatile domains
        let d_ack = live.observe_event(
            "MESSAGE_ACK",
            br#"{"t":"MESSAGE_ACK","d":{"channel_id":"100","message_id":"9005","mention_count":0}}"#,
            Some(101),
        );
        assert_eq!(d_ack, vec![(StoreDomain::ReadStates, vec![100], false)]);

        let d_pres = live.observe_event(
            "PRESENCE_UPDATE",
            br#"{"t":"PRESENCE_UPDATE","d":{"user":{"id":"202","username":"bob_new"},"status":"online","client_status":{"mobile":"online"},"activities":[{"name":"Spotify","type":2,"details":"Track","state":"Artist","timestamps":{"start":1000,"end":2000}}]}}"#,
            Some(101),
        );
        assert!(d_pres.iter().any(|(d, ids, _)| *d == StoreDomain::Presences && ids == &[202]));
        assert!(d_pres.iter().any(|(d, ids, _)| *d == StoreDomain::Activities && ids == &[202]));
        assert!(d_pres.iter().any(|(d, ids, _)| *d == StoreDomain::Users && ids == &[202]));

        let d_sess = live.observe_event(
            "SESSIONS_REPLACE",
            br#"{"t":"SESSIONS_REPLACE","d":[{"session_id":"s1","status":"dnd","active":true,"client_info":{"client":"desktop","os":"windows"},"activities":[{"name":"Custom Status","type":4,"state":"Live status"}]}]}"#,
            Some(101),
        );
        assert!(d_sess.iter().any(|(d, _, _)| *d == StoreDomain::Sessions));

        let d_vs = live.observe_event(
            "VOICE_STATE_UPDATE",
            br#"{"t":"VOICE_STATE_UPDATE","d":{"guild_id":"10","channel_id":"100","user_id":"202","self_mute":true,"self_stream":true}}"#,
            Some(101),
        );
        assert_eq!(d_vs, vec![(StoreDomain::VoiceStates, vec![202], false)]);

        let d_quest = live.observe_event(
            "QUESTS_USER_STATUS_UPDATE",
            br#"{"t":"QUESTS_USER_STATUS_UPDATE","d":{"user_status":{"quest_id":"777","enrolled_at":"2026-01-01T00:00:00Z","progress":{"PLAY_ON_DESKTOP":{"value":450,"target":900}}}}}"#,
            Some(101),
        );
        assert_eq!(d_quest, vec![(StoreDomain::Quests, vec![777], false)]);

        let d_chunk = live.observe_event(
            "GUILD_MEMBERS_CHUNK",
            br#"{"t":"GUILD_MEMBERS_CHUNK","d":{"guild_id":"10","members":[{"user":{"id":"303","username":"carol"},"nick":"Caz","roles":["500","501"]}]}}"#,
            Some(101),
        );
        assert!(d_chunk.iter().any(|(d, ids, _)| *d == StoreDomain::Members && ids == &[303]));

        let d_list = live.observe_event(
            "GUILD_MEMBER_LIST_UPDATE",
            br#"{"t":"GUILD_MEMBER_LIST_UPDATE","d":{"guild_id":"10","ops":[{"op":"SYNC","items":[{"member":{"user":{"id":"404","username":"dave"},"nick":"Davey","presence":{"client_status":{"web":"dnd"}}}}]}]}}"#,
            Some(101),
        );
        assert!(d_list.iter().any(|(d, ids, _)| *d == StoreDomain::Members && ids == &[404]));
        assert!(d_list.iter().any(|(d, ids, _)| *d == StoreDomain::Presences && ids == &[404]));

        let d_guild_upd = live.observe_event(
            "GUILD_UPDATE",
            br#"{"t":"GUILD_UPDATE","d":{"id":"10","name":"Workshop Live"}}"#,
            Some(101),
        );
        assert_eq!(d_guild_upd, vec![(StoreDomain::Guilds, vec![10], false)]);

        let d_us = live.observe_event(
            "USER_SETTINGS_UPDATE",
            br#"{"t":"USER_SETTINGS_UPDATE","d":{"locale":"fr-FR"}}"#,
            Some(101),
        );
        assert!(d_us.iter().any(|(d, _, _)| *d == StoreDomain::UserSettings));

        let d_ugs = live.observe_event(
            "USER_GUILD_SETTINGS_UPDATE",
            br#"{"t":"USER_GUILD_SETTINGS_UPDATE","d":{"guild_id":"10","muted":false,"suppress_everyone":false}}"#,
            Some(101),
        );
        assert_eq!(d_ugs, vec![(StoreDomain::UserGuildSettings, vec![10], false)]);

        // Verify ALL 15 StoreKind variants
        let guilds: Vec<GuildSummary> = serde_json::from_value(
            snapshot_with(101, Some(&reader), &live, &StoreKind::Guilds).unwrap(),
        )
        .unwrap();
        assert_eq!(guilds.len(), 1);
        assert_eq!(guilds[0].name, "Workshop Live");
        assert_eq!(guilds[0].member_count, Some(42)); // preserved from SQLite!

        let ch_no_threads: Vec<ChannelSummary> = serde_json::from_value(
            snapshot_with(
                101,
                Some(&reader),
                &live,
                &StoreKind::Channels { guild: Some(nz(10)), include_threads: false },
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(ch_no_threads.len(), 1);
        assert_eq!(ch_no_threads[0].id, 100);

        let ch_with_threads: Vec<ChannelSummary> = serde_json::from_value(
            snapshot_with(
                101,
                Some(&reader),
                &live,
                &StoreKind::Channels { guild: Some(nz(10)), include_threads: true },
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(ch_with_threads.len(), 2);

        let users: Vec<UserSummary> = serde_json::from_value(
            snapshot_with(
                101,
                Some(&reader),
                &live,
                &StoreKind::Users { user_ids: vec![nz(202), nz(303)] },
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(users.len(), 2);
        assert_eq!(users[0].username, "bob_new"); // live overrides SQLite
        assert_eq!(users[1].username, "carol");

        let members: Vec<MemberSummary> = serde_json::from_value(
            snapshot_with(
                101,
                Some(&reader),
                &live,
                &StoreKind::Members { guild: nz(10), user_ids: vec![] },
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(members.len(), 3);

        let read_states: Vec<ReadState> = serde_json::from_value(
            snapshot_with(101, Some(&reader), &live, &StoreKind::ReadStates).unwrap(),
        )
        .unwrap();
        assert_eq!(read_states[0].last_message_id, Some(9005));
        assert_eq!(read_states[0].mention_count, 0);

        let rels: Vec<Relationship> = serde_json::from_value(
            snapshot_with(101, Some(&reader), &live, &StoreKind::Relationships).unwrap(),
        )
        .unwrap();
        assert_eq!(rels.len(), 1);

        let presences: Vec<Presence> = serde_json::from_value(
            snapshot_with(
                101,
                Some(&reader),
                &live,
                &StoreKind::Presences { user_ids: vec![nz(202), nz(404)] },
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(presences.len(), 2);
        assert_eq!(presences[0].status, "online");
        assert_eq!(presences[1].client_status.web.as_deref(), Some("dnd"));

        let sessions: Vec<Session> = serde_json::from_value(
            snapshot_with(101, Some(&reader), &live, &StoreKind::Sessions).unwrap(),
        )
        .unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].client, "desktop");

        let bob_acts: Vec<Activity> = serde_json::from_value(
            snapshot_with(
                101,
                Some(&reader),
                &live,
                &StoreKind::Activities { user_id: Some(nz(202)) },
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(bob_acts[0].name, "Spotify");

        let self_acts: Vec<Activity> = serde_json::from_value(
            snapshot_with(101, Some(&reader), &live, &StoreKind::Activities { user_id: None }).unwrap(),
        )
        .unwrap();
        assert_eq!(self_acts[0].kind, 4);

        let settings: UserSettings = serde_json::from_value(
            snapshot_with(101, Some(&reader), &live, &StoreKind::UserSettings).unwrap(),
        )
        .unwrap();
        assert_eq!(settings.locale.as_deref(), Some("fr-FR")); // live override
        assert_eq!(settings.status.as_deref(), Some("dnd")); // kept from SQLite

        let cs: Option<CustomStatus> = serde_json::from_value(
            snapshot_with(101, Some(&reader), &live, &StoreKind::CustomStatus).unwrap(),
        )
        .unwrap();
        assert_eq!(cs.unwrap().text.as_deref(), Some("Building stores"));

        let ugs: Vec<UserGuildSetting> = serde_json::from_value(
            snapshot_with(
                101,
                Some(&reader),
                &live,
                &StoreKind::UserGuildSettings { guild: Some(nz(10)) },
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(ugs.len(), 1);
        assert!(!ugs[0].muted); // live overrode SQLite's muted=true

        let quests: Vec<QuestSummary> = serde_json::from_value(
            snapshot_with(101, Some(&reader), &live, &StoreKind::Quests).unwrap(),
        )
        .unwrap();
        assert_eq!(quests.len(), 1);
        assert_eq!(quests[0].progress_percent(), 50);

        let vs: Vec<VoiceState> = serde_json::from_value(
            snapshot_with(
                101,
                Some(&reader),
                &live,
                &StoreKind::VoiceStates { guild: Some(nz(10)) },
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(vs.len(), 1);
        assert!(vs[0].self_stream);

        let draft: Option<DraftState> = serde_json::from_value(
            snapshot_with(
                101,
                Some(&reader),
                &live,
                &StoreKind::Draft { channel: nz(100) },
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(draft.unwrap().content, "hello draft");

        // Legacy lookups for all 5 kinds
        let lg: Value =
            serde_json::from_str(&legacy_lookup_with(101, Some(&reader), &live, "guild", "10").unwrap())
                .unwrap();
        assert_eq!(lg["name"], "Workshop Live");

        let lc: Value = serde_json::from_str(
            &legacy_lookup_with(101, Some(&reader), &live, "channel", "102").unwrap(),
        )
        .unwrap();
        assert_eq!(lc["dm"], true);
        assert_eq!(lc["name"], "Bob");

        let lu: Value =
            serde_json::from_str(&legacy_lookup_with(101, Some(&reader), &live, "user", "202").unwrap())
                .unwrap();
        assert_eq!(lu["username"], "bob_new");
        assert_eq!(lu["display_name"], "Bob");

        let lm: Value = serde_json::from_str(
            &legacy_lookup_with(101, Some(&reader), &live, "member", "10/303").unwrap(),
        )
        .unwrap();
        assert_eq!(lm["nick"], "Caz");

        let lv: Value = serde_json::from_str(
            &legacy_lookup_with(101, Some(&reader), &live, "voice_state", "202").unwrap(),
        )
        .unwrap();
        assert_eq!(lv["channel_id"], "100");

        // Live deletions tombstone stale SQLite rows
        live.observe_event("CHANNEL_DELETE", br#"{"t":"CHANNEL_DELETE","d":{"id":"100"}}"#, Some(101));
        assert_eq!(
            entity_with(101, Some(&reader), &live, &EntityLookup::new(EntityKind::Channel, nz(100))).unwrap(),
            Value::Null
        );
        live.observe_event("RELATIONSHIP_REMOVE", br#"{"t":"RELATIONSHIP_REMOVE","d":{"id":"202"}}"#, Some(101));
        assert_eq!(
            entity_with(101, Some(&reader), &live, &EntityLookup::new(EntityKind::Relationship, nz(202))).unwrap(),
            Value::Null
        );
        live.observe_event(
            "VOICE_STATE_UPDATE",
            br#"{"t":"VOICE_STATE_UPDATE","d":{"guild_id":"10","channel_id":null,"user_id":"202"}}"#,
            Some(101),
        );
        assert_eq!(
            entity_with(101, Some(&reader), &live, &EntityLookup::new(EntityKind::VoiceState, nz(202))).unwrap(),
            Value::Null
        );

        // Explicit nick/roles clear via GUILD_MEMBER_UPDATE
        live.observe_event(
            "GUILD_MEMBER_UPDATE",
            br#"{"t":"GUILD_MEMBER_UPDATE","d":{"guild_id":"10","user":{"id":"303","username":"carol"},"nick":null,"roles":[]}}"#,
            Some(101),
        );
        let cleared_m: MemberSummary = serde_json::from_value(
            entity_with(101, Some(&reader), &live, &EntityLookup::member(nz(10), nz(303))).unwrap(),
        )
        .unwrap();
        assert_eq!(cleared_m.nick, None);
        assert!(cleared_m.roles.is_empty());

        // GUILD_DELETE tombstones the SQLite guild and its channels/members
        live.observe_event("GUILD_DELETE", br#"{"t":"GUILD_DELETE","d":{"id":"10"}}"#, Some(101));
        assert_eq!(
            entity_with(101, Some(&reader), &live, &EntityLookup::new(EntityKind::Guild, nz(10))).unwrap(),
            Value::Null
        );
        assert_eq!(
            entity_with(101, Some(&reader), &live, &EntityLookup::member(nz(10), nz(202))).unwrap(),
            Value::Null
        );
        let guilds_after: Vec<GuildSummary> = serde_json::from_value(
            snapshot_with(101, Some(&reader), &live, &StoreKind::Guilds).unwrap(),
        )
        .unwrap();
        assert!(guilds_after.is_empty());
    }

    #[test]
    fn language_from_packed_settings_and_users_by_their_server() {
        let tmp = TempStore::new("packed");
        let store = tmp.create_db(101, |c| {
            c.execute("INSERT INTO user_settings_proto (k, v) VALUES ('settings.preloaded', ?1)", [b"\x62\x06\x0a\x04\x0a\x02de".to_vec()]).unwrap();
            put(c, "members", &format!("{}:{}", pad(10), pad(303)), json!({"user":{"id":"303","username":"carol"}}));
        });
        let reader = store.open().unwrap();
        let live = LiveStore::default();
        assert_eq!(resolve_user_settings(101, Some(&reader), &live).locale.as_deref(), Some("de"));

        let carol = |guild: Option<u64>| {
            let lookup = EntityLookup { kind: EntityKind::User, id: nz(303), guild: guild.map(nz) };
            entity_with(101, Some(&reader), &live, &lookup).unwrap()["username"].clone()
        };
        assert_eq!([carol(None), carol(Some(10)), carol(Some(11))], ["carol"; 3].map(|n| json!(n)));
    }

    #[test]
    fn channel_permissions_follow_discords_rules() {
        const VIEW: u64 = 1 << 10;
        const CONNECT: u64 = 1 << 20;
        let tmp = TempStore::new("permissions");
        let store = tmp.create_db(101, |c| {
            c.execute_batch("CREATE TABLE guilds (k TEXT PRIMARY KEY NOT NULL, v BLOB NOT NULL); CREATE TABLE guild_emojis (k TEXT PRIMARY KEY NOT NULL, v BLOB NOT NULL);").unwrap();
            put(c, "guild_emojis", &pad(7), json!([{"id": "1"}, {"id": "2"}]));
            let role = |id: &str, p: u64| json!({"id": id, "permissions": p.to_string(), "hoist": true});
            for (g, owner) in [(7, "9"), (8, "101")] {
                let properties = json!({"id": g.to_string(), "owner_id": owner, "features": ["COMMUNITY"], "premium_tier": 3, "verification_level": 2, "banner": "a_1", "description": null});
                put(c, "guilds", &pad(g), json!({"properties": properties, "roles": [role(&g.to_string(), VIEW | CONNECT), role("50", 0), role("51", 0)]}));
            }
            put(c, "members", &format!("{}:{}", pad(7), pad(101)), json!({"roles": ["50"]}));
            let rule = |id: &str, allow: u64, deny: u64| json!({"id": id, "type": 0, "allow": allow.to_string(), "deny": deny.to_string()});
            let hidden = rule("7", 0, VIEW);
            for (id, guild, rules) in [
                (70, 7, json!([])),
                (71, 7, json!([hidden])),
                (72, 7, json!([hidden, rule("50", VIEW, CONNECT)])),
                (73, 7, json!([hidden, rule("51", VIEW, 0)])),
                (74, 7, json!([rule("50", 0, VIEW), rule("101", VIEW, 0)])),
                (80, 8, json!([rule("8", 0, VIEW)])),
                (90, 9, json!([])),
            ] {
                put(c, "channels", &format!("{}:{}", pad(guild), pad(id)), json!({"id": id.to_string(), "type": 2, "name": "v", "permission_overwrites": rules}));
            }
            put(c, "channels", &format!("{}:{}", pad(7), pad(75)), json!({"id": "75", "type": 11, "name": "t", "parent_id": "71"}));
        });
        let reader = store.open().unwrap();
        let live = LiveStore::default();
        let seen = |kind, id| entity_with(101, Some(&reader), &live, &EntityLookup::new(kind, nz(id))).unwrap();
        let can = |id, what: u64| seen(EntityKind::Channel, id)["permissions"].as_str().map(|p| p.parse::<u64>().unwrap() & what == what);
        assert_eq!(seen(EntityKind::Channel, 70)["permissions"], (VIEW | CONNECT).to_string(), "the server's default");
        assert_eq!(can(71, VIEW), Some(false), "hidden from everyone");
        assert_eq!((can(72, VIEW), can(72, CONNECT)), (Some(true), Some(false)), "opened for a role you have, but locked");
        assert_eq!(can(73, VIEW), Some(false), "opened for a role you don't have");
        assert_eq!(can(74, VIEW), Some(true), "your own rule beats your role's");
        assert_eq!((can(75, VIEW), can(75, CONNECT)), (Some(false), Some(true)), "a thread in a hidden channel");
        assert_eq!(can(80, VIEW), Some(true), "you own the server");
        assert_eq!((can(90, VIEW), can(99, VIEW)), (None, None), "a server or a channel that isn't saved");

        let server = seen(EntityKind::Guild, 7);
        assert!(server.get("roles").is_none(), "as in a batch");
        let roles = &with_roles(server.clone(), Some(&reader), &EntityLookup::new(EntityKind::Guild, nz(7)))["roles"];
        assert_eq!((roles.as_array().unwrap().len(), &roles[1]), (3, &json!({"id": "50", "permissions": "0"})));
        assert_eq!((&server["features"], &server["premium_tier"], &server["verification_level"]), (&json!(["COMMUNITY"]), &json!(3), &json!(2)));
        assert_eq!((&server["banner"], &server["description"]), (&json!("a_1"), &Value::Null));
        assert_eq!((&server["role_count"], &server["emoji_count"], server.get("sticker_count")), (&json!(3), &json!(2), None), "a count nobody knows isn't 0");
    }

    #[test]
    fn account_isolation_reset_and_missing_tables() {
        let tmp = TempStore::new("isolation");
        let _db_a = tmp.create_db(101, seed_fixture);
        // Account 202 has an empty DB with no tables at all.
        let dir_b = tmp.root.join("202");
        std::fs::create_dir_all(&dir_b).unwrap();
        drop(Connection::open(dir_b.join("cache.sqlite")).unwrap());

        // Account-scoped path discovery never falls back to another account's DB.
        assert!(sqlite::cache_path_in(&tmp.root, 101).is_some());
        assert!(sqlite::cache_path_in(&tmp.root, 202).is_some());
        assert!(sqlite::cache_path_in(&tmp.root, 303).is_none());
        assert!(sqlite::cache_path_in(&tmp.root, 0).is_none());

        // Reading empty DB tolerates missing tables gracefully.
        let store_b = SqliteStore::from_path(dir_b.join("cache.sqlite"));
        let reader_b = store_b.open().unwrap();
        let mut live = LiveStore::default();
        live.reset_for(Some(101));
        live.observe_event(
            "READY",
            br#"{"t":"READY","d":{"user":{"id":"101","username":"alice"},"guilds":[{"id":"10","name":"Secret A"}]}}"#,
            Some(101),
        );
        // READY_SUPPLEMENTAL populates presences & voice states cleanly.
        let supp = live.observe_event(
            "READY_SUPPLEMENTAL",
            br#"{"t":"READY_SUPPLEMENTAL","d":{"merged_presences":{"friends":[{"user_id":"202","status":"online"}]},"guilds":[{"id":"10","voice_states":[{"user_id":"202","channel_id":"100"}]}]}}"#,
            Some(101),
        );
        assert!(supp.iter().any(|(d, ids, _)| *d == StoreDomain::Presences && ids == &[202]));
        assert!(supp.iter().any(|(d, ids, _)| *d == StoreDomain::VoiceStates && ids == &[202]));

        live.observe_event(
            "VOICE_STATE_UPDATE",
            br#"{"t":"VOICE_STATE_UPDATE","d":{"guild_id":"10","channel_id":"104","user_id":"204","member":{"nick":"Zed","roles":[],"user":{"id":"204","username":"four"}}}}"#,
            Some(101),
        );
        live.observe_event(
            "PASSIVE_UPDATE_V2",
            br#"{"t":"PASSIVE_UPDATE_V2","d":{"guild_id":"10","updated_voice_states":[{"user_id":"205","channel_id":"104"}],"updated_members":[{"roles":[],"user":{"id":"205","username":"five","global_name":"Ann"}}]}}"#,
            Some(101),
        );
        assert_eq!([204, 205, 206].map(|u| person_name_with(101, None, &live, u)), [Some("Zed".into()), Some("Ann".into()), None]);
        assert_eq!(person_name_with(202, None, &live, 204), None, "another account's");

        // Background account's READY is ignored while 101 is confirmed.
        let ignored = live.observe_event(
            "READY",
            br#"{"t":"READY","d":{"user":{"id":"202","username":"bob"},"guilds":[{"id":"99","name":"Other"}]}}"#,
            Some(101),
        );
        assert!(ignored.is_empty());
        assert_eq!(live.guild(10).unwrap().name, "Secret A");
        assert!(live.guild(99).is_none());

        // Account 202 reading while live still tagged 101 sees zero of 101's data!
        let guilds_b: Vec<GuildSummary> = serde_json::from_value(
            snapshot_with(202, Some(&reader_b), &live, &StoreKind::Guilds).unwrap(),
        )
        .unwrap();
        assert!(guilds_b.is_empty());

        // Account switch resets live store cleanly.
        live.reset_for(Some(202));
        assert!(live.guild(10).is_none());
        assert_eq!(live.account, Some(202));

        // CustomStatus falls back to self's type-4 session activity when settings lack one.
        live.observe_event(
            "SESSIONS_REPLACE",
            br#"{"t":"SESSIONS_REPLACE","d":[{"session_id":"s2","status":"online","active":true,"client_info":{"client":"desktop"},"activities":[{"name":"Custom Status","type":4,"state":"AFK","emoji":{"name":"coffee"}}]}]}"#,
            Some(202),
        );
        let cs: Option<CustomStatus> = serde_json::from_value(
            snapshot_with(202, Some(&reader_b), &live, &StoreKind::CustomStatus).unwrap(),
        )
        .unwrap();
        assert_eq!(cs.as_ref().and_then(|c| c.text.as_deref()), Some("AFK"));
        assert_eq!(cs.as_ref().and_then(|c| c.emoji_name.as_deref()), Some("coffee"));

        // LOGOUT clears live store and emits reset deltas for all domains.
        let logout_deltas = live.observe_event("LOGOUT", br#"{"t":"LOGOUT","d":{"user_id":"202"}}"#, Some(202));
        assert_eq!(logout_deltas.len(), 14);
        assert!(logout_deltas.iter().all(|(_, ids, reset)| ids.is_empty() && *reset));
    }
}
