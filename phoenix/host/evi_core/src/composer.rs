//! What you do in Phoenix's chat, for plugins, in gateway form as history.rs sends loaded messages:
//! `CHANNEL_SELECT` when you open a chat, and `DRAFT_CHANGE` as you type in its message box.
//!
//! - `open(client: &Client, channel: u64, u8, u8, jump: u64, to: u64) -> u64`: not called for a
//!   thread beside the chat, nor after a reconnect.
//! - `store(client: &Client, key: &str, record: Option<String>)`: the JSON
//!   `{"draft":…,"timestamp_ms":…}` under `<channel>:<kind>`, None once it's sent or emptied. Kind 0
//!   is the message box. Phoenix calls it at most every 500 ms, so nothing is paced here.
//!
//! The hooks only copy: plugins are told on a thread of Evi's, once Phoenix shows the account it was
//! done on. What you type is never logged, and is copied only while a plugin asks for it.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, RandomState};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use retour::GenericDetour;
use serde_json::{json, Value};

use crate::cost;
use crate::gpui_abi::PhxString;
use crate::log;
use crate::scan::Image;

pub(crate) const OPENED: &str = "CHANNEL_SELECT";
pub(crate) const TYPED: &str = "DRAFT_CHANGE";

type OpenFn = unsafe extern "C" fn(*const *const u8, u64, u8, u8, u64, u64) -> u64;
type StoreFn = unsafe extern "C" fn(*const *const u8, *const u8, usize, *const PhxString);
static OPEN: OnceLock<GenericDetour<OpenFn>> = OnceLock::new();
static STORE: OnceLock<GenericDetour<StoreFn>> = OnceLock::new();
static QUEUE: OnceLock<Sender<Done>> = OnceLock::new();

/// Phoenix caps a draft at 4500 UTF-16 units; its JSON escapes at most six bytes for each
const MAX_RECORD: usize = 64 * 1024;

struct Done {
    account: u64,
    channel: u64,
    /// The message box's record, or None when the chat was opened
    draft: Option<String>,
}

unsafe extern "C" fn open_hook(client: *const *const u8, channel: u64, a: u8, b: u8, jump: u64, to: u64) -> u64 {
    let _ = cost::ui(cost::Group::Views, || catch_unwind(AssertUnwindSafe(|| {
        if channel != 0 && crate::plugins::wanted(OPENED) {
            pass_on(whose(client), channel, None);
        }
    })));
    OPEN.get().unwrap().call(client, channel, a, b, jump, to)
}

unsafe extern "C" fn store_hook(client: *const *const u8, key: *const u8, len: usize, record: *const PhxString) {
    let _ = cost::ui(cost::Group::Views, || catch_unwind(AssertUnwindSafe(|| {
        if key.is_null() || record.is_null() || !(3..=22).contains(&len) || !crate::plugins::wanted(TYPED) {
            return;
        }
        let Some(channel) = message_box(std::slice::from_raw_parts(key, len)) else { return };
        // Option<String>'s None, in the capacity
        let stored = if (*record).cap == usize::MAX { Some("") } else { (*record).as_str(1, MAX_RECORD) };
        if let Some(stored) = stored {
            pass_on(whose(client), channel, Some(stored.to_string()));
        }
    })));
    STORE.get().unwrap().call(client, key, len, record)
}

/// The channel of a message box's key, `<channel>:0`
fn message_box(key: &[u8]) -> Option<u64> {
    crate::discord::id(std::str::from_utf8(key).ok()?.strip_suffix(":0")?)
}

unsafe fn whose(client: *const *const u8) -> Option<u64> {
    static KNOWN: Mutex<Known> = Mutex::new(Known { revision: 0, clients: Vec::new() });
    let inner = if crate::frame::readable(client as usize, 8) { client.read() as usize } else { 0 };
    let read = crate::native_ui::history_ops::owner(inner);
    KNOWN.lock().unwrap_or_else(|e| e.into_inner()).account(inner, read, crate::discord::revision()).or_else(crate::discord::only_account)
}

/// Whose each `Client` was when it could be read: now and then Phoenix is writing to it
struct Known {
    /// An account that signs in later can get the address of one that signed out
    revision: u64,
    clients: Vec<(usize, u64)>,
}

impl Known {
    fn account(&mut self, client: usize, read: Option<u64>, revision: u64) -> Option<u64> {
        if self.revision != revision {
            (self.revision, self.clients) = (revision, Vec::new());
        }
        let Some(user) = read else { return self.clients.iter().find(|c| c.0 == client).map(|c| c.1) };
        self.clients.retain(|c| c.0 != client);
        self.clients.push((client, user));
        read
    }
}

fn pass_on(account: Option<u64>, channel: u64, draft: Option<String>) {
    let Some(account) = account else {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| log("composer: several accounts are signed in and Evi can't tell which one this was; plugins aren't told"));
        return;
    };
    if let Some(q) = QUEUE.get() {
        let _ = q.send(Done { account, channel, draft });
    }
}

/// What plugins haven't been told yet, all of it one account's, and what they were told last
#[derive(Default)]
struct Pending {
    account: u64,
    opened: Option<u64>,
    /// The latest record of each message box
    boxes: Vec<(u64, String)>,
    told_open: (u64, u64),
    /// A hash of the text each message box last had: the text itself isn't kept
    told_text: HashMap<(u64, u64), u64>,
    hasher: RandomState,
}

impl Pending {
    fn add(&mut self, done: Done) {
        if self.account != done.account {
            (self.account, self.opened) = (done.account, None);
            self.boxes.clear();
        }
        let Some(record) = done.draft else {
            self.opened = Some(done.channel);
            return;
        };
        self.boxes.retain(|b| b.0 != done.channel);
        self.boxes.push((done.channel, record));
    }

    fn waiting(&self) -> bool {
        self.opened.is_some() || !self.boxes.is_empty()
    }

    /// What to tell now that Phoenix shows `account`: a chat opened, else a message box's text
    fn take(&mut self, account: Option<u64>) -> Vec<(u64, Option<String>)> {
        if account != Some(self.account) {
            return Vec::new();
        }
        let mut out = Vec::new();
        if let Some(channel) = self.opened.take().filter(|&c| self.told_open != (self.account, c)) {
            self.told_open = (self.account, channel);
            out.push((channel, None));
        }
        for (channel, record) in std::mem::take(&mut self.boxes) {
            let Some(text) = text_of(&record) else { continue };
            if self.told_text.len() >= 256 {
                self.told_text.clear();
            }
            let now = self.hasher.hash_one(&text);
            if self.told_text.insert((self.account, channel), now) != Some(now) {
                out.push((channel, Some(text)));
            }
        }
        out
    }
}

fn text_of(record: &str) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Record {
        draft: String,
    }
    if record.is_empty() {
        return Some(String::new());
    }
    serde_json::from_str::<Record>(record).ok().map(|r| r.draft)
}

/// `{guild_id, channel_id}`; no `guild_id` when Evi doesn't know what the channel is
fn opened(channel: u64) -> Value {
    let id = channel.to_string();
    let mut d = json!({ "channel_id": id });
    if let Some(guild) = crate::discord::guild_of(&id) {
        d["guild_id"] = json!(guild);
    } else if crate::discord::private_channel(channel, None) {
        d["guild_id"] = Value::Null;
    } else if let Some(known) = crate::stores::legacy_lookup("channel", &id).and_then(|s| serde_json::from_str::<Value>(&s).ok()) {
        if known["guild_id"].is_string() || known["dm"] == true {
            d["guild_id"] = known["guild_id"].clone();
        }
    }
    d
}

fn start() {
    QUEUE.get_or_init(|| {
        let (tx, rx) = channel();
        let _ = std::thread::Builder::new().name("evi composer".into()).spawn(move || {
            let mut pending = Pending::default();
            let mut said = [0u8; 2];
            loop {
                let next = if pending.waiting() { rx.recv_timeout(Duration::from_millis(250)) } else { rx.recv().map_err(|_| RecvTimeoutError::Disconnected) };
                match next {
                    Ok(done) => pending.add(done),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
                let shown = crate::discord::me().and_then(|id| id.parse().ok());
                for (channel, text) in pending.take(shown) {
                    let n = &mut said[usize::from(text.is_some())];
                    if *n < 3 {
                        *n += 1;
                        log(if text.is_some() { "composer: what's in the message box changed" } else { "composer: a chat was opened" });
                    }
                    match text {
                        None => crate::plugins::local(OPENED, &opened(channel)),
                        Some(text) => crate::plugins::local(TYPED, &json!({ "channel_id": channel.to_string(), "content": text })),
                    }
                }
            }
        });
        tx
    });
}

fn body(img: &Image, f: usize) -> &'static [u8] {
    let Some((start, end)) = img.function_bounds(f) else { return &[] };
    unsafe { std::slice::from_raw_parts(start as *const u8, end - start) }
}

fn only(what: &str, found: Vec<usize>) -> Result<usize, String> {
    match found[..] {
        [one] => Ok(one),
        _ => Err(format!("{what}: {} candidates", found.len())),
    }
}

/// The function that opens a chat: the one that says "history: opened for a jump", called only by
/// functions that put its fifth argument on the stack and call it
pub(crate) fn find_open(img: &Image) -> Result<usize, String> {
    let what = "the function that opens a chat";
    img.memo_one("composer:open1", what, |f| img.function_start(f) == Some(f), || {
        let sets_jump = |f: usize| {
            let b = body(img, f);
            b.len() <= 0x28 && b.starts_with(&[0x48, 0x83, 0xec, 0x38]) && b.windows(5).any(|w| w == [0x48, 0xc7, 0x44, 0x24, 0x20])
        };
        let mut found: Vec<usize> = img.fns_referencing(b"history: opened for a jump").into_iter().collect();
        found.retain(|&f| {
            let from: HashSet<usize> = img.find_calls(f).into_iter().filter_map(|c| img.function_start(c)).collect();
            from.len() >= 4 && from.into_iter().all(sets_jump)
        });
        only(what, found)
    })
}

/// The function that stores a draft's record: called from two callers above the draft's serializer
/// with `lea r9, [record]; mov rcx, client`, and starting by comparing the record with None
pub(crate) fn find_store(img: &Image) -> Result<usize, String> {
    let what = "the function that stores drafts";
    img.memo_one("composer:store1", what, |f| img.function_start(f) == Some(f), || {
        let mut above = img.fns_referencing(b"drafttimestamp_mscommand");
        for _ in 0..2 {
            above = img.calls_to_any(&above).into_iter().filter_map(|(at, _)| img.function_start(at)).collect();
        }
        let mut found = HashSet::new();
        for f in above {
            let b = body(img, f);
            for i in 7..b.len().saturating_sub(4) {
                if b[i] != 0xe8 || b[i - 7..i - 4] != [0x4c, 0x8d, 0x4d] || b[i - 3..i] != [0x48, 0x89, 0xf1] {
                    continue;
                }
                let to = img.rel32_target(b.as_ptr() as usize + i + 1);
                if img.function_start(to) == Some(to) && body(img, to).windows(4).take(0x2d).any(|w| w == [0x49, 0x83, 0x39, 0xff]) {
                    found.insert(to);
                }
            }
        }
        only(what, found.into_iter().collect())
    })
}

pub(crate) unsafe fn install_open(img: &Image) -> Result<(), String> {
    let f = find_open(img)?;
    start();
    crate::hook::install(&OPEN, std::mem::transmute::<usize, OpenFn>(f), open_hook as OpenFn)
}

pub(crate) unsafe fn install_store(img: &Image) -> Result<(), String> {
    let f = find_store(img)?;
    start();
    crate::hook::install(&STORE, std::mem::transmute::<usize, StoreFn>(f), store_hook as StoreFn)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(account: u64, channel: u64, text: &str) -> Done {
        let record = if text.is_empty() { String::new() } else { json!({ "draft": text, "timestamp_ms": 1 }).to_string() };
        Done { account, channel, draft: Some(record) }
    }
    fn open(account: u64, channel: u64) -> Done {
        Done { account, channel, draft: None }
    }

    #[test]
    fn a_client_that_cant_be_read_is_still_known() {
        let mut known = Known { revision: 2, clients: Vec::new() };
        assert_eq!(known.account(0x10, None, 2), None);
        assert_eq!((known.account(0x10, Some(1), 2), known.account(0x20, Some(2), 2)), (Some(1), Some(2)));
        assert_eq!((known.account(0x10, None, 2), known.account(0x20, None, 2), known.account(0x30, None, 2)), (Some(1), Some(2), None));
        assert_eq!((known.account(0x10, Some(3), 2), known.account(0x10, None, 2)), (Some(3), Some(3)));
        assert_eq!(known.account(0x10, None, 4), None, "after an account switch");
    }

    #[test]
    fn only_the_message_box_is_a_draft() {
        assert_eq!(message_box(b"80:0"), Some(80));
        for key in [&b"80:2"[..], b"80:reply", b"80:10", b"0:0", b":0", b"80", b"8x:0"] {
            assert_eq!(message_box(key), None);
        }
    }

    #[test]
    fn a_chat_is_told_once_and_for_the_account_shown() {
        let mut p = Pending::default();
        p.add(open(1, 80));
        assert!(p.take(None).is_empty() && p.take(Some(2)).is_empty(), "not while another account shows");
        assert!(p.waiting());
        assert_eq!(p.take(Some(1)), [(80, None)]);
        p.add(open(1, 80));
        assert!(p.take(Some(1)).is_empty(), "it was open already");
        assert!(!p.waiting());
        // Switched accounts before Phoenix showed the first one: only the chat that's open counts
        p.add(open(1, 81));
        p.add(open(2, 80));
        assert!(p.take(Some(1)).is_empty());
        assert_eq!(p.take(Some(2)), [(80, None)]);
        p.add(open(1, 80));
        assert_eq!(p.take(Some(1)), [(80, None)]);
    }

    #[test]
    fn the_last_text_always_arrives() {
        let mut p = Pending::default();
        p.add(draft(1, 80, "h"));
        p.add(draft(1, 80, "hey \"you\""));
        p.add(draft(1, 81, "x"));
        assert_eq!(p.take(Some(1)), [(80, Some("hey \"you\"".into())), (81, Some("x".into()))]);
        p.add(draft(1, 80, "hey \"you\""));
        assert!(p.take(Some(1)).is_empty(), "stored again, unchanged");
        p.add(draft(1, 80, ""));
        p.add(draft(1, 80, ""));
        assert_eq!(p.take(Some(1)), [(80, Some(String::new()))], "sent: empty, once");
        p.add(Done { account: 1, channel: 80, draft: Some("{\"other\":1}".into()) });
        assert!(p.take(Some(1)).is_empty(), "not a draft");
    }
}
