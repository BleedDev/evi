//! Every place in Phoenix's code that names another one, and every pointer in its data, read once and
//! put in order by what they lead to. Finding who uses a string or a function is then a look, not
//! another pass over 265 MB of code: a build Evi doesn't know needs dozens of those. It takes some
//! 100 MB, so it's only made when something has to be searched for, and dropped after the start.

use std::sync::{Arc, Mutex};

use super::{is_address, is_use, use_of, walk, Image, Use, LONGEST};

/// (what it leads to) << 32 | (where it is), both from the program's start
type Lead = u64;

pub(super) struct Refs {
    /// In order each. The first has the start of the code, the next what follows it, ...
    code: Vec<Vec<Lead>>,
    pointers: Vec<Lead>,
    starts: Starts,
}

/// Of the program that starts at .0
static MADE: Mutex<Option<(usize, Arc<Refs>)>> = Mutex::new(None);

/// Whether a function may start somewhere: a call (or what looks like one) to anywhere else isn't kept.
/// Says yes for a few places too many
struct Starts(Vec<u64>);

impl Starts {
    const BITS: u32 = 25;

    fn of(starts: impl Iterator<Item = u32>) -> Starts {
        let mut bits = vec![0; 1 << (Self::BITS - 6)];
        for (word, bit) in starts.map(Self::place) {
            bits[word] |= bit;
        }
        Starts(bits)
    }

    fn place(at: u32) -> (usize, u64) {
        let h = at.wrapping_mul(0x9e37_79b1) >> (32 - Self::BITS);
        ((h >> 6) as usize, 1 << (h & 63))
    }

    fn may(&self, at: u32) -> bool {
        let (word, bit) = Self::place(at);
        self.0[word] & bit != 0
    }
}

/// Those in `list` that lead to `to`
fn leading(list: &[Lead], to: u32) -> impl Iterator<Item = u32> + '_ {
    let from = list.partition_point(|&l| ((l >> 32) as u32) < to);
    list[from..].iter().take_while(move |&&l| (l >> 32) as u32 == to).map(|&l| l as u32)
}

/// A list with room for `n`, far more than it gets: from 32 MB up the C library asks the system for the
/// memory, which only counts where it's written to, and gives all of it back afterwards. Smaller ones it
/// would keep for later
fn room(n: usize) -> Vec<Lead> {
    let mut list = Vec::new();
    let _ = list.try_reserve_exact(n.max(5 << 20));
    list
}

/// How many threads read Phoenix's code at once: Phoenix is starting meanwhile
pub(super) fn readers() -> usize {
    std::thread::available_parallelism().map_or(2, |n| n.get() / 2).clamp(2, 8)
}

impl Refs {
    /// Made at the first call; whoever else asks meanwhile waits for that one
    pub(super) fn of(img: &Image) -> Arc<Refs> {
        let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, r)) = made.as_ref().filter(|m| m.0 == img.base) {
            return r.clone();
        }
        let r = Arc::new(Self::read(img));
        *made = Some((img.base, r.clone()));
        r
    }

    fn read(img: &Image) -> Refs {
        walk();
        let starts = Starts::of(img.function_starts().map(|f| (f - img.base) as u32));
        let (ts, tn) = img.text;
        let (threads, end) = (readers(), ts + tn.saturating_sub(LONGEST));
        let piece = tn.div_ceil(threads);
        let lead = |to: usize, at: usize| ((to - img.base) as u64) << 32 | (at - img.base) as u64;
        let read = |from: usize, to: usize| {
            let mut found = room(to.saturating_sub(from));
            for at in from..to {
                let w = unsafe { (at as *const u32).read_unaligned() };
                // (runs 265 million times, nearly always for a no)
                if !(is_use(w) | is_address(w, 0x8b)) {
                    continue;
                }
                let (what, d) = use_of(w).unwrap_or((Use::Address, 3));
                let t = img.rel32_target(at + d);
                if img.contains(t) && (!matches!(what, Use::Call | Use::Jump) || starts.may((t - img.base) as u32)) {
                    found.push(lead(t, at));
                }
            }
            found.sort_unstable();
            found
        };
        let (read, lead) = (&read, &lead);
        let (code, pointers) = std::thread::scope(|s| {
            let all: Vec<_> = (0..threads).map(|k| s.spawn(move || read(ts + k * piece, end.min(ts + (k + 1) * piece)))).collect();
            let now = img.pointer_slots().map(|at| (at, unsafe { std::ptr::read_volatile(at as *const usize) }));
            // One that Evi changed leads to Evi. Asked for last, or a hook that goes in meanwhile is missed
            let mut pointers = room(0);
            pointers.extend(now.filter(|p| img.contains(p.1)).map(|(at, t)| lead(t, at)));
            pointers.extend(crate::hook::originals().into_iter().filter(|p| img.contains(p.0) && img.contains(p.1)).map(|(at, t)| lead(t, at)));
            pointers.sort_unstable();
            pointers.dedup();
            (all.into_iter().flat_map(|r| r.join()).collect(), pointers)
        });
        Refs { code, pointers, starts }
    }

    /// Whether every call and jump to `at` is here (they are to a function's start only)
    pub(super) fn has_calls_of(&self, at: u32) -> bool {
        self.starts.may(at)
    }

    /// Every place in the code that names `to`, in order: a call, a jump, its address, or, when it's a
    /// pointer, one through it
    pub(super) fn naming(&self, to: u32) -> impl Iterator<Item = u32> + '_ {
        self.code.iter().flat_map(move |c| leading(c, to))
    }

    /// Every pointer to `to`, in order. (What one holds can have changed since)
    pub(super) fn pointers_to(&self, to: u32) -> impl Iterator<Item = u32> + '_ {
        leading(&self.pointers, to)
    }
}

/// Everything was looked for: the memory goes back. Made again if there's more
pub(super) fn drop_all() {
    *MADE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}
