//! Avatar labels use the account username, not the nickname painted beside it.
pub(crate) mod history;
use super::Msg;
use serde::Deserialize;
use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, RwLock};

pub(super) const EXTRA: &[&str] = &[
    "LOGOUT",
    "GUILD_MEMBER_LIST_UPDATE",
    "GUILD_MEMBERS_CHUNK",
    "GUILD_MEMBER_ADD",
    "GUILD_MEMBER_UPDATE",
    "USER_UPDATE",
];
const LIMIT: usize = 65536;
type Message = (u64, u64);
#[derive(Default)]
struct Index {
    names: HashMap<String, u64>,
    users: HashMap<u64, String>,
    authors: VecDeque<(Message, u64)>,
}
static INDEX: LazyLock<RwLock<Index>> = LazyLock::new(Default::default);

#[derive(Deserialize, Default)]
struct User {
    id: Option<String>,
    username: Option<String>,
    discriminator: Option<String>,
    bot: Option<bool>,
}
impl User {
    fn id(&self) -> Option<u64> {
        self.id.as_deref()?.parse().ok().filter(|id| *id != 0)
    }
}
#[derive(Deserialize, Default)]
struct Member {
    user: Option<User>,
}
#[derive(Deserialize, Default)]
struct Item {
    member: Option<Member>,
}
#[derive(Deserialize, Default)]
struct Op {
    item: Option<Item>,
    items: Option<Vec<Item>>,
}
#[derive(Deserialize, Default)]
struct Batch {
    users: Option<Vec<User>>,
    user: Option<User>,
    author: Option<User>,
    id: Option<String>,
    channel_id: Option<String>,
    username: Option<String>,
    members: Option<Vec<Member>>,
    ops: Option<Vec<Op>>,
}
fn username(s: &str) -> bool {
    (2..=32).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'_')
}
impl Index {
    fn remember(&mut self, user: User) {
        let Some(id) = user.id() else { return };
        let Some(name) = user.username else { return };
        if let Some(old) = self.users.remove(&id) {
            if self.names.get(&old) == Some(&id) {
                self.names.remove(&old);
            }
        }
        if !username(&name)
            || user.bot == Some(true)
            || user.discriminator.is_some_and(|d| d != "0")
        {
            return;
        }
        if self.names.len() >= LIMIT && !self.names.contains_key(&name) {
            return;
        }
        // A stale rename is better left blank than attached to somebody else.
        let entry = self.names.entry(name.clone()).or_insert(id);
        if *entry != id {
            *entry = 0;
            return;
        }
        self.users.insert(id, name);
    }
    fn author(&mut self, key: Message, author: u64) {
        if self.authors.len() >= 2048 {
            self.authors.pop_front();
        }
        self.authors.push_back((key, author));
    }
    fn apply(&mut self, event: &str, b: Batch) {
        if event == "USER_UPDATE" {
            self.remember(User {
                id: b.id,
                username: b.username,
                ..User::default()
            });
            return;
        }
        if let Some(author) = b.author {
            if matches!(event, "MESSAGE_CREATE" | "MESSAGE_UPDATE") {
                if let (Some(c), Some(m), Some(a)) = (
                    b.channel_id.and_then(|s| s.parse().ok()),
                    b.id.and_then(|s| s.parse().ok()),
                    author.id(),
                ) {
                    self.author((c, m), a);
                }
            }
            self.remember(author);
        }
        for user in b.users.into_iter().flatten().chain(b.user) {
            self.remember(user);
        }
        let ops = b
            .ops
            .into_iter()
            .flatten()
            .flat_map(|op| op.items.into_iter().flatten().chain(op.item));
        for user in b
            .members
            .into_iter()
            .flatten()
            .chain(ops.filter_map(|item| item.member))
            .filter_map(|m| m.user)
        {
            self.remember(user);
        }
    }
}

pub(super) fn read(event: &str, bytes: &[u8]) {
    if event == "LOGOUT" {
        *INDEX.write().unwrap() = Index::default();
        crate::uia::people::invalidate();
        return;
    }
    if event == "READY" {
        // Each signed-in account sends READY. Usernames are global.
        INDEX.write().unwrap().authors.clear();
        crate::uia::people::invalidate();
    }
    if !EXTRA.contains(&event)
        && !matches!(
            event,
            "READY"
                | "GUILD_CREATE"
                | "MESSAGE_CREATE"
                | "MESSAGE_UPDATE"
                | "PRESENCE_UPDATE"
                | "RELATIONSHIP_ADD"
                | "VOICE_STATE_UPDATE"
        )
    {
        return;
    }
    if let Ok(b) = serde_json::from_slice::<Msg<Batch>>(bytes) {
        INDEX.write().unwrap().apply(event, b.d);
    }
}
pub(crate) fn avatar(label: &str) -> Option<u64> {
    let (name, _) = label.split_once(", ")?;
    INDEX
        .read()
        .ok()?
        .names
        .get(name)
        .copied()
        .filter(|id| *id != 0)
}
pub(crate) fn header_author(message: u64) -> Option<u64> {
    let live = INDEX
        .read()
        .ok()?
        .authors
        .iter()
        .rev()
        .find(|((_, id), _)| *id == message)
        .map(|(_, author)| *author);
    live.or_else(|| history::header(message))
}

pub(crate) fn loaded(messages: &[serde_json::Value]) {
    let mut index = INDEX.write().unwrap();
    for m in messages.iter().take(2048) {
        let parse = |v: &serde_json::Value| v.as_str()?.parse::<u64>().ok().filter(|id| *id != 0);
        if let (Some(c), Some(id), Some(a)) = (
            parse(&m["channel_id"]),
            parse(&m["id"]),
            parse(&m["author"]["id"]),
        ) {
            index.author((c, id), a);
        }
    }
}

pub(crate) fn author(key: Message) -> Option<u64> {
    INDEX
        .read()
        .ok()?
        .authors
        .iter()
        .rev()
        .find(|(k, _)| *k == key)
        .map(|(_, a)| *a)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_handles_and_message_pairs() {
        let mut idx = Index::default();
        idx.apply("GUILD_MEMBER_LIST_UPDATE",serde_json::from_str(r#"{"ops":[{"items":[{"member":{"user":{"username":"alice","id":"1"}}}]},{"item":{"member":{"user":{"username":"bob","id":"2"}}}}]}"#).unwrap());
        assert_eq!(idx.names.get("alice"), Some(&1));
        assert_eq!(idx.names.get("bob"), Some(&2));
        idx.apply(
            "MESSAGE_CREATE",
            serde_json::from_str(
                r#"{"id":"30","channel_id":"50","author":{"id":"1","username":"carol"}}"#,
            )
            .unwrap(),
        );
        assert_eq!(idx.authors[0], ((50, 30), 1));
        assert!(!idx.names.contains_key("alice"));
        idx.apply(
            "USER_UPDATE",
            serde_json::from_str(r#"{"id":"2","username":"carol"}"#).unwrap(),
        );
        assert_eq!(idx.names.get("carol"), Some(&0));
        assert!(!idx.names.contains_key("bob"));
    }
}
