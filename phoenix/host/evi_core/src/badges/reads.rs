//! What a function of Phoenix's reads out of JSON: down its calls through small functions to the
//! visitor that uses the text "struct UserProfile with " (or Badge, or Message; serde's message for too
//! few fields).

use std::collections::{HashMap, HashSet};

use crate::scan::Image;

/// What Evi changes answers of
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Profile,
    Badges,
    Messages,
}
/// Each with its visitor's text and how big the functions between `decode` and the visitor can be:
/// bigger ones are other types' visitors (a profile's first one looks into the JSON itself, in
/// 0x6d2 bytes on 102203)
pub(super) const KINDS: [(Kind, &[u8], usize); 3] =
    [(Kind::Profile, super::NEEDLE, 0x800), (Kind::Badges, super::BADGE_NEEDLE, 0x400), (Kind::Messages, crate::history::NEEDLE, 0x400)];
/// The most types read as one kind
pub(super) const EACH: usize = 4;

/// Calls between a `decode` and the visitor
const MAX_CALLS: usize = 10;

/// All of the function starting at `f`: its code can be in parts, each with its own unwind info
pub(super) fn whole(img: &Image, f: usize) -> Option<(usize, usize)> {
    let (start, mut end) = img.function_bounds(f)?;
    if start != f {
        return None;
    }
    while let Some((s, e)) = img.function_bounds(end) {
        if s != f || e <= end {
            break;
        }
        end = e;
    }
    Some((f, end))
}

/// Where the `lea reg,[rip+x]`s in [from, to) point
pub(super) fn leas(img: &Image, from: usize, to: usize) -> impl Iterator<Item = usize> + '_ {
    let b = unsafe { std::slice::from_raw_parts(from as *const u8, to - from) };
    b.windows(7).enumerate().filter(|(_, w)| w[0] & 0xfb == 0x48 && w[1] == 0x8d && w[2] & 0xc7 == 0x05).map(move |(i, _)| img.rel32_target(from + i + 3))
}

/// What a function on the way down does, read once
pub(super) struct Step {
    size: usize,
    /// It's the visitor of a type Evi changes
    visits: Option<Kind>,
    calls: Vec<usize>,
}

fn step(img: &Image, f: usize) -> Option<Step> {
    let (start, end) = whole(img, f)?;
    let visits = leas(img, start, end).find_map(|t| {
        // (a &str in a table: where its text is, and how long)
        if t % 8 != 0 || img.rdata_left(t) < 16 {
            return None;
        }
        let [at, len] = unsafe { std::ptr::read(t as *const [usize; 2]) };
        KINDS.iter().find(|(_, needle, _)| {
            len.wrapping_sub(needle.len()) < 16 && img.rdata_left(at) >= len && unsafe { std::slice::from_raw_parts(at as *const u8, needle.len()) } == *needle
        }).map(|k| k.0)
    });
    let calls = img.calls_in(start, end);
    #[cfg(target_os = "linux")]
    let calls = [calls, img.loads_in(start, end)].concat();
    let calls = calls.into_iter().collect::<HashSet<_>>().into_iter().filter(|&t| img.function_start(t) == Some(t)).collect();
    Some(Step { size: end - start, visits, calls })
}

/// Whether `decode` reads `kind`, looking through functions of up to `most` bytes
pub(super) fn reads(img: &Image, decode: usize, kind: Kind, most: usize, steps: &mut HashMap<usize, Option<Step>>) -> bool {
    let mut seen = HashSet::from([decode]);
    let mut level = vec![decode];
    for _ in 0..=MAX_CALLS {
        for f in std::mem::take(&mut level) {
            let Some(s) = steps.entry(f).or_insert_with(|| step(img, f)) else { continue };
            if s.visits == Some(kind) {
                return true;
            }
            if s.size <= most {
                level.extend(s.calls.iter().copied().filter(|&c| seen.insert(c)));
            }
        }
    }
    false
}

/// The function Phoenix reads a profile's JSON with
pub(super) fn profile_reader(img: &Image) -> Result<usize, String> {
    let s = img.find_rdata(super::NEEDLE).ok_or("no \"struct UserProfile with\" text")?;
    // A &str to it: (ptr, len) in a table
    let entries: Vec<usize> = img.find_qwords(s as u64).into_iter().filter(|e| unsafe { std::ptr::read((e + 8) as *const usize) }.wrapping_sub(super::NEEDLE.len()) < 16).collect();
    let mut visitors: Vec<usize> = entries.iter().filter_map(|&e| img.find_lea(e)).filter_map(|at| img.function_start(at)).collect();
    visitors.dedup();
    let [visitor] = visitors[..] else { return Err(format!("{} profile readers", visitors.len())) };
    let one_caller = |f: usize, what: &str| -> Result<usize, String> {
        match img.find_calls(f)[..] {
            [c] => img.function_start(c).ok_or_else(|| format!("{what}: no function")),
            ref l => Err(format!("{what}: {} callers", l.len())),
        }
    };
    let text = one_caller(visitor, "the profile deserializer")?;
    let read = one_caller(text, "the profile reader")?;
    // The reader is small: text from the bytes, then the deserializer
    let (start, end) = img.function_bounds(read).ok_or("no bounds")?;
    if end - start > 0x100 {
        return Err(format!("the profile reader is {} bytes, not a small one", end - start));
    }
    Ok(read)
}

/// The places where `kind` is read, unless there are none or too many; a profile has only one
pub(super) fn few(kind: Kind, of: Vec<usize>) -> Result<Vec<usize>, String> {
    let most = if kind == Kind::Profile { 1 } else { EACH };
    if of.is_empty() || of.len() > most {
        return Err(format!("{} types read as {kind:?}", of.len()));
    }
    Ok(of)
}
