//! A Mac program's file: which libraries it loads, one more of them, and reading its signature back.
//! Written apart from the library that signs, so that one's work is checked by something else.

use sha2::{Digest, Sha256};

const EXECUTE: u32 = 2;
const UUID: u32 = 0x1b;
const SEGMENT: u32 = 0x19;
const SIGNATURE: u32 = 0x1d;
/// LC_LOAD_DYLIB and its kinds: weak, re-exported, upward, lazy
const LIBRARIES: [u32; 5] = [0xc, 0x8000_0018, 0x8000_001f, 0x8000_0023, 0x20];
/// LC_LOAD_WEAK_DYLIB: without that library the program starts all the same
pub const WEAK: u32 = 0x8000_0018;

pub type Result<T> = std::result::Result<T, String>;

fn le(b: &[u8], at: usize) -> Result<u32> {
    let x = at.checked_add(4).and_then(|end| b.get(at..end)).ok_or("the file ends too early")?;
    Ok(u32::from_le_bytes([x[0], x[1], x[2], x[3]]))
}

fn be(b: &[u8], at: usize) -> Result<u32> {
    le(b, at).map(u32::swap_bytes)
}

fn part(b: &[u8], at: usize, len: usize) -> Result<&[u8]> {
    at.checked_add(len).and_then(|end| b.get(at..end)).ok_or_else(|| "the file ends too early".into())
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b.split(|c| *c == 0).next().unwrap_or(&[])).into_owned()
}

/// The start of a program: its commands and where they may grow to
pub struct Head {
    count: u32,
    size: u32,
    /// The first byte after the commands
    end: usize,
    /// The first byte of the program itself
    first: usize,
    pub uuid: Option<[u8; 16]>,
    pub libraries: Vec<(u32, String)>,
    signature: Option<(usize, usize)>,
}

/// How much of a file Head::read needs (the commands and nothing else)
pub const HEAD: usize = 64 * 1024;

impl Head {
    pub fn read(b: &[u8]) -> Result<Head> {
        match le(b, 0)? {
            0xfeed_facf => {}
            0xbeba_feca | 0xbfba_feca => return Err("it's for two kinds of Mac at once, which Evi can't change yet".into()),
            _ => return Err("it isn't a Mac program".into()),
        }
        if le(b, 12)? != EXECUTE {
            return Err("it isn't a program".into());
        }
        let (count, size) = (le(b, 16)?, le(b, 20)?);
        let end = 32usize.checked_add(size as usize).ok_or("its commands are too long")?;
        part(b, 32, size as usize)?;
        let mut h = Head { count, size, end, first: usize::MAX, uuid: None, libraries: Vec::new(), signature: None };
        let mut at = 32;
        for _ in 0..count {
            let (kind, len) = (le(b, at)?, le(b, at + 4)? as usize);
            if len < 8 || len % 8 != 0 || at + len > end {
                return Err("one of its commands is damaged".into());
            }
            let c = part(b, at, len)?;
            match kind {
                UUID => h.uuid = part(c, 8, 16)?.try_into().ok(),
                SIGNATURE => h.signature = Some((le(c, 8)? as usize, le(c, 12)? as usize)),
                SEGMENT => {
                    for i in 0..le(c, 64)? as usize {
                        let at = i.checked_mul(80).and_then(|x| x.checked_add(72)).ok_or("one of its sections is damaged")?;
                        // (0: a section with nothing in the file)
                        let from = le(part(c, at, 80)?, 48)? as usize;
                        if from != 0 {
                            h.first = h.first.min(from);
                        }
                    }
                }
                k if LIBRARIES.contains(&k) => h.libraries.push((k, text(c.get(le(c, 8)? as usize..).unwrap_or(&[])))),
                _ => {}
            }
            at += len;
        }
        if at != end {
            return Err("its commands don't add up".into());
        }
        Ok(h)
    }

    /// Evi's library, when it's one of those the program loads
    pub fn evi(&self) -> Option<&str> {
        self.libraries.iter().map(|l| l.1.as_str()).find(|p| p.ends_with("/libevi.dylib"))
    }
}

/// The program with one more library to load, after all others: calls name their library by its place
/// in that list. The room for it is what the linker left free before the code.
pub fn with_library(b: &[u8], path: &str) -> Result<Vec<u8>> {
    let h = Head::read(b)?;
    if h.libraries.iter().any(|l| l.1 == path) {
        return Err("it loads that library already".into());
    }
    if path.is_empty() || path.contains('\0') {
        return Err("the library's path can't be used".into());
    }
    let len = (24 + path.len() + 1).next_multiple_of(8);
    if h.first == usize::MAX || h.end + len > h.first {
        return Err("there's no room for another library".into());
    }
    if part(b, h.end, len)?.iter().any(|x| *x != 0) {
        return Err("the room after its commands is in use".into());
    }
    let mut c = Vec::with_capacity(len);
    // Where the path starts, a time and two versions nobody compares
    for x in [WEAK, len as u32, 24, 2, 0, 0] {
        c.extend(x.to_le_bytes());
    }
    c.extend(path.as_bytes());
    c.resize(len, 0);
    let mut out = b.to_vec();
    out[h.end..h.end + len].copy_from_slice(&c);
    out[16..20].copy_from_slice(&(h.count + 1).to_le_bytes());
    out[20..24].copy_from_slice(&(h.size + len as u32).to_le_bytes());
    Ok(out)
}

pub const ADHOC: u32 = 0x2;
pub const RUNTIME: u32 = 0x1_0000;

/// What a program's signature says. Only read: that it's really from who it names is for `codesign`
#[derive(Debug)]
pub struct Signature {
    pub flags: u32,
    pub id: String,
    pub team: Option<String>,
    pub entitlements: plist::Dictionary,
    /// The same entitlements in the second form newer systems read
    pub der: bool,
    pub info: Option<[u8; 32]>,
    pub resources: Option<[u8; 32]>,
}

impl Signature {
    /// Reads it and compares every page of the program with it
    pub fn read(b: &[u8]) -> Result<Signature> {
        let (at, len) = Head::read(b)?.signature.ok_or("it isn't signed")?;
        let s = part(b, at, len)?;
        if be(s, 0)? != 0xfade_0cc0 {
            return Err("its signature is damaged".into());
        }
        let mut blobs = Vec::new();
        for i in 0..(be(s, 8)? as usize).min(64) {
            let from = be(s, 16 + 8 * i)? as usize;
            let len = be(s, from.checked_add(4).ok_or("its signature is damaged")?)? as usize;
            blobs.push((be(s, 12 + 8 * i)?, part(s, from, len)?));
        }
        let blob = |kind: u32| blobs.iter().find(|x| x.0 == kind).map(|x| x.1);
        let d = blob(0).ok_or("its signature lists no code")?;
        let (hashes, id, special, pages, limit) = (be(d, 16)? as usize, be(d, 20)? as usize, be(d, 24)? as usize, be(d, 28)? as usize, be(d, 32)? as usize);
        let kind = be(d, 36)?.to_be_bytes();
        if kind[0] != 32 || kind[1] != 2 || kind[3] > 16 {
            return Err("its signature is of a kind Evi doesn't read".into());
        }
        // (a longer program than 4 GB has its length elsewhere; Discord's has 0.4)
        if limit != at {
            return Err("its signature doesn't cover the whole program".into());
        }
        let page = 1usize << kind[3];
        if pages != limit.div_ceil(page) {
            return Err("its signature doesn't cover the whole program".into());
        }
        for (i, code) in b[..limit].chunks(page).enumerate() {
            let is: [u8; 32] = Sha256::digest(code).into();
            if part(d, hashes.saturating_add(32 * i), 32)? != is {
                return Err(format!("page {i} isn't what was signed"));
            }
        }
        // The other things it covers are counted backwards from the pages
        let extra = |slot: usize| -> Option<[u8; 32]> {
            let x: [u8; 32] = part(d, hashes.checked_sub(32 * slot)?, 32).ok()?.try_into().ok()?;
            (slot <= special && x != [0; 32]).then_some(x)
        };
        for (slot, kind) in [(2, 2), (5, 5), (7, 7)] {
            if let Some(x) = blob(kind) {
                if extra(slot) != Some(Sha256::digest(x).into()) {
                    return Err(format!("part {slot} of its signature isn't what was signed"));
                }
            }
        }
        let entitlements = match blob(5) {
            Some(x) => plist::from_bytes(x.get(8..).unwrap_or(&[])).map_err(|_| "its entitlements can't be read")?,
            None => plist::Dictionary::new(),
        };
        let team = match be(d, 8)? >= 0x2_0200 {
            true => Some(be(d, 48)? as usize).filter(|x| *x != 0),
            false => None,
        };
        Ok(Signature {
            flags: be(d, 12)?,
            id: text(d.get(id..).unwrap_or(&[])),
            team: team.map(|x| text(d.get(x..).unwrap_or(&[]))),
            entitlements,
            der: blob(7).is_some(),
            info: extra(1),
            resources: extra(3),
        })
    }
}
