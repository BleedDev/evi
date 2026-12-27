//! Where Phoenix reads its answers' JSON on Windows, and Evi's hooks there.

use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::OnceLock;

use retour::GenericDetour;

use super::reads::{profile_reader, Kind, EACH, KINDS};
use super::seeds::{self, Seeds};
use crate::scan::Image;

/// How this Phoenix reads its answers' JSON
pub enum Way {
    /// A function for each type; this is the profile's
    Readers(usize),
    /// One function for every type (from 2.0.102203 on)
    Seeds(Seeds),
}

impl Way {
    /// Where `kind` is read
    pub fn of(&self, img: &Image, kind: Kind) -> Result<Vec<usize>, String> {
        match (self, kind) {
            (Way::Seeds(s), _) => s.of(kind),
            (Way::Readers(f), Kind::Profile) => Ok(vec![*f]),
            (Way::Readers(f), Kind::Badges) => find_badge_readers(img, *f),
            (Way::Readers(f), Kind::Messages) => find_message_readers(img, *f),
        }
    }

    /// Evi's part in reading `kind` from now on; `at` is what `of` said
    pub unsafe fn install(&self, _img: &Image, kind: Kind, at: &[usize]) -> Result<(), String> {
        if let Way::Seeds(s) = self {
            return s.install(kind);
        }
        if let (Kind::Profile, &[f]) = (kind, at) {
            let _ = PROFILE_HEAD.set((f, std::ptr::read(f as *const [u8; 0x20])));
        }
        let first = KINDS.iter().position(|k| k.0 == kind).unwrap_or(0) * EACH;
        for (&f, i) in at.iter().zip(first..first + EACH) {
            crate::hook::install(&READERS[i], std::mem::transmute::<usize, ReadFn>(f), HOOKS[i])?;
        }
        Ok(())
    }
}

/// The older way first: the other is looked for only where there's no profile reader
pub fn find(img: &Image) -> Result<Way, String> {
    match profile_reader(img).and_then(|f| reader_shape(img, f).map(|_| f)) {
        Ok(f) => Ok(Way::Readers(f)),
        Err(old) => seeds::find(img).map(Way::Seeds).map_err(|e| format!("{old}; {e}")),
    }
}

// ---- A function for each type

type ReadFn = unsafe extern "C" fn(*mut c_void, *const u8, usize) -> *mut c_void;
/// `EACH` for each of KINDS
static READERS: [OnceLock<GenericDetour<ReadFn>>; EACH * KINDS.len()] = [const { OnceLock::new() }; EACH * KINDS.len()];

unsafe extern "C" fn read<const N: usize>(out: *mut c_void, json: *const u8, len: usize) -> *mut c_void {
    let (json, len) = super::instead(json, len, || super::changed(KINDS[N / EACH].0, json, len));
    READERS[N].get().unwrap().call(out, json, len)
}

const HOOKS: [ReadFn; EACH * KINDS.len()] =
    [read::<0>, read::<1>, read::<2>, read::<3>, read::<4>, read::<5>, read::<6>, read::<7>, read::<8>, read::<9>, read::<10>, read::<11>];

/// Functions on the way up to a reader of messages are small (deserializers and their glue); the big
/// ones are features
const MAX_FN: usize = 0x400;

/// The profile reader's first bytes before Evi's hook replaced them (`reader_shape` compares with them)
static PROFILE_HEAD: OnceLock<(usize, [u8; 0x20])> = OnceLock::new();

/// Phoenix's readers of badge JSON (the directory's list and a single badge): functions shaped as the
/// profile reader `profile` is, up Badge's visitor's callers
fn find_badge_readers(img: &Image, profile: usize) -> Result<Vec<usize>, String> {
    let s = img.find_rdata(super::BADGE_NEEDLE).ok_or("no \"struct Badge with\" text")?;
    let entries: Vec<usize> = img.find_qwords(s as u64).into_iter().filter(|e| unsafe { std::ptr::read((e + 8) as *const usize) }.wrapping_sub(super::BADGE_NEEDLE.len()) < 16).collect();
    let mut visitors: Vec<usize> = entries.iter().filter_map(|&e| img.find_lea(e)).filter_map(|at| img.function_start(at)).collect();
    visitors.dedup();
    let [visitor] = visitors[..] else { return Err(format!("{} badge visitors", visitors.len())) };
    let is_reader = reader_shape(img, profile)?;
    let mut readers = Vec::new();
    let mut seen = HashSet::from([visitor]);
    let mut level = vec![visitor];
    for _ in 0..8 {
        let mut next = Vec::new();
        for f in level {
            for c in img.find_calls(f) {
                let Some(g) = img.function_start(c) else { continue };
                if !seen.insert(g) || seen.len() > 40 {
                    continue;
                }
                if is_reader(g) {
                    if g != profile {
                        readers.push(g);
                    }
                } else {
                    next.push(g);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        level = next;
    }
    match readers.len() {
        0 => Err("no badge readers".into()),
        n if n > EACH => Err(format!("{n} badge readers")),
        _ => Ok(readers),
    }
}

/// Phoenix's readers of JSON holding messages: reader-shaped functions (as the profile reader
/// `profile`), up Message's visitor's callers through small functions
fn find_message_readers(img: &Image, profile: usize) -> Result<Vec<usize>, String> {
    let s = img.find_rdata(crate::history::NEEDLE).ok_or("no \"struct Message with\" text")?;
    let entries: Vec<usize> = img.find_qwords(s as u64).into_iter().filter(|e| unsafe { std::ptr::read((e + 8) as *const usize) }.wrapping_sub(crate::history::NEEDLE.len()) < 16).collect();
    let mut visitors: Vec<usize> = entries.iter().filter_map(|&e| img.find_lea(e)).filter_map(|at| img.function_start(at)).collect();
    visitors.sort_unstable();
    visitors.dedup();
    let [visitor] = visitors[..] else { return Err(format!("{} message visitors", visitors.len())) };
    let is_reader = text_reader(img, profile)?;
    let found = img.memo_found("history-readers:4", |f| is_reader(f), || {
        let mut readers = Vec::new();
        let mut seen = HashSet::from([visitor]);
        let mut level: HashSet<usize> = HashSet::from([visitor]);
        for _ in 0..10 {
            let mut next = HashSet::new();
            for (site, _) in img.calls_to_any(&level) {
                let Some(g) = img.function_start(site) else { continue };
                if !seen.insert(g) || seen.len() > 400 {
                    continue;
                }
                if is_reader(g) {
                    readers.push(g);
                } else if img.function_bounds(g).is_some_and(|(a, b)| b - a <= MAX_FN) {
                    next.insert(g);
                }
            }
            if next.is_empty() {
                break;
            }
            level = next;
        }
        readers.sort_unstable();
        readers
    });
    match found.len() {
        0 => Err("no readers of messages".into()),
        n if n > EACH => Err(format!("{n} readers of messages")),
        _ => Ok(found),
    }
}

/// Whether a function is a JSON reader shaped as the profile reader `profile` is: its first bytes,
/// up to its call turning the bytes into text, to the same function
/// Any small function that starts by calling the text function the profile reader calls (its
/// first call, in its first 0x20 bytes): readers of other types, whose prologue saves other
/// registers (Phoenix 101989's message history reader pushes one register fewer)
fn text_reader(img: &Image, profile: usize) -> Result<impl Fn(usize) -> bool + '_, String> {
    let shape: [u8; 0x20] = match PROFILE_HEAD.get() {
        Some((at, head)) if *at == profile => *head,
        _ => unsafe { std::ptr::read(profile as *const [u8; 0x20]) },
    };
    let call = shape.iter().position(|&b| b == 0xE8).filter(|&i| (8..=0x18).contains(&i)).ok_or("the profile reader isn't the shape expected")?;
    let text_fn = img.rel32_target(profile + call + 1);
    Ok(move |f: usize| {
        if !img.function_bounds(f).is_some_and(|(a, b)| a == f && b - a <= 0x100) {
            return false;
        }
        let b = unsafe { std::slice::from_raw_parts(f as *const u8, 0x20) };
        (5..0x1b).find(|&i| b[i] == 0xE8 && img.rel32_target(f + i + 1) == text_fn).is_some()
    })
}

fn reader_shape(img: &Image, profile: usize) -> Result<impl Fn(usize) -> bool + '_, String> {
    // Once hooked, its first bytes are a jump to Evi: the ones from before
    let shape: [u8; 0x20] = match PROFILE_HEAD.get() {
        Some((at, head)) if *at == profile => *head,
        _ => unsafe { std::ptr::read(profile as *const [u8; 0x20]) },
    };
    let call = shape.iter().position(|&b| b == 0xE8).filter(|&i| (8..=0x18).contains(&i)).ok_or("the profile reader isn't the shape expected")?;
    let text_fn = img.rel32_target(profile + call + 1);
    Ok(move |f: usize| {
        let b = unsafe { std::slice::from_raw_parts(f as *const u8, call + 5) };
        b[..call] == shape[..call] && b[call] == 0xE8 && img.rel32_target(f + call + 1) == text_fn
    })
}

// ---- Whose badges Phoenix asks for

type PathFn = unsafe extern "C" fn(*mut c_void, usize, u64) -> *mut c_void;
static PATH_HOOK: OnceLock<GenericDetour<PathFn>> = OnceLock::new();

unsafe extern "C" fn path_hook(out: *mut c_void, tag: usize, id: u64) -> *mut c_void {
    super::asked(tag, id);
    PATH_HOOK.get().unwrap().call(out, tag, id)
}

/// The function writing a badges request's path
pub fn find_path(img: &Image) -> Result<usize, String> {
    super::path_writer(img)
}

pub(super) unsafe fn install_path(_img: &Image, at: usize) -> Result<(), String> {
    crate::hook::install(&PATH_HOOK, std::mem::transmute::<usize, PathFn>(at), path_hook)
}

// ---- Saving the badge list's order and hidden badges

static LIST_HOOK: OnceLock<GenericDetour<super::ListFn>> = OnceLock::new();
/// How long the call of the function making a list is
pub(super) const CALL: usize = 5;

/// Where the call at `site` goes, if it can be the one making a list
pub(super) fn list_call(img: &Image, site: usize) -> Option<usize> {
    (unsafe { *(site as *const u8) } == 0xe8).then(|| img.rel32_target(site + 1)).filter(|&t| img.contains(t))
}

/// `lea r8,[base+index*4]`: where a list ends, as the last argument
pub(super) fn is_list_end(w: &[u8]) -> bool {
    // REX.W+R, 8D, modrm r8 with a SIB, SIB scale 4
    (0x4C..=0x4F).contains(&w[0]) && w[1] == 0x8D && w[2] == 0x04 && (w[3] & 0xC0) == 0x80
}

/// Phoenix's own, past Evi's hook
pub(super) unsafe fn make_list(out: *mut c_void, begin: *const u32, end: *const u32) -> *mut c_void {
    LIST_HOOK.get().unwrap().call(out, begin, end)
}

/// Passes where the call returns to (the caller's [rsp]) as a 4th argument
#[unsafe(naked)]
unsafe extern "C" fn list_entry(_out: *mut c_void, _begin: *const u32, _end: *const u32) -> *mut c_void {
    core::arch::naked_asm!("mov r9, [rsp]", "jmp {hook}", hook = sym super::list_hook)
}

pub(super) unsafe fn install_list(_img: &Image, at: usize) -> Result<(), String> {
    crate::hook::install(&LIST_HOOK, std::mem::transmute::<usize, super::ListFn>(at), list_entry)
}
