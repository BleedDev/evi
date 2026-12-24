//! A line under people's names in Phoenix's DM list, from plugins (`Plugin::under_name`: Last
//! Seen's "Last seen 3h ago"), drawn by Phoenix itself where it puts a group DM's "2 Members".
//!
//! Each DM row asks one small function for that line: (out, is a group, member count, system DM
//! kind) -> Option<SharedString> (None: out's first byte 0xff). It's the one function with both
//! the members line ("{members, plural, =0 {No Members} ...") and the system DM lines
//! ("SYSTEM_DM_CHANGELOG_STATUS") in it, so it's found by Discord's own strings, on any build.
//! Evi wraps it: when Phoenix has no line for a 1:1 DM, plugins may give one, handed back as a
//! Phoenix-owned SmolStr on the verified build. Older clients get bounded static strings.
//!
//! Who the row is for: the row's own function (the line's one caller) is seen on entry (its third
//! argument is the row's model, as Phoenix reads it there), and the model holds the DM's channel
//! id; Discord's READY and channel events say who each 1:1 DM is with (discord.rs). Found once by
//! value, not by offset: the first ids in the model that are a known DM, or someone you have a
//! DM with.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use retour::GenericDetour;

use crate::log;
use crate::scan::Image;

const MEMBERS: &[u8] = b"{members, plural, =0 {No Members}";
const SYSTEM: &[u8] = b"SYSTEM_DM_CHANGELOG_STATUS";

/// (out, is a group, member count, system DM kind) -> out
type LineFn = unsafe extern "win64" fn(*mut u8, usize, usize, usize) -> *mut u8;
static LINE: OnceLock<GenericDetour<LineFn>> = OnceLock::new();

thread_local! {
    /// The row being built on this thread: its model
    static ROW: Cell<usize> = const { Cell::new(0) };
}

static WORKS: AtomicBool = AtomicBool::new(false);
static SAID: AtomicBool = AtomicBool::new(false);

/// The line's function and the row's (its one caller)
pub fn find(img: &Image) -> Result<(usize, usize), String> {
    let fns = |needle: &[u8]| -> HashSet<usize> {
        let at = img.find_bytes_anywhere(needle);
        if at.is_empty() {
            return HashSet::new();
        }
        img.find_leas(&at).into_iter().filter_map(|a| img.function_start(a)).collect()
    };
    let both: Vec<usize> = fns(MEMBERS).intersection(&fns(SYSTEM)).copied().collect();
    let [line] = both[..] else { return Err(format!("the DM list's line under names wasn't found ({} candidates)", both.len())) };
    let mut rows: Vec<usize> = img.find_calls(line).into_iter().filter_map(|c| img.function_start(c)).collect();
    rows.sort();
    rows.dedup();
    let [row] = rows[..] else { return Err(format!("the DM row isn't the line's one caller ({} callers)", rows.len())) };
    Ok((line, row))
}

pub unsafe fn install(img: &Image) -> Result<(), String> {
    let mut err = String::new();
    let found = img.memo_addrs(
        "under:dm1",
        |f| img.function_start(f) == Some(f),
        || match find(img) {
            Ok((line, row)) => vec![line, row],
            Err(e) => {
                err = e;
                Vec::new()
            }
        },
    );
    let [line, row] = found[..] else { return Err(err) };
    crate::trace::on_entry(img, row, 0, row_entry)?;
    let d = GenericDetour::<LineFn>::new(std::mem::transmute::<usize, LineFn>(line), line_hook).map_err(|e| format!("hook: {e}"))?;
    let _ = LINE.set(d);
    LINE.get().ok_or("hook: not kept")?.enable().map_err(|e| e.to_string())?;
    log(&format!("under names: the DM list's line at {:#x} (rows {:#x})", line - img.base, row - img.base));
    Ok(())
}

/// The row function's arguments as the entry stub kept them: r9, r8, rdx, rcx
unsafe extern "win64" fn row_entry(_: u32, _: usize, _: usize, regs: *const usize) {
    if !regs.is_null() {
        ROW.with(|r| r.set(*regs.add(1)));
    }
}

unsafe extern "win64" fn line_hook(out: *mut u8, group: usize, count: usize, kind: usize) -> *mut u8 {
    let orig = LINE.get().unwrap();
    let r = orig.call(out, group, count, kind);
    let model = ROW.with(|r| r.replace(0));
    if out.is_null() || *out != 0xff || group & 0xff != 0 || model == 0 {
        return r;
    }
    if let Ok(Some(text)) = std::panic::catch_unwind(|| crate::cost::ui(crate::cost::Group::Lines, || line_for(model))) {
        if !crate::gpui_abi::write_smol(out, &text, true, |s| crate::gpui_abi::intern_capped(&INTERNED, 512, s, false)) {
            return r;
        }
        if !WORKS.swap(true, Ordering::Relaxed) {
            log("under names: Phoenix drew a plugin's line under a name");
        }
    }
    r
}

/// Snowflakes in the model's first 0x100 bytes, and in what the pointers there lead to
unsafe fn ids_in(model: usize) -> Vec<u64> {
    let flake = |v: u64| (1u64 << 50..1u64 << 62).contains(&v);
    let mut out = Vec::new();
    if !crate::frame::readable(model, 0x100) {
        return out;
    }
    for k in 0..0x20 {
        let v = *((model + k * 8) as *const u64);
        if flake(v) {
            out.push(v);
        } else if v % 8 == 0 && crate::frame::readable(v as usize, 0x40) {
            out.extend((0..8).map(|j| *((v as usize + j * 8) as *const u64)).filter(|w| flake(*w)));
        }
    }
    out
}

/// Who the row is for
unsafe fn user_of(model: usize) -> Option<u64> {
    let ids = ids_in(model);
    let found = ids.iter().find_map(|&v| crate::discord::dm_user(v)).or_else(|| ids.iter().copied().find(|&v| crate::discord::is_dm_user(v)));
    if !SAID.swap(true, Ordering::Relaxed) {
        log(&format!("under names: a DM row's person {} ({} ids in its model)", if found.is_some() { "found" } else { "not found" }, ids.len()));
    }
    found
}

/// A person's line as plugins last gave it
struct Line {
    text: Option<String>,
    until: Instant,
    /// Plugins had no line this time: the one before is shown a moment longer
    held: bool,
}

impl Line {
    /// The line to show now that plugins were asked again. One that disappears stays for another
    /// second and is asked for once more: a plugin starting, stopping or busy answers with none too,
    /// and the row would blink.
    fn next(old: Option<&Line>, text: Option<String>, now: Instant) -> Line {
        match (old, text) {
            (Some(Line { text: Some(t), held: false, .. }), None) => Line { text: Some(t.clone()), until: now + Duration::from_secs(1), held: true },
            (_, text) => Line { text, until: now + Duration::from_secs(5), held: false },
        }
    }
}

/// Plugins' lines, asked at most every few seconds per person (Phoenix builds rows every frame)
static CACHE: Mutex<Option<HashMap<u64, Line>>> = Mutex::new(None);
static INTERNED: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

unsafe fn line_for(model: usize) -> Option<String> {
    // Phoenix's own argument, live for the call: the row's model, which Phoenix reads the channel from
    // at +0x15adc65. Not checked with `readable`, as this runs for every row of every frame.
    let mut fast_user = None;
    if crate::native_ui::sidebar::available() {
        let channel = crate::gpui_abi::rd::<u64>(model as *const u8, crate::native_ui::offset(0x015a_dc65, 0x58) as usize);
        if let Some(name) = crate::native_ui::sidebar::label(channel) {
            return Some(name);
        }
        fast_user = crate::discord::dm_user(channel);
    }
    let user = match fast_user {
        Some(u) => u,
        None => user_of(model)?,
    };
    let now = Instant::now();
    if let Some(line) = CACHE.try_lock().ok()?.get_or_insert_with(HashMap::new).get(&user) {
        if now < line.until {
            return line.text.clone();
        }
    }
    let revision=crate::discord::revision();
    let v = crate::plugins::under_name(user).filter(|s| !s.trim().is_empty() && s.len() < 200).map(|s| s.trim().to_owned());
    if let Ok(mut g) = CACHE.try_lock() {
        if revision != crate::discord::revision() { return None; }
        let cache = g.get_or_insert_with(HashMap::new);
        let line = Line::next(cache.get(&user), v, now);
        let text = line.text.clone();
        if cache.len() >= 1024 { cache.clear(); }
        cache.insert(user, line);
        return text;
    }
    v
}

/// Plugins changed what they show: lines are asked again
pub fn refresh() {
    if let Ok(mut g) = CACHE.lock() {
        *g = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_that_disappears_stays_a_second() {
        let (t, s) = (Instant::now(), Duration::from_secs);
        let first = Line::next(None, Some("Last seen 3h ago".into()), t);
        assert_eq!((first.text.as_deref(), first.until), (Some("Last seen 3h ago"), t + s(5)));
        // None once: kept, asked again in a second
        let held = Line::next(Some(&first), None, t + s(5));
        assert_eq!((held.text.as_deref(), held.until), (Some("Last seen 3h ago"), t + s(6)));
        // Still none: it's gone. Back again: as new
        assert_eq!(Line::next(Some(&held), None, t + s(6)).text, None);
        let back = Line::next(Some(&held), Some("Last seen 4h ago".into()), t + s(6));
        assert_eq!((back.text.as_deref(), back.held), (Some("Last seen 4h ago"), false));
        // Someone without a line isn't asked every second
        assert_eq!(Line::next(None, None, t).until, t + s(5));
    }
}
