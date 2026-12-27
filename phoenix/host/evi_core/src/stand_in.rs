//! Kept copies standing in for Discord's attachments (re/media-fetch/FINDINGS.md).
//!
//! A deleted message keeps Discord's attachment link (Phoenix drops other links from message
//! data), and Discord's link stops working once the message is gone. So when Phoenix asks for an
//! attachment Evi has a copy of, the request goes to that copy instead: Evi's own server
//! (media.rs) answers, and the message itself never changes.
//!
//! Every web request Phoenix's net-seam makes is built by one `Request::new(out, &method, 1,
//! url.ptr, url.len)`, which copies the URL. Found by what calls it: the media fetch's poll
//! functions (panic locations in `crates/media/src\fetch.rs`) call it with `mov r8b,1` right after
//! loading the method (`lea rdx,[rip+..]`), and it moves its URL pointer away first (`mov rdi,r9`).
//! (Linux: `mov edx,1`, `lea rsi,[rip+..]`, and the URL in rcx and r8.)
//!
//! A kept file stands in for an attachment when its name is the attachment's id and an extension
//! (`1583115334402048190.jpg`), in any plugin's kept files.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{OnceLock, RwLock};

use crate::log;
use crate::scan::Image;

type NewFn = unsafe extern "C" fn(*mut u8, *const u8, u8, *const u8, usize) -> *mut u8;
#[cfg(windows)]
static HOOK: OnceLock<retour::GenericDetour<NewFn>> = OnceLock::new();
#[cfg(target_os = "linux")]
static HOOK: OnceLock<NewFn> = OnceLock::new();
#[cfg(windows)]
const FETCH: &[u8] = b"crates/media/src\\fetch.rs";
#[cfg(target_os = "linux")]
const FETCH: &[u8] = b"crates/media/src/fetch.rs";

/// Attachment id -> (plugin, kept file's name)
static INDEX: RwLock<Option<HashMap<u64, (String, String)>>> = RwLock::new(None);
static SWAPPED: AtomicU64 = AtomicU64::new(0);

fn search(img: &Image) -> Result<usize, String> {
    let locs: Vec<usize> = img.panic_locations(FETCH).into_iter().map(|l| l.0).collect();
    if locs.is_empty() {
        return Err("the media fetch's panic locations weren't found".into());
    }
    let mut fns: Vec<usize> = img.find_leas(&locs).into_iter().filter_map(|l| img.function_start(l)).collect();
    fns.sort_unstable();
    fns.dedup();
    let mut targets = Vec::new();
    for f in fns {
        let Some((start, end)) = img.function_bounds(f) else { continue };
        let code = unsafe { std::slice::from_raw_parts(start as *const u8, end - start) };
        #[cfg(target_os = "linux")]
        for i in 0x20..code.len().saturating_sub(5) {
            // mov edx,1; call, with lea rsi,[rip+..] (the method) shortly before
            if code[i..i + 5] == [0xba, 1, 0, 0, 0] && code[i - 0x20..i].windows(3).any(|w| w == [0x48, 0x8d, 0x35]) {
                targets.extend(img.goes_to(start + i + 5));
            }
        }
        #[cfg(windows)]
        for i in 0x20..code.len().saturating_sub(8) {
            // mov r8b,1; call rel32, with lea rdx,[rip+..] (the method) shortly before
            if code[i..i + 4] != [0x41, 0xb0, 0x01, 0xe8] || !code[i - 0x20..i].windows(3).any(|w| w == [0x48, 0x8d, 0x15]) {
                continue;
            }
            let rel = i32::from_le_bytes([code[i + 4], code[i + 5], code[i + 6], code[i + 7]]);
            targets.push((start + i + 8).wrapping_add_signed(rel as isize));
        }
    }
    targets.sort_unstable();
    targets.dedup();
    let [t] = targets[..] else { return Err(format!("Request::new: {} candidates", targets.len())) };
    if !is_new(img, t) {
        return Err("Request::new doesn't take its URL as this was made for".into());
    }
    Ok(t)
}

/// The Request::new this was made for, by how it starts
fn is_new(img: &Image, f: usize) -> bool {
    let Some((start, end)) = img.function_bounds(f) else { return false };
    let head = unsafe { std::slice::from_raw_parts(start as *const u8, 0x40.min(end - start)) };
    #[cfg(windows)]
    let moves = head.windows(3).any(|w| w == [0x4c, 0x89, 0xcf]);
    // Both the URL's pointer (rcx) and its length (r8) go elsewhere (`mov r,rcx`, `mov r,r8`)
    #[cfg(target_os = "linux")]
    let moves = [(0x48, 0xc8), (0x4c, 0xc0)].iter().all(|&(rex, from)| head.windows(3).any(|w| w[0] & 0xfe == rex && w[1] == 0x89 && w[2] & 0xf8 == from));
    start == f && moves
}

pub fn find(img: &Image) -> Result<usize, String> {
    img.memo_one("stand_in:request_new1", "Request::new", |f| is_new(img, f), || search(img))
}

pub unsafe fn install(img: &Image) -> Result<(), String> {
    let f = find(img)?;
    load_index();
    #[cfg(windows)]
    crate::hook::install(&HOOK, std::mem::transmute::<usize, NewFn>(f), hook as NewFn)?;
    #[cfg(target_os = "linux")]
    crate::hook::install(&HOOK, img, f, hook as NewFn)?;
    let n = INDEX.read().ok().and_then(|g| g.as_ref().map(|m| m.len())).unwrap_or(0);
    log(&format!("stand-in: Phoenix's requests are built at {:#x}; {n} kept attachments stand in for Discord's", f - img.base));
    Ok(())
}

/// The attachment id a kept file's name stands for
fn id_of(name: &str) -> Option<u64> {
    let (stem, ext) = name.split_once('.')?;
    (!ext.is_empty() && stem.len() >= 15 && stem.bytes().all(|b| b.is_ascii_digit())).then(|| stem.parse().ok()).flatten()
}

fn load_index() {
    let mut map = HashMap::new();
    let root = crate::data::dir().join("phoenix-data");
    for p in std::fs::read_dir(&root).into_iter().flatten().flatten() {
        let plugin = p.file_name().to_string_lossy().into_owned();
        for f in std::fs::read_dir(p.path().join("files")).into_iter().flatten().flatten() {
            let name = f.file_name().to_string_lossy().into_owned();
            if let Some(id) = id_of(&name) {
                map.insert(id, (plugin.clone(), name));
            }
        }
    }
    if let Ok(mut g) = INDEX.write() {
        *g = Some(map);
    }
}

/// A plugin kept (or forgot) a file (media.rs)
pub fn noted(plugin: &str, name: &str, kept: bool) {
    let Some(id) = id_of(name) else { return };
    let Ok(mut g) = INDEX.write() else { return };
    let map = g.get_or_insert_with(HashMap::new);
    if kept {
        map.insert(id, (plugin.to_string(), name.to_string()));
    } else if map.get(&id).is_some_and(|e| e.0 == plugin) {
        map.remove(&id);
    }
}

/// The attachment id in a Discord attachment link (cdn.discordapp.com or media.discordapp.net,
/// `/attachments/<channel>/<id>/<file>`), without allocating
pub fn attachment_id(url: &[u8]) -> Option<u64> {
    let rest = url.strip_prefix(b"https://")?;
    let rest = rest.strip_prefix(b"cdn.discordapp.com/attachments/").or_else(|| rest.strip_prefix(b"media.discordapp.net/attachments/"))?;
    let mut parts = rest.splitn(3, |b| *b == b'/');
    let channel = parts.next()?;
    let id = parts.next()?;
    parts.next()?;
    if channel.is_empty() || id.is_empty() || id.len() > 20 || !channel.iter().chain(id).all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(id).ok()?.parse().ok()
}

unsafe fn request_new(out: *mut u8, method: *const u8, flag: u8, ptr: *const u8, len: usize) -> *mut u8 {
    #[cfg(windows)]
    let r = HOOK.get().unwrap().call(out, method, flag, ptr, len);
    #[cfg(target_os = "linux")]
    let r = HOOK.get().unwrap()(out, method, flag, ptr, len);
    r
}

unsafe extern "C" fn hook(out: *mut u8, method: *const u8, flag: u8, ptr: *const u8, len: usize) -> *mut u8 {
    if !ptr.is_null() && (40..2048).contains(&len) {
        let url = std::slice::from_raw_parts(ptr, len);
        if let Some(id) = attachment_id(url) {
            let kept = INDEX.read().ok().and_then(|g| g.as_ref().and_then(|m| m.get(&id).cloned()));
            if let Some(local) = kept.and_then(|(plugin, name)| crate::media::url(&plugin, &name)) {
                let n = SWAPPED.fetch_add(1, Ordering::Relaxed);
                if n < 20 || crate::frame::probe() {
                    log(&format!("stand-in: Phoenix asked for attachment {id}; Evi's copy answers"));
                }
                // Request::new copies the URL: the local one only lives for the call
                return request_new(out, method, flag, local.as_ptr(), local.len());
            }
        }
    }
    request_new(out, method, flag, ptr, len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_links() {
        assert_eq!(attachment_id(b"https://media.discordapp.net/attachments/1575191153672986694/1583115334402048190/avatar.jpg?ex=6b25368c&is=6b23e50c&hm=e8&width=500&height=499"), Some(1583115334402048190));
        assert_eq!(attachment_id(b"https://cdn.discordapp.com/attachments/1/1583115334402048190/a.png"), Some(1583115334402048190));
        assert_eq!(attachment_id(b"https://cdn.discordapp.com/ephemeral-attachments/1/2/a.png"), None);
        assert_eq!(attachment_id(b"https://cdn.discordapp.com/avatars/1/abc.png"), None);
        assert_eq!(attachment_id(b"https://evil.example/attachments/1/2/a.png"), None);
        assert_eq!(id_of("1583115334402048190.jpg"), Some(1583115334402048190));
        assert_eq!(id_of("files"), None);
        assert_eq!(id_of("12.png"), None);
    }
}
