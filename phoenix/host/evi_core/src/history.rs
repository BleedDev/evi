//! Message history Phoenix loads (GET /channels/{id}/messages), for plugins, before Phoenix reads it.
//!
//! Phoenix takes what Discord answers as the channel's messages: one that was deleted isn't in the
//! answer, so Phoenix drops it, even when Message Logger kept it (the user saw a kept message go
//! the moment they opened the DM). So the answer goes to the plugins that ask for the event
//! `LOAD_MESSAGES_SUCCESS` (the name Discord's own client gives a history load), as a gateway
//! event does: `{"t":"LOAD_MESSAGES_SUCCESS","s":null,"op":0,"d":{"channel_id":…,"messages":[…]}}`,
//! and a plugin's `replace_event` changes what Phoenix reads (Message Logger puts its kept messages
//! back, and edited ones' previous versions).
//!
//! Phoenix reads the answer in one small function, `fn(out, json: &[u8])`, as the profile reader
//! (badges.rs) does: text from the bytes (the same text function), then `Vec<Message>` from the
//! text. Its prologue isn't the profile reader's (on 101989 it saves one register fewer), so only
//! the call is compared. Found from the
//! text "struct Message with " (Message's map visitor, through a &str in a table), up the callers
//! (small functions only) to the reader-shaped ones. Only an answer that is a list of messages is
//! handed on; a reader of anything else that holds messages leaves its JSON as it is. From
//! 2.0.102203 on, one function reads every answer: badges/seeds.rs finds and hooks it.

use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use retour::GenericDetour;
use serde_json::Value;

use crate::badges::{Kind, Way};
use crate::log;
use crate::scan::Image;

type ReadFn = unsafe extern "C" fn(*mut c_void, *const u8, usize) -> *mut c_void;
static READERS: [OnceLock<GenericDetour<ReadFn>>; 4] = [const { OnceLock::new() }; 4];
/// JSON handed to Phoenix in place of Discord's, kept for good: nothing tells Evi when Phoenix is
/// done with what it borrows from it
static KEPT: Mutex<Vec<Box<[u8]>>> = Mutex::new(Vec::new());
static LOADS: AtomicUsize = AtomicUsize::new(0);
static CHANGED: AtomicUsize = AtomicUsize::new(0);

pub const NEEDLE: &[u8] = b"struct Message with ";
pub const EVENT: &str = "LOAD_MESSAGES_SUCCESS";
/// Functions on the way up are small (deserializers and their glue); the big ones are features
const MAX_FN: usize = 0x400;

/// The event plugins get for a list of messages, or None when it isn't one
fn as_event(json: &[u8]) -> Option<Vec<u8>> {
    let start = json.iter().position(|b| !b.is_ascii_whitespace())?;
    if json[start] != b'[' {
        return None;
    }
    let list: Value = serde_json::from_slice(json).ok()?;
    let msgs = list.as_array()?;
    let first = msgs.first()?;
    let channel = first.get("channel_id")?.as_str()?.to_string();
    first.get("id")?;
    if let Ok(cid) = channel.parse::<u64>() {
        if cid != 0 {
            crate::plugins::services::history::on_loaded_page(cid, msgs);
        }
    }
    if crate::native_rows::owns(evi_plugin::Place::ChatHeader) {
        crate::discord::people::loaded(msgs);
    }
    let mut out = format!(r#"{{"t":"{EVENT}","s":null,"op":0,"d":{{"channel_id":{},"messages":"#, Value::String(channel)).into_bytes();
    out.extend_from_slice(&json[start..]);
    out.extend_from_slice(b"}}");
    Some(out)
}

/// The list in a plugin's replacement, or None when it isn't one
fn list_of(event: &[u8]) -> Option<Vec<u8>> {
    let v: Value = serde_json::from_slice(event).ok()?;
    let list = v.pointer("/d/messages")?;
    list.as_array()?;
    serde_json::to_vec(list).ok()
}

unsafe fn read(slot: usize, out: *mut c_void, json: *const u8, len: usize) -> *mut c_void {
    let (json, len) = crate::badges::instead(json, len, || loaded_text(json, len));
    READERS[slot].get().unwrap().call(out, json, len)
}

/// `to_plugins`, timed: only what plugins add, not Phoenix's own read
pub unsafe fn loaded_text(json: *const u8, len: usize) -> Option<(*const u8, usize)> {
    crate::cost::time(&crate::cost::HISTORY, || to_plugins(json, len, crate::plugins::gateway))
}

/// The JSON Phoenix reads in place of Discord's answer, when a plugin changed it (kept in KEPT,
/// so it outlives the read); `ask` hands them the event
unsafe fn to_plugins(json: *const u8, len: usize, ask: impl FnOnce(&mut [u8]) -> Option<Vec<u8>>) -> Option<(*const u8, usize)> {
    if json.is_null() || len <= 2 || len >= 64 * 1024 * 1024 {
        return None;
    }
    let mut event = as_event(std::slice::from_raw_parts(json, len))?;
    let n = LOADS.fetch_add(1, Ordering::Relaxed);
    let Some(new) = ask(&mut event).and_then(|r| list_of(&r)) else {
        if n < 3 {
            log("history: Phoenix loaded a channel's messages (no plugin changed them)");
        }
        return None;
    };
    if CHANGED.fetch_add(1, Ordering::Relaxed) < 20 {
        log(&format!("history: a plugin changed a channel's loaded messages ({len} -> {} bytes)", new.len()));
    }
    let new = new.into_boxed_slice();
    let at = (new.as_ptr(), new.len());
    KEPT.lock().unwrap_or_else(|e| e.into_inner()).push(new);
    Some(at)
}

macro_rules! hooks {
    ($($name:ident = $slot:expr),*) => {
        $(unsafe extern "C" fn $name(out: *mut c_void, json: *const u8, len: usize) -> *mut c_void { read($slot, out, json, len) })*
        const HOOKS: [ReadFn; 4] = [$($name),*];
    };
}
hooks!(read_0 = 0, read_1 = 1, read_2 = 2, read_3 = 3);

/// Where Phoenix reads JSON holding messages
pub fn find(img: &Image, way: &Way) -> Result<Vec<usize>, String> {
    match way {
        Way::Readers(profile) => find_readers(img, *profile),
        Way::Seeds(s) => s.of(Kind::Messages),
    }
}

/// Phoenix's readers of JSON holding messages: reader-shaped functions (as the profile reader
/// `profile`), up Message's visitor's callers through small functions
fn find_readers(img: &Image, profile: usize) -> Result<Vec<usize>, String> {
    let s = img.find_rdata(NEEDLE).ok_or("no \"struct Message with\" text")?;
    let entries: Vec<usize> = img.find_qwords(s as u64).into_iter().filter(|e| unsafe { std::ptr::read((e + 8) as *const usize) }.wrapping_sub(NEEDLE.len()) < 16).collect();
    let mut visitors: Vec<usize> = entries.iter().filter_map(|&e| img.find_lea(e)).filter_map(|at| img.function_start(at)).collect();
    visitors.sort_unstable();
    visitors.dedup();
    let [visitor] = visitors[..] else { return Err(format!("{} message visitors", visitors.len())) };
    let is_reader = crate::badges::text_reader(img, profile)?;
    let found = img.memo_found("history-readers:4", |f| is_reader(f), || {
        let mut readers = Vec::new();
        let mut seen = HashSet::from([visitor]);
        let mut level: HashSet<usize> = HashSet::from([visitor]);
        for _ in 0..10 {
            let mut next = HashSet::new();
            for (site, _) in img.calls_to_any(&level) {
                let Some(g) = img.function_start(site) else { continue };
                if !seen.insert(g) || seen.len() > 400 {
                    continue;
                }
                if is_reader(g) {
                    readers.push(g);
                } else if img.function_bounds(g).is_some_and(|(a, b)| b - a <= MAX_FN) {
                    next.insert(g);
                }
            }
            if next.is_empty() {
                break;
            }
            level = next;
        }
        readers.sort_unstable();
        readers
    });
    match found.len() {
        0 => Err("no readers of messages".into()),
        n if n > READERS.len() => Err(format!("{n} readers of messages")),
        _ => Ok(found),
    }
}

pub unsafe fn install(img: &Image) -> Result<(), String> {
    let way = crate::badges::find(img)?;
    let readers = find(img, &way)?;
    match &way {
        Way::Readers(_) => {
            for (i, &r) in readers.iter().enumerate() {
                crate::hook::install(&READERS[i], std::mem::transmute::<usize, ReadFn>(r), HOOKS[i])?;
            }
        }
        Way::Seeds(s) => s.install(Kind::Messages)?,
    }
    log(&format!("history: Phoenix's loaded messages read at {}", crate::badges::offsets(img, &readers)));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_of_messages_and_back() {
        let list = br#" [{"id":"2","channel_id":"80","content":"b"},{"id":"1","channel_id":"80","content":"a"}]"#;
        let e = as_event(list).unwrap();
        let v: Value = serde_json::from_slice(&e).unwrap();
        assert_eq!(v["t"], EVENT);
        assert_eq!(v["d"]["channel_id"], "80");
        assert_eq!(v["d"]["messages"][1]["id"], "1");
        assert!(e.starts_with(br#"{"t":"LOAD_MESSAGES_SUCCESS""#), "the name first, as plugins read it");
        let back: Value = serde_json::from_slice(&list_of(&e).unwrap()).unwrap();
        assert_eq!(back.as_array().unwrap().len(), 2);
        assert!(as_event(br#"{"messages":[]}"#).is_none(), "not a list");
        assert!(as_event(b"[]").is_none(), "nothing to say which channel");
        assert!(as_event(br#"[{"name":"x"}]"#).is_none(), "not messages");
        assert!(as_event(br#"{"message":"Missing Access","code":50001}"#).is_none(), "Discord's error");
    }

    #[test]
    fn phoenix_reads_what_a_plugin_made_of_it() {
        let list = br#"[{"id":"1","channel_id":"81"}]"#;
        let read = |ask: fn(&mut [u8]) -> Option<Vec<u8>>| unsafe { to_plugins(list.as_ptr(), list.len(), ask).map(|(p, n)| std::slice::from_raw_parts(p, n)) };
        assert!(read(|_| None).is_none(), "nothing changed");
        assert!(read(|_| Some(b"{}".to_vec())).is_none(), "not a list of messages");
        let new = read(|_| Some(br#"{"d":{"messages":[{"id":"1"},{"id":"2"}]}}"#.to_vec())).unwrap();
        assert_eq!(new, br#"[{"id":"1"},{"id":"2"}]"#);
    }
}
