//! Messages Phoenix has, for plugins' `message`: read from Phoenix's own cache, as Discord sent them.
//!
//! Phoenix keeps each account's recent messages (about the last 200 of every channel it has
//! opened, across restarts) in `store\<user id>\cache.sqlite` of its data folder (`data_dir`),
//! table `messages`: key `<channel id>:<message id>`, both zero-padded to 20 digits, value the
//! message's JSON. So a plugin can know a message it never saw arrive (older history, or from
//! before Evi started) at the moment Discord says it was deleted or edited, before Phoenix forgets
//! it. Only that message: host.rs gives a plugin the messages the delete or edit it's handling is
//! about, and nothing else, so no plugin can read your chats through this.
//!
//! The file is opened read-only at an event's first lookup and closed when the event is done (a bulk
//! delete asks for up to 100): Phoenix keeps writing it (WAL, which lets readers in), and nothing of
//! Evi's stays open to stop Phoenix moving or recreating it.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension};

/// Phoenix's data folder. For `%LOCALAPPDATA%\Discord\phoenix-<version>` it's either
/// `%LOCALAPPDATA%\Discord\phoenix` or `%LOCALAPPDATA%\Discord-PhoenixData`: Phoenix has used both,
/// and moves it on its own. Kept once found, since it can't move while Phoenix runs.
pub(crate) fn data_dir() -> Option<PathBuf> {
    static FOUND: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    if let Some(dir) = FOUND.get() {
        return Some(dir.clone());
    }
    let exe = std::env::current_exe().ok()?;
    let candidates = data_dirs(exe.parent()?.parent()?)?;
    match in_use(&candidates) {
        Some(dir) => Some(FOUND.get_or_init(|| dir).clone()),
        // Nothing saved yet (a first start): asked again next time
        None => candidates.into_iter().next(),
    }
}

/// Where the data of the Phoenix in `install` can be
fn data_dirs(install: &Path) -> Option<[PathBuf; 2]> {
    let name = install.file_name()?.to_str()?;
    Some([install.join("phoenix"), install.with_file_name(format!("{name}-PhoenixData"))])
}

/// The one Phoenix wrote messages to last (a move can leave the old folder behind)
fn in_use(dirs: &[PathBuf]) -> Option<PathBuf> {
    let written = |dir: &PathBuf| {
        let accounts = std::fs::read_dir(dir.join("store")).ok()?.flatten();
        accounts
            .flat_map(|a| ["cache.sqlite", "cache.sqlite-wal"].map(|f| a.path().join(f)))
            .filter_map(|f| f.metadata().ok()?.modified().ok())
            .max()
    };
    dirs.iter().filter_map(|d| Some((written(d)?, d))).max_by_key(|(at, _)| *at).map(|(_, d)| d.clone())
}

/// Whether Phoenix has a cache to read
pub fn works() -> bool {
    data_dir().is_some_and(|d| d.join("store").is_dir())
}

/// A message's JSON, from whichever signed-in account's cache has it (yours first)
pub fn message(channel: &str, id: &str) -> Option<String> {
    let open = || Some(Reader::new(&data_dir()?.join("store"), crate::discord::me().as_deref()));
    READER.with(|r| match r.borrow_mut().as_mut() {
        Some(kept) => {
            if kept.is_none() {
                *kept = open();
            }
            kept.as_mut()?.message(channel, id)
        }
        None => open()?.message(channel, id),
    })
}

std::thread_local! {
    /// While plugins get an event on this thread: Some, and the reader once a message was asked for
    static READER: RefCell<Option<Option<Reader>>> = const { RefCell::new(None) };
}

/// Runs `f` with every `message` in it read through the same open files, closed after
pub fn together<R>(f: impl FnOnce() -> R) -> R {
    struct Close(Option<Option<Reader>>);
    impl Drop for Close {
        fn drop(&mut self) {
            let before = self.0.take();
            READER.with(|r| r.replace(before));
        }
    }
    let _close = Close(READER.with(|r| r.replace(Some(None))));
    f()
}

/// The accounts' caches, each opened when it's first looked in
struct Reader {
    accounts: Vec<Account>,
}

struct Account {
    db: PathBuf,
    open: Option<Connection>,
    /// Lookups that failed: after a few it's left alone, so a cache that can't be read doesn't hold
    /// up a bulk delete 100 times
    failed: u32,
}

impl Reader {
    fn new(store: &Path, me: Option<&str>) -> Reader {
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(store).map_or(Vec::new(), |d| d.flatten().map(|e| e.path()).filter(|p| p.join("cache.sqlite").is_file()).collect());
        // Yours first: the message is almost always there
        dirs.sort_by_key(|p| p.file_name().and_then(|n| n.to_str()) != me);
        Reader { accounts: dirs.into_iter().map(|p| Account { db: p.join("cache.sqlite"), open: None, failed: 0 }).collect() }
    }

    fn message(&mut self, channel: &str, id: &str) -> Option<String> {
        let key = format!("{:020}:{:020}", channel.parse::<u64>().ok()?, id.parse::<u64>().ok()?);
        self.accounts.iter_mut().filter(|a| a.failed < 3).find_map(|a| match a.lookup(&key) {
            Ok(v) => v,
            Err(e) => {
                a.failed += 1;
                crate::log(&format!("plugins: couldn't read Phoenix's messages: {e}"));
                None
            }
        })
    }
}

impl Account {
    fn lookup(&mut self, key: &str) -> rusqlite::Result<Option<String>> {
        let c = match &self.open {
            Some(c) => c,
            None => {
                let c = Connection::open_with_flags(&self.db, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
                c.busy_timeout(Duration::from_millis(100))?;
                #[cfg(test)]
                OPENED.with(|n| n.set(n.get() + 1));
                self.open.insert(c)
            }
        };
        let v: Option<Vec<u8>> = c.prepare_cached("SELECT v FROM messages WHERE k = ?1")?.query_row([key], |r| r.get(0)).optional()?;
        // Discord's JSON for it (an object naming the message), as text
        Ok(v.and_then(|v| String::from_utf8(v).ok()).filter(|s| s.starts_with('{')))
    }
}

#[cfg(test)]
fn message_in(store: &Path, me: Option<&str>, channel: &str, id: &str) -> Option<String> {
    Reader::new(store, me).message(channel, id)
}

#[cfg(test)]
std::thread_local! {
    static OPENED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_folder_in_either_place() {
        let root = std::env::temp_dir().join(format!("evi-data-dir-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dirs = data_dirs(&root.join("Discord")).unwrap();
        assert_eq!(dirs, [root.join("Discord").join("phoenix"), root.join("Discord-PhoenixData")]);
        assert_eq!(in_use(&dirs), None);
        let write = |dir: &Path, secs: u64| {
            let account = dir.join("store").join("10");
            std::fs::create_dir_all(&account).unwrap();
            let f = std::fs::File::create(account.join("cache.sqlite")).unwrap();
            f.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
        };
        // Only one there, then both: the one written last
        for i in [0, 1] {
            write(&dirs[i], 1_000);
            assert_eq!(in_use(&dirs).as_ref(), Some(&dirs[i]));
            write(&dirs[1 - i], 2_000);
            assert_eq!(in_use(&dirs).as_ref(), Some(&dirs[1 - i]));
            std::fs::remove_dir_all(&root).unwrap();
        }
    }

    #[test]
    fn finds_it_in_any_account() {
        let root = std::env::temp_dir().join(format!("evi-messages-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (user, rows) in [("10", vec![("0005", "00000000000000000005:00000000000000000901", r#"{"id":"901","content":"a"}"#)]), ("20", vec![])] {
            let dir = root.join(user);
            std::fs::create_dir_all(&dir).unwrap();
            let c = Connection::open(dir.join("cache.sqlite")).unwrap();
            c.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE messages (k TEXT PRIMARY KEY NOT NULL, v BLOB NOT NULL);").unwrap();
            for (_, k, v) in rows {
                c.execute("INSERT INTO messages VALUES (?1, ?2)", (k, v.as_bytes())).unwrap();
            }
        }
        // Phoenix's own connection stays open (as it does), and readers still get in
        let _phoenix = Connection::open(root.join("10").join("cache.sqlite")).unwrap();
        assert_eq!(message_in(&root, Some("20"), "5", "901").as_deref(), Some(r#"{"id":"901","content":"a"}"#));
        assert_eq!(message_in(&root, None, "5", "902"), None);
        assert_eq!(message_in(&root, None, "x", "901"), None);
        // A bulk delete's messages: each account's file is opened once, and Phoenix's writes since
        // the first lookup are seen
        OPENED.with(|n| n.set(0));
        together(|| {
            READER.with(|r| *r.borrow_mut() = Some(Some(Reader::new(&root, Some("20")))));
            for _ in 0..100 {
                assert!(message("5", "901").is_some());
            }
            _phoenix.execute("INSERT INTO messages VALUES (?1, ?2)", ("00000000000000000005:00000000000000000903", br#"{"id":"903"}"#)).unwrap();
            assert_eq!(message("5", "903").as_deref(), Some(r#"{"id":"903"}"#));
        });
        assert_eq!(OPENED.with(|n| n.get()), 2);
        assert!(READER.with(|r| r.borrow().is_none()));
        drop(_phoenix);
        // Nothing left open: Windows lets the folder go
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod live {
    /// Against Phoenix's real cache: `cargo test --lib live_cache -- --ignored --nocapture`
    /// (prints sizes only)
    #[test]
    #[ignore]
    fn live_cache() {
        let install = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap()).join("Discord");
        let store = super::in_use(&super::data_dirs(&install).unwrap()).expect("Phoenix's data folder").join("store");
        let mut found = 0;
        for a in std::fs::read_dir(&store).unwrap().flatten() {
            let db = a.path().join("cache.sqlite");
            let Ok(c) = rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { continue };
            let keys: Vec<String> = c.prepare("SELECT k FROM messages ORDER BY k DESC LIMIT 3").unwrap().query_map([], |r| r.get(0)).unwrap().flatten().collect();
            drop(c);
            for k in keys {
                let (ch, id) = k.split_once(':').unwrap();
                let (ch, id) = (ch.trim_start_matches('0'), id.trim_start_matches('0'));
                let t = std::time::Instant::now();
                let v = super::message_in(&store, None, ch, id).expect("found");
                let v: serde_json::Value = serde_json::from_str(&v).unwrap();
                assert_eq!(v["id"].as_str(), Some(id));
                println!("found a message of {} bytes in {:?}", v.to_string().len(), t.elapsed());
                found += 1;
            }
        }
        assert!(found > 0);
    }
}
