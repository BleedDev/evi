//! Phoenix's "is typing" request, skipped while a plugin asks for it (`Resource::HideTyping`).
//!
//! Every message box calls one function of libdiscord's `ops/typing.rs` with the draft on each
//! keystroke (0xc9ae480 on 2.0.102170). It keeps the typing state, tells Phoenix's own stores you're
//! typing, and spawns the `POST /channels/{id}/typing`. It returns nothing and owns none of its
//! arguments, so not calling it is all it takes: nothing is scheduled, and its counterpart for
//! "stopped typing" finds nothing to stop.
//!
//! Found by the source locations it uses, not by address (scans.rs), so it survives Phoenix updates.
use super::*;
use retour::GenericDetour;
use std::collections::{HashMap, HashSet};

/// `(client: &Client, kind, channel, draft ptr, draft len, bool)`. Two stack slots more than it
/// takes are passed along, so an argument added by a Phoenix update still arrives.
type NoteTypingFn = unsafe extern "C" fn(usize, usize, usize, usize, usize, usize, usize, usize);

/// `mov r14,r9; mov rdi,r8; mov r15d,edx; mov rsi,rcx`: takes the four register arguments as they are
/// above. Not a function returning a value through a pointer, which couldn't be skipped.
const TAKES_ARGUMENTS: [u8; 12] = [0x4d, 0x89, 0xce, 0x4c, 0x89, 0xc7, 0x41, 0x89, 0xd7, 0x48, 0x89, 0xce];

static HOOK: OnceLock<GenericDetour<NoteTypingFn>> = OnceLock::new();
static READY: AtomicBool = AtomicBool::new(false);
/// Said once each time it starts hiding, not on every key
static HIDING: AtomicBool = AtomicBool::new(false);

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire)
}

fn takes_arguments(img: &Image, f: usize) -> bool {
    f >= img.text.0
        && f + 64 <= img.text.0 + img.text.1
        && unsafe { std::slice::from_raw_parts(f as *const u8, 64) }.windows(TAKES_ARGUMENTS.len()).any(|w| w == TAKES_ARGUMENTS)
}

fn scan_note_typing(img: &Image) -> Result<usize, String> {
    let locations: Vec<usize> = img.panic_locations(br"crates/client/src\ops\typing.rs").into_iter().map(|(at, _)| at).collect();
    if locations.is_empty() {
        return Err("typing.rs source locations not found".into());
    }
    // It names three of them: the event it sends to Phoenix's stores, the one it publishes and the
    // task it spawns. The one that stops typing names one, the task itself two.
    let mut named: HashMap<usize, HashSet<usize>> = HashMap::new();
    for site in img.find_leas(&locations) {
        if let Some(f) = img.function_start(site) {
            named.entry(f).or_default().insert(img.rel32_target(site + 3));
        }
    }
    let mut found: Vec<usize> = named.into_iter().filter(|(_, l)| l.len() >= 3).map(|(f, _)| f).collect();
    found.retain(|&f| takes_arguments(img, f) && !img.find_calls(f).is_empty());
    match found[..] {
        [one] => Ok(one),
        _ => Err(format!("typing request not found ({} candidates)", found.len())),
    }
}

pub(crate) fn find(img: &Image) -> Result<usize, String> {
    let mut err = String::from("typing request not found");
    let found = img.memo_found(
        "typing:note1",
        |f| img.function_start(f) == Some(f) && takes_arguments(img, f),
        || scan_note_typing(img).map(|f| vec![f]).unwrap_or_else(|e| {
            err = e;
            Vec::new()
        }),
    );
    match found[..] {
        [one] => Ok(one),
        _ => Err(err),
    }
}

pub(crate) unsafe fn install(img: &Image) -> Result<(), String> {
    let f = find(img)?;
    crate::hook::install(&HOOK, std::mem::transmute::<usize, NoteTypingFn>(f), note_typing as NoteTypingFn).map_err(|e| format!("typing {e}"))?;
    READY.store(true, Ordering::Release);
    Ok(())
}

unsafe extern "C" fn note_typing(client: usize, kind: usize, channel: usize, draft: usize, len: usize, flag: usize, x: usize, y: usize) {
    let hide = std::panic::catch_unwind(crate::plugins::services::hides_typing).unwrap_or(false);
    if HIDING.swap(hide, Ordering::Relaxed) != hide {
        crate::log(if hide { "typing: hidden from Discord" } else { "typing: shown again" });
    }
    if hide {
        return;
    }
    if let Some(hook) = HOOK.get() {
        hook.call(client, kind, channel, draft, len, flag, x, y);
    }
}
