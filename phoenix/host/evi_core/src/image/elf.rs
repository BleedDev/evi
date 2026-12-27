//! Linux's programs: sections and build from the ELF headers, functions from `.eh_frame_hdr`, and
//! calls. Everything is read from memory as the loader laid it out, so pointers in it are real ones
//! already; `map` lays a file out the same way without running it.
//!
//! Most calls between Phoenix's functions aren't direct (`call f`) but go through a table of
//! pointers (`call [slot]`, the GOT), so wherever calls are looked for both kinds count.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::os::unix::fs::FileExt;

use super::{walk, Image};
use refs::Refs;

mod refs;

const LOAD: u32 = 1;
const DYNAMIC: u32 = 2;
const NOTE: u32 = 4;
const EH_FRAME: u32 = 0x6474_e550;
const RELRO: u32 = 0x6474_e552;

/// The header's length, and how much of the start of a file has the list of segments
const HEAD: usize = 64;
const SEGMENT: usize = 56;

/// What only Linux's programs have
pub(super) struct Layout {
    /// (start, len) of the data that has pointers in it
    pub(super) pointers: Vec<(usize, usize)>,
    /// The part of it that can't be written to after the start
    sealed: Range<usize>,
    /// `.eh_frame_hdr`: every function's start, in order, and where its description is
    index: usize,
    functions: usize,
}

struct Segment {
    kind: u32,
    flags: u32,
    offset: usize,
    at: usize,
    in_file: usize,
    size: usize,
}

fn u16_at(b: &[u8], o: usize) -> usize {
    u16::from_le_bytes([b[o], b[o + 1]]) as usize
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn u64_at(b: &[u8], o: usize) -> usize {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap()) as usize
}

/// Where the list of segments is, and how many there are
fn head(b: &[u8]) -> Result<(usize, usize), String> {
    // 64 bits, little endian; a shared object (what can be loaded anywhere, as Phoenix is); x86-64
    if b[..6] != *b"\x7fELF\x02\x01" || u16_at(b, 16) != 3 || u16_at(b, 18) != 0x3e || u16_at(b, 54) != SEGMENT {
        return Err("not a program for x86-64 Linux that can be loaded anywhere".into());
    }
    Ok((u64_at(b, 32), u16_at(b, 56)))
}

fn segments(b: &[u8]) -> Vec<Segment> {
    b.chunks_exact(SEGMENT)
        .map(|s| Segment { kind: u32_at(s, 0), flags: u32_at(s, 4), offset: u64_at(s, 8), at: u64_at(s, 16), in_file: u64_at(s, 32), size: u64_at(s, 40) })
        .collect()
}

/// `n` bytes of a file, from `at`
fn read(file: &std::fs::File, at: usize, n: usize) -> Result<Vec<u8>, String> {
    let mut b = vec![0; n];
    file.read_exact_at(&mut b, at as u64).map(|_| b).map_err(|e| e.to_string())
}

/// Whether this file is a library and all of it is there. The system's loader doesn't ask: a file that
/// was cut off (a full disk, a copy that was stopped) would end Phoenix at the first part that's missing.
pub(crate) fn whole(path: &std::path::Path) -> Result<(), String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let size = file.metadata().map_err(|e| e.to_string())?.len() as usize;
    all_there(size, |at, n| read(&file, at, n))
}

/// The same for a file that was only downloaded so far
pub(crate) fn whole_bytes(file: &[u8]) -> Result<(), String> {
    all_there(file.len(), |at, n| at.checked_add(n).and_then(|end| file.get(at..end)).map(<[u8]>::to_vec).ok_or("past its end".into()))
}

fn all_there(size: usize, read: impl Fn(usize, usize) -> Result<Vec<u8>, String>) -> Result<(), String> {
    if size < HEAD {
        return Err("it's no library".into());
    }
    let (at, n) = head(&read(0, HEAD)?)?;
    let cut = || "a part of its file is missing".to_string();
    let segments = segments(&read(at, n * SEGMENT).map_err(|_| cut())?);
    if segments.iter().any(|s| s.offset.saturating_add(s.in_file) > size) { Err(cut()) } else { Ok(()) }
}

/// The build of a program file, as `Image` has it for the running one
pub fn build_of(path: &std::path::Path) -> Option<u64> {
    let file = std::fs::File::open(path).ok()?;
    let (at, n) = head(&read(&file, 0, HEAD).ok()?).ok()?;
    let notes = segments(&read(&file, at, n * SEGMENT).ok()?).into_iter().filter(|s| s.kind == NOTE && s.in_file < 0x1000);
    notes.filter_map(|s| build_id(&read(&file, s.offset, s.in_file).ok()?)).next()
}

/// How much address space the segments take
fn span(segments: &[Segment]) -> usize {
    segments.iter().filter(|s| s.kind == LOAD).map(|s| s.at + s.size).max().unwrap_or(0)
}

/// The first 8 bytes of the GNU build id in a note segment, as they're written
fn build_id(mut notes: &[u8]) -> Option<u64> {
    while notes.len() >= 12 {
        let (name, desc) = (u32_at(notes, 0) as usize, u32_at(notes, 4) as usize);
        let (at, end) = (12 + name.next_multiple_of(4), 12 + name.next_multiple_of(4) + desc);
        if u32_at(notes, 8) == 3 && notes.get(12..16) == Some(b"GNU\0") {
            return Some(u64::from_be_bytes(notes.get(at..end)?.get(..8)?.try_into().ok()?));
        }
        notes = notes.get(end.next_multiple_of(4)..)?;
    }
    None
}

/// What a 4-byte distance in the code is for
#[derive(Clone, Copy, PartialEq)]
enum Use {
    /// `call f`
    Call,
    /// `jmp f`, or a jump on a condition
    Jump,
    /// `call [slot]`, `jmp [slot]`
    Through,
    /// `lea reg, [f]`: the address itself
    Address,
}

/// The instruction starting with these bytes, if it's one with a distance in it: what for, and where in
/// it the distance is (it counts from the 4 bytes' end). Any place is looked at, as code can't be read
/// from the middle: what isn't an instruction can look like one, but hardly ever points at a function.
fn use_of(w: u32) -> Option<(Use, usize)> {
    match (w & 0xff, w >> 8 & 0xff) {
        (0xe8, _) => Some((Use::Call, 1)),
        (0xe9, _) => Some((Use::Jump, 1)),
        (0x0f, c) if c & 0xf0 == 0x80 => Some((Use::Jump, 2)),
        (0xff, 0x15 | 0x25) => Some((Use::Through, 2)),
        _ if is_address(w, 0x8d) => Some((Use::Address, 3)),
        _ => None,
    }
}

/// The same question for every place in the code, all of it at once: without branches the processor never guesses wrong
#[inline(always)]
fn is_use(w: u32) -> bool {
    (w & 0xfe == 0xe8) | (w & 0xf0ff == 0x800f) | (w & 0xffff == 0x15ff) | (w & 0xffff == 0x25ff) | is_address(w, 0x8d)
}

/// `lea reg,[rip+distance]` (`op` 0x8d) or `mov` (0x8b) in an instruction's first bytes
#[inline(always)]
fn is_address(w: u32, op: u32) -> bool {
    w & 0xc7_fffb == 0x05_0048 | op << 8
}

/// The longest of these instructions
const LONGEST: usize = 7;

impl Image {
    /// The running program
    pub unsafe fn current() -> Result<Image, String> {
        // It's the first one listed
        unsafe extern "C" fn first(o: *mut libc::dl_phdr_info, _len: usize, base: *mut libc::c_void) -> i32 {
            *base.cast::<usize>() = (*o).dlpi_addr as usize;
            1
        }
        let mut base = 0usize;
        libc::dl_iterate_phdr(Some(first), (&raw mut base).cast());
        if base == 0 {
            return Err("this program isn't one that can be loaded anywhere".into());
        }
        Self::at(base)
    }

    /// A program loaded at `base` (the running one, or one from `map`)
    pub unsafe fn at(base: usize) -> Result<Image, String> {
        let bytes = |at: usize, n: usize| std::slice::from_raw_parts((base + at) as *const u8, n);
        let (at, n) = head(bytes(0, HEAD))?;
        let segments = segments(bytes(at, n * SEGMENT));
        let one = |kind: u32| segments.iter().find(|s| s.kind == kind);
        let (mut text, mut data, mut pointers) = (None, Vec::new(), Vec::new());
        let index = one(EH_FRAME).ok_or("no list of functions")?.at;
        for s in segments.iter().filter(|s| s.kind == LOAD) {
            match s.flags & 7 {
                // Readable and writable (or was, while it started)
                6 => pointers.push((base + s.at, s.in_file)),
                // Only readable: the strings. The list of functions and their descriptions come after them
                4 if s.at < index => data.push((base + s.at, s.in_file.min(index - s.at))),
                4 => data.push((base + s.at, s.in_file)),
                5 if text.is_none() => text = Some((base + s.at, s.size)),
                _ => return Err("its code isn't in one piece".into()),
            }
        }
        data.extend(&pointers);
        // Its version, and how what follows is written: only this way is read
        if bytes(index, 4) != [1, 0x1b, 0x03, 0x3b] {
            return Err("its list of functions is written in a way Evi doesn't know".into());
        }
        let sealed = one(RELRO).map_or(0..0, |s| s.at..s.at + s.size);
        // Only whole pages are sealed
        let sealed = base + (sealed.start & !0xfff)..base + (sealed.end & !0xfff);
        let layout = Layout { pointers, sealed, index: base + index, functions: u32_at(bytes(index + 8, 4), 0) as usize };
        // Everything in it can be said in 4 bytes (refs.rs)
        if span(&segments) > u32::MAX as usize {
            return Err("it's too big".into());
        }
        let id = segments.iter().filter(|s| s.kind == NOTE).find_map(|s| build_id(bytes(s.at, s.in_file))).ok_or("no build id")?;
        Ok(Image { base, text: text.ok_or("no code")?, data, size: span(&segments), id, layout })
    }

    /// Lays out a program's file as the system's loader would, pointers filled in, and runs nothing.
    /// Stays for good (for checking a build).
    pub unsafe fn map(path: &std::path::Path) -> Result<Image, String> {
        use std::os::fd::AsRawFd;
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let (at, n) = head(&read(&file, 0, HEAD)?)?;
        let segments = segments(&read(&file, at, n * SEGMENT)?);
        let place = |at: *mut libc::c_void, n: usize, flags: i32, fd: i32, from: usize| {
            let p = libc::mmap(at, n, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | flags, fd, from as i64);
            if p == libc::MAP_FAILED { Err(std::io::Error::last_os_error().to_string()) } else { Ok(p as usize) }
        };
        // (nothing can be read right after it, as when it runs: reading on would only fail there)
        let size = span(&segments).next_multiple_of(0x1000);
        let base = place(std::ptr::null_mut(), size + 0x1000, libc::MAP_ANONYMOUS | libc::MAP_NORESERVE, -1, 0)?;
        libc::mprotect((base + size) as *mut _, 0x1000, libc::PROT_NONE);
        for s in segments.iter().filter(|s| s.kind == LOAD) {
            let into = s.at & 0xfff;
            place((base + s.at - into) as *mut _, s.in_file + into, libc::MAP_FIXED, file.as_raw_fd(), s.offset - into)?;
        }
        let dynamic = segments.iter().find(|s| s.kind == DYNAMIC).ok_or("nothing says how to load it")?;
        let entries: HashMap<usize, usize> = std::slice::from_raw_parts((base + dynamic.at) as *const [usize; 2], dynamic.in_file / 16).iter().map(|e| (e[0], e[1])).collect();
        // DT_RELR: a shorter way to list its pointers
        if entries.contains_key(&36) {
            return Err("its pointers are listed in a way Evi doesn't know".into());
        }
        // DT_RELA, DT_RELASZ: (where, what kind, what), and R_X86_64_RELATIVE is a pointer into itself
        if let (Some(at), Some(n)) = (entries.get(&7), entries.get(&8)) {
            for &[place, kind, to] in std::slice::from_raw_parts((base + at) as *const [usize; 3], n / 24) {
                if kind == 8 {
                    ((base + place) as *mut usize).write_unaligned(base + to);
                }
            }
        }
        Self::at(base)
    }

    /// (start, end) of the function containing `pc`
    pub fn function_bounds(&self, pc: usize) -> Option<(usize, usize)> {
        let l = &self.layout;
        // (function, its description), both from the list's own start
        let list = unsafe { std::slice::from_raw_parts((l.index + 12) as *const [i32; 2], l.functions) };
        let from = |d: i32| l.index.wrapping_add_signed(d as isize);
        let &[start, about] = list.get(list.partition_point(|e| from(e[0]) <= pc).checked_sub(1)?)?;
        let (start, about) = (from(start), from(about));
        // Its length, its kind, the function's start (from here) and size. The start says again what
        // the list said, which shows that these are written as expected
        let word = |o: usize| Some(u32_at(unsafe { self.bytes_at(about + o, 4) }?, 0));
        let same = (about + 8).wrapping_add_signed(word(8)? as i32 as isize) == start;
        let end = start + word(12)? as usize;
        (same && pc < end).then_some((start, end))
    }

    /// What the pointer at `slot` holds, or held before Evi changed it
    pub(crate) fn pointed(&self, slot: usize) -> Option<usize> {
        self.layout.pointers.iter().find(|&&(s, n)| slot % 8 == 0 && slot >= s && slot + 8 <= s + n)?;
        // Read before it's asked whether it was changed: a hook can go in between the two
        let now = unsafe { std::ptr::read_volatile(slot as *const usize) };
        Some(crate::hook::original(slot).unwrap_or(now))
    }

    /// Where every function starts
    fn function_starts(&self) -> impl Iterator<Item = usize> + '_ {
        let l = &self.layout;
        let list = unsafe { std::slice::from_raw_parts((l.index + 12) as *const [i32; 2], l.functions) };
        list.iter().map(|e| l.index.wrapping_add_signed(e[0] as isize)).filter(|&f| self.contains(f))
    }

    /// Everywhere in the data where a pointer can be
    fn pointer_slots(&self) -> impl Iterator<Item = usize> + '_ {
        self.layout.pointers.iter().flat_map(|&(s, n)| (s.next_multiple_of(8)..(s + n).saturating_sub(7)).step_by(8))
    }

    /// Every pointer in Phoenix's data to `target`, in order. One that Evi changed counts as what it held
    pub(super) fn pointers_to(&self, target: usize) -> Vec<usize> {
        if !self.contains(target) {
            return Vec::new();
        }
        Refs::of(self).pointers_to((target - self.base) as u32).map(|s| self.base + s as usize).filter(|&s| self.pointed(s) == Some(target)).collect()
    }

    /// Where the code in `[from, to)` ends by going on to another function through a pointer (`jmp [slot]`)
    pub(crate) fn passes_in(&self, from: usize, to: usize) -> Vec<usize> {
        let jumps = (from..to.min(self.text.0 + self.text.1).saturating_sub(5)).filter(|&a| unsafe { self.bytes_at(a, 2) } == Some(&[0xff, 0x25]));
        jumps.filter_map(|a| self.pointed(self.rel32_target(a + 2))).collect()
    }

    /// The functions whose pointers the code in `[from, to)` loads (`mov reg, [slot]`), to call them later
    pub(crate) fn loads_in(&self, from: usize, to: usize) -> Vec<usize> {
        self.uses_in(from, to, 0x8b).filter_map(|slot| self.pointed(slot)).filter(|t| t.wrapping_sub(self.text.0) < self.text.1).collect()
    }

    /// What the code in `[from, to)` takes the address of (`lea reg, [there]`)
    pub(crate) fn leas_in(&self, from: usize, to: usize) -> Vec<usize> {
        self.uses_in(from, to, 0x8d).filter(|&t| self.contains(t)).collect()
    }

    fn uses_in(&self, from: usize, to: usize, op: u32) -> impl Iterator<Item = usize> + '_ {
        let (from, to) = (from.max(self.text.0), to.min(self.text.0 + self.text.1).saturating_sub(LONGEST));
        (from..to).filter(move |&a| is_address(unsafe { (a as *const u32).read_unaligned() }, op)).map(|a| self.rel32_target(a + 3))
    }

    /// Whether writing at `at` needs its page opened first: it's read only, or was sealed after the start
    pub(crate) fn read_only(&self, at: usize) -> bool {
        self.sealed(at) || !self.layout.pointers.iter().any(|&(s, n)| (s..s + n).contains(&at))
    }

    /// Whether writing to the pointer at `slot` needs its page opened first
    pub(crate) fn sealed(&self, slot: usize) -> bool {
        self.layout.sealed.contains(&slot)
    }

    /// Looks at every place in the code, several threads at once: what `look` says about them, in order.
    /// It's given the first bytes of what's there (the rest of the instruction can be read too), and is
    /// only asked where `worth` says so. That one runs 265 million times, nearly always for a no. Only for
    /// what `find_leas`, `find_calls` and the like (refs.rs) can't say, and through scans.rs, or every
    /// start does it
    pub(crate) fn sweep<T: Send>(&self, worth: impl Fn(u32) -> bool + Sync, look: impl Fn(u32, usize) -> Option<T> + Sync) -> Vec<T> {
        walk();
        let (ts, tn) = self.text;
        let threads = refs::readers();
        let piece = tn.div_ceil(threads);
        let (worth, look) = (&worth, &look);
        let read = move |from: usize, to: usize| {
            let mut found = Vec::new();
            for at in from..to {
                let w = unsafe { (at as *const u32).read_unaligned() };
                if worth(w) {
                    found.extend(look(w, at));
                }
            }
            found
        };
        let end = ts + tn.saturating_sub(LONGEST);
        std::thread::scope(|s| {
            let readers: Vec<_> = (0..threads).map(|k| s.spawn(move || read(ts + k * piece, end.min(ts + (k + 1) * piece)))).collect();
            readers.into_iter().flat_map(|r| r.join().unwrap()).collect()
        })
    }

    /// Where the call at `at` goes, directly or through a pointer
    pub(crate) fn goes_to(&self, at: usize) -> Option<usize> {
        let i = at.checked_sub(self.text.0)?;
        let b = self.text_bytes();
        if i + LONGEST > b.len() {
            return None;
        }
        let (what, d) = use_of(u32_at(b, i))?;
        let t = self.rel32_target(at + d);
        match what {
            Use::Call => Some(t),
            Use::Through => self.pointed(t),
            _ => None,
        }
        .filter(|t| t.wrapping_sub(self.text.0) < self.text.1)
    }

    /// The places in the code that name `to`, and what for (None: `mov reg,[to]`), in order
    fn naming(&self, to: usize) -> Vec<(usize, Option<Use>)> {
        if !self.contains(to) {
            return Vec::new();
        }
        let what = |at: usize| (at, use_of(unsafe { (at as *const u32).read_unaligned() }).map(|u| u.0));
        Refs::of(self).naming((to - self.base) as u32).map(|at| what(self.base + at as usize)).collect()
    }

    pub(super) fn find_leas_scan(&self, targets: &[usize]) -> Vec<usize> {
        let mut found: Vec<usize> = targets.iter().flat_map(|&t| self.naming(t)).filter(|n| matches!(n.1, None | Some(Use::Address))).map(|n| n.0).collect();
        found.sort_unstable();
        found.dedup();
        found
    }

    /// Every place that takes the address of any of `targets` (`lea`), as (place, target), in order (not
    /// kept: `takers` is)
    pub(crate) fn takes_address(&self, targets: &HashSet<usize>) -> Vec<(usize, usize)> {
        let mut found: Vec<(usize, usize)> = targets.iter().flat_map(|&t| self.naming(t).into_iter().filter(|n| n.1 == Some(Use::Address)).map(move |n| (n.0, t))).collect();
        found.sort_unstable();
        found
    }

    /// For each of `texts`, every place in the code that takes the address of its first letter, wherever
    /// the text is. Those not known yet are looked for at once
    pub(crate) fn takers(&self, texts: &[&'static str]) -> HashMap<&'static str, Vec<usize>> {
        let find = |t: &'static str| {
            let key = format!("taken:{}", crate::scans::hex(t.as_bytes()));
            let takes = |a: usize| {
                let to = is_address(u32_at(unsafe { self.bytes_at(a, LONGEST) }?, 0), 0x8d).then(|| self.rel32_target(a + 3))?;
                Some(unsafe { self.bytes_at(to, t.len()) }? == t.as_bytes())
            };
            let search = || {
                walk();
                self.takes_address(&self.find_bytes_scan_at(t.as_bytes(), 1).into_iter().collect()).into_iter().map(|p| p.0).collect()
            };
            (t, self.memo_addrs(&key, |a| takes(a).unwrap_or(false), search))
        };
        let next = std::sync::atomic::AtomicUsize::new(0);
        let some = || std::iter::from_fn(|| texts.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)).map(|t| find(t))).collect::<Vec<_>>();
        std::thread::scope(|s| {
            let threads: Vec<_> = (0..if self.known() { 1 } else { refs::readers() }).map(|_| s.spawn(some)).collect();
            threads.into_iter().flat_map(|t| t.join().unwrap()).collect()
        })
    }

    /// Every place in the code that says a line of the source file `file` (what a panic there would tell)
    pub(crate) fn tellers(&self, file: &str) -> Vec<usize> {
        let says = |a: usize| {
            let line = is_address(u32_at(unsafe { self.bytes_at(a, LONGEST) }?, 0), 0x8d).then(|| self.rel32_target(a + 3))?;
            let of = unsafe { self.bytes_at(line, 16) }?;
            Some(unsafe { self.bytes_at(u64_at(of, 0), u64_at(of, 8).min(1024)) }?.ends_with(file.as_bytes()))
        };
        self.memo_addrs(&format!("told:{}", crate::scans::hex(file.as_bytes())), |a| says(a).unwrap_or(false), || {
            self.takes_address(&self.panic_locations(file.as_bytes()).into_iter().map(|l| l.0).collect()).into_iter().map(|p| p.0).collect()
        })
    }

    /// First call after the instruction at `from`, within `max` bytes, landing in the code
    pub fn next_call(&self, from: usize, max: usize) -> Option<usize> {
        (from + 1..from + max).find_map(|a| self.goes_to(a))
    }

    /// Where every call inside `[from, to)` goes, if that's in the code
    pub fn calls_in(&self, from: usize, to: usize) -> Vec<usize> {
        (from..to).filter_map(|a| self.goes_to(a)).collect()
    }

    /// Every place that calls any of `targets` (or ends by jumping to it through a pointer), as (place,
    /// target), in order (not kept: whoever asks keeps what it was for)
    pub fn calls_to_any(&self, targets: &HashSet<usize>) -> Vec<(usize, usize)> {
        let mut found = Vec::new();
        for &t in targets {
            found.extend(self.naming(t).into_iter().filter(|n| n.1 == Some(Use::Call)).map(|n| (n.0, t)));
            for slot in self.pointers_to(t) {
                found.extend(self.naming(slot).into_iter().filter(|n| n.1 == Some(Use::Through)).map(|n| (n.0, t)));
            }
        }
        // Some functions aren't in the program's list of them, and calls of those weren't kept: without
        // this they'd look as if nobody calls them
        let unlisted: HashSet<usize> = targets.iter().copied().filter(|&t| self.contains(t) && !Refs::of(self).has_calls_of((t - self.base) as u32)).collect();
        if !unlisted.is_empty() {
            let of_one = |at: usize| Some((at, self.rel32_target(at + 1))).filter(|c| unlisted.contains(&c.1));
            found.extend(self.sweep(|w| w & 0xff == 0xe8, |_, at| of_one(at)));
        }
        found.sort_unstable();
        found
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

    /// The one pointer that everything using the function at `target` goes through: changing it is
    /// enough to put another function in its place. None when there are more, or code that goes to the
    /// function past them, as a hook would then miss calls without anyone noticing.
    pub(crate) fn only_pointer(&self, target: usize) -> Result<usize, String> {
        self.only_pointers(target).and_then(|slots| match slots[..] {
            [slot] => Ok(slot),
            _ => Err(format!("{} pointers lead to it, not one", slots.len())),
        })
    }

    /// The same where there can be more: all of them have to be changed
    pub(crate) fn only_pointers(&self, target: usize) -> Result<Vec<usize>, String> {
        let key = format!("slot:{}", self.key_addr(target));
        let mut err = String::from("no pointer all its calls go through was found");
        let slots = self.memo_addrs(&key, |slot| self.pointed(slot) == Some(target), || {
            if !self.contains(target) || !Refs::of(self).has_calls_of((target - self.base) as u32) {
                err = "it isn't a function's start".into();
                return Vec::new();
            }
            let past: Vec<usize> = self.naming(target).into_iter().filter(|n| matches!(n.1, Some(Use::Call | Use::Jump | Use::Address))).map(|n| n.0).collect();
            if let [first, ..] = past[..] {
                err = format!("{} places use it without its pointer, the first at {:#x}", past.len(), first - self.base);
                return Vec::new();
            }
            self.pointers_to(target)
        });
        if slots.is_empty() { Err(err) } else { Ok(slots) }
    }

    /// Reads the program for searches (refs.rs), before the first one asks
    pub(crate) fn read(&self) {
        Refs::of(self);
    }

    /// What was only for searching isn't needed any more
    pub fn searched(&self) {
        refs::drop_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program's file laid out here reads as the same program does when it runs
    #[test]
    fn a_file_reads_as_when_it_runs() {
        static SAYS: &str = "only this test says so";
        let (runs, file) = unsafe { (Image::current().unwrap(), Image::map(&std::env::current_exe().unwrap()).unwrap()) };
        assert!(runs.base != file.base && runs.id == file.id);
        let there = |a: usize| a - runs.base + file.base;
        let this = a_file_reads_as_when_it_runs as *const () as usize;
        let (start, end) = runs.function_bounds(this + 1).unwrap();
        assert!(start == this && end > this);
        assert_eq!(file.function_bounds(there(this) + 1), Some((there(start), there(end))));
        assert_eq!(file.function_bounds(file.base), None);
        assert_eq!(build_of(&std::env::current_exe().unwrap()), Some(runs.id));
        // The text, and a pointer to it, which only the loader (or `map`) fills in
        let text = std::hint::black_box(SAYS).as_ptr() as usize;
        assert!(runs.find_rdata_scan(SAYS.as_bytes()).is_some());
        assert_eq!(unsafe { std::slice::from_raw_parts(there(text) as *const u8, SAYS.len()) }, SAYS.as_bytes());
        let pointer = &raw const SAYS as usize;
        assert!(runs.pointers_to(text).contains(&pointer));
        assert!(file.pointers_to(there(text)).contains(&there(pointer)));
        assert!(runs.sealed(pointer) && file.sealed(there(pointer)));
    }

    /// What was read once says the same as looking at every place in the code for each question
    #[test]
    fn whats_kept_in_order_is_all_there_is() {
        let img = unsafe { Image::current() }.unwrap();
        let (ts, tn) = img.text;
        let all: Vec<usize> = img.function_starts().filter(|f| (ts..ts + tn).contains(f)).collect();
        // (from all over the program: what's beside each other can be used by nobody)
        let starts: Vec<usize> = all.iter().copied().step_by(all.len() / 200).collect();
        let slots: HashMap<usize, usize> = img.pointer_slots().map(|s| (s, img.pointed(s).unwrap())).filter(|(_, t)| starts.contains(t)).collect();
        let (mut calls, mut names, mut through) = (Vec::new(), Vec::new(), 0);
        for at in ts..ts + tn - LONGEST {
            let w = unsafe { (at as *const u32).read_unaligned() };
            if is_address(w, 0x8b) && starts.contains(&img.rel32_target(at + 3)) {
                names.push(at);
            }
            let Some((what, d)) = use_of(w) else { continue };
            let t = img.rel32_target(at + d);
            match what {
                Use::Call if starts.contains(&t) => calls.push((at, t)),
                Use::Address if starts.contains(&t) => names.push(at),
                Use::Through if slots.contains_key(&t) => {
                    calls.push((at, slots[&t]));
                    through += 1;
                }
                _ => {}
            }
        }
        assert!(!calls.is_empty() && !names.is_empty(), "{} {} {through}", calls.len(), names.len());
        calls.sort_unstable();
        assert_eq!(img.calls_to_any(&starts.iter().copied().collect()), calls);
        assert_eq!(img.find_leas_scan(&starts), names);
        // What isn't in the list of functions has its callers too
        let listed: HashSet<usize> = img.function_starts().collect();
        let direct: Vec<(usize, usize)> = (ts..ts + tn - LONGEST).filter(|&at| unsafe { *(at as *const u8) } == 0xe8).map(|at| (at, img.rel32_target(at + 1))).collect();
        let others: HashSet<usize> = direct.iter().map(|c| c.1).filter(|t| (ts..ts + tn).contains(t) && !listed.contains(t)).take(5).collect();
        let theirs: Vec<(usize, usize)> = direct.into_iter().filter(|c| others.contains(&c.1)).collect();
        assert!(!others.is_empty());
        let found: Vec<(usize, usize)> = img.calls_to_any(&others).into_iter().filter(|c| unsafe { *(c.0 as *const u8) } == 0xe8).collect();
        assert_eq!(found, theirs);
        for f in starts {
            let mut to: Vec<usize> = slots.iter().filter(|s| *s.1 == f).map(|s| *s.0).collect();
            to.sort_unstable();
            assert_eq!(img.pointers_to(f), to);
        }
    }

    #[test]
    fn a_file_thats_no_whole_library_is_told() {
        let path = std::env::temp_dir().join(format!("evi-whole-test-{}", std::process::id()));
        let program = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let with = |bytes: &[u8]| {
            std::fs::write(&path, bytes).unwrap();
            whole(&path)
        };
        assert_eq!(with(&program), Ok(()));
        // (what a release has for reading crashes is most of its file, and never loaded: not cut in there)
        for part in [HEAD, HEAD + 10, 0x1000, program.len() / 8] {
            assert_eq!(with(&program[..part]), Err("a part of its file is missing".into()), "{part}");
        }
        // A list of its parts that's said to be past every end
        let mut far = program[..0x1000].to_vec();
        far[32..40].fill(0xff);
        for bytes in [&b""[..], b"\x7fELF", b"not a library", &[b'x'; 5000], &far] {
            assert!(with(bytes).is_err());
        }
        std::fs::remove_file(&path).unwrap();
        assert!(whole(&path).is_err());
    }

    #[test]
    fn both_questions_agree() {
        for low in 0..=0xff_ffff {
            assert_eq!(is_use(low), use_of(low).is_some(), "{low:#x}");
        }
    }

    #[test]
    fn reads_the_build_id_among_other_notes() {
        let mut notes = Vec::new();
        for (kind, desc) in [(1u32, &[0u8; 16][..]), (3, &[0x67, 0x41, 0xc1, 0x72, 5, 0x9e, 0x14, 0xe0, 9, 9][..])] {
            for n in [4, desc.len() as u32, kind] {
                notes.extend(n.to_le_bytes());
            }
            notes.extend(b"GNU\0");
            notes.extend(desc);
        }
        assert_eq!(build_id(&notes), Some(0x6741c172059e14e0));
        assert_eq!(build_id(&notes[..32]), None);
        assert_eq!(build_id(&notes[..50]), None);
    }
}
