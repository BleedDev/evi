//! Account-scoped read-only reader for Phoenix's local `cache.sqlite` KV store.
//!
//! Opens only the confirmed account's own database with
//! `SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX`, `PRAGMA query_only = ON`, and a short
//! `busy_timeout(200ms)` so Phoenix's live WAL writer is never blocked or mutated, and no handle
//! stays open across queries. Missing tables, unknown fields, and non-JSON blobs are tolerated.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use evi_plugin::extensions::stores::{
    ChannelSummary, DraftState, GuildSummary, MemberSummary, Presence, ReadState, Relationship,
    UserGuildSetting, UserSettings, UserSummary, MAX_PRESENCE_IDS,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::Value;

use super::{
    merge_guild, merge_user, parse_channel, parse_draft, parse_guild, parse_key_u64, parse_member,
    parse_presence, parse_read_state, parse_relationship, parse_snowflake, parse_u64_lenient,
    parse_user, parse_user_guild_setting, parse_user_settings,
};

const BUSY_TIMEOUT: Duration = Duration::from_millis(200);
pub(super) const MAX_SQLITE_CHANNELS: usize = 16_384;
pub(super) const MAX_SQLITE_GUILDS: usize = 512;
pub(super) const MAX_SQLITE_MEMBERS: usize = 2_048;
pub(super) const MAX_SQLITE_READ_STATES: usize = 16_384;
pub(super) const MAX_SQLITE_RELATIONSHIPS: usize = 4_096;
pub(super) const MAX_SQLITE_GUILD_SETTINGS: usize = 512;

const ADMINISTRATOR: u64 = 1 << 3;

/// What a member may do in a server before any channel's own rules
struct Access {
    base: u64,
    roles: Vec<u64>,
}

fn pad_id(id: u64) -> String {
    format!("{id:020}")
}

fn parse_json_blob(blob: Vec<u8>) -> Option<Value> {
    serde_json::from_slice(&blob).ok()
}

/// Discover the confirmed account's `cache.sqlite` path. Never falls back to another account.
pub(super) fn cache_path(account: u64) -> Option<PathBuf> {
    if account == 0 {
        return None;
    }
    let account_str = account.to_string();
    if let Some(install) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent()?.parent().map(Path::to_path_buf))
    {
        let modern = install
            .join("phoenix")
            .join("store")
            .join(&account_str)
            .join("cache.sqlite");
        if modern.is_file() {
            return Some(modern);
        }
    }
    let legacy = crate::messages::data_dir()?
        .join("store")
        .join(&account_str)
        .join("cache.sqlite");
    legacy.is_file().then_some(legacy)
}

#[cfg(test)]
pub(super) fn cache_path_in(store_root: &Path, account: u64) -> Option<PathBuf> {
    if account == 0 {
        return None;
    }
    let candidate = store_root.join(account.to_string()).join("cache.sqlite");
    candidate.is_file().then_some(candidate)
}

#[derive(Clone, Debug)]
pub(super) struct SqliteStore {
    path: PathBuf,
}

impl SqliteStore {
    pub(super) fn for_account(account: u64) -> Option<Self> {
        Some(Self { path: cache_path(account)? })
    }

    #[cfg(test)]
    pub(super) fn from_path(path: PathBuf) -> Self {
        Self { path }
    }

    pub(super) fn open(&self) -> Option<SqliteReader> {
        let conn = Connection::open_with_flags(
            &self.path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .ok()?;
        conn.busy_timeout(BUSY_TIMEOUT).ok()?;
        conn.execute_batch("PRAGMA query_only = ON;").ok()?;
        Some(SqliteReader { conn, access: Default::default() })
    }
}

pub(super) struct SqliteReader {
    conn: Connection,
    /// Kept while this reader is open: a server's entry is large, and channels are asked for in bulk
    access: RefCell<HashMap<u64, Option<Access>>>,
}

fn varint(b: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = b.split_first()?;
        *b = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Some(value);
        }
    }
    None
}

/// A field of a protobuf message: its number, or its bytes
fn field(mut message: &[u8], wanted: u64) -> Option<(u64, &[u8])> {
    while !message.is_empty() {
        let key = varint(&mut message)?;
        let mut value = 0;
        let len = match key & 7 {
            0 => {
                value = varint(&mut message)?;
                0
            }
            1 => 8,
            2 => usize::try_from(varint(&mut message)?).ok()?,
            5 => 4,
            _ => return None,
        };
        let bytes = message.get(..len)?;
        message = &message[len..];
        if key >> 3 == wanted {
            return Some((value, bytes));
        }
    }
    None
}

/// `localization.locale` in Discord's PreloadedUserSettings, a wrapped string
fn locale(settings: &[u8]) -> Option<String> {
    let text = field(field(field(settings, 12)?.1, 1)?.1, 1)?.1;
    let known = (2..=8).contains(&text.len()) && text.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-');
    known.then(|| String::from_utf8_lossy(text).into_owned())
}

/// `appearance.developer_mode`
fn developer_mode(settings: &[u8]) -> bool {
    field(settings, 13).and_then(|(_, appearance)| field(appearance, 2)).is_some_and(|(on, _)| on != 0)
}

#[test]
fn reads_discords_packed_settings() {
    let message = |number: u8, body: &[u8]| [&[number << 3 | 2, body.len() as u8], body].concat();
    let locale_of = |text: &str| locale(&[b"\x08\x96\x01".to_vec(), message(11, b"\x0a\x05\x0a\x03dnd"), message(12, &message(1, &message(1, text.as_bytes())))].concat());
    assert_eq!(locale_of("pt-BR").as_deref(), Some("pt-BR"));
    assert_eq!(locale_of("no/good"), None);
    assert!(developer_mode(&message(13, &[1 << 3, 1, 2 << 3, 1])) && !developer_mode(&message(13, &[1 << 3, 1])));
    for broken in [&b"\x62"[..], b"\x62\xff", b"\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff", b"\x63"] {
        assert_eq!(locale(broken), None);
    }
}

impl SqliteReader {
    fn kv_get(&self, table: &str, key_a: &str, key_b: &str) -> Option<Value> {
        let sql = format!("SELECT v FROM \"{table}\" WHERE k = ?1 OR k = ?2 LIMIT 1");
        let blob: Option<Vec<u8>> = self
            .conn
            .query_row(&sql, [key_a, key_b], |r| r.get(0))
            .optional()
            .ok()?;
        parse_json_blob(blob?)
    }

    fn kv_all(&self, table: &str, limit: usize) -> Vec<(String, Value)> {
        let sql = format!("SELECT k, v FROM \"{table}\" LIMIT ?1");
        let Ok(mut stmt) = self.conn.prepare(&sql) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map([limit as i64], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
        }) else {
            return Vec::new();
        };
        rows.flatten()
            .filter_map(|(k, v)| Some((k, parse_json_blob(v)?)))
            .collect()
    }

    fn kv_range(&self, table: &str, lo: &str, hi: &str, limit: usize) -> Vec<(String, Value)> {
        let sql = format!("SELECT k, v FROM \"{table}\" WHERE k >= ?1 AND k <= ?2 LIMIT ?3");
        let Ok(mut stmt) = self.conn.prepare(&sql) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(rusqlite::params![lo, hi, limit as i64], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
        }) else {
            return Vec::new();
        };
        rows.flatten()
            .filter_map(|(k, v)| Some((k, parse_json_blob(v)?)))
            .collect()
    }

    /// `guild`, a server they may be in, is looked in first: looking through every member takes a while
    pub(super) fn user(&self, user_id: u64, guild: Option<u64>) -> Option<UserSummary> {
        if user_id == 0 {
            return None;
        }
        let padded = pad_id(user_id);
        let raw = user_id.to_string();
        if let Some(u) = self
            .kv_get("users", &padded, &raw)
            .and_then(|v| parse_user(&v, Some(user_id)))
        {
            return Some(u);
        }
        // Fallback: Phoenix may store user snapshots embedded inside `relationships` or `members`.
        if let Some(u) = self
            .kv_get("relationships", &padded, &raw)
            .and_then(|v| v.get("user").and_then(|u| parse_user(u, Some(user_id))))
        {
            return Some(u);
        }
        if let Some(guild) = guild {
            let member = self.kv_get("members", &format!("{}:{padded}", pad_id(guild)), &format!("{guild}:{raw}"));
            if let Some(u) = member.and_then(|m| parse_user(m.get("user")?, Some(user_id))) {
                return Some(u);
            }
        }
        let suffix = format!("%:{padded}");
        self.conn
            .query_row(
                "SELECT v FROM members WHERE k LIKE ?1 LIMIT 1",
                [&suffix],
                |r| r.get::<_, Vec<u8>>(0),
            )
            .optional()
            .ok()
            .flatten()
            .and_then(parse_json_blob)
            .and_then(|v| v.get("user").and_then(|u| parse_user(u, Some(user_id))))
    }

    pub(super) fn guild(&self, guild_id: u64) -> Option<GuildSummary> {
        if guild_id == 0 {
            return None;
        }
        let padded = pad_id(guild_id);
        let raw = guild_id.to_string();
        let from_guilds = self
            .kv_get("guilds", &padded, &raw)
            .and_then(|v| parse_guild(&v, Some(guild_id)));
        let from_props = self
            .kv_get("guild_properties", &padded, &raw)
            .and_then(|v| parse_guild(&v, Some(guild_id)));
        match (from_guilds, from_props) {
            (Some(base), Some(overlay)) => Some(merge_guild(base, overlay)),
            (Some(g), None) | (None, Some(g)) => Some(g),
            (None, None) => None,
        }
    }

    /// What a server's badge goes by, its rules, and how many of each thing it has
    pub(super) fn guild_standing(&self, guild_id: u64) -> Option<serde_json::Map<String, Value>> {
        const SHOWN: [&str; 10] = [
            "banner", "description", "vanity_url_code", "features", "premium_tier", "premium_subscription_count",
            "verification_level", "mfa_level", "explicit_content_filter", "nsfw_level",
        ];
        let (padded, raw) = (pad_id(guild_id), guild_id.to_string());
        let guild = self.kv_get("guilds", &padded, &raw)?;
        let known = guild.get("properties")?.as_object()?;
        let mut standing: serde_json::Map<_, _> = SHOWN.into_iter().filter_map(|k| Some((k.to_string(), known.get(k)?.clone()))).collect();
        let counts = [
            ("role_count", guild.get("roles").cloned()),
            ("emoji_count", self.kv_get("guild_emojis", &padded, &raw)),
            ("sticker_count", self.kv_get("guild_stickers", &padded, &raw)),
        ];
        standing.extend(counts.into_iter().filter_map(|(k, list)| Some((k.to_string(), list?.as_array()?.len().into()))));
        Some(standing)
    }

    pub(super) fn guild_roles(&self, guild_id: u64) -> Option<Vec<Value>> {
        let guild = self.kv_get("guilds", &pad_id(guild_id), &guild_id.to_string())?;
        let shown = |role: &Value| {
            let kept = ["id", "name", "color", "position", "permissions"].into_iter();
            Value::Object(kept.filter_map(|k| Some((k.to_string(), role.get(k)?.clone()))).collect())
        };
        Some(guild.get("roles")?.as_array()?.iter().map(shown).collect())
    }

    pub(super) fn guilds(&self) -> Vec<GuildSummary> {
        let mut by_id: BTreeMap<u64, GuildSummary> = BTreeMap::new();
        for (k, v) in self.kv_all("guilds", MAX_SQLITE_GUILDS) {
            let fallback = parse_key_u64(&k);
            if let Some(g) = parse_guild(&v, fallback) {
                by_id.insert(g.id, g);
            }
        }
        for (k, v) in self.kv_all("guild_properties", MAX_SQLITE_GUILDS) {
            let fallback = parse_key_u64(&k);
            if let Some(g) = parse_guild(&v, fallback) {
                match by_id.remove(&g.id) {
                    Some(base) => {
                        by_id.insert(g.id, merge_guild(base, g));
                    }
                    None => {
                        by_id.insert(g.id, g);
                    }
                }
            }
        }
        by_id.into_values().take(MAX_SQLITE_GUILDS).collect()
    }

    fn channel_key_parts(key: &str) -> (Option<u64>, Option<u64>) {
        match key.split_once(':') {
            Some((left, right)) => (parse_key_u64(left), parse_key_u64(right)),
            None => (None, parse_key_u64(key)),
        }
    }

    pub(super) fn channel(&self, channel_id: u64) -> Option<ChannelSummary> {
        if channel_id == 0 {
            return None;
        }
        let padded = pad_id(channel_id);
        let raw = channel_id.to_string();
        let dm_zero = format!("00000000000000000000:{padded}");
        let suffix = format!("%:{padded}");
        let row: Option<(String, Vec<u8>)> = self
            .conn
            .query_row(
                "SELECT k, v FROM channels WHERE k = ?1 OR k = ?2 OR k = ?3 LIMIT 1",
                [&padded, &raw, &dm_zero],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten()
            .or_else(|| {
                self.conn
                    .query_row(
                        "SELECT k, v FROM channels WHERE k LIKE ?1 LIMIT 1",
                        [&suffix],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()
                    .ok()
                    .flatten()
            });
        let (k, blob) = row?;
        let v = parse_json_blob(blob)?;
        let (key_guild, key_ch) = Self::channel_key_parts(&k);
        parse_channel(&v, key_ch.or(Some(channel_id)), key_guild)
    }

    /// What `me` may do in a server's channel, by Discord's rules: the roles' permissions, then the
    /// channel's own for everyone, for the roles together and for the member. None when any part of
    /// that isn't saved.
    pub(super) fn channel_permissions(&self, guild: u64, channel: u64, me: u64) -> Option<u64> {
        let channel = self.kv_get("channels", &format!("{}:{}", pad_id(guild), pad_id(channel)), &format!("{guild}:{channel}"))?;
        let mut known = self.access.borrow_mut();
        let access = known.entry(guild).or_insert_with(|| self.server_access(guild, me)).as_ref()?;
        if access.base & ADMINISTRATOR != 0 {
            return Some(u64::MAX);
        }
        let own: HashMap<u64, (u64, u64)> = channel
            .get("permission_overwrites")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|o| Some((parse_snowflake(o.get("id")?)?, (parse_u64_lenient(o.get("allow")?)?, parse_u64_lenient(o.get("deny")?)?))))
            .collect();
        let of = |id: u64| own.get(&id).copied().unwrap_or_default();
        let roles = access.roles.iter().map(|&r| of(r)).fold((0, 0), |(a, d), (allow, deny)| (a | allow, d | deny));
        Some([of(guild), roles, of(me)].into_iter().fold(access.base, |p, (allow, deny)| p & !deny | allow))
    }

    fn server_access(&self, guild: u64, me: u64) -> Option<Access> {
        let (g, u) = (pad_id(guild), pad_id(me));
        let server = self.kv_get("guilds", &g, &guild.to_string())?;
        if server.pointer("/properties/owner_id").and_then(parse_snowflake) == Some(me) {
            return Some(Access { base: ADMINISTRATOR, roles: Vec::new() });
        }
        let member = self.kv_get("members", &format!("{g}:{u}"), &format!("{guild}:{me}"))?;
        let roles: Vec<u64> = member.get("roles")?.as_array()?.iter().filter_map(parse_snowflake).collect();
        let base = server
            .get("roles")?
            .as_array()?
            .iter()
            .filter(|r| r.get("id").and_then(parse_snowflake).is_some_and(|id| id == guild || roles.contains(&id)))
            .filter_map(|r| parse_u64_lenient(r.get("permissions")?))
            .fold(0, |all, p| all | p);
        Some(Access { base, roles })
    }

    pub(super) fn channels(&self, guild: Option<u64>, include_threads: bool) -> Vec<ChannelSummary> {
        let rows = match guild {
            Some(gid) => {
                let gp = pad_id(gid);
                let lo = format!("{gp}:00000000000000000000");
                let hi = format!("{gp}:99999999999999999999");
                let ranged = self.kv_range("channels", &lo, &hi, MAX_SQLITE_CHANNELS);
                if ranged.is_empty() {
                    self.kv_all("channels", MAX_SQLITE_CHANNELS)
                } else {
                    ranged
                }
            }
            None => self.kv_all("channels", MAX_SQLITE_CHANNELS),
        };
        let mut out = Vec::new();
        for (k, v) in rows {
            let (key_guild, key_ch) = Self::channel_key_parts(&k);
            let Some(ch) = parse_channel(&v, key_ch, key_guild) else {
                continue;
            };
            if guild.is_some_and(|gid| ch.guild_id != Some(gid)) {
                continue;
            }
            if !include_threads && ch.is_thread() {
                continue;
            }
            out.push(ch);
        }
        out
    }

    pub(super) fn member(&self, guild_id: u64, user_id: u64) -> Option<MemberSummary> {
        if guild_id == 0 || user_id == 0 {
            return None;
        }
        let padded = format!("{}:{}", pad_id(guild_id), pad_id(user_id));
        let raw = format!("{guild_id}:{user_id}");
        let v = self.kv_get("members", &padded, &raw)?;
        parse_member(&v, Some(guild_id), Some(user_id))
    }

    pub(super) fn members_in_guild(
        &self,
        guild_id: u64,
        user_ids: &[u64],
    ) -> Vec<MemberSummary> {
        if guild_id == 0 {
            return Vec::new();
        }
        if !user_ids.is_empty() {
            let mut seen = HashSet::with_capacity(user_ids.len());
            let mut out = Vec::new();
            for &uid in user_ids {
                if seen.insert(uid) {
                    if let Some(m) = self.member(guild_id, uid) {
                        out.push(m);
                    }
                }
            }
            return out;
        }
        let gp = pad_id(guild_id);
        let lo = format!("{gp}:00000000000000000000");
        let hi = format!("{gp}:99999999999999999999");
        let mut rows = self.kv_range("members", &lo, &hi, MAX_SQLITE_MEMBERS);
        if rows.is_empty() {
            let raw_lo = format!("{guild_id}:");
            let raw_hi = format!("{guild_id}:\u{10FFFF}");
            rows = self.kv_range("members", &raw_lo, &raw_hi, MAX_SQLITE_MEMBERS);
        }
        rows.into_iter()
            .filter_map(|(k, v)| {
                let (kg, ku) = match k.split_once(':') {
                    Some((a, b)) => (parse_key_u64(a), parse_key_u64(b)),
                    None => (None, None),
                };
                parse_member(&v, kg.or(Some(guild_id)), ku)
                    .filter(|m| m.guild_id == guild_id)
            })
            .collect()
    }

    pub(super) fn read_state(&self, channel_id: u64) -> Option<ReadState> {
        if channel_id == 0 {
            return None;
        }
        let padded = pad_id(channel_id);
        let raw = channel_id.to_string();
        let v = self.kv_get("read_states", &padded, &raw)?;
        parse_read_state(&v, Some(channel_id))
    }

    pub(super) fn read_states(&self) -> Vec<ReadState> {
        self.kv_all("read_states", MAX_SQLITE_READ_STATES)
            .into_iter()
            .filter_map(|(k, v)| parse_read_state(&v, parse_key_u64(&k)))
            .collect()
    }

    pub(super) fn relationship(&self, user_id: u64) -> Option<Relationship> {
        if user_id == 0 {
            return None;
        }
        let padded = pad_id(user_id);
        let raw = user_id.to_string();
        let v = self.kv_get("relationships", &padded, &raw)?;
        let mut rel = parse_relationship(&v, Some(user_id))?;
        if rel.user.is_none() {
            rel.user = self.user(rel.user_id, None);
        }
        Some(rel)
    }

    pub(super) fn relationships(&self) -> Vec<Relationship> {
        let mut users_cache: HashMap<u64, Option<UserSummary>> = HashMap::new();
        self.kv_all("relationships", MAX_SQLITE_RELATIONSHIPS)
            .into_iter()
            .filter_map(|(k, v)| {
                let mut rel = parse_relationship(&v, parse_key_u64(&k))?;
                if rel.user.is_none() {
                    let uid = rel.user_id;
                    rel.user = users_cache.entry(uid).or_insert_with(|| self.user(uid, None)).clone();
                } else if let Some(u) = rel.user.take() {
                    let enriched = match users_cache.entry(u.id).or_insert_with(|| self.user(u.id, None)) {
                        Some(base) => merge_user(base.clone(), u),
                        None => u,
                    };
                    rel.user = Some(enriched);
                }
                Some(rel)
            })
            .collect()
    }

    pub(super) fn presence(&self, user_id: u64) -> Option<Presence> {
        if user_id == 0 {
            return None;
        }
        let padded = pad_id(user_id);
        let raw = user_id.to_string();
        if let Some(p) = self
            .kv_get("presences", &padded, &raw)
            .and_then(|v| parse_presence(&v, Some(user_id)))
        {
            return Some(p);
        }
        let suffix = format!("%:{padded}");
        let blob: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT v FROM presences WHERE k LIKE ?1 LIMIT 1",
                [&suffix],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        let v = parse_json_blob(blob?)?;
        parse_presence(&v, Some(user_id))
    }

    pub(super) fn presences(&self, user_ids: &[u64]) -> Vec<Presence> {
        if !user_ids.is_empty() {
            let mut seen = HashSet::with_capacity(user_ids.len());
            let mut out = Vec::new();
            for &uid in user_ids {
                if seen.insert(uid) {
                    if let Some(p) = self.presence(uid) {
                        out.push(p);
                    }
                }
            }
            return out;
        }
        self.kv_all("presences", MAX_PRESENCE_IDS)
            .into_iter()
            .filter_map(|(k, v)| {
                let fallback = match k.split_once(':') {
                    Some((_, right)) => parse_key_u64(right),
                    None => parse_key_u64(&k),
                };
                parse_presence(&v, fallback)
            })
            .collect()
    }

    pub(super) fn developer_mode(&self) -> bool {
        self.packed_settings().is_some_and(|s| developer_mode(&s))
    }

    pub(super) fn user_settings(&self) -> Option<UserSettings> {
        // `user_settings_proto` may hold JSON (decoded settings) or raw protobuf bytes.
        // Tolerate both: scan small set of rows and merge any JSON settings objects found.
        let rows = self.kv_all("user_settings_proto", 16);
        let mut merged: Option<UserSettings> = None;
        for (_, v) in rows {
            if let Some(parsed) = parse_user_settings(&v) {
                merged = Some(match merged {
                    Some(base) => super::merge_user_settings(base, parsed),
                    None => parsed,
                });
            }
        }
        if merged.as_ref().is_none_or(|m| m.locale.is_none()) {
            if let Some(locale) = self.packed_settings().and_then(|s| locale(&s)) {
                merged.get_or_insert_with(UserSettings::default).locale = Some(locale);
            }
        }
        merged
    }

    fn packed_settings(&self) -> Option<Vec<u8>> {
        self.conn.query_row("SELECT v FROM user_settings_proto WHERE k = 'settings.preloaded'", [], |r| r.get(0)).optional().ok()?
    }

    pub(super) fn user_guild_setting(&self, guild_id: Option<u64>) -> Option<UserGuildSetting> {
        let v = match guild_id {
            Some(gid) if gid != 0 => self.kv_get("user_guild_settings", &pad_id(gid), &gid.to_string()),
            _ => self
                .kv_get("user_guild_settings", "00000000000000000000", "null")
                .or_else(|| self.kv_get("user_guild_settings", "0", "0")),
        }?;
        parse_user_guild_setting(&v, guild_id)
    }

    pub(super) fn user_guild_settings(&self) -> Vec<UserGuildSetting> {
        self.kv_all("user_guild_settings", MAX_SQLITE_GUILD_SETTINGS)
            .into_iter()
            .filter_map(|(k, v)| {
                let key_guild = if k == "null" { None } else { parse_key_u64(&k) };
                parse_user_guild_setting(&v, key_guild)
            })
            .collect()
    }

    pub(super) fn draft(&self, channel_id: u64) -> Option<DraftState> {
        if channel_id == 0 {
            return None;
        }
        let padded = pad_id(channel_id);
        let raw = channel_id.to_string();
        if let Some(d) = self
            .kv_get("drafts", &padded, &raw)
            .and_then(|v| parse_draft(&v, Some(channel_id)))
        {
            return Some(d);
        }
        let prefix = format!("{padded}:%");
        let raw_prefix = format!("{raw}:%");
        let blob: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT v FROM drafts WHERE k LIKE ?1 OR k LIKE ?2 LIMIT 1",
                [&prefix, &raw_prefix],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        let v = parse_json_blob(blob?)?;
        parse_draft(&v, Some(channel_id))
    }

    #[allow(dead_code)]
    pub(super) fn roles_for_guild(&self, guild_id: u64) -> Vec<Value> {
        if guild_id == 0 {
            return Vec::new();
        }
        let gp = pad_id(guild_id);
        let lo = format!("{gp}:00000000000000000000");
        let hi = format!("{gp}:99999999999999999999");
        let ranged = self.kv_range("roles", &lo, &hi, 512);
        if !ranged.is_empty() {
            return ranged.into_iter().map(|(_, v)| v).collect();
        }
        if let Some(v) = self.kv_get("roles", &gp, &guild_id.to_string()) {
            return match v {
                Value::Array(arr) => arr,
                other => vec![other],
            };
        }
        Vec::new()
    }

    #[allow(dead_code)]
    pub(super) fn message_windows(&self, channel_id: u64) -> Vec<Value> {
        if channel_id == 0 {
            return Vec::new();
        }
        let cp = pad_id(channel_id);
        let raw = channel_id.to_string();
        if let Some(v) = self.kv_get("message_windows", &cp, &raw) {
            return match v {
                Value::Array(arr) => arr,
                other => vec![other],
            };
        }
        let prefix = format!("{cp}:%");
        let Ok(mut stmt) = self
            .conn
            .prepare("SELECT v FROM message_windows WHERE k LIKE ?1 LIMIT 64")
        else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map([&prefix], |r| r.get::<_, Vec<u8>>(0)) else {
            return Vec::new();
        };
        rows.flatten().filter_map(parse_json_blob).collect()
    }
}
