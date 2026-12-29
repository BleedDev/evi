//! Message -> author index for native chat headers (live gateway + local history fallback).
pub(crate) mod history;
use super::Msg;
use serde::Deserialize;
use std::collections::VecDeque;
use std::sync::{LazyLock, RwLock};

pub(super) const EXTRA: &[&str] = &["LOGOUT"];
type Message = (u64, u64);

#[derive(Default)]
struct Index {
    authors: VecDeque<(Message, u64)>,
}
static INDEX: LazyLock<RwLock<Index>> = LazyLock::new(Default::default);

#[derive(Deserialize, Default)]
struct User {
    id: Option<String>,
}
impl User {
    fn id(&self) -> Option<u64> {
        self.id.as_deref()?.parse().ok().filter(|id| *id != 0)
    }
}

#[derive(Deserialize, Default)]
struct Batch {
    user: Option<User>,
    author: Option<User>,
    id: Option<String>,
    channel_id: Option<String>,
}

impl Index {
    fn author(&mut self, key: Message, author: u64) {
        if self.authors.len() >= 2048 {
            self.authors.pop_front();
        }
        self.authors.push_back((key, author));
    }

    fn apply(&mut self, event: &str, b: Batch) {
        if matches!(event, "MESSAGE_CREATE" | "MESSAGE_UPDATE") {
            if let (Some(c), Some(m), Some(a)) = (
                b.channel_id.and_then(|s| s.parse().ok()),
                b.id.and_then(|s| s.parse().ok()),
                b.author.and_then(|u| u.id()),
            ) {
                self.author((c, m), a);
            }
        }
    }
}

pub(super) fn read(event: &str, bytes: &[u8]) {
    if event == "LOGOUT" {
        *INDEX.write().unwrap_or_else(|e| e.into_inner()) = Index::default();
        return;
    }
    if !matches!(event, "READY" | "MESSAGE_CREATE" | "MESSAGE_UPDATE") {
        return;
    }
    if let Ok(b) = serde_json::from_slice::<Msg<Batch>>(bytes) {
        let ready_active = event == "READY"
            && crate::discord::confirmed()
                .is_none_or(|active| b.d.user.as_ref().and_then(User::id) == Some(active));
        let mut index = INDEX.write().unwrap_or_else(|e| e.into_inner());
        if ready_active {
            index.authors.clear();
        }
        index.apply(event, b.d);
    }
}

pub(crate) fn header_author(message: u64) -> Option<u64> {
    let live = super::try_read(&INDEX)?.authors.iter().rev().find(|((_, id), _)| *id == message).map(|(_, a)| *a);
    live.or_else(|| history::header(message))
}

pub(crate) fn loaded(messages: &[serde_json::Value]) {
    let mut index = INDEX.write().unwrap_or_else(|e| e.into_inner());
    let parse = |v: &serde_json::Value| v.as_str()?.parse::<u64>().ok().filter(|id| *id != 0);
    for m in messages.iter().take(2048) {
        if let (Some(c), Some(id), Some(a)) = (parse(&m["channel_id"]), parse(&m["id"]), parse(&m["author"]["id"])) {
            index.author((c, id), a);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_message_authors() {
        let mut idx = Index::default();
        idx.apply("MESSAGE_CREATE", serde_json::from_str(r#"{"id":"30","channel_id":"50","author":{"id":"1"}}"#).unwrap());
        assert_eq!(idx.authors[0], ((50, 30), 1));
    }
}
