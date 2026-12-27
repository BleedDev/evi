//! Gateway messages' whole way, with a stand-in for Phoenix: frames compressed as Discord compresses
//! them go into a function made as Phoenix's unpacker is, Evi's hook in front of it hands what comes
//! out to plugins, and what they made of it is what the caller gets.

use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::*;
use crate::plugins;

// ---- Discord ---------------------------------------------------------------------------------------

/// Discord's end of a connection: one compressed stream for all its messages, flushed after each
enum Discord {
    Zlib(flate2::Compress),
    Zstd(zstd::stream::raw::Encoder<'static>),
}

impl Discord {
    fn new(way: &str) -> Discord {
        match way {
            "zlib" => Discord::Zlib(flate2::Compress::new(flate2::Compression::default(), true)),
            _ => Discord::Zstd(zstd::stream::raw::Encoder::new(3).unwrap()),
        }
    }

    fn send(&mut self, message: &[u8]) -> Vec<u8> {
        let mut wire = Vec::with_capacity(message.len() + 1024);
        match self {
            Discord::Zlib(z) => {
                z.compress_vec(message, &mut wire, flate2::FlushCompress::Sync).unwrap();
                assert!(wire.ends_with(&[0, 0, 0xff, 0xff]));
            }
            Discord::Zstd(z) => {
                use zstd::stream::raw::{InBuffer, Operation, OutBuffer};
                wire.resize(message.len() + 1024, 0);
                let mut out = OutBuffer::around(&mut wire[..]);
                let mut from = InBuffer::around(message);
                while from.pos() < message.len() {
                    z.run(&mut from, &mut out).unwrap();
                }
                assert_eq!(z.flush(&mut out).unwrap(), 0);
                let n = out.pos();
                wire.truncate(n);
            }
        }
        wire
    }
}

// ---- Phoenix ---------------------------------------------------------------------------------------

/// What Phoenix keeps for a connection: its unpacker's `self`
enum Unpacker {
    /// Waits until a message's last bytes are there, then unpacks them all
    Zlib(flate2::Decompress, Vec<u8>),
    /// Unpacks what comes and gives that, whole or not (Discord never splits a message)
    Zstd(zstd::stream::raw::Decoder<'static>),
}

impl Unpacker {
    fn new(way: &str) -> Unpacker {
        match way {
            "zlib" => Unpacker::Zlib(flate2::Decompress::new(true), Vec::new()),
            _ => Unpacker::Zstd(zstd::stream::raw::Decoder::new().unwrap()),
        }
    }

    fn unpack(&mut self, wire: &[u8]) -> Result<Option<Vec<u8>>, String> {
        match self {
            Unpacker::Zlib(z, kept) => {
                kept.extend_from_slice(wire);
                if !kept.ends_with(&[0, 0, 0xff, 0xff]) {
                    return Ok(None);
                }
                let (mut out, end) = (Vec::with_capacity(4096), z.total_in() + kept.len() as u64);
                // (a full buffer: there may be more to come out)
                while z.total_in() < end || out.len() == out.capacity() {
                    out.reserve(4096);
                    let from = kept.len() - (end - z.total_in()) as usize;
                    z.decompress_vec(&kept[from..], &mut out, flate2::FlushDecompress::Sync).map_err(|e| e.to_string())?;
                }
                kept.clear();
                Ok(Some(out))
            }
            Unpacker::Zstd(z) => {
                use zstd::stream::raw::{InBuffer, Operation, OutBuffer};
                let mut from = InBuffer::around(wire);
                let (mut all, mut some) = (Vec::new(), [0; 4096]);
                loop {
                    let mut out = OutBuffer::around(&mut some[..]);
                    z.run(&mut from, &mut out).map_err(|e| e.to_string())?;
                    let n = out.pos();
                    all.extend_from_slice(&some[..n]);
                    if from.pos() == wire.len() && n < some.len() {
                        return Ok(Some(all));
                    }
                }
            }
        }
    }
}

const NONE: usize = usize::MAX;

#[cfg(not(mac))]
#[inline(never)]
unsafe extern "C" fn unpack(out: *mut Inflated, this: *mut c_void, wire: *const u8, len: usize) -> *mut Inflated {
    out.write(unpacked(this, wire, len));
    out
}

#[cfg(mac)]
#[inline(never)]
unsafe extern "C" fn unpack(this: *mut c_void, wire: *const u8, len: usize) -> std::mem::MaybeUninit<Inflated> {
    std::mem::MaybeUninit::new(unpacked(this, wire, len))
}

unsafe fn unpacked(this: *mut c_void, wire: *const u8, len: usize) -> Inflated {
    let said = (*(this as *mut Unpacker)).unpack(std::slice::from_raw_parts(wire, len));
    match said {
        Ok(Some(v)) => {
            let mut v = std::mem::ManuallyDrop::new(v);
            Inflated { tag: 0, cap: v.capacity(), ptr: v.as_mut_ptr(), len: v.len() }
        }
        Ok(None) => Inflated { tag: 0, cap: NONE, ptr: std::ptr::null_mut(), len: 0 },
        // (an error's own fields are where a message's would be)
        Err(_) => Inflated { tag: 1, cap: 5, ptr: 1 as *mut u8, len: 5 },
    }
}

/// `String::clone`, its fields where Phoenix's has them
#[cfg(mac)]
unsafe extern "C" fn clone(from: *const [usize; 3]) -> crate::phoenix::gateway::Fields {
    let mut v = std::mem::ManuallyDrop::new(std::slice::from_raw_parts((*from)[1] as *const u8, (*from)[2]).to_vec());
    crate::phoenix::gateway::Fields([v.capacity(), v.as_mut_ptr() as usize, v.len()])
}

#[cfg(not(mac))]
unsafe extern "C" fn clone(out: *mut [usize; 3], from: *const [usize; 3]) -> *mut [usize; 3] {
    let [_, at, len] = *from;
    let mut v = std::mem::ManuallyDrop::new(std::slice::from_raw_parts(at as *const u8, len).to_vec());
    out.write([v.capacity(), v.as_mut_ptr() as usize, v.len()]);
    out
}

/// Phoenix calls its unpacker through this (on Linux; on Windows the function itself is changed)
static THROUGH: [InflateFn; 1] = [unpack];

fn put_in_the_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        let unpacker = std::ptr::read_volatile(&THROUGH[0]);
        #[cfg(windows)]
        crate::hook::install(&HOOK, unpacker, inflate_hook as InflateFn).unwrap();
        #[cfg(not(windows))]
        crate::hook::install(&HOOK, &Image::current().unwrap(), unpacker as usize, inflate_hook as InflateFn).unwrap();
        CLONE.set(clone).unwrap();
    });
}

/// What the gateway session gets for a frame
fn received(connection: &mut Unpacker, frame: &[u8]) -> Result<Option<Vec<u8>>, ()> {
    unsafe {
        let mut out = std::mem::MaybeUninit::<Inflated>::uninit();
        let at = out.as_mut_ptr();
        let unpacker = std::ptr::read_volatile(&THROUGH[0]);
        let this = connection as *mut Unpacker as *mut c_void;
        #[cfg(not(mac))]
        assert_eq!(unpacker(at, this, frame.as_ptr(), frame.len()), at);
        #[cfg(mac)]
        at.write(unpacker(this, frame.as_ptr(), frame.len()).assume_init());
        match out.assume_init() {
            Inflated { tag: 0, cap, ptr, len } if cap != NONE => Ok(Some(Vec::from_raw_parts(ptr, len, cap))),
            Inflated { tag: 0, .. } => Ok(None),
            _ => Err(()),
        }
    }
}

/// Points Evi's folders at one of the test's
fn folder(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::env::set_var(crate::sys::EVI_DIR_VAR, &root);
    std::env::set_var(crate::sys::EVI_LOCAL_VAR, &root);
    std::fs::create_dir_all(crate::data::dir()).unwrap();
    root
}

#[test]
fn messages_no_plugin_changes_come_out_as_they_were() {
    let _env = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
    let root = folder("evi-gateway-test");
    put_in_the_hook();
    for way in ["zlib", "zstd"] {
        let (mut discord, mut connection) = (Discord::new(way), Unpacker::new(way));
        for n in [1, 5000, 200_000] {
            let message = json!({ "t": "GATEWAY_TEST", "s": n, "op": 0, "d": "Zoë ".repeat(n) }).to_string();
            let frame = discord.send(message.as_bytes());
            // Only zlib's are ever put together from pieces
            let (first, last) = frame.split_at(if way == "zlib" { frame.len() - 2 } else { 0 });
            if way == "zlib" {
                assert_eq!(received(&mut connection, first), Ok(None));
            }
            assert!(received(&mut connection, last) == Ok(Some(message.into_bytes())), "{way} {n}");
        }
    }
    assert_eq!(received(&mut Unpacker::new("zstd"), b"not compressed at all"), Err(()));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_replaced_message_is_phoenixs_to_free() {
    put_in_the_hook();
    #[cfg(target_os = "linux")]
    crate::phoenix::memory::for_tests();
    let of = |v: Vec<u8>| {
        let mut v = std::mem::ManuallyDrop::new(v);
        Inflated { tag: 0, cap: v.capacity(), ptr: v.as_mut_ptr(), len: v.len() }
    };
    let bytes = |o: &Inflated| unsafe { std::slice::from_raw_parts(o.ptr, o.len) }.to_vec();
    let mut o = of(b"0123456789".to_vec());
    let was = o.ptr;
    // It fits: in place
    unsafe { put(&mut o, b"short") };
    assert_eq!((bytes(&o), o.ptr, o.cap), (b"short".to_vec(), was, 10));
    // It doesn't: a buffer from Phoenix's allocator
    unsafe { put(&mut o, b"longer than it was") };
    assert_eq!(bytes(&o), b"longer than it was");
    assert_ne!(o.ptr, was);
    drop(unsafe { Vec::from_raw_parts(o.ptr, o.len, o.cap) });
    // (Linux: Evi gave back the one it replaced)
    #[cfg(windows)]
    drop(unsafe { Vec::from_raw_parts(was, 0, 10) });
}

// ---- the real plugins ------------------------------------------------------------------------------

const ME: &str = "1001";
const GUILD: &str = "7000";
const CHAT: &str = "7001";
const ANN: &str = "1002";
const BEN: &str = "1003";

fn message(id: u64, author: &str, content: &str) -> Value {
    json!({
        "id": id.to_string(), "channel_id": CHAT, "guild_id": GUILD, "type": 0, "content": content,
        "author": { "id": author, "username": format!("user{author}"), "discriminator": "0", "avatar": null },
        "timestamp": "2026-12-20T18:05:00.000000+00:00", "edited_timestamp": null,
        "attachments": [], "embeds": [], "mentions": [], "mention_roles": [], "pinned": false, "tts": false, "flags": 0,
    })
}

fn edited(id: u64, author: &str, content: &str) -> Value {
    let mut m = message(id, author, content);
    m["edited_timestamp"] = "2026-12-20T18:09:00.000000+00:00".into();
    m
}

/// What a connection gets, in order. The gaps are messages from before Evi ran, which Phoenix has
/// (`phoenix_has`)
fn events() -> Vec<(&'static str, Value)> {
    let presence = |user: &str, status: &str| json!({ "user": { "id": user }, "status": status, "guild_id": GUILD, "activities": [], "client_status": {} });
    let typing = |user: &str| json!({ "user_id": user, "channel_id": CHAT, "guild_id": GUILD, "timestamp": 1_797_000_000 });
    let mut bot = message(506, "1009", "beep");
    bot["author"]["bot"] = true.into();
    vec![
        (
            "READY",
            json!({
                "v": 9, "user": { "id": ME, "username": "me", "global_name": "Me" }, "session_id": "x",
                "guilds": [{ "id": GUILD, "channels": [{ "id": CHAT, "type": 0 }], "members": vec![json!({ "nick": "Zoë \u{1f600}" }); 3000] }],
                "private_channels": [{ "id": "7002", "type": 1, "recipient_ids": [ANN] }],
                "relationships": [{ "id": ANN, "type": 1 }, { "id": BEN, "type": 1 }],
                "presences": [presence(ANN, "online")],
            }),
        ),
        ("READY_SUPPLEMENTAL", json!({ "merged_presences": { "friends": [{ "user_id": ANN, "status": "idle" }], "guilds": [[{ "user_id": BEN, "status": "online" }]] }, "guilds": [{ "id": GUILD }] })),
        ("MESSAGE_CREATE", message(501, ANN, "first: \"quoted\", \\ and Zoë \u{1f600}\nsecond line")),
        ("MESSAGE_CREATE", message(502, BEN, "to be edited")),
        ("MESSAGE_CREATE", message(503, ME, "mine")),
        ("MESSAGE_CREATE", message(504, ANN, "bulk one")),
        ("MESSAGE_CREATE", message(505, BEN, "> bulk two, a quote")),
        ("MESSAGE_CREATE", bot),
        // Edited twice, then only its embeds change
        ("MESSAGE_UPDATE", edited(502, BEN, "edited once")),
        ("MESSAGE_UPDATE", edited(502, BEN, "edited `twice`")),
        ("MESSAGE_UPDATE", edited(502, BEN, "edited `twice`")),
        ("MESSAGE_UPDATE", edited(503, ME, "mine, edited")),
        // Deleted: someone's, an edited one, one of mine, one from before Evi, one nobody knows
        ("MESSAGE_DELETE", json!({ "id": "501", "channel_id": CHAT, "guild_id": GUILD })),
        ("MESSAGE_DELETE", json!({ "id": "502", "channel_id": CHAT, "guild_id": GUILD })),
        ("MESSAGE_DELETE", json!({ "id": "503", "channel_id": CHAT, "guild_id": GUILD })),
        ("MESSAGE_DELETE", json!({ "id": "490", "channel_id": CHAT, "guild_id": GUILD })),
        ("MESSAGE_DELETE", json!({ "id": "480", "channel_id": CHAT, "guild_id": GUILD })),
        ("MESSAGE_UPDATE", edited(491, BEN, "changed since")),
        // The rest of a bulk delete's lines go in place of the next typing dots
        ("MESSAGE_DELETE_BULK", json!({ "ids": ["504", "505", "506"], "channel_id": CHAT, "guild_id": GUILD })),
        ("TYPING_START", typing(ANN)),
        ("TYPING_START", typing(BEN)),
        ("TYPING_START", typing(BEN)),
        ("LOAD_MESSAGES_SUCCESS", json!({ "channel_id": CHAT, "messages": [message(507, ANN, "newest"), edited(502, BEN, "edited `twice`"), message(495, BEN, "oldest")] })),
        ("PRESENCE_UPDATE", presence(ANN, "offline")),
        ("PRESENCE_UPDATE", json!({ "user": { "id": ANN }, "status": "offline", "activities": [], "client_status": {} })),
        ("MESSAGE_REACTION_ADD", json!({ "user_id": BEN, "channel_id": CHAT, "guild_id": GUILD, "message_id": "507", "emoji": { "id": null, "name": "\u{1f44d}" } })),
        ("VOICE_STATE_UPDATE", json!({ "user_id": "1004", "channel_id": "7003", "guild_id": GUILD, "session_id": "y" })),
        ("CHANNEL_CREATE", json!({ "id": "7004", "type": 1, "recipients": [{ "id": "1004" }] })),
        ("GUILD_MEMBER_LIST_UPDATE", json!({ "guild_id": GUILD, "id": "everyone", "ops": [{ "op": "UPDATE", "index": 1, "item": { "member": { "user": { "id": "1005" }, "presence": presence("1005", "dnd") } } }] })),
        ("RELATIONSHIP_ADD", json!({ "id": "1005", "type": 1, "user": { "id": "1005", "username": "five" } })),
        ("SOMETHING_NEW", json!({ "t": "MESSAGE_DELETE", "id": "501" })),
    ]
}

/// Phoenix's own copy of messages, where Evi looks for it
fn phoenix_has(messages: &[Value]) -> PathBuf {
    let [dir, _] = crate::sys::phoenix_data().unwrap();
    let account = dir.join("store").join(ME);
    std::fs::create_dir_all(&account).unwrap();
    let c = rusqlite::Connection::open(account.join("cache.sqlite")).unwrap();
    c.execute_batch("CREATE TABLE IF NOT EXISTS messages (k TEXT PRIMARY KEY NOT NULL, v BLOB NOT NULL)").unwrap();
    for m in messages {
        let id = |k: &str| m[k].as_str().unwrap().parse::<u64>().unwrap();
        c.execute("INSERT OR REPLACE INTO messages VALUES (?1, ?2)", (format!("{:020}:{:020}", id("channel_id"), id("id")), m.to_string().into_bytes())).unwrap();
    }
    dir
}

/// Times are when the test ran, and rows come in no order: the same for every run
fn settled(text: &str) -> String {
    let clock = fancy_regex::Regex::new(r"\d{1,2}:\d{2} [AP]M").unwrap();
    let stamp = fancy_regex::Regex::new(r"\b1[789]\d{11}\b").unwrap();
    let text = clock.replace_all(text, "<time>");
    let text = stamp.replace_all(&text, "0").into_owned();
    let Ok(mut v) = serde_json::from_str::<Value>(&text) else { return text };
    if let Some(rows) = v.get_mut("rows").and_then(Value::as_array_mut) {
        rows.sort_by_key(|r| r.to_string());
    }
    v.to_string()
}

fn start_with(settings: Value) {
    std::fs::write(crate::data::dir().join("settings.json"), settings.to_string()).unwrap();
    crate::data::Data::load();
}

/// One connection's messages
#[derive(PartialEq)]
struct Session {
    /// All of them as sent, a line each, and as Phoenix got them
    sent: String,
    got: String,
    /// Each and what became of it, and what the plugins have and saved after, for reading and comparing
    said: String,
}

fn session(way: &str) -> Session {
    let (mut said, mut all_sent, mut all_got) = (String::new(), String::new(), String::new());
    let (mut discord, mut connection) = (Discord::new(way), Unpacker::new(way));
    let hello = json!({ "t": null, "s": null, "op": 10, "d": { "heartbeat_interval": 41250 } }).to_string();
    assert_eq!(received(&mut connection, &discord.send(hello.as_bytes())), Ok(Some(hello.into_bytes())));
    for (n, (event, d)) in events().into_iter().enumerate() {
        // As Discord writes them: the event's name first
        let sent = format!(r#"{{"t":"{event}","s":{n},"op":0,"d":{d}}}"#);
        let frame = discord.send(sent.as_bytes());
        // Some arrive in pieces
        let cut = if way == "zlib" && n % 3 == 0 { frame.len() / 2 } else { 0 };
        if cut > 0 {
            assert_eq!(received(&mut connection, &frame[..cut]), Ok(None), "{event}");
        }
        let got = String::from_utf8(received(&mut connection, &frame[cut..]).unwrap().expect(event)).unwrap();
        writeln!(all_sent, "{sent}").unwrap();
        writeln!(all_got, "{}", settled(&got)).unwrap();
        let out = if got == sent { "as it was".into() } else { settled(&got) };
        writeln!(said, "{event} {}\n  -> {out}", settled(&if sent.len() > 2000 { format!("{} bytes", sent.len()) } else { d.to_string() })).unwrap();
        if event == "READY" {
            // Evi reads who you are on a thread of its own
            let t = Instant::now();
            while crate::discord::me().is_none() {
                assert!(t.elapsed() < Duration::from_secs(5), "READY wasn't read");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
    writeln!(said, "me {:?}", crate::discord::me()).unwrap();
    writeln!(said, "watched {:?}\ntinted {:?}\nlabels {}\nnotes {}", plugins::watched(), plugins::tinted(), settled(&format!("{:?}", plugins::labels())), settled(&format!("{:?}", plugins::notes()))).unwrap();
    for user in [ANN, BEN, "1004", "1005", ME] {
        writeln!(said, "under {user} {:?}", plugins::under_name(user.parse().unwrap())).unwrap();
    }
    writeln!(said, "hides typing {}", plugins::services::hides_typing()).unwrap();
    let mut installed = plugins::installed();
    installed.sort_by(|a, b| a.id.cmp(&b.id));
    for p in installed {
        writeln!(said, "{} {}: {:?}", p.id, p.version, plugins::ui(&p.id)).unwrap();
        plugins::unload(&p.id);
        let mut files: Vec<_> = crate::host::data_dir(&p.id).and_then(|d| std::fs::read_dir(d).ok()).into_iter().flatten().flatten().map(|f| f.path()).collect();
        files.sort();
        for f in files {
            writeln!(said, "saved {} {}", f.file_name().unwrap().to_string_lossy(), settled(&std::fs::read_to_string(&f).unwrap())).unwrap();
        }
        let _ = std::fs::remove_dir_all(crate::host::data_dir(&p.id).unwrap());
    }
    Session { sent: all_sent, got: all_got, said }
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for f in std::fs::read_dir(from).unwrap().flatten() {
        if f.path().is_dir() {
            copy(&f.path(), &to.join(f.file_name()));
        } else {
            std::fs::copy(f.path(), to.join(f.file_name())).unwrap();
        }
    }
}

/// Message Logger, Last Seen and Silent Typing, as installed, on both ways Discord compresses.
/// EVI_TRANSCRIPT: a folder that gets all of it, the same on Windows and Linux
#[test]
#[ignore = "set EVI_PLUGINS to a phoenix-plugins folder with the three, run it alone"]
fn the_plugins_get_and_change_what_phoenix_unpacks() {
    let _env = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
    let root = folder("evi-gateway-plugins-test");
    // Nobody is asked anything
    std::fs::write(crate::data::dir().join("store.json"), r#"{"apiUrl":"https://127.0.0.1:9"}"#).unwrap();
    copy(Path::new(&std::env::var_os("EVI_PLUGINS").unwrap()), &plugins::dir());
    let phoenix = phoenix_has(&[message(490, ANN, "from before Evi"), message(491, BEN, "also from before")]);
    put_in_the_hook();
    for f in ["gateway", "me", "rewrite"] {
        crate::host::able(f, true);
    }
    let on = json!({ "plugins": { "message-logger": { "enabled": true }, "last-seen": { "enabled": true, "settings": { "showInDms": true } }, "silent-typing": { "enabled": true } } });
    start_with(on.clone());
    assert!(["message-logger", "last-seen", "silent-typing"].iter().all(|id| plugins::any_running(id)));
    let zstd = session("zstd");
    start_with(on);
    let zlib = session("zlib");
    assert_eq!(zstd.said, zlib.said);
    assert!(zstd == zlib);
    if let Some(dir) = std::env::var_os("EVI_TRANSCRIPT").map(PathBuf::from) {
        for (name, text) in [("sent.txt", &zstd.sent), ("got.txt", &zstd.got), ("said.txt", &zstd.said)] {
            std::fs::write(dir.join(name), text).unwrap();
        }
    }
    assert!(zstd.got.contains("-# Deleted <time>") && zstd.got.contains("-# Edited from"), "{}", zstd.said);
    // Switched off, nothing is changed any more
    start_with(json!({ "plugins": { "message-logger": { "enabled": false }, "last-seen": { "enabled": false }, "silent-typing": { "enabled": false } } }));
    assert!(session("zstd").said.lines().filter(|l| l.starts_with("  ->")).all(|l| l == "  -> as it was"));
    let _ = std::fs::remove_dir_all(phoenix);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn events_wait_for_plugins_but_not_forever() {
    let gate = StartGate::new();
    std::thread::scope(|s| {
        let event = s.spawn(|| gate.pass(Duration::from_secs(30)));
        std::thread::sleep(Duration::from_millis(50));
        assert!(!event.is_finished());
        gate.open();
    });
    gate.pass(Duration::from_secs(30));

    let hung = StartGate::new();
    hung.pass(Duration::from_millis(20));
    let after = Instant::now();
    hung.pass(Duration::from_secs(30));
    assert!(after.elapsed() < Duration::from_secs(5), "one timeout opens it for every later event");
}
