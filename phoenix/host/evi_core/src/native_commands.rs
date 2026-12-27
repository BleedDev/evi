//! The built-in command catalogue used by Phoenix's own composer: Phoenix owns
//! query, sorting, option fields and selection; plugins run asynchronously on submit.
//! Discovered dynamically via `scan.rs` + `scans.rs` (no hardcoded build RVAs).
use crate::{log, plugins::services, scan::Image};
use evi_plugin::extensions::commands::{Children, Command, Kind, Outcome, Parameter, Shape};
use std::{
    collections::{HashMap, HashSet},
    mem::size_of,
    panic::catch_unwind,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Mutex, OnceLock,
    },
};

const LIMIT: usize = 32;
const FIRST_ID: usize = 200;
const KEY: &str = "EVI_LOCAL_COMMAND_DESCRIPTION";
/// Pattern inside `classify` matching its slot-lookup / sentinel check.
#[cfg(windows)]
const CLASSIFY_PAT: &str = "49 83 ff ff 74 0a 48 8d 4c 24 ?? e8 ?? ?? ?? ?? 49 83 ff ff 0f 95";
/// On Linux that check goes straight into an argument (`cmp reg,-1; setne r9b`), which other functions
/// have too: the one meant is small and calls into SUBMIT_PATH
#[cfg(target_os = "linux")]
const CLASSIFY_PAT: &str = "48 83 ?? ff 41 0f 95 c1";
#[cfg(target_os = "linux")]
const SUBMIT_PATH: &[u8] = b"crates/client/src/ops/submit.rs";
/// `lea rcx, [rax-3]; cmp rcx, 4` confirming variant 3 jumps straight to cleanup on submit.
const SUBMIT_DISPATCH: &[u8] = &[0x48, 0x8d, 0x48, 0xfd, 0x48, 0x83, 0xf9, 0x04];

/// The composer's trigger finder, from its 3rd instruction: the word at the cursor that opens the
/// list of commands (or people, channels, emoji), -1 in `out[0]` when there's none.
#[cfg(windows)]
const TRIGGER_PAT: &str = "48 81 ec 88 00 00 00 48 89 ce 48 8d 7c 24 28 48 89 f9 e8 ?? ?? ?? ?? 48 8b 07 48 83 f8 ff 74 ?? 48 8b 4c 24 50 48 8d 54 24 58";
/// The same from its 4th; and where the function it asks comes from
#[cfg(target_os = "linux")]
const TRIGGER_PAT: &str = "48 89 fb 4c 8d 74 24 08 4c 89 f7 ff 15 ?? ?? ?? ?? 49 8b 06 48 83 f8 ff 74 ?? 48 8b 4c 24 30 48 8d 74 24 38 48 89 4e 28";
#[cfg(target_os = "linux")]
const TRIGGER_PATH: &[u8] = b"crates/markup/src/editor.rs";
/// What submit does with a classified line: 3 only cleans up, 4 empties the message box first
/// (what Phoenix does before its own commands run). Neither has a payload.
const LEAVE: usize = 3;
const EMPTY: usize = 4;

/// The end of the composer's own `text -> command` lookup: describe the matched row, name its
/// section, then store both with the rest of the text.
const RESOLVE_PAT: &str = "e8 ?? ?? ?? ?? 90 48 c7 44 24 28 00 00 00 00 48 c7 44 24 20 08 00 00 00 4c 8d 0d ?? ?? ?? ?? 48 8d 8d ?? ?? ?? ?? 48 89 ?? 49 89 ?? e8 ?? ?? ?? ??";
/// `mov byte ptr [rdi+0xb8], 0` in the same function.
const RESOLVE_STORE: &[u8] = &[0xc6, 0x87, 0xb8, 0, 0, 0, 0];
/// Words in a described command. After it: its section's name (3), a zero byte, the text after the name (2).
const DESC: usize = 0xa0 / size_of::<usize>();

type Descriptor = [usize; 11];
type Iter = [usize; 2];
type Collect = unsafe extern "C" fn(*mut usize, *mut Iter) -> *mut usize;
type Classify = unsafe extern "C" fn(*mut usize, *const u8, u64, *const u8, usize) -> *mut usize;
type Trigger = unsafe extern "C" fn(*mut usize, *const u8, usize, usize) -> *mut usize;
/// (out, state, channel, text after `/`, its length, two access arguments, two locale arguments)
type Resolve = unsafe extern "C" fn(*mut usize, usize, u64, *const u8, usize, usize, usize, usize, usize) -> *mut usize;
type Describe = unsafe extern "C" fn(*mut usize, usize, *const Descriptor, usize, usize) -> *mut usize;
type SectionName = unsafe extern "C" fn(*mut usize, usize, usize, usize, usize, usize) -> *mut usize;

/// What calls the function a hook is in front of
#[cfg(windows)]
type Original<F> = retour::GenericDetour<F>;
#[cfg(target_os = "linux")]
type Original<F> = F;

macro_rules! original {
    ($hook:ident($($arg:expr),*)) => {{
        let f = $hook.get().unwrap();
        #[cfg(windows)]
        let r = f.call($($arg),*);
        #[cfg(target_os = "linux")]
        let r = f($($arg),*);
        r
    }};
}

static COLLECT_HOOK: OnceLock<Original<Collect>> = OnceLock::new();
static CLASSIFY_HOOK: OnceLock<Original<Classify>> = OnceLock::new();
static TRIGGER_HOOK: OnceLock<Original<Trigger>> = OnceLock::new();
static RESOLVE_HOOK: OnceLock<Original<Resolve>> = OnceLock::new();
static RESOLVER: OnceLock<Resolver> = OnceLock::new();
static TABLE_INFO: OnceLock<(usize, usize)> = OnceLock::new();
static SUBMIT_RET: AtomicUsize = AtomicUsize::new(0);
#[cfg(test)]
static TEST_ORIGINAL: OnceLock<Classify> = OnceLock::new();
#[cfg(test)]
static TEST_RESOLVE: OnceLock<Resolve> = OnceLock::new();
static READY: AtomicBool = AtomicBool::new(false);
static SEEN: AtomicBool = AtomicBool::new(false);
static SHUT: AtomicBool = AtomicBool::new(false);
static EMPTIES: AtomicBool = AtomicBool::new(false);
static SLOTS: Mutex<Vec<services::LocalCommand>> = Mutex::new(Vec::new());

pub(crate) struct Found {
    pub(crate) table: usize,
    pub(crate) builtins: usize,
    pub(crate) collect: usize,
    pub(crate) classify: usize,
    pub(crate) submit_site: usize,
    /// Without it, the list of commands stays open over a finished one and Enter picks it again
    pub(crate) trigger: Option<usize>,
    pub(crate) empties: bool,
    /// Without it, commands still run; Phoenix just doesn't list their options
    resolver: Result<Resolver, String>,
}

/// Where Phoenix turns typed text into a command whose options it lists above the message box.
#[derive(Clone, Copy)]
pub(crate) struct Resolver {
    pub(crate) resolve: usize,
    describe: usize,
    section_name: usize,
    section_key: usize,
}

/// Whether submit's variant 4 is the step that empties the message box: its case is one call (the
/// composer, the window, the context) to a function that runs the composer's 4th callback, and then
/// where variant 3 goes.
#[cfg(windows)]
fn empties(img: &Image, submit_site: usize) -> bool {
    let Some((start, end)) = img.function_bounds(submit_site) else { return false };
    let body = unsafe { std::slice::from_raw_parts(start as *const u8, end - start) };
    let rel = |at: usize| body.get(at..at + 4).map(|b| (start + at + 4).wrapping_add_signed(i32::from_le_bytes(b.try_into().unwrap()) as isize));
    // lea rcx,[table]; movsxd rdx,[rcx+rdx*4]; add rdx,rcx
    let tables: Vec<usize> = (0..body.len().saturating_sub(14))
        .filter(|&i| body[i..i + 3] == [0x48, 0x8d, 0x0d] && body[i + 7..i + 14] == [0x48, 0x63, 0x14, 0x91, 0x48, 0x01, 0xca])
        .filter_map(|i| rel(i + 3))
        .collect();
    let [table] = tables[..] else { return false };
    if !img.contains(table) || !img.contains(table + 7) {
        return false;
    }
    let case = |i: usize| table.wrapping_add_signed(unsafe { std::ptr::read_unaligned((table + 4 * i) as *const i32) } as isize);
    let (leave, empty) = (case(0), case(1));
    if !(start..end).contains(&leave) || !(start..end).contains(&empty) {
        return false;
    }
    // mov rcx,r15; mov rdx,[rbp+?]; mov r8,rbx; call; nop; jmp
    let at = empty - start;
    let Some(i) = body[at..(at + 48).min(body.len())].windows(3).position(|w| w == [0x4c, 0x89, 0xf9]).map(|i| at + i) else { return false };
    let Some(code) = body.get(i..i + 24) else { return false };
    if code[3..6] != [0x48, 0x8b, 0x95] || code[10..14] != [0x49, 0x89, 0xd8, 0xe8] || code[18..20] != [0x90, 0xe9] || rel(i + 20) != Some(leave) {
        return false;
    }
    let Some((s, e)) = rel(i + 14).and_then(|f| img.function_bounds(f).filter(|b| b.0 == f)) else { return false };
    // mov rax,[rsp+0x38]: the callbacks are copied to rsp+0x20, this is the one at +0x18
    e - s <= 0x80 && unsafe { std::slice::from_raw_parts(s as *const u8, e - s) }.windows(5).any(|w| w == [0x48, 0x8b, 0x44, 0x24, 0x38])
}

/// The same in Linux's registers. The call goes through a pointer, and that function gives its arguments
/// on to the callback by jumping to it, once the stack is as it found it.
#[cfg(target_os = "linux")]
fn empties(img: &Image, submit_site: usize) -> bool {
    let Some((start, end)) = img.function_bounds(submit_site) else { return false };
    let body = unsafe { std::slice::from_raw_parts(start as *const u8, end - start) };
    // lea rcx,[table]; movsxd rdx,[rcx+rdx*4]; add rdx,rcx
    let tables: Vec<usize> = (0..body.len().saturating_sub(14))
        .filter(|&i| body[i..i + 3] == [0x48, 0x8d, 0x0d] && body[i + 7..i + 14] == [0x48, 0x63, 0x14, 0x91, 0x48, 0x01, 0xca])
        .map(|i| img.rel32_target(start + i + 3))
        .collect();
    let [table] = tables[..] else { return false };
    if !img.contains(table) || !img.contains(table + 7) {
        return false;
    }
    let case = |i: usize| table.wrapping_add_signed(unsafe { std::ptr::read_unaligned((table + 4 * i) as *const i32) } as isize);
    let (leave, empty) = (case(0), case(1));
    if !(start..end).contains(&leave) || !(start..end).contains(&empty) {
        return false;
    }
    // mov rdi,r15; mov rsi,[rsp+?]; mov rdx,[rsp+?]; call [slot]; jmp
    let at = empty - start;
    let Some(i) = body[at..(at + 48).min(body.len())].windows(3).position(|w| w == [0x4c, 0x89, 0xff]).map(|i| at + i) else { return false };
    let Some(code) = body.get(i..i + 24) else { return false };
    if code[3..7] != [0x48, 0x8b, 0x74, 0x24] || code[8..12] != [0x48, 0x8b, 0x54, 0x24] || code[13..15] != [0xff, 0x15] || code[19] != 0xe9 || img.rel32_target(start + i + 20) != leave {
        return false;
    }
    let [f] = img.calls_in(start + i + 13, start + i + 14)[..] else { return false };
    let Some((s, e)) = img.function_bounds(f).filter(|b| b.0 == f) else { return false };
    e - s <= 0x80 && jumps_to(unsafe { std::slice::from_raw_parts(s as *const u8, e - s) }) == Some(0x18)
}

/// Which callback this function goes on to: the callbacks are copied to the bottom of its stack
/// (`sub rsp,n; .. mov r12,rsp; mov rdi,r12; call`), and it ends with `add rsp,n; pop ..; jmp [rsp+d]`,
/// where that place has another distance.
#[cfg(target_os = "linux")]
fn jumps_to(code: &[u8]) -> Option<isize> {
    // How many registers are saved (`push`, 0x50) or restored (`pop`, 0x58) from `at`, and where it goes on
    let registers = |mut at: usize, op: u8| {
        let mut n = 0;
        loop {
            let long = usize::from(code.get(at) == Some(&0x41));
            if code.get(at + long)? & 0xf8 != op {
                return Some((n, at));
            }
            (n, at) = (n + 1, at + long + 1);
        }
    };
    let (saved, at) = registers(0, 0x50)?;
    let &[0x48, 0x83, 0xec, room] = code.get(at..at + 4)? else { return None };
    code.windows(6).position(|w| w == [0x49, 0x89, 0xe4, 0x4c, 0x89, 0xe7])?;
    let at = code.windows(4).position(|w| w == [0x48, 0x83, 0xc4, room])?;
    let (restored, at) = registers(at + 4, 0x58)?;
    match code.get(at..at + 4)? {
        &[0xff, 0x64, 0x24, d] if saved == restored => Some(d as i8 as isize + saved * 8 + room as isize),
        _ => None,
    }
}

fn find_trigger(img: &Image) -> Option<usize> {
    let found = crate::scans::get(
        img.id,
        "cmd:trigger1",
        |v| match v {
            [] => true,
            [f] => img.function_start(img.base + *f as usize) == Some(img.base + *f as usize),
            _ => false,
        },
        || {
            let fns: HashSet<usize> = img.find_text_hex(TRIGGER_PAT).into_iter().filter_map(|a| img.function_start(a).filter(|&f| a - f <= 8)).collect();
            #[cfg(target_os = "linux")]
            let fns: HashSet<usize> = {
                let editor = using(img, TRIGGER_PATH);
                // What it asks only adds an argument and goes on there, through a pointer
                let on = |f: usize| img.function_bounds(f).filter(|b| b.1 - b.0 <= 0x20).map_or(Vec::new(), |(s, e)| img.passes_in(s, e));
                fns.into_iter().filter(|&f| img.next_call(f, 0x20).is_some_and(|c| on(c).iter().any(|t| editor.contains(t)))).collect()
            };
            if fns.len() == 1 { fns.into_iter().map(|f| (f - img.base) as u64).collect() } else { Vec::new() }
        },
    );
    found.first().map(|&f| img.base + f as usize)
}

/// The functions that name this source file in a panic
#[cfg(target_os = "linux")]
fn using(img: &Image, path: &[u8]) -> HashSet<usize> {
    let locations: Vec<usize> = img.panic_locations(path).into_iter().map(|(at, _)| at).collect();
    if locations.is_empty() {
        return HashSet::new();
    }
    img.find_leas(&locations).into_iter().filter_map(|a| img.function_start(a)).collect()
}

/// Where the call at `site` returns to: `call f`, or `call [slot]`, a byte longer
fn returns_to(img: &Image, site: usize) -> Option<usize> {
    let b = unsafe { img.bytes_at(site, 6) }?;
    match b[..2] {
        [0xe8, _] => Some(site + 5),
        [0xff, 0x15] => Some(site + 6),
        _ => None,
    }
}

unsafe fn valid_row(img: &Image, addr: usize) -> Option<&'static [u8]> {
    if !img.contains(addr) || !img.contains(addr + size_of::<Descriptor>() - 1) {
        return None;
    }
    let row = std::ptr::read_unaligned(addr as *const Descriptor);
    if !(1..=32).contains(&row[3])
        || !img.contains(row[2])
        || !row[2].checked_add(row[3] - 1).is_some_and(|last| img.contains(last))
        || (row[10] >> 8) >= FIRST_ID
        || (row[10] & 0xff) > 1
    {
        return None;
    }
    let name = std::slice::from_raw_parts(row[2] as *const u8, row[3]);
    name.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-').then_some(name)
}

fn scan_table(img: &Image) -> Result<(usize, usize), String> {
    let stride = size_of::<Descriptor>();
    for ptr in img.find_bytes_anywhere(b"roll-dice") {
        for q in img.find_qwords(ptr as u64) {
            let Some(row_addr) = q.checked_sub(2 * size_of::<usize>()) else { continue };
            if unsafe { valid_row(img, row_addr) } != Some(b"roll-dice") {
                continue;
            }
            let mut start = row_addr;
            while let Some(prev) = start.checked_sub(stride) {
                if unsafe { valid_row(img, prev) }.is_some() {
                    start = prev;
                } else {
                    break;
                }
            }
            let mut count = 0usize;
            let (mut has_gif, mut has_shrug) = (false, false);
            while count < 64 {
                let Some(name) = (unsafe { valid_row(img, start + count * stride) }) else { break };
                has_gif |= name == b"gif";
                has_shrug |= name == b"shrug";
                count += 1;
            }
            if count >= 8 && has_gif && has_shrug {
                return Ok((start, count));
            }
        }
    }
    Err("built-in command table not found".into())
}

fn scan_all(img: &Image) -> Result<Found, String> {
    let (table, builtins) = scan_table(img)?;
    let tbl_fns: HashSet<usize> = img.find_leas(&[table]).into_iter().filter_map(|a| img.function_start(a)).collect();
    if tbl_fns.len() < 2 {
        return Err(format!("command table references not found ({})", tbl_fns.len()));
    }
    let mut callee_counts: HashMap<usize, usize> = HashMap::new();
    for &f in &tbl_fns {
        let Some((s, e)) = img.function_bounds(f) else { continue };
        for tgt in img.calls_in(s, e).into_iter().collect::<HashSet<_>>() {
            *callee_counts.entry(tgt).or_default() += 1;
        }
    }
    // The one nothing else calls: all their callers in one pass over the code (these functions call
    // some of Phoenix's most used ones, whose lists of callers were megabytes)
    let mut collect_cands: HashSet<usize> = callee_counts.into_iter().filter(|&(_, n)| n >= 2).map(|(f, _)| f).collect();
    if collect_cands.is_empty() {
        return Err("command collector not found".into());
    }
    for (site, f) in img.calls_to_any(&collect_cands) {
        if collect_cands.contains(&f) && !img.function_start(site).is_some_and(|cf| tbl_fns.contains(&cf)) {
            collect_cands.remove(&f);
        }
    }
    let collect_cands: Vec<usize> = collect_cands.into_iter().collect();
    let [collect] = collect_cands[..] else {
        return Err(format!("command collector ambiguous ({} candidates)", collect_cands.len()));
    };
    #[cfg_attr(windows, allow(unused_mut))]
    let mut classify_cands: Vec<usize> = img
        .find_text_hex(CLASSIFY_PAT)
        .into_iter()
        .filter_map(|a| img.function_start(a))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    #[cfg(target_os = "linux")]
    {
        let submit = using(img, SUBMIT_PATH);
        classify_cands.retain(|&f| img.function_bounds(f).is_some_and(|(s, e)| e - s <= 0x80 && img.calls_in(s, e).iter().any(|c| submit.contains(c))));
    }
    let [classify] = classify_cands[..] else {
        return Err(format!("command classifier ambiguous ({} candidates)", classify_cands.len()));
    };
    let submit_cands: Vec<usize> = img
        .find_calls(classify)
        .into_iter()
        .filter(|&site| {
            let Some((s, e)) = img.function_bounds(site) else { return false };
            let body = unsafe { std::slice::from_raw_parts(s as *const u8, e - s) };
            body.windows(SUBMIT_DISPATCH.len()).any(|w| w == SUBMIT_DISPATCH)
        })
        .collect();
    let [submit_site] = submit_cands[..] else {
        return Err(format!("command submit call site ambiguous ({} candidates)", submit_cands.len()));
    };
    Ok(Found { table, builtins, collect, classify, submit_site, trigger: None, empties: false, resolver: Err("not looked for".into()) })
}

pub(crate) fn find(img: &Image) -> Result<Found, String> {
    let mut err = String::new();
    let base = img.base;
    let vals = crate::scans::get(
        img.id,
        "cmd:cat1",
        |v| {
            // (this version looked, and they aren't there)
            if v.is_empty() {
                return true;
            }
            if v.len() != 5 {
                return false;
            }
            let (table, builtins, collect, classify, submit) = (
                base + v[0] as usize,
                v[1] as usize,
                base + v[2] as usize,
                base + v[3] as usize,
                base + v[4] as usize,
            );
            builtins >= 8
                && builtins < 64
                && img.function_start(collect) == Some(collect)
                && img.function_start(classify) == Some(classify)
                && returns_to(img, submit).is_some()
                && img.calls_in(submit, submit + 6).first() == Some(&classify)
                && (0..builtins).all(|i| unsafe { valid_row(img, table + i * size_of::<Descriptor>()) }.is_some())
        },
        || match scan_all(img) {
            Ok(f) => vec![
                (f.table - base) as u64,
                f.builtins as u64,
                (f.collect - base) as u64,
                (f.classify - base) as u64,
                (f.submit_site - base) as u64,
            ],
            Err(e) => {
                err = e;
                Vec::new()
            }
        },
    );
    if vals.len() != 5 {
        return Err(if err.is_empty() { "native commands not found".into() } else { err });
    }
    Ok(Found {
        table: base + vals[0] as usize,
        builtins: vals[1] as usize,
        collect: base + vals[2] as usize,
        classify: base + vals[3] as usize,
        submit_site: base + vals[4] as usize,
        trigger: find_trigger(img),
        empties: empties(img, base + vals[4] as usize),
        // (Looked for here, so that it's kept or searched for along with the rest)
        resolver: find_resolver(img, base + vals[0] as usize),
    })
}

#[cfg(target_os = "linux")]
static OFF: AtomicBool = AtomicBool::new(false);

/// Whether plugins' commands are in Phoenix's list, or will be: the plugins start before the hooks go in
#[cfg(target_os = "linux")]
pub(crate) fn available() -> bool {
    !OFF.load(Ordering::Acquire)
}

#[cfg(target_os = "linux")]
pub(crate) fn is_off() {
    OFF.store(true, Ordering::Release);
}

/// The places used at `site`, when it's the code of `RESOLVE_PAT` inside `resolve`.
fn resolver_at(img: &Image, resolve: usize, site: usize) -> Option<Resolver> {
    const LEN: usize = 49;
    if img.function_start(site) != Some(resolve) || !img.contains(site) || !img.contains(site + LEN - 1) {
        return None;
    }
    let code = unsafe { std::slice::from_raw_parts(site as *const u8, LEN) };
    // call describe; lea r9, [section_key]; call section_name
    if code[0] != 0xe8 || code[24..27] != [0x4c, 0x8d, 0x0d] || code[44] != 0xe8 {
        return None;
    }
    let (describe, section_key, section_name) = (img.rel32_target(site + 1), img.rel32_target(site + 27), img.rel32_target(site + 45));
    let starts = |f: usize| img.function_start(f) == Some(f);
    (starts(describe) && starts(section_name) && img.contains(section_key)).then_some(Resolver { resolve, describe, section_name, section_key })
}

pub(crate) fn find_resolver(img: &Image, table: usize) -> Result<Resolver, String> {
    let base = img.base;
    let mut found = 0;
    let vals = crate::scans::get(
        img.id,
        "cmd:resolve1",
        |v| match v {
            // (this version looked, and it isn't there)
            [] => true,
            [resolve, site] => resolver_at(img, base + *resolve as usize, base + *site as usize).is_some(),
            _ => false,
        },
        || {
            let sites: Vec<(usize, usize)> = img
                .find_text_hex(RESOLVE_PAT)
                .into_iter()
                .filter_map(|site| {
                    let (start, end) = img.function_bounds(site)?;
                    let body = unsafe { std::slice::from_raw_parts(start as *const u8, end - start) };
                    (body.windows(RESOLVE_STORE.len()).any(|w| w == RESOLVE_STORE)
                        && img.find_lea_in(table, start, end).is_some()
                        && resolver_at(img, start, site).is_some())
                    .then_some((start, site))
                })
                .collect();
            found = sites.len();
            match sites[..] {
                [(start, site)] => vec![(start - base) as u64, (site - base) as u64],
                _ => Vec::new(),
            }
        },
    );
    let [resolve, site] = vals[..] else { return Err(format!("command option lookup not found ({found} candidates)")) };
    resolver_at(img, base + resolve as usize, base + site as usize).ok_or_else(|| "command option lookup changed".into())
}

fn is_live(c: &services::LocalCommand) -> bool {
    c.current() || (cfg!(test) && c.plugin == "test")
}

fn strip_snowflake(raw: &str, prefixes: &[&str]) -> Option<String> {
    if !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit()) {
        return Some(raw.into());
    }
    let body = raw.strip_suffix('>')?;
    for prefix in prefixes {
        if let Some(id) = body.strip_prefix(prefix) {
            if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) {
                return Some(id.into());
            }
        }
    }
    None
}

/// The choice `fits` accepts, as written if there's one (`A` and `a` can both be choices), else in
/// any case. The longest: one can start with another.
fn choice(param: &Parameter, fits: impl Fn(&str, fn(&str, &str) -> bool) -> bool) -> Option<&str> {
    let exact: fn(&str, &str) -> bool = |a, b| a == b;
    let any_case: fn(&str, &str) -> bool = |a, b| a.eq_ignore_ascii_case(b);
    [exact, any_case].into_iter().find_map(|same| {
        param.choices.iter().map(|(name, _)| name.as_str()).filter(|name| !name.is_empty() && fits(name, same)).max_by_key(|name| name.len())
    })
}

fn normalize_value(param: &Parameter, value: &str) -> String {
    if let Some(name) = choice(param, |name, same| same(name, value)) {
        return name.into();
    }
    match &param.kind {
        Kind::User => strip_snowflake(value, &["<@!", "<@"]).unwrap_or_else(|| value.into()),
        Kind::Role => strip_snowflake(value, &["<@&"]).unwrap_or_else(|| value.into()),
        Kind::Mentionable => strip_snowflake(value, &["<@&", "<@!", "<@"]).unwrap_or_else(|| value.into()),
        Kind::Channel(types) => {
            if value.contains(':') {
                return value.into();
            }
            if let Some(id) = strip_snowflake(value, &["<#"]) {
                let kind = types.first().copied().unwrap_or(0);
                return format!("{id}:{kind}");
            }
            value.into()
        }
        // Phoenix's own list fills in "True" and "False"
        Kind::Boolean => value.to_ascii_lowercase(),
        _ => value.into(),
    }
}

/// The first word of `text`, and what's after it
fn word(text: &str) -> Option<(&str, &str)> {
    let text = text.trim_start();
    (!text.is_empty()).then(|| text.split_at(text.find(char::is_whitespace).unwrap_or(text.len())))
}

/// `name:value` or `name=value`, when that's one of the options
fn named<'a, 'b>(params: &'a [Parameter], word: &'b str) -> Option<(&'a Parameter, &'b str)> {
    let (key, value) = word.split_once([':', '='])?;
    Some((params.iter().find(|p| p.name == key)?, value))
}

/// One option's value at the start of `text`, and what's after it. Quotes keep words together, a
/// choice is its whole name, and `rest` is for text that goes on until the next named option.
fn value<'a>(params: &[Parameter], param: &Parameter, text: &'a str, rest: bool) -> Option<(&'a str, &'a str)> {
    let text = text.trim_start();
    let ends = |after: &str| after.is_empty() || after.starts_with(char::is_whitespace);
    if let Some((quoted, after)) = text.strip_prefix('"').and_then(|t| t.split_once('"')).filter(|(_, after)| ends(after)) {
        return Some((quoted, after));
    }
    // (`get`: a choice's length can end inside one of the text's letters)
    let starts = |name: &str, same: fn(&str, &str) -> bool| text.get(..name.len()).is_some_and(|t| same(t, name)) && ends(&text[name.len()..]);
    if let Some(name) = choice(param, starts) {
        return Some(text.split_at(name.len()));
    }
    let (first, mut after) = word(text)?;
    if rest && param.choices.is_empty() && matches!(param.kind, Kind::Text { .. }) {
        while let Some((_, left)) = word(after).filter(|(next, _)| named(params, next).is_none()) {
            after = left;
        }
        let taken = &text[..text.len() - after.len()];
        return Some((taken.trim_end(), after));
    }
    Some((first, after))
}

fn arguments(command: &Command, text: &str) -> Option<String> {
    if text.len() > 2048 || text.contains(['\r', '\n']) {
        return None;
    }
    if command.shape == Shape::Raw {
        return Some(text.strip_prefix("input:").map(|t| t.strip_prefix(' ').unwrap_or(t)).unwrap_or(text).into());
    }
    if services::valid_arguments(command, text) {
        return Some(text.into());
    }
    let mut fields = Vec::new();
    let mut left = text;
    let params: &[Parameter] = match &command.shape {
        Shape::Options(params) => params,
        Shape::Branches(branches) => {
            let (branch_name, after) = word(text.strip_prefix("input:").unwrap_or(text))?;
            left = after;
            let branch = branches.iter().find(|b| b.name == branch_name)?;
            fields.push(branch_name.to_string());
            match &branch.children {
                Children::Options(params) => params,
                Children::Group(group) => {
                    let (sub_name, after) = word(left)?;
                    left = after;
                    let sub = group.iter().find(|s| s.name == sub_name)?;
                    fields.push(sub_name.to_string());
                    &sub.options
                }
                _ => return None,
            }
        }
        _ => return None,
    };
    let mut positional = 0usize;
    while let Some((next, _)) = word(left) {
        let (param, from, rest) = match named(params, next) {
            Some((param, given)) => (param, &left.trim_start()[next.len() - given.len()..], true),
            None => (params.get(positional)?, left, positional + 1 == params.len()),
        };
        positional += 1;
        let (given, after) = value(params, param, from, rest)?;
        left = after;
        let normalized = normalize_value(param, given);
        let plain = !normalized.is_empty() && !normalized.contains(char::is_whitespace) && !normalized.starts_with('"');
        fields.push(format!("{}={}", param.name, if plain { normalized } else { serde_json::to_string(&normalized).ok()? }));
    }
    let text = fields.join(" ");
    services::valid_arguments(command, &text).then_some(text)
}

/// The plugins' commands Phoenix gets: not those named like one of its own or like an earlier one,
/// in any case, as typed names are looked up in any case.
fn offered<'a>(native: &[Descriptor], commands: &'a [services::LocalCommand]) -> Vec<&'a services::LocalCommand> {
    let mut names: HashSet<Vec<u8>> = native.iter().map(|i| unsafe { std::slice::from_raw_parts(i[2] as *const u8, i[3]) }.to_ascii_lowercase()).collect();
    commands.iter().filter(|c| names.insert(c.command.name.to_ascii_lowercase().into_bytes())).collect()
}

fn reserve(c: &services::LocalCommand) -> Option<usize> {
    let mut slots = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(index) = slots.iter().position(|old| old.command.name.eq_ignore_ascii_case(&c.command.name)) {
        if is_live(&slots[index]) && slots[index].plugin != c.plugin {
            return None;
        }
        slots[index] = c.clone();
        return Some(FIRST_ID + index);
    }
    if let Some(index) = slots.iter().position(|old| !is_live(old)) {
        slots[index] = c.clone();
        return Some(FIRST_ID + index);
    }
    if slots.len() == LIMIT {
        return None;
    }
    slots.push(c.clone());
    Some(FIRST_ID + slots.len() - 1)
}

/// Typed text without its `/`: the command's name, and the rest with the space before it
fn split_name(text: &str) -> (&str, &str) {
    text.split_at(text.find(char::is_whitespace).unwrap_or(text.len()))
}

fn local(line: &str) -> Option<(services::LocalCommand, &str)> {
    let (name, tail) = split_name(line.strip_prefix('/')?);
    // Only the space that ends the name: a line break after it is refused by `arguments`, and text
    // taken as it is keeps its own spaces
    let tail = tail.strip_prefix(' ').unwrap_or(tail);
    let slots = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    slots.iter().find(|s| s.command.name.eq_ignore_ascii_case(name) && is_live(s)).cloned().map(|c| (c, tail))
}

/// Whether the word being typed opens a list of its own (people, channels, emoji), by Phoenix's rule:
/// back from the cursor to a space or `(`; `:` needs two more characters and no second `:`
fn opens_a_list(before: &str) -> bool {
    let word = before.rsplit(|c: char| c.is_whitespace() || c == '(').next().unwrap_or("");
    word.starts_with(['@', '#']) || word.strip_prefix(':').is_some_and(|name| name.len() >= 2 && !name.contains(':'))
}

/// Whether `line` is one of the plugins' commands with all it needs, so Enter should run it. The
/// name alone isn't: another command can start with it.
fn finished(line: &str, cursor: usize) -> bool {
    let Some(before) = line.get(..cursor.min(line.len())) else { return false };
    let Some((selected, tail)) = local(line) else { return false };
    before.len() > selected.command.name.len() + 1 && !opens_a_list(before) && arguments(&selected.command, tail).is_some()
}

/// Whether Phoenix's list shows this command's options now, which it leaves to Enter by itself: with
/// no word begun it runs the command, and Tab picks an option. A word that begins an option's name
/// picks that option.
fn lists_options(line: &str, cursor: usize) -> bool {
    let Some(before) = line.get(..cursor.min(line.len())) else { return false };
    let Some((selected, _)) = local(line) else { return false };
    let Shape::Options(params) = &selected.command.shape else { return false };
    let mut words = before.split(char::is_whitespace);
    let word = words.next_back().unwrap_or("");
    if params.is_empty() || word.starts_with('/') {
        return false;
    }
    if word.is_empty() {
        return true;
    }
    // Only names are given so far: what isn't one is a value, and could be this word's too
    let given: Option<Vec<&str>> = words.skip(1).filter(|w| !w.is_empty()).map(|w| named(params, w).map(|(p, _)| p.name.as_str())).collect();
    let Some(given) = given else { return false };
    if !params.iter().any(|p| p.name.starts_with(word) && !given.contains(&p.name.as_str())) {
        return false;
    }
    // It could also be the next option's value. A whole choice is. Free text could still become a name:
    // the option can be picked, and with a space after the word Enter runs the command.
    let free = params.get(given.len()).is_none_or(|p| p.choices.is_empty() && matches!(p.kind, Kind::Text { .. }));
    free || !finished(line, cursor)
}

unsafe extern "C" fn trigger(out: *mut usize, text: *const u8, len: usize, cursor: usize) -> *mut usize {
    if (2..=4096).contains(&len) && !text.is_null() && *text == b'/' {
        let options = RESOLVER.get().is_some();
        if std::str::from_utf8(std::slice::from_raw_parts(text, len)).is_ok_and(|line| finished(line, cursor) && !(options && lists_options(line, cursor))) {
            if !SHUT.swap(true, Ordering::Relaxed) {
                log("commands: a finished plugin command closes the list");
            }
            out.write(usize::MAX);
            return out;
        }
    }
    original!(TRIGGER_HOOK(out, text, len, cursor))
}

/// A message in that channel that only you can see, as Discord's own commands answer: Phoenix is given
/// it as an event and draws it itself. Gone once the channel is loaded again.
pub(crate) fn only_you(channel: u64, text: &str) -> Result<(), String> {
    let me = crate::discord::me().ok_or("no account yet")?;
    let message = answer(channel, crate::discord::guild_of(&channel.to_string()).as_deref(), text, crate::tabs::store::now_ms() as u64).ok_or("nothing to say")?;
    crate::inject::dispatch_to(&me, "MESSAGE_CREATE", &message.to_string())
}

/// As Discord's `sendBotMessage` makes one: from Clyde, with an id by the time
fn answer(channel: u64, guild: Option<&str>, text: &str, now_ms: u64) -> Option<serde_json::Value> {
    /// Two in the same millisecond are two messages
    static NTH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    const DISCORD_EPOCH: u64 = 1_420_070_400_000;
    const EPHEMERAL: u32 = 1 << 6;
    let text: String = text.trim().chars().take(2000).collect();
    if channel == 0 || text.is_empty() {
        return None;
    }
    let id = now_ms.checked_sub(DISCORD_EPOCH)? << 22 | NTH.fetch_add(1, Ordering::Relaxed) & 0xfff;
    let mut message = serde_json::json!({
        "id": id.to_string(), "channel_id": channel.to_string(), "type": 0, "flags": EPHEMERAL, "content": text,
        "author": { "id": "1", "username": "Clyde", "global_name": null, "discriminator": "0000", "avatar": null, "bot": true },
        "timestamp": crate::badges::iso(now_ms), "edited_timestamp": null, "tts": false, "pinned": false,
        "mention_everyone": false, "mentions": [], "mention_roles": [], "attachments": [], "embeds": [], "components": [],
    });
    if let Some(guild) = guild {
        message["guild_id"] = guild.into();
    }
    Some(message)
}

fn apply_outcome(selected: &services::LocalCommand, channel: u64, result: Result<Outcome, String>) {
    match result {
        Ok(Outcome::Reply(msg)) => {
            let Err(why) = only_you(channel, &msg) else { return };
            log(&format!("commands: /{}'s answer isn't in the chat: {why}", selected.command.name));
            crate::notices::plugin(
                &selected.plugin,
                &format!("/{}", selected.command.name),
                &msg.chars().take(500).collect::<String>(),
                "info",
                false,
            );
        }
        Ok(Outcome::Draft(msg)) => {
            // (Evi can't write in the message box itself)
            crate::notices::plugin(
                &selected.plugin,
                &format!("/{}", selected.command.name),
                &msg.chars().take(500).collect::<String>(),
                "info",
                false,
            );
        }
        Ok(Outcome::View { title, root }) => {
            if let Err(err) = crate::ui::dialogs::open_view(&selected.plugin, title, root) {
                crate::notices::plugin(
                    &selected.plugin,
                    &format!("/{}", selected.command.name),
                    &err.chars().take(500).collect::<String>(),
                    "failure",
                    false,
                );
            }
        }
        Ok(Outcome::Silent) => {}
        Ok(other) => {
            log(&format!("commands: /{} returned unhandled outcome: {other:?}", selected.command.name));
        }
        Err(msg) => {
            crate::notices::plugin(
                &selected.plugin,
                &format!("/{}", selected.command.name),
                &msg.chars().take(500).collect::<String>(),
                "failure",
                false,
            );
        }
    }
}

/// Whether the command runs now: if not, what was typed should stay
fn dispatch(selected: services::LocalCommand, channel: u64, text: &str) -> bool {
    if !is_live(&selected) {
        return false;
    }
    let cmd = &selected.command;
    let Some(args) = arguments(cmd, text) else {
        crate::notices::plugin(&selected.plugin, "Check the command arguments", &cmd.description, "failure", false);
        return false;
    };
    let Some(account) = crate::discord::confirmed() else {
        crate::notices::plugin(&selected.plugin, &format!("/{}", cmd.name), "Account not ready yet", "failure", false);
        return false;
    };
    log(&format!("commands: /{} runs", cmd.name));
    std::thread::Builder::new().name("evi-command".into()).spawn(move || {
        let result = services::run_local(&selected, &args, &channel.to_string(), account);
        if let Err(msg) = &result {
            log(&format!("commands: /{} didn't run: {msg}", selected.command.name));
        }
        if !selected.current() {
            return;
        }
        apply_outcome(&selected, channel, result);
    })
    .is_ok()
}

unsafe extern "C" fn classify_passthrough(
    out: *mut usize,
    client: *const u8,
    channel: u64,
    data: *const u8,
    len: usize,
) -> *mut usize {
    #[cfg(test)]
    if let Some(&orig) = TEST_ORIGINAL.get() {
        return orig(out, client, channel, data, len);
    }
    original!(CLASSIFY_HOOK(out, client, channel, data, len))
}

fn after(runs: bool, empties: bool) -> usize {
    if runs && empties { EMPTY } else { LEAVE }
}

unsafe extern "C" fn classify_submit(
    out: *mut usize,
    client: *const u8,
    channel: u64,
    data: *const u8,
    len: usize,
) -> *mut usize {
    let handled = catch_unwind(|| {
        if (READY.load(Ordering::Acquire) || cfg!(test)) && len > 1 && len <= isize::MAX as usize && !data.is_null() && *data == b'/' {
            if let Ok(line) = std::str::from_utf8(std::slice::from_raw_parts(data, len)) {
                if let Some((selected, tail)) = local(line) {
                    let runs = dispatch(selected, channel, tail);
                    out.write(after(runs, EMPTIES.load(Ordering::Acquire)));
                    return true;
                }
            }
        }
        false
    })
    .unwrap_or(false);
    if handled {
        return out;
    }
    classify_passthrough(out, client, channel, data, len)
}

/// Only intercept calls returning to the verified message-submit call site (`SUBMIT_RET`);
/// other callers (such as composer preview checks) pass straight through.
#[unsafe(naked)]
unsafe extern "C" fn classify_entry(
    _out: *mut usize,
    _client: *const u8,
    _channel: u64,
    _data: *const u8,
    _len: usize,
) -> *mut usize {
    core::arch::naked_asm!(
        "mov rax, [rsp]",
        "cmp rax, [rip + {ret}]",
        "je {submit}",
        "jmp {pass}",
        ret = sym SUBMIT_RET,
        submit = sym classify_submit,
        pass = sym classify_passthrough,
    );
}

fn fields(name: &str, description: &str, flags: usize) -> Descriptor {
    [0, 0, 0, 0, name.as_ptr() as usize, name.len(), KEY.as_ptr() as usize, KEY.len(), description.as_ptr() as usize, description.len(), flags]
}

struct Rows {
    rows: Vec<Descriptor>,
    _said: Vec<String>,
}

impl std::ops::Deref for Rows {
    type Target = [Descriptor];
    fn deref(&self) -> &[Descriptor] {
        &self.rows
    }
}

/// An option's description, with the choices it has: Phoenix doesn't list those itself
fn described(param: &Parameter) -> String {
    let names: Vec<&str> = param.choices.iter().map(|(name, _)| name.as_str()).collect();
    match (names.is_empty(), param.description.trim_end()) {
        (true, _) => param.description.clone(),
        (_, "") => format!("({})", names.join(" | ")),
        (_, text) => format!("{text} ({})", names.join(" | ")),
    }
}

/// Encodes a command's options into Phoenix's built-in `Descriptor` rows.
///
/// Build-independent (`cmd:cat1`): `row[10] >> 32` carries the Discord application command
/// option type (`3..=11`) verbatim to `CommandOption+0x122`, `row[3]` encodes string `max_length`
/// as `(max << 32) | 1`, and `row[0..3]` carries `[1, min.to_bits(), max.to_bits()]` for
/// `Integer` / `Number` bounds.
///
/// Phoenix's own lists of choices and subcommands aren't used (`choices_from_preset`, the options
/// nested at `CommandOption+0x68`: their allocations aren't verified). Those are typed instead:
/// a choice by its name, subcommands as one line of input. `arguments` checks both.
///
/// The rows point into `command` and into the descriptions they come with.
fn options(command: &Command) -> Option<Rows> {
    let Shape::Options(parameters) = &command.shape else {
        return Some(Rows { rows: vec![fields("input", &command.description, 3 << 32)], _said: Vec::new() });
    };
    let said: Vec<String> = parameters.iter().map(described).collect();
    let rows = parameters
        .iter()
        .zip(&said)
        .map(|(param, said)| {
            let kind: usize = match param.kind {
                _ if !param.choices.is_empty() => 3,
                Kind::Text { .. } => 3,
                Kind::Integer { .. } => 4,
                Kind::Boolean => 5,
                Kind::User => 6,
                Kind::Channel(_) => 7,
                Kind::Role => 8,
                Kind::Mentionable => 9,
                Kind::Number { .. } => 10,
                Kind::Attachment => 11,
                _ => return None,
            };
            let mut row = fields(&param.name, said, (kind << 32) | if param.required { 0x101 } else { 0 });
            match param.kind {
                _ if !param.choices.is_empty() => {}
                Kind::Text { max: Some(max), .. } if max > 0 => {
                    row[3] = ((max as usize) << 32) | 1;
                }
                Kind::Integer { min: Some(lo), max: Some(hi) }
                    if lo <= hi && lo.unsigned_abs().max(hi.unsigned_abs()) <= 1 << 53 =>
                {
                    row[0] = 1;
                    row[1] = (lo as f64).to_bits() as usize;
                    row[2] = (hi as f64).to_bits() as usize;
                }
                Kind::Number { min: Some(lo), max: Some(hi) }
                    if lo.is_finite() && hi.is_finite() && lo <= hi =>
                {
                    row[0] = 1;
                    row[1] = lo.to_bits() as usize;
                    row[2] = hi.to_bits() as usize;
                }
                _ => {}
            }
            Some(row)
        })
        .collect::<Option<_>>()?;
    Some(Rows { rows, _said: said })
}

fn descriptor(command: &Command, id: usize, options: &[Descriptor]) -> Descriptor {
    [0, 0, command.name.as_ptr() as usize, command.name.len(), KEY.as_ptr() as usize, KEY.len(), command.description.as_ptr() as usize, command.description.len(), options.as_ptr() as usize, options.len(), (id << 8) | 1]
}

unsafe extern "C" fn collect(out: *mut usize, iter: *mut Iter) -> *mut usize {
    let Some(&(start, builtins)) = TABLE_INFO.get() else { return original!(COLLECT_HOOK(out, iter)) };
    let end = start + builtins * size_of::<Descriptor>();
    if iter.is_null() || (*iter)[0] != start || (*iter)[1] != end {
        return original!(COLLECT_HOOK(out, iter));
    }
    let built = catch_unwind(|| {
        let commands = services::local_commands()?;
        if commands.is_empty() {
            return None;
        }
        let native = std::slice::from_raw_parts(start as *const Descriptor, builtins);
        let mut entries = native.to_vec();
        let mut args = Vec::new();
        for c in offered(native, &commands) {
            let Some(params) = options(&c.command) else { continue };
            let Some(id) = reserve(c) else { continue };
            entries.push(descriptor(&c.command, id, &params));
            args.push(params);
        }
        if !args.is_empty() && !SEEN.swap(true, Ordering::Relaxed) {
            log(&format!("commands: Phoenix built {} plugin commands", args.len()));
        }
        Some((commands, entries, args))
    })
    .ok()
    .flatten();
    let Some((_commands, entries, _args)) = built else { return original!(COLLECT_HOOK(out, iter)) };
    let first = entries.as_ptr() as usize;
    iter.write([first, first + entries.len() * size_of::<Descriptor>()]);
    let result = original!(COLLECT_HOOK(out, iter));
    iter.write([end, end]);
    result
}

/// Whether all of it is there and the hooks could go in (probe)
#[cfg(target_os = "linux")]
pub(crate) fn check(img: &Image) -> Result<(), String> {
    let f = find(img)?;
    let at = |a: usize| a - img.base;
    log(&format!(
        "commands: table {:#x} ({}), collect {:#x}, classify {:#x}, submit {:#x}, trigger {}, empties {}",
        at(f.table), f.builtins, at(f.collect), at(f.classify), at(f.submit_site), f.trigger.map_or("none".into(), |t| format!("{:#x}", at(t))), f.empties
    ));
    for f in [Some(f.collect), Some(f.classify), f.trigger].into_iter().flatten() {
        img.only_pointer(f)?;
    }
    if f.trigger.is_some() && f.empties { Ok(()) } else { Err(format!("list closes: {}, message box empties: {}", f.trigger.is_some(), f.empties)) }
}

unsafe fn resolve_passthrough(
    out: *mut usize,
    state: usize,
    channel: u64,
    text: *const u8,
    len: usize,
    access: usize,
    access_flag: usize,
    locale: usize,
    locale_vt: usize,
) -> *mut usize {
    #[cfg(test)]
    if let Some(&orig) = TEST_RESOLVE.get() {
        return orig(out, state, channel, text, len, access, access_flag, locale, locale_vt);
    }
    original!(RESOLVE_HOOK(out, state, channel, text, len, access, access_flag, locale, locale_vt))
}

/// Phoenix looks a typed command up in its own table only, so a plugin's command had no option
/// list. When Phoenix finds nothing, its own describer is run on the plugin's row instead. Until
/// `RESOLVER` is set (or if it never is), what Phoenix answered stands.
unsafe extern "C" fn resolve(
    out: *mut usize,
    state: usize,
    channel: u64,
    text: *const u8,
    len: usize,
    access: usize,
    access_flag: usize,
    locale: usize,
    locale_vt: usize,
) -> *mut usize {
    let result = resolve_passthrough(out, state, channel, text, len, access, access_flag, locale, locale_vt);
    let (Some(r), Some(&(start, builtins))) = (RESOLVER.get(), TABLE_INFO.get()) else { return result };
    if *out != usize::MAX || text.is_null() || len == 0 || len > 8192 {
        return result;
    }
    let built = catch_unwind(|| {
        let line = std::str::from_utf8(std::slice::from_raw_parts(text, len)).ok()?;
        let (name, tail) = split_name(line);
        if name.is_empty() || tail.starts_with(['\r', '\n']) {
            return None;
        }
        let native = std::slice::from_raw_parts(start as *const Descriptor, builtins);
        let commands = services::local_commands()?;
        let command = offered(native, &commands).into_iter().find(|c| c.command.name.eq_ignore_ascii_case(name))?.clone();
        let params = options(&command.command)?;
        let id = reserve(&command)?;
        Some((command, params, id, tail))
    })
    .ok()
    .flatten();
    let Some((command, params, id, tail)) = built else { return result };
    // `row`, `params` and `command` only have to outlive this call: what `describe` returns owns all
    // its text. Read in 2.0.101989 (describe is at +cb9be30):
    // - the name, row+0x10/+0x18: allocated (cb9c08b) and copied (cb9c0ba: memcpy)
    // - the description, row+0x30/+0x38: borrowed while its markup is parsed (cb9bf65), which copies
    //   it (f0be8ae allocates its length), and joined into a new string (cb9bfa5)
    // - the options, row+0x40/+0x48: walked by cb9c05a into a new list; each one's name is allocated
    //   and copied (ce38fb7, ce38fed), its description goes the same way as above (ce3903b), and its
    //   numbers and flags are copied
    // - the id, row+0x51: by value (cb9bfce), and formatted into a new string (cb9c476)
    // Phoenix itself passes a row from its table; `collect` relies on the same for its rows. `tail`
    // does stay borrowed, from Phoenix's own `text`, as in its own answers (cb9e97f).
    let row = descriptor(&command.command, id, &params);
    let mut desc = [0usize; DESC];
    std::mem::transmute::<usize, Describe>(r.describe)(desc.as_mut_ptr(), state, &row, locale, locale_vt);
    if desc[0] == usize::MAX {
        return result;
    }
    let mut section = [0usize; 3];
    std::mem::transmute::<usize, SectionName>(r.section_name)(section.as_mut_ptr(), locale, locale_vt, r.section_key, 8, 0);
    std::ptr::copy_nonoverlapping(desc.as_ptr(), out, DESC);
    std::ptr::copy_nonoverlapping(section.as_ptr(), out.add(DESC), 3);
    out.add(DESC + 3).cast::<u8>().write(0);
    out.add(DESC + 4).write(tail.as_ptr() as usize);
    out.add(DESC + 5).write(tail.len());
    static RESOLVED: AtomicBool = AtomicBool::new(false);
    if !RESOLVED.swap(true, Ordering::Relaxed) {
        log(&format!("commands: Phoenix lists the options of /{} ({})", command.command.name, params.len()));
    }
    result
}

#[cfg(windows)]
unsafe fn install_resolver(found: Result<Resolver, String>) -> Result<(), String> {
    let r = found?;
    crate::hook::install(&RESOLVE_HOOK, std::mem::transmute::<usize, Resolve>(r.resolve), resolve as Resolve)?;
    RESOLVER.set(r).map_err(|_| "already installed".into())
}

pub(crate) unsafe fn install(img: &Image) -> Result<(), String> {
    let f = find(img)?;
    TABLE_INFO.set((f.table, f.builtins)).map_err(|_| "already installed")?;
    SUBMIT_RET.store(returns_to(img, f.submit_site).ok_or("submit's call isn't one")?, Ordering::Release);
    // Classify first: plugins' commands in the list need it
    #[cfg(target_os = "linux")]
    {
        crate::hook::install(&CLASSIFY_HOOK, img, f.classify, classify_entry as Classify).map_err(|e| format!("classify {e}"))?;
        crate::hook::install(&COLLECT_HOOK, img, f.collect, collect as Collect).map_err(|e| format!("collect {e}"))?;
    }
    #[cfg(windows)]
    crate::hook::install(&COLLECT_HOOK, std::mem::transmute::<usize, Collect>(f.collect), collect as Collect).map_err(|e| format!("collect {e}"))?;
    #[cfg(windows)]
    if let Err(e) = crate::hook::install(&CLASSIFY_HOOK, std::mem::transmute::<usize, Classify>(f.classify), classify_entry as Classify) {
        let _ = COLLECT_HOOK.get().unwrap().disable();
        return Err(format!("classify {e}"));
    }
    EMPTIES.store(f.empties, Ordering::Release);
    READY.store(true, Ordering::Release);
    let shuts = match f.trigger {
        #[cfg(target_os = "linux")]
        Some(at) => crate::hook::install(&TRIGGER_HOOK, img, at, trigger as Trigger),
        #[cfg(windows)]
        Some(at) => crate::hook::install(&TRIGGER_HOOK, std::mem::transmute::<usize, Trigger>(at), trigger as Trigger),
        None => Err("not found".into()),
    };
    if let Err(e) = shuts {
        log(&format!("commands: the list stays open over a finished command ({e})"));
    }
    // (on Linux its functions take their arguments another way: not looked for there yet)
    #[cfg(windows)]
    if let Err(e) = install_resolver(f.resolver) {
        log(&format!("commands: option lists off ({e})"));
    }
    if !f.empties {
        log("commands: the message box keeps a command that ran");
    }
    log(&format!("commands: Phoenix built-in catalogue ready ({} built-ins)", f.builtins));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use evi_plugin::extensions::{
        commands::{Argument, Branch, Subcommand},
        ui::Node,
    };

    fn sample() -> Command {
        let option = |name: &str, kind, required| Parameter { name: name.into(), description: name.into(), kind, required, choices: vec![] };
        Command {
            name: "sample".into(),
            description: "Show an example".into(),
            icon: None,
            shape: Shape::Options(vec![
                option("size", Kind::Integer { min: Some(1), max: Some(20) }, true),
                option("verbose", Kind::Boolean, false),
                option("label", Kind::Text { min: None, max: Some(32), autocomplete: false }, false),
            ]),
        }
    }

    #[test]
    fn native_option_types_and_required_flags() {
        let mut command = sample();
        let args = options(&command).unwrap();
        assert_eq!(args.iter().map(|row| row[10]).collect::<Vec<_>>(), [0x400000101, 0x500000000, 0x300000000]);
        assert_eq!(descriptor(&command, FIRST_ID, &args)[9], 3);
        assert_eq!(&args[0][..3], &[1, 1f64.to_bits() as usize, 20f64.to_bits() as usize]);
        assert_eq!(args[2][3], (32usize << 32) | 1);

        // Unblocked kinds: User(6), Channel(7), Role(8), Mentionable(9), Number(10), Attachment(11).
        let option = |name: &str, kind, required| Parameter { name: name.into(), description: name.into(), kind, required, choices: vec![] };
        let typed = Command {
            name: "typed".into(),
            description: "All option kinds".into(),
            icon: None,
            shape: Shape::Options(vec![
                option("who", Kind::User, true),
                option("chan", Kind::Channel(vec![0]), false),
                option("role", Kind::Role, false),
                option("target", Kind::Mentionable, false),
                option("ratio", Kind::Number { min: Some(0.5), max: Some(1.5) }, false),
                option("file", Kind::Attachment, false),
            ]),
        };
        let rows = options(&typed).unwrap();
        assert_eq!(
            rows.iter().map(|row| row[10]).collect::<Vec<_>>(),
            [0x600000101, 0x700000000, 0x800000000, 0x900000000, 0xa00000000, 0xb00000000],
        );
        assert_eq!(&rows[4][..3], &[1, 0.5f64.to_bits() as usize, 1.5f64.to_bits() as usize]);

        // Autocomplete, choices and branches are typed: text to Phoenix, checked by `arguments`
        if let Shape::Options(params) = &mut command.shape {
            params[2].kind = Kind::Text { min: None, max: None, autocomplete: true };
        }
        assert_eq!(options(&command).unwrap()[2][10], 0x300000000);
        if let Shape::Options(params) = &mut command.shape {
            params[2].kind = Kind::Text { min: None, max: None, autocomplete: false };
            params[2].choices = vec![("One".into(), Argument::Text("one".into()))];
            params[0].choices = vec![("Small".into(), Argument::Integer(1))];
        }
        let rows = options(&command).unwrap();
        assert_eq!((rows[0][10], &rows[0][..4]), (0x300000101, &[0, 0, 0, 0][..]));
        assert_eq!(rows[2][10], 0x300000000);
        assert_eq!(arguments(&command, "size:Small label:One").as_deref(), Some("size=Small label=One"));
        assert!(arguments(&command, "size:2").is_none());
        command.shape = Shape::Branches(vec![Branch {
            name: "run".into(),
            description: "Run branch".into(),
            children: Children::Options(vec![]),
        }]);
        assert_eq!(options(&command).unwrap().len(), 1);
        for line in ["run", "input:run", "input: run"] {
            assert_eq!(arguments(&command, line).as_deref(), Some("run"));
        }
        assert!(arguments(&command, "").is_none());
    }

    #[test]
    fn native_arguments_normalize_mentions_channels_and_branches() {
        let option = |name: &str, kind, required| Parameter { name: name.into(), description: name.into(), kind, required, choices: vec![] };
        let typed = Command {
            name: "inspect".into(),
            description: "Inspect entities".into(),
            icon: None,
            shape: Shape::Options(vec![
                option("who", Kind::User, true),
                option("chan", Kind::Channel(vec![2]), false),
                option("role", Kind::Role, false),
                option("target", Kind::Mentionable, false),
                option("ratio", Kind::Number { min: Some(0.0), max: Some(10.0) }, false),
            ]),
        };
        assert_eq!(
            arguments(&typed, "who:<@!123> chan:<#456> role:<@&789> target:<@42> ratio:2.5").as_deref(),
            Some("who=123 chan=456:2 role=789 target=42 ratio=2.5"),
        );
        assert_eq!(arguments(&typed, "<@123> 456").as_deref(), Some("who=123 chan=456:2"));

        let branched = Command {
            name: "manage".into(),
            description: "Manage items".into(),
            icon: None,
            shape: Shape::Branches(vec![Branch {
                name: "user".into(),
                description: "User ops".into(),
                children: Children::Group(vec![Subcommand {
                    name: "show".into(),
                    description: "Show user".into(),
                    options: vec![option("who", Kind::User, true)],
                }]),
            }]),
        };
        assert_eq!(arguments(&branched, "user show who:<@999>").as_deref(), Some("user show who=999"));
    }

    #[test]
    fn values_can_have_spaces() {
        let option = |name: &str, choices: &[&str]| Parameter {
            name: name.into(), description: name.into(), required: false,
            kind: Kind::Text { min: None, max: None, autocomplete: false },
            choices: choices.iter().map(|c| (c.to_string(), Argument::Text(c.to_lowercase()))).collect(),
        };
        let mut cmd = sample();
        cmd.shape = Shape::Options(vec![option("when", &["Two", "Two words"]), option("list", &[]), option("text", &[])]);
        for (line, args) in [
            ("when:Two words", r#"when="Two words""#),
            ("Two words", r#"when="Two words""#),
            ("when:Two list:home", "when=Two list=home"),
            (r#"when:"Two words" list:home"#, r#"when="Two words" list=home"#),
            ("text:buy milk", r#"text="buy milk""#),
            ("text:buy milk list:my home", r#"text="buy milk" list="my home""#),
            ("Two home buy milk at 10:30", r#"when=Two list=home text="buy milk at 10:30""#),
            (r#"text:say "hi" now"#, r#"text="say \"hi\" now""#),
        ] {
            assert_eq!(arguments(&cmd, line).as_deref(), Some(args), "{line}");
        }
        for line in ["when:Twos", "when:Three", "when:", "text:a text:b"] {
            assert!(arguments(&cmd, line).is_none(), "{line}");
        }
    }

    #[test]
    fn yes_or_no_in_any_case() {
        let mut cmd = sample();
        cmd.shape = Shape::Options(vec![Parameter { name: "all".into(), description: "all".into(), required: false, kind: Kind::Boolean, choices: Vec::new() }]);
        for (line, args) in [("all:False", "all=false"), ("True", "all=true"), ("all:true", "all=true"), ("all=FALSE", "all=false")] {
            assert_eq!(arguments(&cmd, line).as_deref(), Some(args), "{line}");
        }
        assert!(arguments(&cmd, "all:maybe").is_none());
    }

    #[test]
    fn command_outcomes_route_view_and_silent() {
        let _guard = crate::ui::dialogs::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let selected = services::test_command(sample());
        crate::ui::dialogs::clear_all();
        apply_outcome(&selected, 5, Ok(Outcome::Silent));
        assert!(!crate::ui::dialogs::is_open());

        apply_outcome(
            &selected,
            5,
            Ok(Outcome::View {
                title: "Command Output".into(),
                root: Node::text(1, "Hello from slash command"),
            }),
        );
        let active = crate::ui::dialogs::active().expect("view dialog opened");
        assert_eq!(active.plugin_id, "test");
        assert_eq!(active.title, "Command Output");
        crate::ui::dialogs::clear_all();
        assert!(!crate::ui::dialogs::is_open());
    }

    #[test]
    fn an_answer_is_a_message_only_you_can_see() {
        let now = 1_767_000_000_000;
        let (a, b) = (answer(5, Some("9"), " Done ", now).unwrap(), answer(5, None, "Done", now).unwrap());
        assert_eq!((a["content"].as_str(), a["flags"].as_u64(), a["guild_id"].as_str(), b.get("guild_id")), (Some("Done"), Some(64), Some("9"), None));
        assert!(a["timestamp"].as_str().unwrap().starts_with("2025-12-29T09:20:00"), "{}", a["timestamp"]);
        let id = |m: &serde_json::Value| m["id"].as_str().unwrap().parse::<u64>().unwrap();
        assert_eq!((id(&a) >> 22) + 1_420_070_400_000, now);
        assert_ne!(id(&a), id(&b));
        assert_eq!(answer(5, None, &"é".repeat(3000), now).unwrap()["content"].as_str().unwrap().chars().count(), 2000);
        assert!(answer(0, None, "Done", now).is_none() && answer(5, None, "  ", now).is_none());
        assert!(only_you(5, "Done").is_err(), "nobody is signed in");
    }

    #[test]
    fn native_arguments_use_plugin_schema() {
        let mut cmd = sample();
        for input in ["size:3 verbose:false", "size: 3 verbose: false", "3 false", "size=3 verbose=false"] {
            assert_eq!(arguments(&cmd, input).as_deref(), Some("size=3 verbose=false"));
        }
        let quoted = r#"size=1 label="a b""#;
        assert_eq!(arguments(&cmd, quoted).as_deref(), Some(quoted));
        for input in ["", "size:21", "1 true\nhello", "1 other", "size:1 size:2", "size:"] {
            assert!(arguments(&cmd, input).is_none(), "{input}");
        }
        cmd.shape = Shape::Raw;
        assert_eq!(options(&cmd).unwrap().len(), 1);
        assert_eq!(arguments(&cmd, "input: two words").as_deref(), Some("two words"));
    }

    #[test]
    #[ignore = "set EVI_PLUGIN to the counter example DLL"]
    fn selected_command_through_sample_dll() {
        let _guard = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let path = std::env::var_os("EVI_PLUGIN").unwrap();
        let id = "counter-example";
        crate::discord::fixture_accounts();
        crate::plugins::load(id, std::path::Path::new(&path)).unwrap();
        crate::plugins::sync_preview(id, "{}");
        let registered = || services::local_commands().unwrap().into_iter().find(|e| e.plugin == id).unwrap();
        #[cfg(target_os = "linux")]
        its_row_goes_to_phoenix();
        let slot = reserve(&registered()).unwrap();
        let (entry, tail) = local("/count input: Total: ").unwrap();
        let args = arguments(&entry.command, tail).unwrap();
        let run = |selection, account| services::run_local(selection, &args, "14", account);
        assert!(entry.current());
        assert_eq!(run(&entry, 101).unwrap(), Outcome::Reply("Total: 0".into()));

        crate::pages::fixture_panel(Some("second"), Some(("14", false)));
        assert!(!entry.current());
        assert!(run(&entry, 102).is_err());
        crate::pages::fixture_panel(Some("first"), Some(("14", false)));
        assert!(!entry.current());
        assert!(run(&entry, 101).is_err());

        assert_eq!(reserve(&registered()), Some(slot));
        let (fresh, _) = local("/count").unwrap();
        assert!(fresh.current());
        assert!(run(&fresh, 101).is_ok());
        crate::plugins::unload(id);
        assert!(local("/count").is_none());
        assert!(!fresh.current());
        assert!(run(&fresh, 101).is_err());
    }

    /// Phoenix's list is built from its own rows and then the plugin's, and only from its whole table
    #[cfg(target_os = "linux")]
    fn its_row_goes_to_phoenix() {
        static GOT: Mutex<Vec<(String, usize, usize)>> = Mutex::new(Vec::new());
        unsafe extern "C" fn phoenix(out: *mut usize, iter: *mut Iter) -> *mut usize {
            let mut got = GOT.lock().unwrap();
            got.clear();
            while (*iter)[0] != (*iter)[1] {
                let row = &*((*iter)[0] as *const Descriptor);
                got.push((String::from_utf8(std::slice::from_raw_parts(row[2] as *const u8, row[3]).to_vec()).unwrap(), row[9], row[10]));
                (*iter)[0] += size_of::<Descriptor>();
            }
            out
        }
        let table: &'static [Descriptor] = Box::leak(Box::new(["gif", "shrug"].map(|n| [0, 0, n.as_ptr() as usize, n.len(), 0, 0, 0, 0, 0, 0, 0x101])));
        let start = table.as_ptr() as usize;
        let end = start + size_of_val(table);
        let _ = COLLECT_HOOK.set(phoenix as Collect);
        let _ = TABLE_INFO.set((start, table.len()));
        let ask = |from: usize| {
            let (mut out, mut iter) = ([0usize; 3], [from, end]);
            unsafe { collect(out.as_mut_ptr(), &mut iter) };
            assert_eq!(iter, [end, end]);
            GOT.lock().unwrap().clone()
        };
        let own = [("gif".to_string(), 0, 0x101), ("shrug".to_string(), 0, 0x101)];
        assert_eq!(ask(start + size_of::<Descriptor>()), own[1..]);
        let got = ask(start);
        assert_eq!(got[..2], own);
        assert_eq!((got.len(), got[2].0.as_str(), got[2].1), (3, "count", 1));
        assert!(got[2].2 >> 8 >= FIRST_ID && got[2].2 & 1 == 1);
    }

    /// Only the call from the message box's own place is Evi's, and whoever calls, the arguments arrive
    #[test]
    #[cfg(target_os = "linux")]
    fn only_the_message_box_is_followed() {
        let _guard = SUBMIT_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let _ = TEST_ORIGINAL.set(ordinary);
        let mut quiet = sample();
        quiet.name = "from-the-box".into();
        assert!(reserve(&services::test_command(quiet)).is_some());
        let line = "/from-the-box";
        let ask = |known: bool| {
            let mut out = [0usize; 2];
            unsafe {
                std::arch::asm!(
                    "lea rax, [rip + 2f]",
                    "test r10, r10",
                    "cmovz rax, r10",
                    "mov [r11], rax",
                    "call {entry}",
                    "2:",
                    entry = sym classify_entry,
                    in("r10") known as usize,
                    in("r11") SUBMIT_RET.as_ptr(),
                    in("rdi") out.as_mut_ptr(),
                    in("rsi") 8usize,
                    in("rdx") 42u64,
                    in("rcx") line.as_ptr(),
                    in("r8") line.len(),
                    clobber_abi("C"),
                );
            }
            out[0]
        };
        assert_eq!(ask(false), 99);
        assert_eq!(ask(true), LEAVE);
        assert_eq!(ask(false), 99);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn finds_which_callback_is_run() {
        // As 2.0.102204's: four registers and 0x68 bytes, the callbacks at the bottom, the 4th is run
        let code = |room: u8, d: u8| {
            let mut c = vec![0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x53, 0x48, 0x83, 0xec, room, 0x48, 0x89, 0xd3];
            c.extend([0x49, 0x89, 0xe4, 0x4c, 0x89, 0xe7, 0xff, 0x15, 0, 0, 0, 0]);
            c.extend([0x48, 0x83, 0xc4, room, 0x5b, 0x41, 0x5c, 0x41, 0x5e, 0x41, 0x5f, 0xff, 0x64, 0x24, d]);
            c
        };
        assert_eq!(jumps_to(&code(0x68, 0x90)), Some(0x18));
        assert_eq!(jumps_to(&code(0x68, 0x80)), Some(8));
        assert_eq!(jumps_to(&code(0x68, 0x90)[2..]), None);
        for n in 0..code(0x68, 0x90).len() {
            assert_eq!(jumps_to(&code(0x68, 0x90)[..n]), None);
        }
    }

    static SUBMIT_TEST: Mutex<()> = Mutex::new(());

    unsafe extern "C" fn ordinary(out: *mut usize, _: *const u8, _: u64, _: *const u8, _: usize) -> *mut usize {
        out.write(99);
        out
    }

    #[test]
    fn enter_runs_a_finished_command_and_picks_from_the_list_otherwise() {
        let mut quiet = sample();
        quiet.name = "quiet".into();
        quiet.shape = Shape::Options(vec![]);
        assert!(reserve(&services::test_command(quiet)).is_some());
        let mut sized = sample();
        sized.name = "sized".into();
        assert!(reserve(&services::test_command(sized)).is_some());
        let mut say = sample();
        say.name = "say".into();
        say.shape = Shape::Raw;
        assert!(reserve(&services::test_command(say)).is_some());
        for line in ["/quiet ", "/quiet  ", "/sized 2", "/sized size:2", "/sized size:2 verbose:true ", "/say hello", "/say at 10:30", "/say thanks :)", "/say hi :D", "/say hello :smile:", "/say note:", "/say a@b", "/say mail:@al"] {
            assert!(finished(line, line.len()), "{line}");
        }
        // Half a name, no space yet, not one of ours, missing or wrong options, other lists
        for line in ["/qui", "/quiet", "/leave ", "/sized ", "/sized size:", "/sized size:99", "/quiet x", "/say hi @al", "/say (@al", "/say #gen", "/say :smi", "quiet ", "/"] {
            assert!(!finished(line, line.len()), "{line}");
        }
        // Back in the name, and lists in the middle of a line
        assert!(!finished("/quiet ", 4));
        assert!(!finished("/say hi @al there", 11));
        assert!(finished("/say hi @al there", 17) && finished("/say é", 7) && !finished("/say é", 6));
    }

    fn text_option(name: &str, choices: &[(&str, &str)]) -> Parameter {
        Parameter {
            name: name.into(),
            description: "Pick".into(),
            required: false,
            kind: Kind::Text { min: None, max: None, autocomplete: false },
            choices: choices.iter().map(|(label, value)| (label.to_string(), Argument::Text(value.to_string()))).collect(),
        }
    }

    fn named_command(name: &str, shape: Shape) -> services::LocalCommand {
        services::test_command(Command { name: name.into(), description: "Test".into(), icon: None, shape })
    }

    #[test]
    fn a_typed_name_keeps_what_follows_it() {
        assert_eq!(split_name("sample"), ("sample", ""));
        assert_eq!(split_name("Sample  size: 2"), ("Sample", "  size: 2"));
        assert_eq!(split_name("sample\ntext"), ("sample", "\ntext"));
        assert_eq!(split_name(" sample"), ("", " sample"));
        assert_eq!(split_name(""), ("", ""));
        let text = "sample size:2";
        assert_eq!(split_name(text).1.as_ptr() as usize, text.as_ptr() as usize + 6);
    }

    #[test]
    fn builtin_in_another_case_is_not_taken() {
        let shrug = Command { name: "shrug".into(), description: "Phoenix's".into(), icon: None, shape: Shape::Raw };
        let native = [descriptor(&shrug, 1, &[])];
        let commands = ["Shrug", "SHRUG", "shrug", "casing", "Casing", "other"].map(|name| named_command(name, Shape::Raw));
        let names: Vec<&str> = offered(&native, &commands).iter().map(|c| c.command.name.as_str()).collect();
        assert_eq!(names, ["casing", "other"]);

        let slot = reserve(&commands[3]).unwrap();
        assert_eq!(reserve(&commands[4]), Some(slot));
        let mut stranger = commands[3].clone();
        stranger.plugin = "another".into();
        assert!(reserve(&stranger).is_none());
        assert_eq!(local("/cASING x").unwrap().0.plugin, "test");
    }

    #[test]
    fn newline_after_the_name_is_refused() {
        for (name, shape) in [("breaks", Shape::Raw), ("breaks_opt", Shape::Options(vec![text_option("text", &[])]))] {
            assert!(reserve(&named_command(name, shape)).is_some());
            for gap in ["\n", "\r\n", "\r", " \n", "\n "] {
                let line = format!("/{name}{gap}text");
                let (selected, tail) = local(&line).unwrap();
                assert!(arguments(&selected.command, tail).is_none(), "{line:?}");
                assert!(!finished(&line, line.len()), "{line:?}");
            }
            let line = format!("/{name} text");
            assert!(finished(&line, line.len()));
        }
    }

    #[test]
    fn raw_keeps_its_whitespace() {
        assert!(reserve(&named_command("verbatim", Shape::Raw)).is_some());
        for (line, text) in [("/verbatim x", "x"), ("/verbatim   x  y ", "  x  y "), ("/verbatim input: x", "x"), ("/verbatim input:   x", "  x"), ("/verbatim", "")] {
            let (selected, tail) = local(line).unwrap();
            assert_eq!(arguments(&selected.command, tail).as_deref(), Some(text), "{line:?}");
        }
    }

    #[test]
    fn exact_choice_wins_over_case() {
        let command = named_command("pick", Shape::Options(vec![text_option("grade", &[("A", "upper"), ("a", "lower"), ("Two Words", "two")])])).command;
        for (line, args) in [
            ("grade:A", "grade=A"),
            ("grade:a", "grade=a"),
            (r#"grade:"a""#, "grade=a"),
            ("a", "grade=a"),
            ("grade:two words", r#"grade="Two Words""#),
            (r#"grade:"TWO WORDS""#, r#"grade="Two Words""#),
        ] {
            assert_eq!(arguments(&command, line).as_deref(), Some(args), "{line}");
        }
        assert!(arguments(&command, "grade:b").is_none());
    }

    #[test]
    fn non_ascii_choice_prefix() {
        let command = named_command("pick", Shape::Options(vec![text_option("size", &[("ab", "ab"), ("Été", "summer")])])).command;
        // "ab" ends inside the 2nd letter of "aé" and "€"
        for line in ["size:aé", "size:€", "size:é", "size:Ét", "size:Étés"] {
            assert!(arguments(&command, line).is_none(), "{line}");
        }
        assert_eq!(arguments(&command, "size:Été").as_deref(), Some("size=Été"));
        assert_eq!(arguments(&command, "size:ÉTé").as_deref(), Some("size=Été"));
    }

    #[test]
    fn without_a_resolver_phoenix_answers() {
        unsafe extern "C" fn phoenix(out: *mut usize, _: usize, _: u64, _: *const u8, len: usize, _: usize, _: usize, _: usize, _: usize) -> *mut usize {
            out.write(if len == 5 { 7 } else { usize::MAX });
            out
        }
        let _ = TEST_RESOLVE.set(phoenix);
        assert!(RESOLVER.get().is_none());
        assert!(reserve(&named_command("unlisted", Shape::Options(vec![text_option("note", &[])]))).is_some());
        for (text, first) in [("shrug", 7), ("unlisted ", usize::MAX)] {
            let mut out = [42usize; DESC + 6];
            let at = out.as_mut_ptr();
            assert_eq!(unsafe { resolve(at, 0, 0, text.as_ptr(), text.len(), 0, 0, 0, 0) }, at);
            assert_eq!(out[0], first);
            assert!(out[1..].iter().all(|&word| word == 42));
        }
        // The list closes over the finished command, so Enter still runs it
        let line = "/unlisted ";
        assert!(lists_options(line, line.len()));
        let mut out = [0usize];
        unsafe { trigger(out.as_mut_ptr(), line.as_ptr(), line.len(), line.len()) };
        assert_eq!(out, [usize::MAX]);
    }

    #[test]
    fn options_stay_listed_while_enter_still_runs_the_command() {
        let mut count = text_option("count", &[]);
        count.kind = Kind::Integer { min: Some(1), max: Some(10_000) };
        let export = named_command("export_all", Shape::Options(vec![count, text_option("format", &[("txt", "txt"), ("JSON", "json")]), text_option("note", &[])]));
        let rows = options(&export.command).unwrap();
        let said = |i: usize| unsafe { std::str::from_utf8(std::slice::from_raw_parts(rows[i][8] as *const u8, rows[i][9])).unwrap() };
        assert_eq!([said(0), said(1)], ["Pick", "Pick (txt | JSON)"]);
        assert_eq!(arguments(&export.command, "count: 5 format: json").as_deref(), Some("count=5 format=JSON"));
        assert_eq!(arguments(&export.command, "note:a é b").as_deref(), Some(r#"note="a é b""#));
        assert!(reserve(&export).is_some());
        for line in ["/export_all ", "/Export_All count:25 ", "/export_all no", "/export_all count:25 no", "/export_all count=25 no"] {
            assert!(lists_options(line, line.len()), "{line}");
        }
        for line in [
            "/export_all", "/export_all count:25", "/export_all format:txt", "/export_all note:a no", "/export_all note=a no", "/export_all note=",
            "/export_all note:a b", "/missing ",
        ] {
            assert!(!lists_options(line, line.len()), "{line}");
        }
    }

    #[test]
    fn a_whole_choice_isnt_an_options_name() {
        let mut quiet = text_option("quiet", &[]);
        quiet.kind = Kind::Boolean;
        let switch = named_command("switch_all", Shape::Options(vec![text_option("state", &[("on", "on"), ("off", "off")]), quiet, text_option("only", &[]), text_option("true_name", &[])]));
        assert!(reserve(&switch).is_some());
        let lists = |line: &str| lists_options(line, line.len());
        assert!(finished("/switch_all on", 14) && !lists("/switch_all on"), "Enter runs it");
        assert!(finished("/switch_all state:on true", 25) && !lists("/switch_all state:on true"));
        assert!(lists("/switch_all o") && lists("/switch_all onl"), "no value yet");
        // Of free text it can't be known; a space ends it
        let say = named_command("say_all", Shape::Options(vec![text_option("note", &[])]));
        assert!(reserve(&say).is_some());
        assert!(finished("/say_all n", 10) && lists("/say_all n"));
        assert!(!lists("/say_all nn") && finished("/say_all n ", 11));
    }

    #[test]
    fn submit_only_consumes_registered_names() {
        let _guard = SUBMIT_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let selected = services::test_command(sample());
        assert!(reserve(&selected).is_some());
        let mut other = selected.clone();
        other.plugin = "another".into();
        assert!(reserve(&other).is_none());
        let _ = TEST_ORIGINAL.set(ordinary);
        let submit = |line: &str| {
            let mut result = [0usize, 42];
            unsafe { classify_submit(result.as_mut_ptr(), std::ptr::null(), 0, line.as_ptr(), line.len()); }
            result
        };
        for line in ["text", "see /sample", "//sample", "/sam", "/sample2", "/shrug"] {
            assert_eq!(submit(line), [99, 42]);
        }
        for line in ["/sample", "/Sample size:2", "/sample size:2", "/sample invalid", "/sample\ntext"] {
            assert_eq!(submit(line), [LEAVE, 42]);
        }
        // Only what runs is taken out of the message box, and only where that's known to work
        assert_eq!([(true, true), (true, false), (false, true)].map(|(runs, empties)| after(runs, empties)), [EMPTY, LEAVE, LEAVE]);
    }
}
