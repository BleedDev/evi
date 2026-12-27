//! Your friends, the requests you sent, your group DMs and servers, for one account, and what's
//! different between two looks at them.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::history::{Entry, Kind};

/// How long a request you sent waits before it's worth a word
pub const UNANSWERED_MS: u64 = 7 * 86_400_000;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Person {
    pub name: String,
    pub username: Option<String>,
    /// Friends since, or asked at (ms)
    pub since: Option<u64>,
    /// Already told that it's unanswered
    pub told: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Lists {
    /// When Discord last said so (ms)
    pub at: u64,
    pub friends: BTreeMap<u64, Person>,
    pub requests: BTreeMap<u64, Person>,
    pub groups: BTreeMap<u64, String>,
    pub servers: BTreeMap<u64, String>,
}

pub fn person_entry(kind: Kind, id: u64, p: &Person, at: u64, offline_since: Option<u64>) -> Entry {
    let since = p.since.filter(|_| kind == Kind::FriendRemoved);
    Entry { kind, id: id.to_string(), name: p.name.clone(), username: p.username.clone(), at, since, offline_since }
}

pub fn place_entry(kind: Kind, id: u64, name: &str, at: u64, offline_since: Option<u64>) -> Entry {
    Entry { kind, id: id.to_string(), name: name.into(), username: None, at, since: None, offline_since }
}

impl Lists {
    /// What changed between `before` and this, noticed now. A list that's empty and wasn't before
    /// hasn't loaded: it's kept as it was, never reported as everyone gone. `there` are servers that
    /// are only unreachable for now
    pub fn missed(&mut self, before: &Lists, there: &[u64]) -> Vec<Entry> {
        let (at, away) = (self.at, Some(before.at));
        let mut out = Vec::new();
        // Friends and requests come together, so your last request being answered isn't "not loaded"
        if self.friends.is_empty() && self.requests.is_empty() {
            self.friends = before.friends.clone();
            self.requests = before.requests.clone();
        }
        for (id, p) in before.friends.iter().filter(|(id, _)| !self.friends.contains_key(id)) {
            out.push(person_entry(Kind::FriendRemoved, *id, p, at, away));
        }
        for (id, p) in &before.requests {
            if let Some(still) = self.requests.get_mut(id) {
                still.told |= p.told;
            } else {
                let kind = if self.friends.contains_key(id) { Kind::RequestAccepted } else { Kind::RequestCancelled };
                out.push(person_entry(kind, *id, p, at, away));
            }
        }
        let loaded = !self.servers.is_empty();
        for (id, name) in before.servers.iter().filter(|(id, _)| !self.servers.contains_key(id)).map(|(id, n)| (*id, n.clone())).collect::<Vec<_>>() {
            if loaded && !there.contains(&id) {
                out.push(place_entry(Kind::ServerRemoved, id, &name, at, away));
            } else {
                self.servers.insert(id, name);
            }
        }
        out
    }

    /// Requests that have now waited a week, each told once
    pub fn unanswered(&mut self, at: u64) -> Vec<Entry> {
        let mut out = Vec::new();
        for (id, p) in &mut self.requests {
            if !p.told && p.since.is_some_and(|asked| at.saturating_sub(asked) >= UNANSWERED_MS) {
                p.told = true;
                out.push(person_entry(Kind::RequestUnanswered, *id, p, at, None));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(name: &str) -> Person {
        Person { name: name.into(), since: Some(5), ..Default::default() }
    }

    fn before() -> Lists {
        Lists {
            at: 100,
            friends: [(7, person("Ada")), (8, person("Grace"))].into(),
            requests: [(9, person("Alan")), (10, person("Edsger"))].into(),
            groups: BTreeMap::new(),
            servers: [(50, "Club".to_string()), (51, "Lab".to_string())].into(),
        }
    }

    #[test]
    fn what_was_missed() {
        let mut now = Lists { at: 200, friends: [(7, person("Ada")), (9, person("Alan"))].into(), servers: [(52, "New".to_string())].into(), ..Default::default() };
        let missed = now.missed(&before(), &[51]);
        let told: Vec<(Kind, &str)> = missed.iter().map(|e| (e.kind, e.name.as_str())).collect();
        assert_eq!(told, [(Kind::FriendRemoved, "Grace"), (Kind::RequestAccepted, "Alan"), (Kind::RequestCancelled, "Edsger"), (Kind::ServerRemoved, "Club")]);
        assert!(missed.iter().all(|e| e.offline_since == Some(100) && e.at == 200));
        assert!(now.servers.contains_key(&51), "unreachable, not gone");
    }

    #[test]
    fn an_empty_list_hasnt_loaded() {
        let mut now = Lists { at: 200, ..Default::default() };
        assert_eq!(now.missed(&before(), &[]), []);
        assert_eq!((now.friends.len(), now.servers.len()), (2, 2));
    }

    #[test]
    fn unanswered_once() {
        let mut l = before();
        assert_eq!(l.unanswered(UNANSWERED_MS), []);
        assert_eq!(l.unanswered(UNANSWERED_MS + 5).len(), 2);
        assert_eq!(l.unanswered(UNANSWERED_MS * 2), []);
        let mut now = Lists { friends: l.friends.clone(), requests: [(9, person("Alan"))].into(), ..Default::default() };
        now.missed(&l, &[]);
        assert!(now.requests[&9].told, "remembered over a restart");
    }
}
