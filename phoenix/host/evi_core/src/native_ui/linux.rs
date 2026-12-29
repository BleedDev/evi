//! Evi's hooks in Phoenix's own views and requests, on Linux. What they do is the same as on Windows
//! (the files beside this one); how their places are found isn't. On Windows each is known in one build
//! and looked for in the next by likeness (places/); here each group reads Phoenix's code by its own
//! rules (`find`), and a rule that doesn't fit exactly once keeps its group off.
//!
//! The hooks name places by where they are in Windows' 2.0.101989 (`at`), here as everywhere.

use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    RwLock,
};

use evi_plugin::extensions::Call;
use iced_x86::{Instruction, Mnemonic, OpKind, Register};

pub(crate) use crate::phoenix::code::{immediate, is_store, one, slot, Function, Reader};
use crate::hook::call::{self, Redirect};
use crate::scan::Image;

mod absent;
pub(crate) use absent::{above_composer, client_ops, compose, dm_headers, entries, gifs, mounts, presence, quests, rail, read_all, rest, unread};
pub(crate) mod custom_status;
pub(crate) mod messages;
pub(crate) mod spotify;
pub(crate) mod blur;
pub(crate) mod channels;
pub(crate) mod composer_actions;
pub(crate) mod discord_ops;
pub(crate) mod fonts;
pub(crate) mod header;
pub(crate) mod history_ops;
pub(crate) mod identify;
pub(crate) mod labels;
#[path = "menu_linux.rs"]
pub(crate) mod menu;
#[path = "motion.rs"]
pub(crate) mod motion;
pub(crate) mod navigation;
pub(crate) mod notifications;
pub(crate) mod sidebar;
pub(crate) mod targets;
pub(crate) mod typing;
pub(crate) mod viewer;

/// (place in Windows' build, address here), sorted
static PLACES: RwLock<Vec<(u32, usize)>> = RwLock::new(Vec::new());
/// (instruction there, the offset it uses here), sorted
static OFFSETS: RwLock<Vec<(u32, i32)>> = RwLock::new(Vec::new());

/// The address here of a place in Windows' build. Only for places its group found, all of them before
/// any of its hooks run; 0 for others
pub(crate) fn at(was: usize) -> usize {
    let p = PLACES.read().unwrap_or_else(|e| e.into_inner());
    p.binary_search_by_key(&(was as u32), |p| p.0).map_or(0, |i| p[i].1)
}

/// The offset that stands for the one the instruction at `place` uses in Windows' build, `was`
pub(crate) fn offset(place: usize, was: i32) -> i32 {
    let o = OFFSETS.read().unwrap_or_else(|e| e.into_inner());
    o.binary_search_by_key(&(place as u32), |o| o.0).map_or(was, |i| o[i].1)
}

/// The arguments after the ones a call of Phoenix's passes itself
#[derive(Clone, Copy)]
pub(crate) enum Arg {
    // (the registers' numbers: rdx, rcx, r8)
    Third = 2,
    Fourth = 1,
    Fifth = 8,
}

/// An argument an adapter gets on top of the call's own, from the function that calls it
#[derive(Clone, Copy)]
pub(crate) enum Extra {
    /// What it keeps at `[rsp+n]`
    Value(Arg, i32),
    /// The address of that
    Address(Arg, i32),
    /// What it has in a register
    Register(Arg, Register),
    /// The address that far from what a register holds
    Field(Arg, Register, i32),
    /// What the call would have called
    Target(Arg),
}

/// A call of Phoenix's that goes to Evi instead
pub(crate) struct Site {
    pub(crate) at: usize,
    /// What it calls
    target: usize,
    adapter: *const (),
    extra: Vec<Extra>,
}

impl Site {
    pub(crate) fn new(at: usize, target: usize, adapter: *const ()) -> Self {
        Self { at, target, adapter, extra: Vec::new() }
    }

    pub(crate) fn with(at: usize, target: usize, adapter: *const (), extra: Vec<Extra>) -> Self {
        Self { at, target, adapter, extra }
    }

    pub(crate) fn redirect(&self) -> Redirect {
        Redirect { at: self.at, target: self.target, stub: self.stub() }
    }

    /// Loads the adapter's extra arguments, then jumps to it. All others stay as the call passed them
    fn stub(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for extra in &self.extra {
            match *extra {
                Extra::Register(to, r) => {
                    let n = r.number() as u8;
                    let to = to as u8;
                    out.extend([0x48 | (n >> 3) << 2 | to >> 3, 0x89, 0xc0 | (n & 7) << 3 | to & 7]);
                }
                Extra::Field(to, r, by) => {
                    let n = r.number() as u8;
                    let to = to as u8;
                    out.extend([0x48 | to >> 3 << 2 | n >> 3, 0x8d, 0x80 | (to & 7) << 3 | n & 7]);
                    if n & 7 == 4 {
                        out.push(0x24);
                    }
                    out.extend(by.to_le_bytes());
                }
                Extra::Target(to) => {
                    let to = to as u8;
                    out.extend([0x48 | to >> 3, 0xb8 | to & 7]);
                    out.extend(self.target.to_le_bytes());
                }
                Extra::Value(to, by) | Extra::Address(to, by) => {
                    let op = if matches!(extra, Extra::Value(..)) { 0x8b } else { 0x8d };
                    let to = to as u8;
                    out.extend([0x48 | to >> 3 << 2, op, 0x84 | (to & 7) << 3, 0x24]);
                    // Pushed since: where the call returns to
                    out.extend((by + 8).to_le_bytes());
                }
            }
        }
        out.extend([0xff, 0x25, 0, 0, 0, 0]);
        out.extend((self.adapter as usize).to_le_bytes());
        out
    }
}

/// What a group found
#[derive(Default)]
pub(crate) struct Found {
    /// (place in Windows' build, address here)
    pub(crate) places: Vec<(usize, usize)>,
    pub(crate) offsets: Vec<(usize, i32)>,
    pub(crate) sites: Vec<Site>,
}

pub(crate) struct Group {
    pub(crate) name: &'static str,
    pub(crate) active: &'static AtomicBool,
    /// Every text `find` asks the reader about
    pub(crate) texts: &'static [&'static str],
    /// And every source file
    pub(crate) files: &'static [&'static str],
    pub(crate) find: fn(&Reader) -> Result<Found, String>,
}

fn groups() -> Vec<Group> {
    vec![crate::native_rows::group(), crate::native_rows::kept::group(), sidebar::group(), channels::group(), header::group(), composer_actions::group(), labels::group()]
}

/// What each group finds in this Phoenix, by name
fn look(img: &Image, groups: &[Group]) -> Vec<Result<Found, String>> {
    let texts: Vec<&'static str> = groups.iter().flat_map(|g| g.texts.iter().copied()).collect();
    let files: Vec<&'static str> = groups.iter().flat_map(|g| g.files.iter().copied()).collect();
    let r = Reader::new(img, &texts, &files);
    groups.iter().map(|g| (g.find)(&r)).collect()
}

/// All places found, sorted, and those two groups found in two places: one is wrong, and nobody knows
/// which
fn all_places(found: &[Result<Found, String>]) -> (Vec<(u32, usize)>, Vec<u32>) {
    let mut places: Vec<(u32, usize)> = found.iter().flatten().flat_map(|f| f.places.iter().map(|p| (p.0 as u32, p.1))).collect();
    places.sort_unstable();
    places.dedup();
    let two = places.windows(2).filter(|w| w[0].0 == w[1].0).map(|w| w[0].0).collect();
    (places, two)
}

fn sure(f: &Found, two: &[u32]) -> Result<(), String> {
    let unsure = f.places.iter().find(|p| two.contains(&(p.0 as u32)));
    unsure.map_or(Ok(()), |(was, _)| Err(format!("+{was:#x} could be two things")))
}

/// For `check_build` (bin/probe.rs): what's found, without changing anything
pub(crate) fn check(img: &Image) -> Vec<(&'static str, &'static str, Result<(), String>)> {
    let groups = groups();
    let found = look(img, &groups);
    let (_, two) = all_places(&found);
    let out = groups.iter().zip(found).map(|(g, f)| {
        let r = f.and_then(|f| {
            for (was, now) in &f.places {
                crate::log(&format!("{}: +{was:#x} is {:#x}", g.name, now - img.base));
            }
            for s in &f.sites {
                crate::log(&format!("{}: the call at {:#x} of {:#x}", g.name, s.at - img.base, s.target - img.base));
            }
            sure(&f, &two)?;
            f.sites.iter().try_for_each(|s| call::fits(img, s.at, s.target).map(|_| ()))
        });
        (g.name, "", r)
    });
    out.collect()
}

/// Finds each group in the running Phoenix and puts it in. Before the plugins start: they ask what works
pub(crate) unsafe fn install(img: &Image) {
    let groups = groups();
    let found = look(img, &groups);
    // All places are known before the first call can come to Evi
    let (places, two) = all_places(&found);
    let mut offsets: Vec<(u32, i32)> = found.iter().flatten().flat_map(|f| f.offsets.iter().map(|o| (o.0 as u32, o.1))).collect();
    offsets.sort_unstable();
    *PLACES.write().unwrap_or_else(|e| e.into_inner()) = places;
    *OFFSETS.write().unwrap_or_else(|e| e.into_inner()) = offsets;
    sidebar::ready_ids();
    let mut on: Vec<&str> = Vec::new();
    for (g, f) in groups.iter().zip(found) {
        let r = crate::pulls::placed(img, g.name, || {
            let f = f?;
            sure(&f, &two)?;
            call::redirect(img, &f.sites.iter().map(Site::redirect).collect::<Vec<_>>())
        });
        match r {
            Ok(()) => {
                g.active.store(true, Ordering::Release);
                on.push(g.name);
                crate::log(&format!("Phoenix: {} ready", g.name));
            }
            Err(e) => crate::log(&format!("Phoenix: {} off ({e})", g.name)),
        }
    }
    let has = |all: &[&str]| all.iter().all(|n| on.contains(n));
    let rows = "native_person_rows";
    crate::host::able("lookup", has(&["lookup"]));
    crate::host::able("native_dm_list", has(&["native_dm_list"]));
    crate::host::able(rows, has(&[rows]));
    // What these put into Phoenix's rows is built with what the rows' group found
    crate::host::able("native_channel_pins", has(&["native_channel_pins", rows]));
    crate::host::able("native_header_actions", has(&["native_header_actions", rows]));
    crate::host::able("native_composer_actions", has(&["native_composer_actions", "native_header_actions", rows]));
    if has(&[rows]) || has(&["native_kept_rows"]) {
        crate::native_rows::finalize();
    }
}

pub(crate) fn asked(_plugin: &str, _integration: &'static str) {}

pub(crate) fn needed_by(_call: &Call) -> Option<&'static str> {
    None
}

/// Places as if a group had found them
#[cfg(test)]
pub(crate) fn stand_in(places: &[(usize, usize)]) {
    let mut p = PLACES.write().unwrap_or_else(|e| e.into_inner());
    for &(was, now) in places {
        p.retain(|p| p.0 != was as u32);
        p.push((was as u32, now));
    }
    p.sort_unstable();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Calls (stub, a, b) with something in its frame and in registers, as Phoenix's functions do
    #[unsafe(naked)]
    unsafe extern "C" fn caller(stub: *const u8, a: usize, b: usize) -> usize {
        std::arch::naked_asm!(
            "push r12",
            "sub rsp, 32",
            "mov qword ptr [rsp + 16], 700",
            "lea r12, [rsp + 8]",
            "mov rax, rdi",
            "mov rdi, rsi",
            "mov rsi, rdx",
            "call rax",
            "add rsp, 32",
            "pop r12",
            "ret",
        )
    }

    unsafe extern "C" fn sums(a: usize, b: usize, third: *const usize, fourth: usize, fifth: usize) -> usize {
        let original: extern "C" fn(usize, usize) -> usize = std::mem::transmute(fourth);
        assert_eq!(fifth, 700);
        original(a, b) + third.read()
    }

    extern "C" fn adds(a: usize, b: usize) -> usize {
        a + b
    }

    #[test]
    fn stubs_say_what_the_caller_keeps() {
        // The same thing by where it is in the frame, and by how far it is from a register
        for third in [Extra::Address(Arg::Third, 16), Extra::Field(Arg::Third, Register::R12, 8)] {
            let site = Site::with(0, adds as *const () as usize, sums as *const (), vec![third, Extra::Target(Arg::Fourth), Extra::Value(Arg::Fifth, 16)]);
            let stub = site.stub();
            assert!(stub.len() <= 56);
            unsafe {
                let page = libc::mmap(std::ptr::null_mut(), 4096, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0);
                assert_ne!(page, libc::MAP_FAILED);
                page.cast::<u8>().copy_from_nonoverlapping(stub.as_ptr(), stub.len());
                assert_eq!(libc::mprotect(page, 4096, libc::PROT_READ | libc::PROT_EXEC), 0);
                assert_eq!(caller(page.cast(), 2, 3), 705);
                libc::munmap(page, 4096);
            }
        }
    }
}
