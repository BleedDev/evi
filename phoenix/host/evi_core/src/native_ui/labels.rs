//! Ephemeral display labels observed on verified Phoenix row builders (no storage/UI scans).
use super::*;
use crate::discord;
use serde_json::json;
use std::{
    collections::HashMap,
    sync::{LazyLock, RwLock},
    time::{Duration, Instant},
};

static READY: AtomicBool = AtomicBool::new(false);
const DM: usize = 0x0158_df72;
const ROW: usize = 0x03be_676b;
const RETAINED: usize = 0x0004_3eb7;
const FRIEND: usize = 0x0a41_b46e;

#[cfg(not(windows))]
#[path = "linux/labels.rs"]
pub(super) mod linux;
#[cfg(not(windows))]
pub(super) use linux::group;

#[cfg(windows)]
pub(super) fn group() -> Group {
    Group {
        name: "lookup",
        active: &READY,
        layout: Layout {
            moves: &[&[0x015a_dc65], &[0x03c2_082f], &[0x03c2_180a, 0x03c2_18b2, 0x03c2_18b9], &[0x0a41_b47d], &[0x02a7_aa8a], &[0x02a7_aa8e], &[0x02a7_aacd], &[0x02a7_aae2], &[0x026b_20e7, 0x026b_20f8]],
            // A friend row's name (two words) and user, and a guild's name, are read as one
            apart: &[(0x02a7_ab18, 0x02a7_ab1f), (0x02a7_ab18, 0x02a7_aac6), (0x026b_20ff, 0x026b_2106)],
            ..Default::default()
        },
        uses: &[],
        sites: vec![
            Site::new(0x015b_1135, DM, dm as *const ()),
            Site::new(0x03d1_b122, ROW, channel as *const ()),
            Site::with(0x03c2_1908, RETAINED, retained as *const (), &[Extra::Value(Arg::R8, 0x03c2_0836), Extra::Address(Arg::R9, 0x03c2_18b2)]),
            Site::with(0x02a7_ab8e, FRIEND, friend as *const (), &[Extra::Address(Arg::R8, 0x02a7_ab18)]),
        ],
        hook: None,
        data: &[
            (0x1427_2d60, b"dm-name"),
            (0x1427_2df6, b"dm"),
            (0x1463_8300, b"ch"),
            (0x1463_8323, b"ch-name"),
            (0x1462_527c, b"sidebar-channel"),
            (0x1440_847d, b"friend-row-item"),
            (0x1440_85b8, b"friend-name"),
            (0x143c_a181, b"rail-guild"),
        ],
        evidence: &[
            // DM
            (0x015adc65, &[0x48, 0x8b, 0x41, 0x58, 0x48, 0x89, 0x85, 0x20, 0x17, 0, 0]),
            (0x015b0e5a, &[0x48, 0x8b, 0xb5, 0x20, 0x17, 0, 0, 0x80, 0xbd, 0xb0, 0x16, 0, 0, 0x19]),
            (0x015b0f2c, &[0x4c, 0x8d, 0xd, 0x2d, 0x1e, 0xcc, 0x12, 0x4c, 0x89, 0x8d, 0x48, 0x12, 0, 0]),
            (0x015b10ac, &[0x48, 0x8b, 0x85, 0x20, 0x17, 0, 0, 0xc6, 0x85, 0x40, 0xd, 0, 0, 0x18, 0x48, 0x8d, 0xd, 0x35, 0x1d, 0xcc, 0x12]),
            (0x015b10d3, &[0x48, 0x89, 0x85, 0x38, 0xd, 0, 0, 0xc6, 0x85, 0x30, 0xd, 0, 0, 5, 0x80, 0xbd, 0xb0, 0x16, 0, 0, 0x19]),
            (0x015b1115, &[0x4c, 0x8d, 0x85, 0x40, 0xa, 0, 0, 0x49, 0x89, 0x40, 0x10, 0xf, 0x28, 1, 0x41, 0xf, 0x29, 0]),
            (0x015b112e, &[0x48, 0x8d, 0x95, 0x30, 0xd, 0, 0]),
            (0x0158df9e, &[0x4c, 0x89, 0xc7, 0x48, 0x89, 0xd3, 0x48, 0x89, 0xce, 0x48, 0x8b, 0x42, 0x20]),
            (0x0158dfbe, &[0x49, 0x8b, 0x40, 0x10, 0x48, 0x89, 0x45, 0x60, 0x41, 0xf, 0x10, 0, 0xf, 0x29, 0x45, 0x50]),
            // Channel
            (0x03d17dcc, &[0x48, 0x8b, 0x85, 0x78, 0x12, 0, 0, 0x48, 0x89, 0x85, 0x60, 0x15, 0, 0]),
            (0x03d1b0a7, &[0x48, 0x8b, 0x85, 0x60, 0x15, 0, 0, 0xc6, 0x85, 0x40, 6, 0, 0, 0x18, 0x48, 0x8d, 0xd, 0x44, 0xd2, 0x91, 0x10]),
            (0x03d1b0ce, &[0x48, 0x89, 0x85, 0x38, 6, 0, 0, 0xc6, 0x85, 0x30, 6, 0, 0, 5, 0x4c, 0x8b, 0x85, 0x68, 0x12, 0, 0, 0xf0, 0x49, 0xff, 0]),
            (0x03d1b0ed, &[0x4c, 0x8b, 0x8d, 0x70, 0x12, 0, 0]),
            (0x03d1b114, &[0x48, 0x8d, 0x8d, 0xd0, 0xd, 0, 0, 0x48, 0x8d, 0x95, 0x30, 6, 0, 0]),
            (0x03be6797, &[0x4c, 0x89, 0xcb, 0x4c, 0x89, 0xc7, 0x48, 0x89, 0xce]),
            (0x03be67b7, &[0x4c, 0x89, 0x45, 0x28, 0x4c, 0x89, 0x4d, 0x30, 0x49, 0x8d, 0x50, 0x10, 0xc6, 0x85, 0x97, 0, 0, 0, 1, 0x48, 0x8d, 0x4d, 0x10, 0x4d, 0x89, 0xc8, 0xe8, 0x7a, 0xed, 0xf, 0xa]),
            (0x03d1b780, &[0x48, 0x8b, 0x85, 0x60, 0x15, 0, 0, 0xc6, 0x46, 0x10, 0x18, 0x48, 0x8d, 0xd, 0x91, 0xcb, 0x91, 0x10]),
            (0x03d1b7a5, &[0x4c, 0x8b, 0x85, 0x68, 0x12, 0, 0, 0xf0, 0x49, 0xff, 0, 0xf, 0x8e, 0x31, 0x28, 0, 0, 0x4c, 0x8b, 0x8d, 0x70, 0x12, 0, 0]),
            // Retained
            (0x03c2082c, &[0x48, 0x89, 0xcb, 0x48, 0x8b, 0x81, 0xd8, 0, 0, 0, 0x48, 0x89, 0x85, 0x60, 5, 0, 0]),
            (0x03c2180a, &[0x48, 0x8d, 0x83, 0x90, 0, 0, 0, 0x4c, 0x8d, 0x85, 0xd0, 1, 0, 0, 0x49, 0x89, 0]),
            (0x03c218b2, &[0x48, 0x8d, 0x93, 0x90, 0, 0, 0, 0x80, 0xbb, 0x90, 0, 0, 0, 0x19]),
            (0x03c218fe, &[0x48, 0x8d, 0x95, 0xc0, 4, 0, 0, 0x48, 0x89, 0xf1]),
            (0x00043ecd, &[0x48, 0x89, 8, 0x48, 0x8b, 0x4a, 0x10, 0x48, 0x89, 0x4d, 0xd0, 0x48, 0x89, 0x55, 0xe0, 0xf, 0x10, 2, 0xf, 0x29, 0x45, 0xc0]),
            (0x03c2197c, &[0x48, 0x8d, 0x15, 0xf9, 0x38, 0xa0, 0x10]),
            (0x03c224f9, &[0x4c, 0x8b, 0x8d, 0x60, 5, 0, 0]),
            // Friend
            (0x02a7aa8a, &[0x49, 0x8b, 0x46, 0x70, 0x49, 0x8b, 0x56, 0x10]),
            (0x02a7aac6, &[0x48, 0x89, 0x85, 0x88, 0x39, 0, 0, 0x49, 0x8b, 0x46, 0x40, 0xf0, 0x48, 0xff, 0]),
            (0x02a7aae2, &[0x49, 0x8b, 0x4e, 0x48]),
            (0x02a7ab18, &[0x48, 0x89, 0x85, 0x78, 0x39, 0, 0, 0x48, 0x89, 0x8d, 0x80, 0x39, 0, 0]),
            (0x02a7ab84, &[0x4c, 0x89, 0xe9, 0x48, 0x8b, 0x95, 0x88, 0x3b, 0, 0]),
            (0x0a41b47a, &[0x48, 0x89, 0xd6, 0x8b, 0xa9, 0x58, 0x39, 0, 0]),
            (0x02a7ac60, &[0x4c, 0x8b, 0x8d, 0x88, 0x39, 0, 0]),
            (0x02a7ac73, &[0x48, 0x8d, 5, 3, 0xd8, 0x98, 0x11]),
            (0x02a7c40f, &[0x48, 0x8d, 5, 0xa2, 0xc1, 0x98, 0x11]),
            (0x02a7c436, &[0x4c, 0x8b, 0x85, 0x78, 0x39, 0, 0, 0xf0, 0x49, 0xff, 0, 0xf, 0x8e, 0xb3, 0x96, 0, 0, 0x4c, 0x8b, 0x8d, 0x80, 0x39, 0, 0]),
            (0x02a86e3f, &[0x4c, 0x8b, 0x85, 0x78, 0x39, 0, 0, 0x4c, 0x8b, 0x8d, 0x80, 0x39, 0, 0]),
            // Guild
            (0x026b20e0, &[0x48, 0x89, 0xbd, 0xa8, 0x10, 0, 0, 0x49, 0x8b, 0x87, 0xd8, 0, 0, 0, 0xf0, 0x48, 0xff, 0]),
            (0x026b20f8, &[0x49, 0x8b, 0x8f, 0xe0, 0, 0, 0, 0x48, 0x89, 0x85, 0x68, 0x10, 0, 0, 0x48, 0x89, 0x8d, 0x70, 0x10, 0, 0]),
            (0x026b2365, &[0x4c, 0x8b, 0x85, 0x68, 0x10, 0, 0, 0x4c, 0x8b, 0x8d, 0x70, 0x10, 0, 0, 0x49, 0x83, 0xc0, 0x10]),
            (0x026b2809, &[0x4c, 0x8d, 5, 0x71, 0x79, 0xd1, 0x11]),
            (0x026b29de, &[0x48, 0x8b, 0xb5, 0xa8, 0x10, 0, 0, 0x4c, 0x8b, 0xb5, 0x68, 0x10, 0, 0, 0xf0, 0x49, 0xff, 6]),
            (0x026b29f6, &[0x48, 0x8b, 0x9d, 0x70, 0x10, 0, 0]),
            (0x026b2a0b, &[0x49, 0x8d, 0x56, 0x10, 0xc6, 0x85, 0xb6, 0x10, 0, 0, 1, 0x48, 0x8d, 0x8d, 0xf0, 0, 0, 0, 0x49, 0x89, 0xd8, 0xe8, 0x2b, 0x2b, 0x63, 0xb]),
            (0x026b3637, &[0x48, 0x8b, 0x85, 0x68, 0x10, 0, 0, 0xf0, 0x48, 0xff, 8]),
        ],
    }
}

const LIMIT: usize = 512;
const AGE: Duration = Duration::from_secs(120);
const REFRESH: Duration = Duration::from_secs(30);
const MAX_NAME: usize = 400;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Dm,
    Channel,
    Guild,
    User,
}
impl Kind {
    fn entity(self) -> &'static str {
        match self {
            Self::Dm | Self::Channel => "channel",
            Self::Guild => "guild",
            Self::User => "user",
        }
    }
}

struct Label {
    kind: Kind,
    name: String,
    seen: Instant,
}
#[derive(Default)]
struct Labels {
    revision: u64,
    entries: HashMap<(&'static str, u64), Label>,
}
static LABELS: LazyLock<RwLock<Labels>> = LazyLock::new(Default::default);

impl Labels {
    fn observe(&mut self, revision: u64, id: u64, kind: Kind, name: &str, now: Instant) {
        if revision % 2 != 0 || id == 0 {
            return;
        }
        if self.revision != revision {
            self.entries.clear();
            self.revision = revision;
        }
        let key = (kind.entity(), id);
        let name = name.trim();
        if name.is_empty() || name.len() > MAX_NAME || name.chars().any(char::is_control) {
            self.entries.remove(&key);
            return;
        }
        if let Some(old) = self.entries.get_mut(&key) {
            if old.kind == kind && old.name == name {
                old.seen = now;
                return;
            }
        }
        if self.entries.len() >= LIMIT && !self.entries.contains_key(&key) {
            if let Some((&oldest, _)) = self.entries.iter().min_by_key(|(_, v)| v.seen) {
                self.entries.remove(&oldest);
            }
        }
        self.entries.insert(key, Label { kind, name: name.into(), seen: now });
    }
    fn is_fresh(&self, revision: u64, id: u64, kind: Kind, name: &str, now: Instant) -> bool {
        self.revision == revision
            && self.entries.get(&(kind.entity(), id)).is_some_and(|old| {
                old.kind == kind && old.name == name && now.saturating_duration_since(old.seen) < REFRESH
            })
    }
    fn get(&self, revision: u64, id: u64, kind: &str, now: Instant) -> Option<&Label> {
        if revision % 2 != 0 || revision != self.revision {
            return None;
        }
        let kind = match kind {
            "channel" => "channel",
            "guild" => "guild",
            "user" => "user",
            _ => return None,
        };
        let label = self.entries.get(&(kind, id))?;
        (now.saturating_duration_since(label.seen) < AGE).then_some(label)
    }
}

pub(crate) fn reset() {
    if let Some(cache) = LazyLock::get(&LABELS) {
        if let Ok(mut cache) = cache.write() {
            cache.entries.clear();
        }
    }
}

fn record(kind: Kind, id: u64, name: &str) {
    let revision = discord::revision();
    if revision % 2 != 0 || id == 0 || discord::confirmed().is_none() {
        return;
    }
    let trimmed = name.trim();
    let now = Instant::now();
    if !trimmed.is_empty() && trimmed.len() <= MAX_NAME && !trimmed.chars().any(char::is_control) {
        if let Ok(labels) = LABELS.try_read() {
            if labels.is_fresh(revision, id, kind, trimmed, now) {
                return;
            }
        }
    }
    if let Ok(mut labels) = LABELS.try_write() {
        if discord::revision() == revision {
            labels.observe(revision, id, kind, name, now);
        }
    }
}

pub(crate) fn lookup(kind: &str, key: &str) -> Option<String> {
    let revision = discord::revision();
    discord::confirmed()?;
    let id = discord::id(key)?;
    let (ty, name) = {
        let labels = LABELS.try_read().ok()?;
        let label = labels.get(revision, id, kind, Instant::now())?;
        (label.kind, label.name.clone())
    };
    let value = match ty {
        Kind::Guild => json!({"id": key, "name": name}),
        Kind::User => json!({"id": key, "display_name": name}),
        Kind::Dm => json!({"id": key, "name": name, "dm": true}),
        Kind::Channel => {
            let mut v = json!({"id": key, "name": name, "dm": false});
            if let Some(guild) = discord::known_guild(id) {
                v["guild_id"] = json!(guild.to_string());
            }
            v
        }
    };
    (revision == discord::revision()).then(|| value.to_string())
}

unsafe fn observe(kind: Kind, id: u64, p: *const u8, len: usize) {
    if !p.is_null() && (1..=MAX_NAME).contains(&len) {
        if let Ok(name) = std::str::from_utf8(std::slice::from_raw_parts(p, len)) {
            record(kind, id, name);
        }
    }
}
unsafe fn arc(kind: Kind, id: u64, rc: *const u8, len: usize) {
    if !rc.is_null() {
        observe(kind, id, rc.wrapping_add(16), len);
    }
}
unsafe fn small(kind: Kind, id: u64, s: *const u8) {
    if let Some(bytes) = crate::gpui_abi::passed_smol_bytes(s, MAX_NAME) {
        if !bytes.is_empty() {
            if let Ok(name) = std::str::from_utf8(bytes) {
                record(kind, id, name);
            }
        }
    }
}
unsafe fn keyed(key: *const u8, literal: usize) -> Option<u64> {
    if key.is_null()
        || *key != 5
        || *key.add(16) != 0x18
        || key.add(24).cast::<usize>().read_unaligned() != at(literal)
        || key.add(32).cast::<usize>().read_unaligned() != 2
    {
        return None;
    }
    Some(key.add(8).cast::<u64>().read_unaligned())
}

unsafe extern "C" fn dm(out: *mut u8, key: *const u8, name: *const u8) -> *mut u8 {
    let original: unsafe extern "C" fn(*mut u8, *const u8, *const u8) -> *mut u8 = std::mem::transmute(at(DM));
    if READY.load(Ordering::Acquire) {
        let _ = crate::cost::ui(crate::cost::Group::Views, || std::panic::catch_unwind(|| {
            if let Some(id) = keyed(key, 0x1427_2df6) {
                small(Kind::Dm, id, name);
            }
        }));
    }
    original(out, key, name)
}

unsafe extern "C" fn channel(out: *mut u8, key: *const u8, rc: *const u8, len: usize) -> *mut u8 {
    let original: unsafe extern "C" fn(*mut u8, *const u8, *const u8, usize) -> *mut u8 = std::mem::transmute(at(ROW));
    if READY.load(Ordering::Acquire) {
        let _ = crate::cost::ui(crate::cost::Group::Views, || std::panic::catch_unwind(|| {
            if let Some(id) = keyed(key, 0x1463_8300) {
                arc(Kind::Channel, id, rc, len);
            }
        }));
    }
    original(out, key, rc, len)
}

type Builder = unsafe extern "C" fn(*mut u8, *const u8) -> *mut u8;

unsafe extern "C" fn retained(row: *mut u8, text: *const u8, id: u64, name: *const u8) -> *mut u8 {
    let original: Builder = std::mem::transmute(at(RETAINED));
    if READY.load(Ordering::Acquire) {
        let _ = crate::cost::ui(crate::cost::Group::Views, || std::panic::catch_unwind(|| small(Kind::Channel, id, name)));
    }
    original(row, text)
}

/// (the frame there has a friend's name and user apart)
#[cfg(not(windows))]
unsafe extern "C" fn friend(row: *mut u8, app: *const u8, user: u64, name: *const u8) -> *mut u8 {
    let original: Builder = std::mem::transmute(at(FRIEND));
    if READY.load(Ordering::Acquire) {
        let _ = crate::cost::ui(crate::cost::Group::Views, || std::panic::catch_unwind(|| arc(Kind::User, user, name.cast::<*const u8>().read_unaligned(), name.add(8).cast::<usize>().read_unaligned())));
    }
    original(row, app)
}

#[cfg(windows)]
unsafe extern "C" fn friend(row: *mut u8, app: *const u8, info: *const u8) -> *mut u8 {
    let original: Builder = std::mem::transmute(at(FRIEND));
    if READY.load(Ordering::Acquire) {
        let _ = crate::cost::ui(crate::cost::Group::Views, || std::panic::catch_unwind(|| {
            arc(Kind::User, info.add(16).cast::<u64>().read_unaligned(), info.cast::<*const u8>().read_unaligned(), info.add(8).cast::<usize>().read_unaligned());
        }));
    }
    original(row, app)
}

pub(super) unsafe fn guild(id: u64, info: *const u8) {
    if READY.load(Ordering::Acquire) {
        arc(Kind::Guild, id, info.cast::<*const u8>().read_unaligned(), info.add(8).cast::<usize>().read_unaligned());
    }
}

#[cfg(test)]
pub(crate) fn fixture() {
    for (kind, id, name) in [(Kind::Guild, 12, "Workshop"), (Kind::Channel, 14, "main"), (Kind::Dm, 19, "River"), (Kind::User, 42, "Casey")] {
        record(kind, id, name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_scoped_by_type_revision_and_freshness() {
        let mut cache = Labels::default();
        let t = Instant::now();
        cache.observe(2, 3, Kind::Guild, "Studio", t);
        cache.observe(2, 3, Kind::Channel, "chat", t);
        assert_eq!(cache.get(2, 3, "guild", t).unwrap().name, "Studio");
        assert_eq!(cache.get(2, 3, "channel", t).unwrap().name, "chat");
        for k in ["user", "member", "voice_state", "message"] {
            assert!(cache.get(2, 3, k, t).is_none());
        }
        assert!(cache.get(2, 3, "channel", t + AGE).is_none());
        assert!(cache.get(4, 3, "channel", t).is_none());
        cache.observe(3, 3, Kind::Dm, "switching", t);
        assert!(cache.get(3, 3, "channel", t).is_none());
        cache.observe(4, 7, Kind::User, "New account", t);
        assert!(cache.get(2, 3, "channel", t).is_none());
        cache.observe(4, 7, Kind::User, "Renamed", t);
        assert_eq!(cache.get(4, 7, "user", t).unwrap().name, "Renamed");
        cache.observe(4, 7, Kind::User, "bad\0data", t);
        assert!(cache.get(4, 7, "user", t).is_none());
    }

    #[test]
    fn bounded_recent_rows_and_exact_keys() {
        let mut cache = Labels::default();
        let now = Instant::now();
        for n in 0..=LIMIT + 1 {
            cache.observe(2, n as u64, Kind::Dm, "Person", now + Duration::from_millis(n as u64));
        }
        assert_eq!(cache.entries.len(), LIMIT);
        assert!(cache.get(2, 1, "channel", now).is_none());
        let mut key = [5usize, 123, 0x18, at(0x1427_2df6), 2];
        for i in 0..key.len() {
            assert_eq!(unsafe { keyed(key.as_ptr().cast(), 0x1427_2df6) }, Some(123));
            if i != 1 {
                key[i] ^= 1;
                assert_eq!(unsafe { keyed(key.as_ptr().cast(), 0x1427_2df6) }, None);
                key[i] ^= 1;
            }
        }
    }
}
