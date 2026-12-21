//! Visible headers only. The plugin gets a user ID, never a message or a cache handle.
use super::Message;
use rusqlite::{Connection, OpenFlags};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    RwLock,
};
use std::time::{Duration, Instant};

// The retained chat header carries a globally unique message ID but no channel.
// Warm recent IDs off the layout thread. Newly loaded pages are indexed by history.rs.
struct Recent {
    account: u64,
    authors: HashMap<u64, u64>,
}
static RECENT: RwLock<Option<Recent>> = RwLock::new(None);
static MISS: AtomicBool = AtomicBool::new(false);

pub(super) fn header(id: u64) -> Option<u64> {
    let account = crate::discord::panel_account()?;
    let cache = RECENT.read().ok()?;
    let found = cache
        .as_ref()
        .filter(|s| s.account == account)
        .and_then(|s| s.authors.get(&id))
        .copied();
    if found.is_none() {
        MISS.store(true, Ordering::Relaxed);
    }
    found
}

fn recent(store: &Path, account: u64, after: i64) -> Option<(i64, Vec<(u64, u64)>)> {
    let db = Connection::open_with_flags(
        store.join(account.to_string()).join("cache.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    db.busy_timeout(Duration::ZERO).ok()?;
    let mut query=db.prepare("SELECT rowid, k, CASE WHEN json_valid(CAST(v AS TEXT)) THEN json_extract(CAST(v AS TEXT), '$.author.id') END FROM messages WHERE rowid > ?1 ORDER BY rowid DESC LIMIT 16384").ok()?;
    let mut rows = query.query([after]).ok()?;
    let mut newest = after;
    let mut ids = Vec::new();
    while let Some(row) = rows.next().ok()? {
        newest = newest.max(row.get(0).ok()?);
        let (Ok(key), Ok(author)) = (row.get::<_, String>(1), row.get::<_, String>(2)) else {
            continue;
        };
        let Some((_, message)) = key.split_once(':') else {
            continue;
        };
        if let (Ok(m), Ok(a)) = (message.parse::<u64>(), author.parse::<u64>()) {
            if m != 0 && a != 0 {
                ids.push((m, a));
            }
        }
    }
    Some((newest, ids))
}

pub(crate) fn start() {
    std::thread::spawn(|| {
        let mut account = None;
        let mut cursor = 0;
        let mut authors = std::collections::VecDeque::new();
        loop {
            std::thread::sleep(Duration::from_millis(350));
            let shown = crate::discord::panel_account();
            if account != shown {
                account = shown;
                cursor = 0;
                authors.clear();
                *RECENT.write().unwrap() = None;
            }
            let Some(user) = shown else { continue };
            if cursor != 0 && !MISS.swap(false, Ordering::Relaxed) {
                continue;
            }
            let Some(path) = std::env::current_exe()
                .ok()
                .and_then(|exe| store_for(exe.parent()?.parent()?))
            else {
                continue;
            };
            let Some((next, ids)) = recent(&path, user, cursor) else {
                MISS.store(true, Ordering::Relaxed);
                continue;
            };
            cursor = next;
            if ids.is_empty() {
                continue;
            }
            authors.extend(ids.into_iter().rev());
            authors.drain(..authors.len().saturating_sub(16384));
            let updated = Recent {
                account: user,
                authors: authors.iter().copied().collect(),
            };
            *RECENT.write().unwrap() = Some(updated);
        }
    });
}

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
        let (cursor, ids) = recent(&store, 10, 0).unwrap();
        assert!(ids.contains(&(30, 40)));
        assert!(recent(&store, 10, cursor).unwrap().1.is_empty());
        assert!(recent(&store, 50, 0).is_none());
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
