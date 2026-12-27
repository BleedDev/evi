//! Reading code for Apple's processors: every instruction is four bytes, and an address takes two of
//! them (`adrp` makes its page, an `add` or a load has the rest), which needn't be side by side.
//!
//! Functions are called directly (`bl f`), or jumped to as another's last step (`b f`). A jump reaches 128
//! MB and Phoenix's code is twice as long, so the linker puts functions of one instruction in between,
//! which only jump on: a call to one of those counts as a call to where it leads.

use std::collections::{HashMap, HashSet};

use super::{walk, Image};

/// How many threads read Phoenix's code at once
const READERS: usize = 4;
/// How far back the first half of an address is looked for, in instructions
const BACK: usize = 256;
/// How many jumps on the way to a function are followed
const HOPS: usize = 4;

/// The low `n` bits of `v` as a signed number
fn signed(v: u32, n: u32) -> isize {
    ((v << (32 - n)) as i32 >> (32 - n)) as isize
}

/// `bl f` (true) or `b f` (false), and where it goes
pub(crate) fn jump(w: u32, at: usize) -> Option<(bool, usize)> {
    let call = match w >> 26 {
        0x25 => true,
        0x05 => false,
        _ => return None,
    };
    Some((call, at.wrapping_add_signed(signed(w, 26) * 4)))
}

/// `adrp reg, page` or `adr reg, address`, and what it makes
pub(crate) fn makes(w: u32, at: usize) -> Option<(u32, usize)> {
    let d = signed((w >> 5 & 0x7_ffff) << 2 | w >> 29 & 3, 21);
    match w & 0x9f00_0000 {
        0x9000_0000 => Some((w & 31, (at & !0xfff).wrapping_add_signed(d << 12))),
        0x1000_0000 => Some((w & 31, at.wrapping_add_signed(d))),
        _ => None,
    }
}

/// `add reg, from, #rest` or `ldr reg, [from, #rest]` (64 bits): `from`, and the rest
fn adds(w: u32) -> Option<(u32, usize)> {
    let n = (w >> 10 & 0xfff) as usize;
    match w & 0xffc0_0000 {
        0x9100_0000 => Some((w >> 5 & 31, n)),
        0xf940_0000 => Some((w >> 5 & 31, n * 8)),
        _ => None,
    }
}

/// Whether an instruction can change register `r` (0 to 30). It may say yes for one that doesn't
pub(crate) fn writes(w: u32, r: u32) -> bool {
    let (d, n) = (w & 31, w >> 5 & 31);
    match w >> 25 & 0xf {
        // Calls change what isn't kept over them, and the way back
        0xa | 0xb => match w >> 26 {
            0x25 => r <= 18 || r == 30,
            0x35 if w >> 21 & 0xf == 1 => r <= 18 || r == 30,
            // `mrs`
            0x35 => w >> 20 & 0xfff == 0xd53 && d == r,
            _ => false,
        },
        // Loads and stores
        0x4 | 0x6 | 0xc | 0xe => {
            let vector = w >> 26 & 1 == 1;
            let pair = w >> 27 & 7 == 5;
            // The address is counted on: pairs by their kind, others by the last bits of theirs, vectors'
            // lists by one bit
            let counted = match (w >> 27 & 7, w >> 24 & 3) {
                (5, _) => w >> 23 & 1 == 1,
                (7, 0) => w >> 21 & 1 == 0 && w >> 10 & 1 == 1,
                (1, _) if vector => w >> 23 & 1 == 1,
                _ => false,
            };
            // A single store that isn't exclusive or atomic changes nothing else
            let store = w >> 27 & 7 == 7 && w >> 22 & 3 == 0 && !(w >> 24 & 3 == 0 && w >> 21 & 1 == 1 && w >> 10 & 3 == 0) || pair && w >> 22 & 1 == 0;
            let atomic = w >> 27 & 7 == 1 || w >> 27 & 7 == 7 && w >> 24 & 3 == 0 && w >> 21 & 1 == 1 && w >> 10 & 3 == 0;
            (counted && n == r) || (atomic && w >> 16 & 31 == r) || (!vector && !store && (d == r || (pair || w >> 27 & 7 == 1) && w >> 10 & 31 == r))
        }
        // Numbers and addresses, on registers or with a number; vectors can end up in one too
        _ => d == r,
    }
}

/// Whether nothing runs on past this instruction: `ret`, `b`, `br`, `brk`
pub(crate) fn ends(w: u32) -> bool {
    w & 0xffff_fc1f == 0xd65f_0000 || w >> 26 == 0x05 || w & 0xffff_fc1f == 0xd61f_0000 || w & 0xffe0_001f == 0xd420_0000
}

fn at(a: usize) -> u32 {
    unsafe { (a as *const u32).read_volatile() }
}

impl Image {
    fn in_text(&self, a: usize) -> bool {
        a % 4 == 0 && a.wrapping_sub(self.text.0) < self.text.1
    }

    /// The instructions from `from` on, `n` at most, up to `end` or the code's
    pub(crate) fn words(&self, from: usize, end: usize) -> &'static [u32] {
        let end = end.min(self.text.0 + self.text.1);
        if !self.in_text(from) || from >= end {
            return &[];
        }
        unsafe { std::slice::from_raw_parts(from as *const u32, (end - from) / 4) }
    }

    /// The address the instruction at `a` makes, by itself or with the one before it that has its page
    pub(crate) fn makes_at(&self, a: usize) -> Option<usize> {
        if !self.in_text(a) {
            return None;
        }
        let w = at(a);
        if w & 0x9f00_0000 == 0x1000_0000 {
            return makes(w, a).map(|m| m.1);
        }
        let (from, rest) = adds(w)?;
        let start = self.function_start(a)?;
        for b in (start..a).step_by(4).rev().take(BACK) {
            let w = at(b);
            match makes(w, b) {
                Some((r, page)) if r == from => return (w >> 31 == 1).then_some(page + rest),
                _ if writes(w, from) => return None,
                _ => {}
            }
        }
        None
    }

    /// What the reference at `site` (from `find_leas`) points at
    pub(crate) fn points_to(&self, site: usize) -> usize {
        self.makes_at(site).unwrap_or(0)
    }

    /// The first instruction in [from, to) that makes the address `target`
    pub fn find_lea_in(&self, target: usize, from: usize, to: usize) -> Option<usize> {
        let from = from.max(self.text.0).next_multiple_of(4);
        (from..to.min(self.text.0 + self.text.1)).step_by(4).find(|&a| self.could_make(at(a), a, target) && self.makes_at(a) == Some(target))
    }

    /// A quick no: the last 12 bits have to be the target's
    #[inline(always)]
    fn could_make(&self, w: u32, a: usize, target: usize) -> bool {
        adds(w).is_some_and(|(_, rest)| rest == target & 0xfff) || w & 0x9f00_0000 == 0x1000_0000 && makes(w, a).is_some_and(|m| m.1 == target)
    }

    pub(super) fn find_leas_scan(&self, targets: &[usize]) -> Vec<usize> {
        self.sweep(|w, a| (targets.iter().any(|&t| self.could_make(w, a, t)) && self.makes_at(a).is_some_and(|m| targets.contains(&m))).then_some(a))
    }

    /// What `look` says about each instruction of the code, in order, several threads at once
    fn sweep<T: Send>(&self, look: impl Fn(u32, usize) -> Option<T> + Sync) -> Vec<T> {
        walk();
        let words = self.words(self.text.0, usize::MAX);
        if words.is_empty() {
            return Vec::new();
        }
        let (look, first) = (&look, self.text.0);
        let piece = words.len().div_ceil(READERS);
        std::thread::scope(|s| {
            let read = move |k: usize, part: &[u32]| part.iter().enumerate().filter_map(|(i, &w)| look(w, first + 4 * (k * piece + i))).collect::<Vec<T>>();
            let readers: Vec<_> = words.chunks(piece).enumerate().map(|(k, part)| s.spawn(move || read(k, part))).collect();
            readers.into_iter().flat_map(|r| r.join().unwrap()).collect()
        })
    }

    /// Where a jump at `a` leaves its function to, by way of functions that only jump on
    pub(crate) fn goes_to(&self, a: usize) -> Option<usize> {
        if !self.in_text(a) {
            return None;
        }
        let (call, mut to) = jump(at(a), a)?;
        // (a jump inside the function is no call)
        if !self.in_text(to) || !call && (self.function_start(to) != Some(to) || self.function_start(a) == Some(to)) {
            return None;
        }
        for _ in 0..HOPS {
            match self.jumps_on(to) {
                Some(next) if next != to => to = next,
                _ => break,
            }
        }
        Some(to)
    }

    /// Where the function at `f` leads, if it's nothing but a jump to another
    fn jumps_on(&self, f: usize) -> Option<usize> {
        let (false, to) = jump(at(f), f)? else { return None };
        (self.function_bounds(f) == Some((f, f + 4)) && self.in_text(to)).then_some(to)
    }

    /// First call after the instruction at `from`, within `max` bytes, landing in the code
    pub fn next_call(&self, from: usize, max: usize) -> Option<usize> {
        (from + 4..from + max).step_by(4).find_map(|a| self.goes_to(a))
    }

    /// Where every call inside `[from, to)` goes, if that's in the code
    pub fn calls_in(&self, from: usize, to: usize) -> Vec<usize> {
        (from..to).step_by(4).filter_map(|a| self.goes_to(a)).collect()
    }

    /// Every place that calls any of `targets` or ends by jumping to it, as (place, target), in one pass
    /// (not kept: whoever asks keeps what it was for)
    pub fn calls_to_any(&self, targets: &HashSet<usize>) -> Vec<(usize, usize)> {
        // With the ones that only lead there
        let mut leads: HashMap<usize, usize> = targets.iter().map(|&t| (t, t)).collect();
        for _ in 0..HOPS {
            let more: Vec<_> = (0..self.layout.functions.len())
                .map(|i| self.function(i))
                .filter(|f| self.in_text(*f) && !leads.contains_key(f) && at(*f) >> 26 == 0x05)
                .filter_map(|f| Some((f, *leads.get(&self.jumps_on(f)?)?)))
                .collect();
            if more.is_empty() {
                break;
            }
            leads.extend(more);
        }
        let (first, last) = (leads.keys().min().copied().unwrap_or(0), leads.keys().max().copied().unwrap_or(0));
        self.sweep(|w, a| {
            let (call, to) = jump(w, a).filter(|j| j.1 >= first && j.1 <= last)?;
            let target = *leads.get(&to)?;
            (call || self.function_start(a) != Some(to)).then_some((a, target))
        })
    }

    /// Every place that calls `target`, as `calls_to_any`. Of a function called all over, only the
    /// first scans::MOST or so: nothing Evi looks for has that many, and such a list isn't kept.
    pub fn find_calls(&self, target: usize) -> Vec<usize> {
        let key = format!("calls:{}", self.key_addr(target));
        self.memo_addrs(&key, |a| self.goes_to(a) == Some(target), || {
            let mut sites: Vec<usize> = self.calls_to_any(&HashSet::from([target])).into_iter().map(|c| c.0).collect();
            sites.truncate(crate::scans::MOST + 1);
            sites
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_single_instructions() {
        // From the disassembly of Phoenix 2.0.102170
        assert_eq!(jump(0x97ff_6f7f, 0xce3c888), Some((true, 0xce18684)));
        assert_eq!(jump(0x1400_0001, 0x1000), Some((false, 0x1004)));
        assert_eq!(jump(0x17ff_ffff, 0x1000), Some((false, 0xffc)));
        assert_eq!(jump(0xd65f_03c0, 0x1000), None);
        // adrp x9, #0x1000 further; adr x3, 8 back
        assert_eq!(makes(0xb000_0009, 0x5004), Some((9, 0x6000)));
        assert_eq!(makes(0x10ff_ffc3, 0x1000), Some((3, 0xff8)));
        // add x9, x9, #0xfd7; ldr x8, [x8, #8]; add w9, w9, #1 (half a register makes no address)
        assert_eq!(adds(0x913f_5d29), Some((9, 0xfd7)));
        assert_eq!(adds(0xf940_0508), Some((8, 8)));
        assert_eq!(adds(0x1100_0529), None);
        for (w, yes) in [(0xd65f_03c0, true), (0x1400_0001, true), (0xd61f_0200, true), (0xd420_0020, true), (0x9400_0001, false), (0xd503_201f, false), (0, false), (0xd63f_0100, false)] {
            assert_eq!(ends(w), yes, "{w:#x}");
        }
    }

    #[test]
    fn knows_what_an_instruction_changes() {
        for (w, r, yes) in [
            (0xaa01_03f5u32, 21, true),  // mov x21, x1
            (0xaa01_03f5, 1, false),
            (0xf900_1fe8, 8, false),     // str x8, [sp, #0x38]
            (0xf940_1fe8, 8, true),      // ldr x8, [sp, #0x38]
            (0xa9bd_57f6, 22, false),    // stp x22, x21, [sp, #-0x30]!
            (0xa942_7bfd, 30, true),     // ldp x29, x30, [sp, #0x20]
            (0xf841_8c08, 0, true),      // ldr x8, [x0, #0x18]!
            (0xf841_8c08, 8, true),
            (0x9400_0001, 9, true),      // bl
            (0x9400_0001, 19, false),
            (0xd63f_0100, 17, true),     // blr x8
            (0xb400_0069, 9, false),     // cbz x9
            (0x3dc0_0000, 0, false),     // ldr q0, [x0]
            (0xc85f_fc08, 8, true),      // ldaxr x8, [x0]
            (0xf820_0109, 9, true),      // ldadd x0, x9, [x8]
            (0x9e66_0008, 8, true),      // fmov x8, d0
        ] {
            assert_eq!(writes(w, r), yes, "{w:#x} x{r}");
        }
    }

    // Three functions as the linker leaves them: one that makes an address in two far halves and calls the
    // second by way of the third, which only jumps on
    static CODE: [u32; 16] = [
        0x9000_0009, // adrp x9, #0
        0xf900_1fe8, // str x8, [sp, #0x38]
        0xaa09_03ea, // mov x10, x9
        0x9100_4129, // add x9, x9, #0x10
        0x9100_4129, // add x9, x9, #0x10: from a register that's no page any more
        0x9400_0007, // bl to the third
        0x17ff_fffa, // b to its own start
        0,
        0xd503_201f, // the second: nop, ret
        0xd65f_03c0,
        0x1400_0000, // b to itself: goes nowhere
        0,
        0x17ff_fffc, // the third: b to the second
        0,
        0,
        0,
    ];

    fn image() -> (Image, usize) {
        let c = CODE.as_ptr() as usize;
        (Image::of_functions(&[c, c + 32, c + 40, c + 48], c + 64), c)
    }

    #[test]
    fn follows_addresses_and_calls() {
        let (img, c) = image();
        let page = c & !0xfff;
        assert_eq!(img.makes_at(c + 12), Some(page + 0x10));
        assert_eq!(img.makes_at(c + 16), None);
        assert_eq!(img.find_leas_scan(&[page + 0x10, page + 0x20]), [c + 12]);
        assert_eq!(img.find_lea_in(page + 0x10, c, c + 32), Some(c + 12));
        assert_eq!(img.find_lea_in(page + 0x10, c + 12, c + 20), Some(c + 12));
        assert_eq!(img.function_bounds(c + 4), Some((c, c + 28)));
        // By way of the third, and not back to its own start
        assert_eq!(img.goes_to(c + 20), Some(c + 32));
        assert_eq!(img.goes_to(c + 24), None);
        assert_eq!(img.goes_to(c + 40), None);
        assert_eq!(img.calls_in(c, c + 28), [c + 32]);
        assert_eq!(img.calls_to_any(&HashSet::from([c + 32])), [(c + 20, c + 32), (c + 48, c + 32)]);
        assert_eq!(img.next_call(c, 28), Some(c + 32));
    }
}
