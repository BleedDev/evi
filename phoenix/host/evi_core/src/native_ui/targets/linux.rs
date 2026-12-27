//! The menus' handlers on Linux: where reading them starts is found by the names of the actions.
use std::collections::BTreeSet;
use std::sync::OnceLock;

use iced_x86::{Decoder, DecoderOptions};

use super::*;
use crate::scan::Image;

/// `HANDLERS` in this Phoenix, in their order
static FOUND: OnceLock<[usize; HANDLERS.len()]> = OnceLock::new();

/// Where one of `HANDLERS` is
pub(super) fn at(was: usize) -> usize {
    let n = HANDLERS.iter().position(|h| *h == was);
    // (a test's are where they say)
    FOUND.get().zip(n).map_or(was, |(f, n)| f[n])
}

/// Phoenix's program, by how far from its start
pub(super) struct Seen<'a> {
    pub(super) bytes: &'a dyn Fn(usize, usize) -> Option<&'a [u8]>,
    /// The function that the call at a place goes to
    pub(super) goes_to: &'a dyn Fn(u32) -> Option<u32>,
}

impl Seen<'_> {
    pub(super) fn read(&self, at: u32) -> Option<Instruction> {
        let bytes = (1..=15).rev().find_map(|n| (self.bytes)(at as usize, n))?;
        Decoder::with_ip(64, bytes, at as u64, DecoderOptions::NONE).into_iter().next().filter(|i| !i.is_invalid())
    }
}

pub(super) fn called(see: &Seen, i: &Instruction) -> Option<u32> {
    (i.mnemonic() == Mnemonic::Call).then(|| (see.goes_to)(i.ip() as u32))?
}

/// As Windows' places/code.rs
pub(super) mod code {
    use super::*;

    /// The address a jump goes to, or that an instruction names
    pub(crate) fn leads_to(i: &Instruction) -> Option<u32> {
        if i.is_jmp_short_or_near() {
            return u32::try_from(i.near_branch_target()).ok();
        }
        i.is_ip_rel_memory_operand().then(|| u32::try_from(i.ip_rel_memory_address()).ok())?
    }
}

/// Where `handlers` starts reading: the names of the group menu's two items, the function that makes a
/// row of the message menu, and the one that names its action
fn starts(img: &Image) -> Result<[u32; 4], String> {
    let one = |what: &str, all: BTreeSet<usize>| match all.len() {
        1 => Ok(*all.first().unwrap()),
        n => Err(format!("{n} places look like {what}")),
    };
    let texts = [&b"EDIT_GDM"[..], b"LEAVE_GROUP_DM", b"add-reaction", b"copy-link"].map(|t| img.find_bytes_anywhere(t));
    let leas = img.find_leas(&texts.concat());
    // (function, where) for each of the texts
    let named = texts.map(|t| leas.iter().filter(|&&l| t.contains(&img.rel32_target(l + 3))).filter_map(|&l| Some((img.function_start(l)?, l))).collect::<Vec<_>>());
    let in_both = |a: &[(usize, usize)], b: &[(usize, usize)]| a.iter().map(|x| x.0).filter(|f| b.iter().any(|x| x.0 == *f)).collect::<BTreeSet<_>>();
    let [edit, leave, react, link] = &named;
    let menu = one("the group menu", in_both(edit, leave))?;
    let key = |of: &[(usize, usize)]| one("an item of the group menu", of.iter().filter(|x| x.0 == menu).map(|x| x.1).collect());
    let name_of = one("the message menu's names", in_both(react, link))?;
    let row = one("the message menu's rows", img.find_calls(name_of).into_iter().filter_map(|c| img.function_start(c)).collect())?;
    let from_start = |a: usize| u32::try_from(a - img.base).map_err(|e| e.to_string());
    Ok([from_start(key(edit)?)?, from_start(key(leave)?)?, from_start(row)?, from_start(name_of)?])
}

/// How much each handler has captured, as Windows' `group` has it
const CAPTURED: [u64; HANDLERS.len()] = [8, 8, 0x78, 0x50, 0x48, 0x48, 0x48, 0x48, 0x48];

/// A handler's table says how large what it captured is, and that it's kept at a multiple of 8
fn is_handler(img: &Image, at: usize, captured: u64) -> bool {
    let read = |n: usize| unsafe { img.bytes_at(at.checked_add(n)?, 8) }.map(|b| u64::from_le_bytes(b.try_into().unwrap_or_default()));
    read(8) == Some(captured) && read(16) == Some(8)
}

fn search(img: &Image) -> Result<Vec<u64>, String> {
    let starts = starts(img)?;
    let see = Seen {
        bytes: &|at, n| unsafe { img.bytes_at(img.base.checked_add(at)?, n) },
        goes_to: &|at| img.goes_to(img.base + at as usize).and_then(|f| u32::try_from(f.checked_sub(img.base)?).ok()),
    };
    Ok(handlers(&see, starts).ok_or("what the menus' items do isn't as Evi knows it")?.into_iter().map(u64::from).collect())
}

pub(crate) fn find(img: &Image) -> Result<[usize; HANDLERS.len()], String> {
    let place = |o: u64| img.base.checked_add(o as usize).filter(|&a| img.contains(a));
    let ok = |v: &[u64]| v.is_empty() || v.len() == HANDLERS.len() && v.iter().zip(CAPTURED).all(|(&o, n)| place(o).is_some_and(|a| is_handler(img, a, n)));
    let mut why = String::from("the menus' handlers weren't found");
    let kept = crate::scans::get(img.id, "targets:linux1", ok, || {
        search(img).and_then(|v| if ok(&v) { Ok(v) } else { Err("the menus' handlers keep something else".into()) }).unwrap_or_else(|e| {
            why = e;
            Vec::new()
        })
    });
    let all: Vec<usize> = kept.into_iter().filter_map(place).collect();
    all.try_into().map_err(|_| why)
}

/// Nothing of Phoenix's is changed: only where the handlers are
pub(crate) unsafe fn install(img: &Image) -> Result<(), String> {
    let found = find(img)?;
    FOUND.set(found).map_err(|_| "already known")?;
    READY.store(true, Ordering::Release);
    Ok(())
}
