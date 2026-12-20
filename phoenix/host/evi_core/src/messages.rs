//! Messages Phoenix has, for plugins' `message`: read from Phoenix's own cache, as Discord sent them.
//!
//! Phoenix keeps each account's recent messages (about the last 200 of every channel it has
//! opened, across restarts) in `%LOCALAPPDATA%\<install>-PhoenixData\store\<user id>\cache.sqlite`,
//! table `messages`: key `<channel id>:<message id>`, both zero-padded to 20 digits, value the
//! message's JSON. So a plugin can know a message it never saw arrive (older history, or from
//! before Evi started) at the moment Discord says it was deleted or edited, before Phoenix forgets
//! it. Only that message: host.rs gives a plugin the messages the delete or edit it's handling is
//! about, and nothing else, so no plugin can read your chats through this.
//!
//! Each lookup opens the file read-only and closes it again: Phoenix keeps writing it (WAL, which
//! lets readers in), and nothing of Evi's stays open to stop Phoenix moving or recreating it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension};

/// Phoenix's data folder: `Discord-PhoenixData` for `%LOCALAPPDATA%\Discord\phoenix-<version>`
pub(crate) fn data_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let install = exe.parent()?.parent()?.file_name()?.to_str()?.to_string();
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(format!("{install}-PhoenixData")))
}

/// Whether Phoenix has a cache to read
pub fn works() -> bool {
    data_dir().is_some_and(|d| d.join("store").is_dir())
}

/// A message's JSON, from whichever signed-in account's cache has it (yours first)
pub fn message(channel: &str, id: &str) -> Option<String> {
    let store = data_dir()?.join("store");
    message_in(&store, crate::discord::me().as_deref(), channel, id)
}

fn message_in(store: &Path, me: Option<&str>, channel: &str, id: &str) -> Option<String> {
    let key = format!("{:020}:{:020}", channel.parse::<u64>().ok()?, id.parse::<u64>().ok()?);
    let mut accounts: Vec<PathBuf> = std::fs::read_dir(store).ok()?.flatten().map(|e| e.path()).filter(|p| p.join("cache.sqlite").is_file()).collect();
    // Yours first: the message is almost always there
    accounts.sort_by_key(|p| p.file_name().and_then(|n| n.to_str()) != me);
    accounts.iter().find_map(|a| match lookup(&a.join("cache.sqlite"), &key) {
        Ok(v) => v,
        Err(e) => {
            crate::log(&format!("plugins: couldn't read Phoenix's messages: {e}"));
            None
        }
    })
}

fn lookup(db: &Path, key: &str) -> rusqlite::Result<Option<String>> {
    let c = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    c.busy_timeout(Duration::from_millis(100))?;
    let v: Option<Vec<u8>> = c.query_row("SELECT v FROM messages WHERE k = ?1", [key], |r| r.get(0)).optional()?;
    // Discord's JSON for it (an object naming the message), as text
    Ok(v.and_then(|v| String::from_utf8(v).ok()).filter(|s| s.starts_with('{')))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        drop(_phoenix);
        let _ = std::fs::remove_dir_all(root);
    }
}

#[cfg(test)]
mod live {
    /// Against Phoenix's real cache: `cargo test --lib live_cache -- --ignored --nocapture`
    /// (prints sizes only)
    #[test]
    #[ignore]
    fn live_cache() {
        let store = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap()).join(r"Discord-PhoenixData\store");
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
