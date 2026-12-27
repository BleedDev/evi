//! Evi with stand-ins for Discord's answers: once Evi's hooks are in, a channel's older messages, a
//! profile and a badge list, as Discord sends them, go through Phoenix's own readers. Shows in the
//! running client, signed out, that Evi and the plugins get them and that Phoenix makes its own
//! messages, profile and badges of what they changed. Not for users.
//!
//!   PLUGINS=~/evi-linux/out/phoenix-plugins run.sh answers 60 libloaded_answers.so
//!
//! Only for the Phoenix below: the places and the sizes are written down, not looked for.
#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::ffi::c_void;
use std::time::{Duration, Instant};

use evi_core::{badges, log, scan::Image};
use serde_json::{json, Value};

/// 2.0.102204, x64
const PHOENIX: u64 = 0x6741_c172_059e_14e0;
/// The readers: a channel's messages, a profile, a badge list
const MESSAGES: usize = 0x181a_fee0;
const PROFILE: usize = 0x18d0_30c9;
const BADGES: usize = 0x18d0_2fff;
/// What they make each value from the text with, and the pointers to those: Evi's hooks go there. Then
/// the badge list's request, and what writes the lists of the badge settings
const HOOKED: [(usize, usize); 5] =
    [(0x1b80_80c8, 0x1774_b700), (0x1b84_06b8, 0x1a6a_9690), (0x1b83_ed70, 0x18cf_31c1), (0x1b30_d0b8, 0x18f0_dfc6), (0x1b84_8aa0, 0x18fe_4d03)];
/// How big one of Phoenix's messages is
const MESSAGE: usize = 0x2b0;

const ME: u64 = 405352176098213888;
const ANN: &str = "1002";
const CHAT: &str = "7001";

type Read = unsafe extern "C" fn(*mut c_void, *const u8, usize) -> *mut c_void;
type MakeList = unsafe extern "C" fn(*mut c_void, *const u32, *const u32) -> *mut c_void;

/// `n` bytes of this process at `at`, if they're there to be read
fn peek(at: usize, n: usize) -> Option<Vec<u8>> {
    let mut b = vec![0u8; n];
    let (to, from) = (libc::iovec { iov_base: b.as_mut_ptr().cast(), iov_len: n }, libc::iovec { iov_base: at as *mut c_void, iov_len: n });
    let got = unsafe { libc::process_vm_readv(libc::getpid(), &to, 1, &from, 1, 0) };
    (got == n as isize).then_some(b)
}

fn words(b: &[u8]) -> Vec<usize> {
    b.chunks_exact(8).map(|w| usize::from_le_bytes(w.try_into().unwrap())).collect()
}

/// The texts (where, how long) in a value of Phoenix's, and in what it points to
fn texts(value: &[u8], deeper: usize) -> Vec<String> {
    let w = words(value);
    let mut found = Vec::new();
    for p in w.windows(2) {
        let (at, len) = (p[0], p[1]);
        if at < 0x1_0000 || len == 0 || len > 5000 {
            continue;
        }
        // (a shared text's bytes come after its two counts)
        let text = |at| peek(at, len).and_then(|b| String::from_utf8(b).ok()).filter(|s| len > 2 && !s.contains('\0'));
        if let Some(s) = text(at).or_else(|| text(at + 16)) {
            found.push(s);
        } else if deeper > 0 {
            // A list, perhaps: its first few hundred bytes
            found.extend(peek(at, 0x400).map(|b| texts(&b, deeper - 1)).unwrap_or_default());
        }
    }
    found
}

unsafe fn read(img: &Image, reader: usize, json: &Value) -> Vec<u8> {
    let json = json.to_string();
    let mut out = vec![0xaau8; 0x1000];
    let read: Read = std::mem::transmute(img.base + reader);
    read(out.as_mut_ptr().cast(), json.as_ptr(), json.len());
    out
}

fn message(id: u64, content: &str) -> Value {
    json!({
        "id": id.to_string(), "channel_id": CHAT, "type": 0, "content": content,
        "author": { "id": ANN, "username": "ann", "discriminator": "0", "avatar": null },
        "timestamp": "2026-12-20T18:05:00.000000+00:00", "edited_timestamp": null,
        "attachments": [], "embeds": [], "mentions": [], "mention_roles": [], "pinned": false, "tts": false, "flags": 0,
    })
}

/// A gateway message, to the plugins only
fn event(name: &str, d: Value) {
    let text = format!(r#"{{"t":"{name}","s":1,"op":0,"d":{d}}}"#);
    evi_core::plugins::gateway(&mut text.into_bytes());
}

unsafe fn messages(img: &Image, way: &str) {
    let list = json!([message(507, "newest"), message(495, "oldest")]);
    let out = words(&read(img, MESSAGES, &list)[..0x50]);
    let (at, n, not_read) = (out[1], out[2], out[9]);
    if out[0] == usize::MAX || n > 100 {
        return log(&format!("loaded_answers: {way}: Phoenix couldn't read the messages"));
    }
    log(&format!("loaded_answers: {way}: 2 messages sent, Phoenix has {n} ({not_read} it couldn't read)"));
    for i in 0..n {
        let said = peek(at + i * MESSAGE, MESSAGE).map(|m| texts(&m, 0)).unwrap_or_default();
        log(&format!("loaded_answers:   message {i}: {said:?}"));
    }
}

unsafe fn profile(img: &Image, way: &str) {
    let user = json!({ "id": ME.to_string(), "username": "me", "discriminator": "0", "avatar": null, "global_name": "Me" });
    let out = read(img, PROFILE, &json!({ "user": user, "badges": [{ "id": "premium", "description": "Nitro", "icon": "abc" }], "connected_accounts": [], "mutual_guilds": [] }));
    if words(&out[..8])[0] == 2 {
        // (serde_json's error: its message)
        return log(&format!("loaded_answers: {way}: Phoenix couldn't read the profile: {:?}", texts(&out[8..0x18], 1)));
    }
    let said: Vec<String> = texts(&out[..0x4a8], 1).into_iter().filter(|s| ["Nitro", "evi-", "Evi", "data:"].iter().any(|b| s.contains(b))).collect();
    log(&format!("loaded_answers: {way}: the profile's badges: {said:?}"));
}

unsafe fn badge_list(img: &Image, way: &str) {
    let badge = json!({ "badge_id": 7, "name": "Nitro", "description": "Discord's", "owned": true, "hidden": false, "is_earnable": false,
        "simple_icon_url": "https://x/n.png", "simple_icon_raster_url": "https://x/n.png", "complex_icon_static_url": "https://x/n.png", "progress": [], "tiers": [], "rarity": 1 });
    let out = read(img, BADGES, &json!({ "badges": [badge] }));
    let w = words(&out[..0x18]);
    if w[0] == usize::MAX {
        return log(&format!("loaded_answers: {way}: Phoenix couldn't read the badge list: {:?}", texts(&out[8..0x18], 1)));
    }
    log(&format!("loaded_answers: {way}: 1 badge sent, Phoenix has {}: {:?}", w[2], peek(w[1], w[2].min(20) * 0x1a8).map(|b| texts(&b, 0))));
}

unsafe fn run() -> Result<(), String> {
    let img = Image::current()?;
    if img.id != PHOENIX {
        return Err(format!("not made for build {:016x}", img.id));
    }
    // (before Evi's hooks are in, as Phoenix does it alone)
    let since = Instant::now();
    let left = || HOOKED.iter().filter(|(slot, f)| std::ptr::read_volatile((img.base + slot) as *const usize) == img.base + f).count();
    let plain = left() == HOOKED.len();
    if plain {
        messages(&img, "without Evi");
        profile(&img, "without Evi");
        badge_list(&img, "without Evi");
    }
    while left() > 0 {
        if since.elapsed() > Duration::from_secs(60) {
            return Err(format!("{} of Evi's hooks didn't go in", left()));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_secs(3));
    messages(&img, "nothing to change");
    profile(&img, "nothing to change");
    badge_list(&img, "nothing to change");

    event("READY", json!({ "v": 9, "user": { "id": ME.to_string(), "username": "me" }, "session_id": "x", "guilds": [], "private_channels": [], "relationships": [] }));
    event("MESSAGE_CREATE", message(501, "deleted later"));
    event("MESSAGE_DELETE", json!({ "id": "501", "channel_id": CHAT }));
    let icon = "https://evi.rest/badges/developer.png";
    let doc = json!({ "badges": { "developer": { "name": "Evi Developer", "description": "Makes Evi", "icon": icon } }, "users": { ME.to_string(): ["developer"] } });
    badges::take(doc, &HashMap::from([(icon.to_string(), "data:image/png;base64,iVBORw0KGgo=".to_string())]));
    badges::asked(1, ME);
    messages(&img, "with Evi");
    profile(&img, "with Evi");
    badge_list(&img, "with Evi");

    // What isn't what it should be: Phoenix's own answer to it
    let make: MakeList = std::mem::transmute(std::ptr::read_volatile((img.base + HOOKED[4].0) as *const usize));
    let (list, mut out) = ([3u32, 4_000_000_001, 5], [0usize; 3]);
    let r = list.as_ptr_range();
    make(out.as_mut_ptr().cast(), r.start, r.end);
    log(&format!("loaded_answers: a list made for something else than the badge settings has {} of its 3", out[2]));
    for (name, reader) in [("messages", MESSAGES), ("profile", PROFILE), ("badges", BADGES)] {
        for json in [json!({ "message": "Missing Access", "code": 50001 }), json!(null), json!([])] {
            let out = words(&read(&img, reader, &json)[..0x18]);
            log(&format!("loaded_answers: {name} from {json}: {:x?}", &out[..1]));
        }
    }
    log("loaded_answers: done");
    Ok(())
}

extern "C" fn entry() {
    if !evi_core::in_phoenix() {
        return;
    }
    evi_core::start();
    std::thread::spawn(|| {
        if let Err(e) = unsafe { run() } {
            log(&format!("loaded_answers: {e}"));
        }
    });
}

#[used]
#[link_section = ".init_array"]
static ENTRY: extern "C" fn() = entry;
