//! What happened, newest first: its words, how it's kept, and finding something in it.

use serde::{Deserialize, Serialize};

use crate::strings::{t, tv};

/// Kept at most
pub const CAP: usize = 500;
/// The same thing again this soon (a reconnect, another account) is the same thing
const REPEAT_MS: u64 = 60_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    FriendRemoved,
    RequestCancelled,
    RequestAccepted,
    RequestUnanswered,
    GroupRemoved,
    ServerRemoved,
}

impl Kind {
    pub const ALL: [Kind; 6] = [Kind::FriendRemoved, Kind::RequestCancelled, Kind::RequestAccepted, Kind::RequestUnanswered, Kind::GroupRemoved, Kind::ServerRemoved];

    /// Its setting, and its value in the history's filter
    pub fn key(self) -> &'static str {
        match self {
            Kind::FriendRemoved => "friendRemoved",
            Kind::RequestCancelled => "requestCancelled",
            Kind::RequestAccepted => "requestAccepted",
            Kind::RequestUnanswered => "requestUnanswered",
            Kind::GroupRemoved => "groupRemoved",
            Kind::ServerRemoved => "serverRemoved",
        }
    }

    /// The filter that shows only this
    pub fn label(self) -> &'static str {
        t(match self {
            Kind::FriendRemoved => "filter.friendRemoved",
            Kind::RequestCancelled => "filter.requestCancelled",
            Kind::RequestAccepted => "filter.requestAccepted",
            Kind::RequestUnanswered => "filter.requestUnanswered",
            Kind::GroupRemoved => "filter.groupRemoved",
            Kind::ServerRemoved => "filter.serverRemoved",
        })
    }
}

/// One thing that happened, kept in the form Evi on desktop kept it
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub kind: Kind,
    /// The person, group DM or server
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// When it happened, or was noticed (ms)
    pub at: u64,
    /// When you became friends (ms)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
    /// Noticed after Discord was closed: it happened between this (ms) and `at`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offline_since: Option<u64>,
}

impl Entry {
    /// What the toast and the history say, in Discord's language. What was noticed after Discord was
    /// closed may have been you, elsewhere, and is put that way
    pub fn text(&self) -> String {
        let key = match (self.kind, self.offline_since.is_some()) {
            (Kind::FriendRemoved, false) => "text.friendRemoved",
            (Kind::FriendRemoved, true) => "offline.friendRemoved",
            (Kind::RequestCancelled, false) => "text.requestCancelled",
            (Kind::RequestCancelled, true) => "offline.requestCancelled",
            (Kind::ServerRemoved, false) => "text.serverRemoved",
            (Kind::ServerRemoved, true) => "offline.serverRemoved",
            (Kind::RequestAccepted, _) => "text.requestAccepted",
            (Kind::RequestUnanswered, _) => "text.requestUnanswered",
            (Kind::GroupRemoved, _) => "text.groupRemoved",
        };
        tv(key, &[("name", &self.name)])
    }

    pub fn matches(&self, kind: Option<Kind>, query: &str) -> bool {
        let q = query.trim().to_lowercase();
        kind.is_none_or(|k| k == self.kind)
            && (q.is_empty() || self.id.contains(&q) || self.name.to_lowercase().contains(&q) || self.username.as_ref().is_some_and(|u| u.to_lowercase().contains(&q)))
    }
}

/// Adds it in front unless it's already there. Whether it was new
pub fn add(list: &mut Vec<Entry>, entry: Entry) -> bool {
    let known = list.iter().any(|e| {
        e.kind == entry.kind && e.id == entry.id && (entry.at.abs_diff(e.at) < REPEAT_MS || entry.offline_since.is_some_and(|since| e.at >= since))
    });
    if known {
        return false;
    }
    list.insert(0, entry);
    list.truncate(CAP);
    true
}

/// A saved history, leaving out what isn't an entry
pub fn parse(list: &serde_json::Value) -> Vec<Entry> {
    let mut out: Vec<Entry> = list.as_array().into_iter().flatten().filter_map(|e| Entry::deserialize(e).ok()).collect();
    out.sort_by_key(|e| std::cmp::Reverse(e.at));
    out.truncate(CAP);
    out
}

/// "2026-01-02T03:04:05.678000+00:00" as ms since 1970 (Discord's times are all UTC)
pub fn time(iso: &str) -> Option<u64> {
    let num = |r: std::ops::Range<usize>| iso.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, min, s) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Days from a civil date (Howard Hinnant's days_from_civil)
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    u64::try_from(((days * 24 + h) * 60 + min) * 60 + s).ok().map(|s| s * 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(kind: Kind, id: &str, at: u64) -> Entry {
        Entry { kind, id: id.into(), name: "Ada".into(), username: Some("ada_l".into()), at, since: None, offline_since: None }
    }

    #[test]
    fn repeats_are_left_out() {
        let mut list = Vec::new();
        assert!(add(&mut list, entry(Kind::FriendRemoved, "7", 1_000_000)));
        assert!(!add(&mut list, entry(Kind::FriendRemoved, "7", 1_030_000)));
        assert!(add(&mut list, entry(Kind::FriendRemoved, "7", 2_000_000)), "again, later");
        assert!(add(&mut list, entry(Kind::ServerRemoved, "7", 2_000_000)));
        let missed = Entry { offline_since: Some(1_500_000), ..entry(Kind::FriendRemoved, "7", 9_000_000) };
        assert!(!add(&mut list, missed), "told when it happened");
        for i in 0..CAP as u64 + 5 {
            add(&mut list, entry(Kind::GroupRemoved, &i.to_string(), 1));
        }
        assert_eq!(list.len(), CAP);
    }

    #[test]
    fn reads_desktops_history() {
        let saved = serde_json::json!([
            { "kind": "serverRemoved", "id": "50", "name": "Club", "at": 5 },
            { "kind": "friendRemoved", "id": "7", "name": "Ada", "username": "ada_l", "at": 9, "since": 1, "offlineSince": 4 },
            { "kind": "somethingNew", "id": "7", "name": "Ada", "at": 9 }, 3,
        ]);
        let list = parse(&saved);
        assert_eq!(list.iter().map(Entry::text).collect::<Vec<_>>(), ["Ada is no longer your friend", "You were removed from Club"]);
        assert_eq!((list[0].since, list[0].offline_since), (Some(1), Some(4)));
        assert_eq!(parse(&serde_json::to_value(&list).unwrap()), list);
    }

    #[test]
    fn finds() {
        let e = entry(Kind::FriendRemoved, "7", 0);
        assert!(e.matches(None, " ADA_") && e.matches(Some(Kind::FriendRemoved), "7"));
        assert!(!e.matches(Some(Kind::ServerRemoved), "") && !e.matches(None, "grace"));
    }

    #[test]
    fn times() {
        assert_eq!(time("1970-01-01T00:00:01.000000+00:00"), Some(1000));
        assert_eq!(time("2026-12-27T10:30:00+00:00"), Some(1_798_367_400_000));
        assert_eq!(time("soon"), None);
    }
}
