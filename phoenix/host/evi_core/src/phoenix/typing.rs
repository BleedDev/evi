//! Phoenix's "is typing" request (see native_ui/typing.rs, which skips it).
//!
//! Found by the source locations it uses, not by address (scans.rs), so it survives Phoenix updates.

use std::collections::{HashMap, HashSet};

use crate::scan::Image;

#[cfg(windows)]
const PATH: &[u8] = br"crates/client/src\ops\typing.rs";
#[cfg(not(windows))]
const PATH: &[u8] = b"crates/client/src/ops/typing.rs";

/// `mov r14,r9; mov rdi,r8; mov r15d,edx; mov rsi,rcx`: takes the four register arguments as
/// native_ui/typing.rs says. Not a function returning a value through a pointer, which couldn't be skipped.
#[cfg(windows)]
const TAKES_ARGUMENTS: [u8; 12] = [0x4d, 0x89, 0xce, 0x4c, 0x89, 0xc7, 0x41, 0x89, 0xd7, 0x48, 0x89, 0xce];

/// `mov r13,r8; mov rbx,rcx; mov r15,rdx; mov ebp,esi`: the same in Linux's registers
#[cfg(elf)]
const TAKES_ARGUMENTS: [u8; 11] = [0x4d, 0x89, 0xc5, 0x48, 0x89, 0xcb, 0x49, 0x89, 0xd7, 0x89, 0xf5];

#[cfg(not(mac))]
fn takes_arguments(img: &Image, f: usize) -> bool {
    f >= img.text.0
        && f + 64 <= img.text.0 + img.text.1
        && unsafe { std::slice::from_raw_parts(f as *const u8, 64) }.windows(TAKES_ARGUMENTS.len()).any(|w| w == TAKES_ARGUMENTS)
}

/// On the Mac: the six arguments, each kept for later in a register of its own among its first steps
/// (`mov x19, x0` to `mov x23, x5`), and where a result would go isn't
#[cfg(mac)]
fn takes_arguments(img: &Image, f: usize) -> bool {
    let kept = |arg: u32| img.words(f, f + 96).iter().any(|&w| w & 0x7fff_ffe0 == 0x2a00_03e0 | arg << 16 && (19..29).contains(&(w & 31)));
    (0..6).all(kept) && !kept(8)
}

fn scan_note_typing(img: &Image) -> Result<usize, String> {
    let locations: Vec<usize> = img.panic_locations(PATH).into_iter().map(|(at, _)| at).collect();
    if locations.is_empty() {
        return Err("typing.rs source locations not found".into());
    }
    // It names three of them: the event it sends to Phoenix's stores, the one it publishes and the
    // task it spawns. The one that stops typing names one, the task itself two.
    let mut named: HashMap<usize, HashSet<usize>> = HashMap::new();
    for site in img.find_leas(&locations) {
        if let Some(f) = img.function_start(site) {
            named.entry(f).or_default().insert(img.points_to(site));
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
