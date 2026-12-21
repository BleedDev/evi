//! Visible headers only. The plugin gets a user ID, never a message or a cache handle.
use super::Message;
use rusqlite::{Connection, OpenFlags};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct History {
    account: Option<u64>,
    authors: HashMap<Message, (Instant, Option<u64>)>,
}

impl History {
    pub(crate) fn reader(
        &mut self,
        account: Option<u64>,
    ) -> impl FnMut(Message) -> Option<u64> + '_ {
        if self.account != account {
            self.authors.clear();
            self.account = account;
        }
        let mut budget = 8;
        move |key| {
            let account = account?;
            if let Some((when, author)) = self.authors.get(&key) {
                if author.is_some() || when.elapsed() < Duration::from_secs(5) {
                    return *author;
                }
            }
            if budget == 0 {
                return None;
            }
            budget -= 1;
            let exe = std::env::current_exe().ok()?;
            let store = store_for(exe.parent()?.parent()?)?;
            let author = lookup(&store, account, key);
            if self.authors.len() >= 1024 {
                self.authors.clear();
            }
            self.authors.insert(key, (Instant::now(), author));
            author
        }
    }
}

fn store_for(install: &Path) -> Option<PathBuf> {
    // Recent Windows installs keep the store beside phoenix-<version>.
    let store = install.join("phoenix").join("store");
    if store.is_dir() {
        return Some(store);
    }
    Some(crate::messages::data_dir()?.join("store"))
}

fn lookup(store: &Path, account: u64, (channel, msg): Message) -> Option<u64> {
    let file = store.join(account.to_string()).join("cache.sqlite");
    let db = Connection::open_with_flags(
        file,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    // Don't wait for Phoenix to finish a write. We'll see this header again.
    db.busy_timeout(Duration::ZERO).ok()?;
    let key = format!("{channel:020}:{msg:020}");
    let id: String = db
        .query_row(
            "SELECT json_extract(CAST(v AS TEXT), '$.author.id') FROM messages WHERE k = ?1
         AND json_extract(CAST(v AS TEXT), '$.channel_id') = ?2
         AND json_extract(CAST(v AS TEXT), '$.id') = ?3",
            [key, channel.to_string(), msg.to_string()],
            |row| row.get(0),
        )
        .ok()?;
    id.parse().ok().filter(|id| *id != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_stays_with_the_visible_account_and_channel() {
        let root = std::env::temp_dir().join(format!("evi-author-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = root.join("phoenix/store");
        std::fs::create_dir_all(store.join("10")).unwrap();
        assert_eq!(store_for(&root), Some(store.clone()));
        let db = Connection::open(store.join("10/cache.sqlite")).unwrap();
        db.execute_batch("CREATE TABLE messages(k TEXT PRIMARY KEY, v BLOB);")
            .unwrap();
        let json = br#"{"id":"30","channel_id":"20","author":{"id":"40"}}"#;
        for c in [20, 21] {
            db.execute(
                "INSERT INTO messages VALUES (?1, ?2)",
                rusqlite::params![format!("{c:020}:{:020}", 30), json.as_slice()],
            )
            .unwrap();
        }
        assert_eq!(lookup(&store, 10, (20, 30)), Some(40));
        assert_eq!(lookup(&store, 10, (21, 30)), None);
        assert_eq!(lookup(&store, 50, (20, 30)), None);
        let mut history = History {
            account: Some(10),
            authors: HashMap::from([((20, 30), (Instant::now(), Some(40)))]),
        };
        assert_eq!(history.reader(Some(10))((20, 30)), Some(40));
        assert_eq!(history.reader(None)((20, 30)), None);
        assert!(history.authors.is_empty());
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }
}
