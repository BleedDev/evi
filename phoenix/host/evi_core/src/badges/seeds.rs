//! Phoenix from 2.0.102203 on: every HTTP answer's JSON is read by one function.
//!
//! Before, each type had a small reader of its own, which badges.rs and history.rs hook. Now a
//! type has a table in read-only data, `{0, size, 8, decode}` (a serde "seed": `decode(slot, &mut
//! Deserializer)` reads one value into `slot`), and one function takes any answer's JSON with the
//! table of the type it holds: `fn(json, len, slot, table) -> error or null`. Evi hooks that one.
//!
//! How it's found, each step from what the code does:
//! - the closure Phoenix passes on, whose few instructions put the slot and the table where that
//!   function takes them and jump to it (`CLOSURE`), and that function's own start (`TEXT`);
//! - the one function that uses the closure's table: it waits for an answer and hands it on. Its
//!   callers (one per type) each load their type's table just before the call;
//! - what a table's `decode` reads: down its calls through small functions to the visitor that uses
//!   the text "struct UserProfile with " (or Badge, or Message; serde's message for too few fields).
//!
//! The hook compares the table's `decode` with those Evi changes something for, and every other
//! answer goes straight on: a jump, with nothing of Evi's on the stack (Phoenix's own panics, say,
//! pass as before). What Phoenix reads keeps none of the text: it frees the answer right after.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use crate::scan::Image;

/// `mov rax,r8; mov r8,[rcx]; mov r9,[rcx+8]; mov rcx,rdx; mov rdx,rax; jmp`: called with where the
/// slot and the table are, the JSON and its length
const CLOSURE: &str = "4c 89 c0 4c 8b 01 4c 8b 49 08 48 89 d1 48 89 c2 e9";
const JMP: usize = 16;
/// The one function, after it saved registers: `mov rdi,r9; mov rsi,r8; mov r8,rdx; mov rdx,rcx;
/// lea rcx,[rbp-x]; call` (text from the bytes), then `cmp dword [rbp-x],1`
const TEXT: &str = "4c 89 cf 4c 89 c6 49 89 d0 48 89 ca 48 8d 4d ?? e8 ?? ?? ?? ?? 83 7d ?? 01";
/// `mov rax,[rdi+0x18]; lea rdx,[rbp-x]; mov rcx,rsi`: the table's `decode`, with the slot
const DECODE: &str = "48 8b 47 18 48 8d 55 ?? 48 89 f1";
/// Calls between a `decode` and the visitor
const MAX_CALLS: usize = 10;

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
const KINDS: [(Kind, &[u8], usize); 3] =
    [(Kind::Profile, super::NEEDLE, 0x800), (Kind::Badges, super::BADGE_NEEDLE, 0x400), (Kind::Messages, crate::history::NEEDLE, 0x400)];
/// The most types read as one kind
const EACH: usize = 4;

pub struct Seeds {
    /// The function every answer's JSON goes through
    pub text: usize,
    /// Each `decode` that reads something Evi changes
    decoders: Vec<(Kind, usize)>,
}

impl Seeds {
    /// The `decode`s reading `kind`; a profile has only one
    pub fn of(&self, kind: Kind) -> Result<Vec<usize>, String> {
        let of: Vec<usize> = self.decoders.iter().filter(|d| d.0 == kind).map(|d| d.1).collect();
        let most = if kind == Kind::Profile { 1 } else { EACH };
        if of.is_empty() || of.len() > most {
            return Err(format!("{} types read as {kind:?}", of.len()));
        }
        Ok(of)
    }
}

/// All of the function starting at `f`: its code can be in parts, each with its own unwind info
fn whole(img: &Image, f: usize) -> Option<(usize, usize)> {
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

/// Whether the function at `f` is the one that reads any answer's JSON
fn is_text(img: &Image, f: usize) -> bool {
    let Some((start, end)) = whole(img, f).filter(|&(s, e)| img.contains(s) && e - s <= 0x100) else { return false };
    let code = unsafe { std::slice::from_raw_parts(start as *const u8, end - start) };
    let find = |pat: &str| -> Vec<usize> {
        let pat: Vec<Option<u8>> = pat.split(' ').map(|b| u8::from_str_radix(b, 16).ok()).collect();
        (0..code.len()).filter(|&i| code[i..].len() >= pat.len() && pat.iter().zip(&code[i..]).all(|(p, b)| p.is_none_or(|p| p == *b))).collect()
    };
    matches!((&find(TEXT)[..], &find(DECODE)[..]), (&[text], &[decode]) if text < 0x20 && decode > text)
}

/// A type's table at `t`, as its `decode`
fn decode_of(img: &Image, t: usize) -> Option<usize> {
    if t % 8 != 0 || img.rdata_left(t) < 32 {
        return None;
    }
    let [drop, size, align, decode] = unsafe { std::ptr::read(t as *const [usize; 4]) };
    (drop == 0 && size > 0 && size < 0x10000 && align == 8 && img.function_start(decode) == Some(decode)).then_some(decode)
}

/// Where the `lea reg,[rip+x]`s in [from, to) point
fn leas(img: &Image, from: usize, to: usize) -> impl Iterator<Item = usize> + '_ {
    let b = unsafe { std::slice::from_raw_parts(from as *const u8, to - from) };
    b.windows(7).enumerate().filter(|(_, w)| w[0] & 0xfb == 0x48 && w[1] == 0x8d && w[2] & 0xc7 == 0x05).map(move |(i, _)| img.rel32_target(from + i + 3))
}

/// The type a call at `site` waits for: the one table loaded just before it
fn table_before(img: &Image, site: usize) -> Option<usize> {
    let start = img.function_start(site)?;
    let mut found: Vec<usize> = leas(img, start.max(site - 0x40), site).filter_map(|t| decode_of(img, t)).collect();
    found.dedup();
    match found[..] {
        [d] => Some(d),
        _ => None,
    }
}

/// What a function on the way down does, read once
struct Step {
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
    let calls = img.calls_in(start, end).into_iter().collect::<HashSet<_>>().into_iter().filter(|&t| img.function_start(t) == Some(t)).collect();
    Some(Step { size: end - start, visits, calls })
}

/// Whether `decode` reads `kind`, looking through functions of up to `most` bytes
fn reads(img: &Image, decode: usize, kind: Kind, most: usize, steps: &mut HashMap<usize, Option<Step>>) -> bool {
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

type TextFn = unsafe extern "C" fn(*const u8, usize, *mut c_void, *const [usize; 4]) -> *mut c_void;
/// Phoenix's function, past Evi's hook; 0 until the hook is in
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
/// The `decode`s Evi changes something for, `EACH` for each of KINDS; 0 is none
static WANTED: [AtomicUsize; EACH * KINDS.len()] = [const { AtomicUsize::new(0) }; EACH * KINDS.len()];
static HOOKING: Mutex<()> = Mutex::new(());

/// Every HTTP answer comes through here, on whichever thread waits for it: all but the few in
/// WANTED go straight to Phoenix's function, with everything as it was
#[unsafe(naked)]
unsafe extern "C" fn text_entry(_json: *const u8, _len: usize, _slot: *mut c_void, _table: *const [usize; 4]) -> *mut c_void {
    core::arch::naked_asm!(
        "mov rax, [r9 + 0x18]",
        "lea r10, [rip + {wanted}]",
        "mov r11d, {n}",
        "2:",
        "cmp rax, [r10 + 8*r11 - 8]",
        "je 3f",
        "dec r11d",
        "jnz 2b",
        "jmp qword ptr [rip + {original}]",
        "3:",
        "jmp {hook}",
        wanted = sym WANTED,
        n = const EACH * KINDS.len(),
        original = sym ORIGINAL,
        hook = sym text_hook,
    )
}

unsafe extern "C" fn text_hook(json: *const u8, len: usize, slot: *mut c_void, table: *const [usize; 4]) -> *mut c_void {
    let original: TextFn = std::mem::transmute(ORIGINAL.load(Ordering::Acquire));
    let decode = (*table)[3];
    let kind = WANTED.iter().position(|w| w.load(Ordering::Relaxed) == decode).map(|i| KINDS[i / EACH].0);
    let (json, len) = super::instead(json, len, || match kind? {
        Kind::Profile => super::profile_text(json, len),
        Kind::Badges => super::directory_text(json, len),
        Kind::Messages => crate::history::loaded_text(json, len),
    });
    original(json, len, slot, table)
}

unsafe fn install_at(text: usize, kind: Kind, decoders: &[usize]) -> Result<(), String> {
    let _one = HOOKING.lock().unwrap_or_else(|e| e.into_inner());
    if ORIGINAL.load(Ordering::Acquire) == 0 {
        crate::hook::install_raw(ORIGINAL.as_ptr(), text, text_entry as *const () as usize)?;
    }
    let at = KINDS.iter().position(|k| k.0 == kind).unwrap_or(0) * EACH;
    for (w, &d) in WANTED[at..at + EACH].iter().zip(decoders) {
        w.store(d, Ordering::Release);
    }
    Ok(())
}

impl Seeds {
    /// Evi's part in reading `kind` from now on: the hook goes in with the first, once
    pub unsafe fn install(&self, kind: Kind) -> Result<(), String> {
        install_at(self.text, kind, &self.of(kind)?)
    }
}

pub fn find(img: &Image) -> Result<Seeds, String> {
    let closures: Vec<(usize, usize)> = img.find_text_hex(CLOSURE).into_iter().map(|c| (c, img.rel32_target(c + JMP + 1))).filter(|&(_, f)| is_text(img, f)).collect();
    let [(closure, text)] = closures[..] else { return Err(format!("{} functions reading any answer's JSON", closures.len())) };
    // The closure's table (what it holds is the slot and the type's table), and the one function
    // that hands it on
    let tables: Vec<usize> = img.find_qwords(closure as u64).into_iter().map(|q| q - 24).filter(|&t| unsafe { std::ptr::read(t as *const [usize; 3]) } == [0, 16, 8]).collect();
    let mut waits: Vec<usize> = img.find_leas(&tables).into_iter().filter_map(|at| img.function_start(at)).collect();
    waits.dedup();
    let [wait] = waits[..] else { return Err(format!("{} functions waiting for an answer", waits.len())) };
    let mut decoders: Vec<usize> = img.find_calls(wait).into_iter().filter_map(|site| table_before(img, site)).collect();
    decoders.sort_unstable();
    decoders.dedup();
    let mut steps = HashMap::new();
    let mut found = Vec::new();
    for (kind, _, most) in KINDS {
        found.extend(decoders.iter().filter(|&&d| reads(img, d, kind, most, &mut steps)).map(|&d| (kind, d)));
    }
    Ok(Seeds { text, decoders: found })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// What a made-up `decode` got, written where its slot says
    #[derive(Default)]
    struct Slot {
        /// Where the text was, and what it said
        at: (usize, usize),
        said: String,
    }
    type Decode = unsafe extern "C" fn(*mut Slot, *const (*const u8, usize)) -> *mut c_void;

    /// Phoenix's function, as far as Evi's hook sees it
    #[inline(never)]
    unsafe extern "C" fn text(json: *const u8, len: usize, slot: *mut c_void, table: *const [usize; 4]) -> *mut c_void {
        let decode: Decode = std::mem::transmute((*table)[3]);
        let de = (std::hint::black_box(json), len);
        std::hint::black_box(decode(slot.cast(), &de))
    }

    /// Different code in each, so they stay different functions
    macro_rules! decodes {
        ($($name:ident $n:literal),*) => {
            $(unsafe extern "C" fn $name(slot: *mut Slot, de: *const (*const u8, usize)) -> *mut c_void {
                let (p, n) = *de;
                let said = String::from_utf8(std::slice::from_raw_parts(p, n).to_vec()).unwrap();
                // Phoenix's error for what it can't read: whatever it is, it has to come back as it is
                if serde_json::from_str::<Value>(&said).is_err() {
                    return $n as *mut c_void;
                }
                *slot = Slot { at: (p as usize, n), said };
                std::ptr::null_mut()
            })*
        };
    }
    decodes!(other 0x10, profile 0x20, badge 0x30, badge_list 0x40, messages 0x50);

    /// Two answers in one read
    unsafe extern "C" fn nested(slot: *mut Slot, de: *const (*const u8, usize)) -> *mut c_void {
        let mut inner = Slot::default();
        let error = read_into(profile, &std::slice::from_raw_parts((*de).0, (*de).1), &mut inner);
        *slot = inner;
        error
    }

    fn read_into(decode: Decode, json: &[u8], slot: &mut Slot) -> *mut c_void {
        let table = [0, std::mem::size_of::<Slot>(), 8, decode as *const () as usize];
        let text: TextFn = std::hint::black_box(text);
        unsafe { text(json.as_ptr(), json.len(), (slot as *mut Slot).cast(), &table) }
    }

    fn read(decode: Decode, json: &[u8]) -> Result<Slot, usize> {
        let mut slot = Slot::default();
        let error = read_into(decode, json, &mut slot);
        if error.is_null() { Ok(slot) } else { Err(error as usize) }
    }

    #[test]
    fn one_hook_changes_only_what_evi_reads() {
        let user = "405352176098213888";
        // (as badges.rs's own tests set them: they run at the same time)
        let doc = json!({
            "badges": {"developer": {"name": "Evi Developer", "description": "", "icon": "https://x/d.png"}},
            "users": {user: ["developer"]}
        });
        let icons = HashMap::from([("https://x/d.png".to_string(), "data:image/png;base64,AA".to_string())]);
        *super::super::BY_USER.write().unwrap() = Some(super::super::build(&doc, &icons));
        *super::super::DOC.write().unwrap() = Some(super::super::tests::doc());
        super::super::ASKED.store(user.parse().unwrap(), Ordering::SeqCst);

        let someone = format!(r#"{{"user":{{"id":"{user}"}},"badges":[{{"id":"premium"}}]}}"#).into_bytes();
        let list = br#"{"badges":[{"badge_id":1}]}"#;
        let loaded = br#"[{"id":"1","channel_id":"82"}]"#;
        let as_it_is = |decode: Decode, json: &[u8]| {
            let slot = read(decode, json).unwrap();
            assert_eq!(slot.at, (json.as_ptr() as usize, json.len()), "the very same text");
            assert_eq!(slot.said.as_bytes(), json);
        };
        for json in [&someone[..], list, loaded] {
            as_it_is(profile, json);
        }

        unsafe { install_at(text as *const () as usize, Kind::Profile, &[profile as *const () as usize]) }.unwrap();
        let first = ORIGINAL.load(Ordering::SeqCst);
        assert_ne!(first, 0);
        // Only profiles so far
        as_it_is(badge_list, list);
        let ids = |slot: Slot, key: &str| serde_json::from_str::<Value>(&slot.said).unwrap()["badges"].as_array().unwrap().iter().map(|b| b[key].clone()).collect::<Vec<_>>();
        assert_eq!(ids(read(profile, &someone).unwrap(), "id"), [json!("evi-developer"), json!("premium")]);

        // The others use the same hook
        unsafe { install_at(text as *const () as usize, Kind::Badges, &[badge as *const () as usize, badge_list as *const () as usize]) }.unwrap();
        unsafe { install_at(text as *const () as usize, Kind::Messages, &[messages as *const () as usize]) }.unwrap();
        assert_eq!(ORIGINAL.load(Ordering::SeqCst), first);
        assert_eq!(ids(read(profile, &someone).unwrap(), "id").len(), 2);
        let numbers = ids(read(badge_list, list).unwrap(), "badge_id");
        assert!(numbers.len() > 1 && numbers.contains(&json!(1)), "{numbers:?}");
        as_it_is(badge, br#"{"badge_id":1}"#);
        as_it_is(messages, loaded);

        // Everything else, and what isn't what it should be: as it came
        for json in [&someone[..], list, loaded, b"null", br#"{"message":"Unknown User","code":10013}"#] {
            as_it_is(other, json);
        }
        for decode in [profile as Decode, badge, badge_list, messages] {
            as_it_is(decode, b"null");
            as_it_is(decode, br#"{"message":"Unknown User","code":10013}"#);
        }
        as_it_is(profile, br#"{"user":{"id":"1"},"badges":[]}"#);
        // Phoenix's own errors come back untouched
        for (decode, error) in [(other as Decode, 0x10), (profile, 0x20), (badge, 0x30), (badge_list, 0x40), (messages, 0x50)] {
            assert_eq!(read(decode, br#"{"user":{"id""#).err(), Some(error));
            assert_eq!(read(decode, b"").err(), Some(error));
        }

        // Inside another read, and from many threads at once
        assert_eq!(ids(read(nested, &someone).unwrap(), "id").len(), 2);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for _ in 0..500 {
                        as_it_is(other, &someone);
                        assert_eq!(ids(read(profile, &someone).unwrap(), "id").len(), 2);
                    }
                });
            }
        });
    }

    /// Phoenix's own function, in a Discord.exe that's only mapped: Evi's hook goes in and what it
    /// jumps back to still works
    #[test]
    #[ignore = "needs EVI_DISCORD: a Discord.exe from 2.0.102203 on; alone, as the hook goes in once"]
    fn phoenix_reads_through_the_hook() {
        use windows::{core::HSTRING, Win32::System::LibraryLoader::{LoadLibraryExW, DONT_RESOLVE_DLL_REFERENCES}};
        /// serde_json's Deserializer here: an empty Vec, then the text it reads
        unsafe extern "C" fn from_de(slot: *mut Slot, de: *const [usize; 5]) -> *mut c_void {
            let [_, _, _, at, len] = *de;
            messages(slot, &(at as *const u8, len))
        }
        let _env = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let scans = std::env::temp_dir().join(format!("evi-seeds-test-{}", std::process::id()));
        std::env::set_var("LOCALAPPDATA", &scans);
        let img = unsafe {
            let h = LoadLibraryExW(&HSTRING::from(std::env::var("EVI_DISCORD").unwrap()), None, DONT_RESOLVE_DLL_REFERENCES).unwrap();
            Image::at(h.0 as usize).unwrap()
        };
        let seeds = find(&img).unwrap();
        let text: TextFn = unsafe { std::mem::transmute(seeds.text) };
        let list = br#"[{"id":"1","channel_id":"82"}]"#;
        let read = |json: &[u8]| {
            let (mut slot, table) = (Slot::default(), [0, std::mem::size_of::<Slot>(), 8, from_de as *const () as usize]);
            let error = unsafe { text(json.as_ptr(), json.len(), (&raw mut slot).cast(), &table) };
            (slot, error as usize)
        };
        assert_eq!(read(list).0.at, (list.as_ptr() as usize, list.len()));
        for (kind, ..) in KINDS {
            unsafe { seeds.install(kind) }.unwrap();
        }
        assert_eq!(unsafe { *(seeds.text as *const u8) }, 0xe9, "hooked");
        // history.rs looks for it again once badges.rs has hooked it
        let again = find(&img).unwrap();
        assert_eq!((again.text, &again.decoders), (seeds.text, &seeds.decoders));
        assert_eq!(read(list).0.at, (list.as_ptr() as usize, list.len()), "another type's: as it came");
        assert_eq!(read(b"{").1, 0x50, "its error");
        // (as a profile, with a badge for them)
        *super::super::BY_USER.write().unwrap() = Some(HashMap::from([("405352176098213888".to_string(), vec![json!({"id": "evi-developer"})])]));
        unsafe { install_at(seeds.text, Kind::Profile, &[from_de as *const () as usize]) }.unwrap();
        let (slot, error) = read(br#"{"user":{"id":"405352176098213888"}}"#);
        assert_eq!(error, 0);
        assert_eq!(serde_json::from_str::<Value>(&slot.said).unwrap()["badges"][0]["id"], "evi-developer");
        let _ = std::fs::remove_dir_all(scans);
    }

    #[test]
    fn a_change_that_fails_leaves_the_text() {
        let json = b"{}";
        let same = (json.as_ptr(), json.len());
        assert_eq!(super::super::instead(same.0, same.1, || None), same);
        assert_eq!(super::super::instead(same.0, same.1, || panic!("as meant")), same);
    }

    #[test]
    fn a_kind_read_by_too_many_types_is_left_alone() {
        let seeds = |n: usize, kind| Seeds { text: 1, decoders: (1..=n).map(|d| (kind, d)).collect() };
        assert!(seeds(0, Kind::Profile).of(Kind::Profile).is_err());
        assert_eq!(seeds(1, Kind::Profile).of(Kind::Profile), Ok(vec![1]));
        assert!(seeds(2, Kind::Profile).of(Kind::Profile).is_err());
        assert_eq!(seeds(EACH, Kind::Messages).of(Kind::Messages).map(|l| l.len()), Ok(EACH));
        assert!(seeds(EACH + 1, Kind::Messages).of(Kind::Messages).is_err());
        assert!(seeds(1, Kind::Messages).of(Kind::Badges).is_err());
    }
}
