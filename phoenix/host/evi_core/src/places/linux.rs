//! Where places Evi names are in the Phoenix that's running, on Linux.
//!
//! Most of what Evi needs is found by a rule (phoenix/): a text, a source location, a shape that only
//! one function has. What no rule finds is named by where it is in one Phoenix build (`BUILD`), here in
//! `PLACES`, and `at` says where that is in this one: find.rs recognises the function by its code and by
//! who calls it (`atlas-linux.bin` is what it goes by; `tools/linux/probes.sh atlas` makes it, whenever
//! a place is added). The answers are kept with the other searches' (scans.rs): shipped, from evi.rest,
//! or found here, once, in about a second.
pub use super::answers::Places;
use super::{answers, atlas::Atlas, code::Program, find};
use crate::scan::Image;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub use crate::image::build_of;

/// The Phoenix that places are named in: 2.0.102204 (stable, x86-64)
pub const BUILD: u64 = 0x6741_c172_059e_14e0;

/// What hooks need, as (hook, where it is in BUILD): a function's start, an instruction in one, or data
pub(crate) const PLACES: &[(&str, &[u32])] = &[];

/// Found by a rule already, and named as well: `probe` holds the two against each other in every build
const BY_RULE: [(&str, u32); 3] = [("gateway unpacker", 0x18c6_36c0), ("String::clone", 0x1ab0_c370), ("typing request", 0x17e9_5630)];

const ATLAS: &[u8] = include_bytes!("../../atlas-linux.bin");

/// How many places one line of answers has: scans.rs keeps lines up to twice this
const LINE: usize = 1000;

/// Phoenix's program file, when it isn't the running one's
static FILE: Mutex<Option<PathBuf>> = Mutex::new(None);
/// Of the build it's for
static HERE: Mutex<Option<(u64, Arc<Places>)>> = Mutex::new(None);

pub fn wanted() -> BTreeSet<u32> {
    PLACES.iter().flat_map(|p| p.1.iter().copied()).chain(BY_RULE.map(|p| p.1)).collect()
}

/// Has places read from this file from now on (for checking a build)
pub(crate) fn read_from(exe: &Path) {
    *FILE.lock().unwrap_or_else(|e| e.into_inner()) = Some(exe.into());
}

/// The answers as scans.rs keeps them, a number for each of the atlas's places: 0 when it isn't there,
/// else 1 + twice its place, and 1 more when that's sure
fn numbers(places: &[u32], found: &Places) -> Vec<u64> {
    places.iter().map(|p| found.get(p).map_or(0, |&(at, sure)| 1 + (at as u64) * 2 + u64::from(sure))).collect()
}

fn from_numbers(places: &[u32], numbers: &[u64]) -> Places {
    let said = places.iter().zip(numbers).filter_map(|(&p, &n)| Some((p, n.checked_sub(1)?)));
    said.filter_map(|(p, n)| Some((p, (u32::try_from(n / 2).ok()?, n % 2 == 1)))).collect()
}

fn find_all(atlas: &Atlas, exe: &Path, build: u64) -> Result<Places, String> {
    if build_of(exe) != Some(build) {
        return Err("Phoenix's program file isn't the build that's running".into());
    }
    let found = find::find(atlas, &Program::open(exe)?);
    Ok(found.places.iter().map(|(&was, f)| (was, (f.at, f.sure()))).collect())
}

/// Every place, kept or found now
fn here(img: &Image) -> Arc<Places> {
    let mut here = HERE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, p)) = here.as_ref().filter(|h| h.0 == img.id) {
        return p.clone();
    }
    let p = Arc::new(ask(img).unwrap_or_else(|e| {
        crate::log(&format!("places: this Phoenix couldn't be read: {e}"));
        Places::new()
    }));
    *here = Some((img.id, p.clone()));
    p
}

fn ask(img: &Image) -> Result<Places, String> {
    let atlas = Atlas::read(ATLAS).ok_or("no atlas")?;
    let key = format!("{:x}", answers::key(atlas.places.iter().copied()) as u32 ^ Atlas::mark(ATLAS));
    let mut found: Option<Result<Places, String>> = None;
    let mut all = Places::new();
    for (n, part) in atlas.places.chunks(LINE).enumerate() {
        // (whether a place is right is for the hook that asks for it: the finder was sure or not)
        let fits = |v: &[u64]| v.len() == part.len() && v.iter().all(|&v| v / 2 < u32::MAX as u64);
        let mut failed = None;
        let numbers = crate::scans::get(img.id, &format!("places:{key}_{n}"), fits, || {
            let exe = FILE.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_else(|| "/proc/self/exe".into());
            match found.get_or_insert_with(|| find_all(&atlas, &exe, img.id)) {
                Ok(p) => numbers(part, p),
                Err(e) => {
                    failed = Some(e.clone());
                    Vec::new()
                }
            }
        });
        if let Some(e) = failed {
            return Err(e);
        }
        all.extend(from_numbers(part, &numbers));
    }
    Ok(all)
}

/// The address in this Phoenix of a place named in BUILD, when that's sure. The hook still looks at the
/// code there before it goes by it
pub fn at(img: &Image, was: u32) -> Result<usize, String> {
    if img.id == BUILD {
        return Ok(img.base + was as usize);
    }
    match here(img).get(&was) {
        Some(&(at, true)) => Ok(img.base + at as usize),
        Some((at, false)) => Err(format!("+{was:#x} may not be +{at:#x} in this Phoenix")),
        None => Err(format!("+{was:#x} isn't in this Phoenix")),
    }
}

/// Whether every place named is in this Phoenix: by hook, what isn't
pub fn missing(img: &Image) -> BTreeMap<&'static str, Vec<String>> {
    let mut bad: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for (hook, places) in PLACES {
        bad.entry(*hook).or_default().extend(places.iter().filter_map(|&p| at(img, p).err()));
    }
    bad
}

/// The places a rule finds as well: (name, by its code, by its rule)
pub unsafe fn both_ways(img: &Image) -> Vec<(&'static str, Result<usize, String>, Result<usize, String>)> {
    use crate::phoenix::{gateway, typing};
    let rules = [gateway::unpacker(img), gateway::string_clone(img), typing::find(img)];
    BY_RULE.iter().zip(rules).map(|(&(what, p), rule)| (what, at(img, p), rule)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// When this fails: `tools/linux/probes.sh atlas`
    #[test]
    fn the_atlas_has_every_place_named() {
        let atlas = Atlas::read(ATLAS).unwrap();
        assert_eq!((atlas.build, atlas.places.iter().copied().collect()), (BUILD, wanted()));
    }

    /// The file read as code says what the loaded program does
    #[test]
    fn a_program_file_is_read_as_its_loaded() {
        let exe = std::env::current_exe().unwrap();
        let (p, img) = (Program::open(&exe).unwrap(), unsafe { Image::map(&exe) }.unwrap());
        assert!(p.functions.len() > 5000);
        for &(start, end, own) in p.functions.iter().step_by(97) {
            assert_eq!(img.function_bounds(img.base + start as usize), Some((img.base + start as usize, img.base + end as usize)));
            assert!(own == start && p.owner(end - 1) == Some(start) && p.is_code(start as usize));
        }
        let mut pointers = 0;
        p.pointers(|at, to| {
            let there = unsafe { std::ptr::read_unaligned((img.base + at as usize) as *const usize) };
            assert_eq!((there, p.pointer(at as usize)), (img.base + to as usize, Some(to)));
            pointers += 1;
        });
        assert!(pointers > 1000 && p.pointer(1).is_none());
    }

    #[test]
    fn answers_are_kept_as_numbers() {
        let found: Places = [(5, (0x1ab0_c370, true)), (9, (7, false)), (12, (0, true))].into();
        let kept = numbers(&[5, 8, 9, 12], &found);
        assert_eq!(kept, [1 + 0x1ab0_c370 * 2 + 1, 0, 15, 2]);
        assert_eq!(from_numbers(&[5, 8, 9, 12], &kept), found);
    }
}
