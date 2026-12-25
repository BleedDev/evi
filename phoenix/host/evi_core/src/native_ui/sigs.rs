//! Where the places native_ui names are in the Phoenix build that's running.
//!
//! The groups name Phoenix's functions, call sites and tables by their offsets in one build (`REF`).
//! Those offsets are only names: `at` turns one into its address in the running build. How each is
//! found is in `native_sigs.txt` (made by `tools/native_sigs.py` from the sources), as several
//! independent routes: code that occurs once, then calls, tables and code inside the function they
//! lead to. A place counts as found when its routes agree. Then each group checks its own evidence
//! at the found places, and every Phoenix function Evi calls is compared whole, before anything is
//! patched or called: a build that changed one of them loses that group, not Discord.
//!
//! A build is searched once (after its first frame); the answers are kept beside scans.rs's.
use super::*;
use std::{collections::HashMap, path::PathBuf};

/// The build whose offsets are used as names (2.0.101989)
const REF: u64 = 0x12b9_0a00_ca39_6af2;
const TABLE: &str = include_str!("../../native_sigs.txt");
const THREADS: usize = 4;

/// Name -> offset in one build
pub(crate) struct Places {
    /// Sorted by name; `None`: the reference build, where each name is the offset
    map: Option<Vec<(u32, u32)>>,
}

impl Places {
    pub(crate) const fn reference() -> Self {
        Self { map: None }
    }
    pub(crate) fn get(&self, name: usize) -> Option<usize> {
        let Some(map) = &self.map else { return Some(name) };
        let i = map.binary_search_by_key(&(name as u32), |e| e.0).ok()?;
        (map[i].1 != 0).then_some(map[i].1 as usize)
    }
}

static PLACES: OnceLock<Places> = OnceLock::new();

/// The address here of the place `name` names. A group is only on when all it names were found.
pub(crate) fn at(name: usize) -> usize {
    let offset = PLACES.get().map_or(Some(name), |p| p.get(name));
    base() + offset.unwrap_or_else(|| panic!("native place {name:#x} isn't known in this Phoenix"))
}

pub(super) fn set(places: Places) -> &'static Places {
    PLACES.get_or_init(|| places)
}

// ---- the table -------------------------------------------------------------------------------------

/// Hex with `??` for any byte; a `.` stands before the four bytes to search for
struct Pattern {
    bytes: Vec<Option<u8>>,
    anchor: usize,
}

impl Pattern {
    fn parse(text: &str) -> Option<Self> {
        let (mut bytes, mut anchor) = (Vec::with_capacity(text.len() / 2), None);
        let mut rest = text;
        while !rest.is_empty() {
            if let Some(r) = rest.strip_prefix('.') {
                anchor = Some(bytes.len());
                rest = r;
                continue;
            }
            let two = rest.get(..2)?;
            bytes.push(if two == "??" { None } else { Some(u8::from_str_radix(two, 16).ok()?) });
            rest = &rest[2..];
        }
        (!bytes.is_empty()).then_some(Self { bytes, anchor: anchor.unwrap_or(0) })
    }
    fn matches(&self, code: &[u8]) -> bool {
        code.len() >= self.bytes.len() && self.bytes.iter().zip(code).all(|(p, b)| p.is_none_or(|p| p == *b))
    }
    fn key(&self) -> Option<u32> {
        let k = self.bytes.get(self.anchor..self.anchor + 4)?;
        Some(u32::from_le_bytes([k[0]?, k[1]?, k[2]?, k[3]?]))
    }
}

enum Step {
    /// The one place this occurs, plus a distance: in all code first, later in the function reached
    Code(Pattern, usize),
    /// Follow the rel32 field here
    Follow,
    /// The start of the function this is in
    Start,
    /// Follow the pointer this many bytes on
    Pointer(usize),
    Add(usize),
}

struct Route {
    name: u32,
    first: usize,
    delta: usize,
    rest: Vec<Step>,
}

fn hex(s: &str) -> Option<usize> {
    usize::from_str_radix(s, 16).ok()
}

/// `name = <code> <delta> [> [<code> <delta>]]... [^] [*<slot>] [+<n>]`
fn routes() -> (Vec<Pattern>, Vec<Route>) {
    let (mut firsts, mut seen, mut out) = (Vec::new(), HashMap::new(), Vec::new());
    for line in TABLE.lines() {
        let Some((name, route)) = line.split_once(" = ") else { continue };
        let mut words = route.split(' ');
        let mut read = || -> Option<Route> {
            let name = hex(name)? as u32;
            let text = words.next()?;
            let delta = hex(words.next()?)?;
            let first = match seen.get(text) {
                Some(&i) => i,
                None => {
                    firsts.push(Pattern::parse(text)?);
                    seen.insert(text, firsts.len() - 1);
                    firsts.len() - 1
                }
            };
            let mut rest = Vec::new();
            while let Some(word) = words.next() {
                rest.push(if word == ">" {
                    Step::Follow
                } else if word == "^" {
                    Step::Start
                } else if let Some(n) = word.strip_prefix('*') {
                    Step::Pointer(hex(n)?)
                } else if let Some(n) = word.strip_prefix('+') {
                    Step::Add(hex(n)?)
                } else {
                    Step::Code(Pattern::parse(word)?, hex(words.next()?)?)
                });
            }
            Some(Route { name, first, delta, rest })
        };
        if let Some(route) = read() {
            out.push(route);
        }
    }
    (firsts, out)
}

/// Every name in the table, in order, and the groups that need it (`name @ group,group`)
fn names() -> impl Iterator<Item = (u32, &'static str)> {
    TABLE.lines().filter_map(|l| {
        let (name, groups) = l.split_once(" @ ")?;
        Some((hex(name)? as u32, groups))
    })
}

#[cfg(test)]
pub(super) fn named() -> impl Iterator<Item = usize> {
    names().map(|n| n.0 as usize)
}

fn version() -> u64 {
    TABLE.bytes().fold(0xcbf29ce484222325, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}

// ---- finding ---------------------------------------------------------------------------------------

/// Where each pattern occurs, for those that occur exactly once
fn scan(text: &[u8], patterns: &[Pattern]) -> Vec<Option<usize>> {
    // By the anchor's low 16 bits, then the whole anchor
    let mut heads: Vec<Vec<(u32, usize)>> = vec![Vec::new(); 1 << 16];
    for (i, p) in patterns.iter().enumerate() {
        if let Some(k) = p.key() {
            heads[(k & 0xffff) as usize].push((k, i));
        }
    }
    let live: Vec<u64> = heads.chunks(64).map(|c| c.iter().enumerate().fold(0, |m, (i, h)| m | (u64::from(!h.is_empty()) << i))).collect();
    let last = text.len().saturating_sub(3);
    let part = last.div_ceil(THREADS).max(1);
    let hits: Vec<(usize, usize)> = std::thread::scope(|s| {
        let workers: Vec<_> = (0..THREADS)
            .map(|t| {
                let (heads, live) = (&heads, &live);
                s.spawn(move || {
                    let mut out = Vec::new();
                    for i in (t * part).min(last)..((t + 1) * part).min(last) {
                        let low = u16::from_le_bytes([text[i], text[i + 1]]) as usize;
                        if live[low >> 6] >> (low & 63) & 1 == 0 {
                            continue;
                        }
                        let word = u32::from_le_bytes([text[i], text[i + 1], text[i + 2], text[i + 3]]);
                        for &(key, p) in &heads[low] {
                            if key == word {
                                if let Some(start) = i.checked_sub(patterns[p].anchor) {
                                    if patterns[p].matches(&text[start..]) {
                                        out.push((p, start));
                                    }
                                }
                            }
                        }
                    }
                    out
                })
            })
            .collect();
        workers.into_iter().flat_map(|w| w.join().unwrap_or_default()).collect()
    });
    let mut found = vec![(0usize, 0usize); patterns.len()];
    for (p, at) in hits {
        found[p] = (found[p].0 + 1, at);
    }
    found.into_iter().map(|(n, at)| (n == 1).then_some(at)).collect()
}

/// What following a route needs of an image (all offsets in the image)
pub(super) trait Code {
    fn text(&self) -> (usize, &[u8]);
    /// `len` bytes at `at`, in any section
    fn bytes(&self, at: usize, len: usize) -> Option<&[u8]>;
    /// The entry of the exception directory holding `at`
    fn function(&self, at: usize) -> Option<(usize, usize)>;
    /// The offset an absolute pointer in the image stands for
    fn offset(&self, pointer: u64) -> Option<usize>;
}

fn follow(img: &impl Code, field: usize) -> Option<usize> {
    let d = i32::from_le_bytes(img.bytes(field, 4)?.try_into().ok()?);
    usize::try_from(field as i64 + 4 + d as i64).ok()
}

fn walk(img: &impl Code, mut at: usize, steps: &[Step]) -> Option<usize> {
    for step in steps {
        at = match step {
            Step::Follow => follow(img, at)?,
            Step::Start => img.function(at)?.0,
            Step::Pointer(slot) => img.offset(u64::from_le_bytes(img.bytes(at + slot, 8)?.try_into().ok()?))?,
            Step::Add(n) => at + n,
            Step::Code(pattern, delta) => {
                let (start, text) = img.text();
                // A leaf function has no entry: a short stretch from it
                let end = img.function(at).filter(|f| f.0 == at).map_or(at + 256, |f| f.1);
                let body = text.get(at.checked_sub(start)?..end.checked_sub(start)?.min(text.len()))?;
                let mut hits = (0..body.len()).filter(|&i| pattern.matches(&body[i..]));
                let hit = hits.next()?;
                if hits.next().is_some() {
                    return None;
                }
                at + hit + delta
            }
        };
    }
    Some(at)
}

/// The offset most routes agree on; none when another has half as many
fn agreed(votes: &HashMap<usize, usize>) -> Option<usize> {
    let mut v: Vec<_> = votes.iter().map(|(&at, &n)| (n, at)).collect();
    v.sort_unstable_by(|a, b| b.cmp(a));
    match v[..] {
        [] => None,
        [(_, at)] => Some(at),
        [(n, at), (m, _), ..] => (m * 2 <= n).then_some(at),
    }
}

pub(super) fn resolve(img: &impl Code) -> Places {
    let (firsts, routes) = routes();
    let (start, text) = img.text();
    let hits = scan(text, &firsts);
    let mut votes: HashMap<u32, HashMap<usize, usize>> = HashMap::new();
    for r in &routes {
        if let Some(at) = hits[r.first].and_then(|at| walk(img, start + at + r.delta, &r.rest)) {
            *votes.entry(r.name).or_default().entry(at).or_default() += 1;
        }
    }
    let map = names().map(|(n, _)| (n, votes.get(&n).and_then(agreed).unwrap_or(0) as u32)).collect();
    Places { map: Some(map) }
}

struct Mapped<'a> {
    img: &'a Image,
    functions: &'a [[u32; 3]],
}

impl<'a> Mapped<'a> {
    unsafe fn new(img: &'a Image) -> Self {
        let rd32 = |o: usize| ((img.base + o) as *const u32).read_unaligned() as usize;
        let directory = rd32(0x3c) + 24 + 112 + 3 * 8;
        let (at, len) = (rd32(directory), rd32(directory + 4));
        let functions = if at != 0 && img.contains(img.base + at + len) { std::slice::from_raw_parts((img.base + at) as *const [u32; 3], len / 12) } else { &[] };
        Self { img, functions }
    }
}

impl Code for Mapped<'_> {
    fn text(&self) -> (usize, &[u8]) {
        (self.img.text.0 - self.img.base, unsafe { std::slice::from_raw_parts(self.img.text.0 as *const u8, self.img.text.1) })
    }
    fn bytes(&self, at: usize, len: usize) -> Option<&[u8]> {
        let a = self.img.base.checked_add(at)?;
        let (start, n) = self.img.text;
        let code = a >= start && a + len <= start + n;
        (code || self.img.rdata_left(a) >= len).then(|| unsafe { std::slice::from_raw_parts(a as *const u8, len) })
    }
    fn function(&self, at: usize) -> Option<(usize, usize)> {
        let i = self.functions.partition_point(|f| f[0] as usize <= at).checked_sub(1)?;
        let [s, e, _] = self.functions[i];
        (at < e as usize).then_some((s as usize, e as usize))
    }
    fn offset(&self, pointer: u64) -> Option<usize> {
        self.img.contains(pointer as usize).then(|| pointer as usize - self.img.base)
    }
}

// ---- keeping the answers ----------------------------------------------------------------------------

fn file(id: u64) -> Option<PathBuf> {
    Some(crate::scans::local_dir()?.join(format!("{id:016x}.places")))
}

fn read(line: &str) -> Option<Places> {
    let map: Vec<(u32, u32)> = names().map(|n| n.0).zip(line.split(',').map(|v| u32::from_str_radix(v, 16).unwrap_or(0))).collect();
    (line.split(',').count() == map.len() && map.len() == names().count()).then_some(Places { map: Some(map) })
}

/// This build's places without searching: the reference build, one Evi shipped, or one this PC
/// searched with this same table. Small enough for DllMain.
pub(super) fn known(id: u64) -> Option<Places> {
    if id == REF {
        return Some(Places::reference());
    }
    let tag = format!("! {id:016x} ");
    if let Some(p) = TABLE.lines().find_map(|l| l.strip_prefix(&tag)).and_then(read) {
        return Some(p);
    }
    let kept = std::fs::read_to_string(file(id)?).ok()?;
    let (table, line) = kept.trim_end().split_once(' ')?;
    (table == format!("{:016x}", version())).then(|| read(line)).flatten()
}

/// Reads all of Phoenix's code once and keeps what it finds
pub(super) unsafe fn search(img: &Image) -> Places {
    let t = std::time::Instant::now();
    let places = resolve(&Mapped::new(img));
    let list: Vec<u32> = names().map(|(n, _)| places.get(n as usize).unwrap_or(0) as u32).collect();
    let lost = list.iter().filter(|&&v| v == 0).count();
    crate::log(&format!("native: {} of {} places found in Phoenix build {:016x} ({} ms)", list.len() - lost, list.len(), img.id, t.elapsed().as_millis()));
    if let Some(f) = file(img.id) {
        let _ = f.parent().map(std::fs::create_dir_all);
        let line = list.iter().map(|v| format!("{v:x}")).collect::<Vec<_>>().join(",");
        let _ = std::fs::write(f, format!("{:016x} {line}\n", version()));
    }
    places
}

// ---- checking ---------------------------------------------------------------------------------------

/// An offset in Phoenix's frames or structs that Evi's own code uses: read from Phoenix's code
pub(crate) struct Slot {
    was: u32,
    to: Option<&'static AtomicUsize>,
    /// Another slot this one must stay as far from as it was (fields of one value)
    beside: Option<u32>,
}

impl Slot {
    pub(crate) const fn new(was: u32, to: &'static AtomicUsize) -> Self {
        Self { was, to: Some(to), beside: None }
    }
    pub(crate) const fn beside(was: u32, other: u32) -> Self {
        Self { was, to: None, beside: Some(other) }
    }
}

/// How a place's evidence may differ from the reference build's
#[derive(Default)]
struct Loose {
    /// Bytes that move with every build (relative addresses, a frame's size)
    moving: Vec<usize>,
    /// 32-bit offsets into the frame, and the function they're in; the same one stays the same one
    frame: Vec<usize>,
    function: u32,
    /// 32-bit offsets into structs: the same as they were, unless a slot reads them
    fields: Vec<usize>,
}

/// `name ~ i,..`, `name $ function i,..` and `name % i,..`
fn loose() -> &'static HashMap<u32, Loose> {
    static LOOSE: OnceLock<HashMap<u32, Loose>> = OnceLock::new();
    LOOSE.get_or_init(|| {
        let list = |s: &str| s.split(',').filter_map(hex).collect::<Vec<_>>();
        let mut out: HashMap<u32, Loose> = HashMap::new();
        for line in TABLE.lines() {
            let mut w = line.split(' ');
            let (Some(name), Some(kind), Some(a)) = (w.next().and_then(hex), w.next(), w.next()) else { continue };
            match kind {
                "~" => out.entry(name as u32).or_default().moving = list(a),
                "%" => out.entry(name as u32).or_default().fields = list(a),
                "$" => {
                    let e = out.entry(name as u32).or_default();
                    e.function = hex(a).unwrap_or(0) as u32;
                    e.frame = w.next().map(list).unwrap_or_default();
                }
                _ => {}
            }
        }
        out
    })
}

/// One group's evidence against a build, and the slots it learned
pub(super) struct Checker<'a> {
    places: &'a Places,
    start: usize,
    text: &'a [u8],
    slots: &'static [Slot],
    /// (function, offset then) -> offset now; and back, so two never become one
    frame: HashMap<(u32, u32), u32>,
    taken: HashMap<(u32, u32), u32>,
    learned: HashMap<u32, u32>,
}

impl<'a> Checker<'a> {
    pub(super) fn new(places: &'a Places, start: usize, text: &'a [u8], slots: &'static [Slot]) -> Self {
        Self { places, start, text, slots, frame: HashMap::new(), taken: HashMap::new(), learned: HashMap::new() }
    }

    fn code(&self, name: usize, len: usize) -> Result<&'a [u8], String> {
        let at = self.places.get(name).ok_or_else(|| format!("{name:#x} isn't in this build"))?;
        at.checked_sub(self.start).and_then(|i| self.text.get(i..)?.get(..len)).ok_or_else(|| format!("{name:#x} isn't code"))
    }

    fn learn(&mut self, was: u32, now: u32) -> bool {
        !self.slots.iter().any(|s| s.was == was) || *self.learned.entry(was).or_insert(now) == now
    }

    pub(super) fn evidence(&mut self, name: usize, bytes: &[u8]) -> Result<(), String> {
        let code = self.code(name, bytes.len())?;
        let none = Loose::default();
        let loose = loose().get(&(name as u32)).unwrap_or(&none);
        let differs = || format!("{name:#x} differs");
        let mut skip = vec![false; bytes.len()];
        for &i in &loose.moving {
            if let Some(s) = skip.get_mut(i) {
                *s = true;
            }
        }
        let word = |b: &[u8], i: usize| b.get(i..i + 4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]));
        for (&i, framed) in loose.frame.iter().map(|i| (i, true)).chain(loose.fields.iter().map(|i| (i, false))) {
            let (Some(was), Some(now)) = (word(bytes, i), word(code, i)) else { continue };
            if framed {
                let f = loose.function;
                if *self.frame.entry((f, was)).or_insert(now) != now || *self.taken.entry((f, now)).or_insert(was) != was {
                    return Err(differs());
                }
            } else if !self.slots.iter().any(|s| s.was == was) {
                continue;
            }
            if !self.learn(was, now) {
                return Err(differs());
            }
            skip[i..i + 4].fill(true);
        }
        if bytes.iter().zip(code).zip(&skip).any(|((a, b), skip)| a != b && !skip) {
            return Err(differs());
        }
        Ok(())
    }

    /// `at` still calls `target`
    pub(super) fn call(&self, at: usize, target: usize) -> Result<(), String> {
        let code = self.code(at, 5)?;
        let from = self.places.get(at).ok_or("missing call")? as i64 + 5;
        let to = from + i64::from(i32::from_le_bytes([code[1], code[2], code[3], code[4]]));
        if code[0] != 0xe8 || self.places.get(target).map(|t| t as i64) != Some(to) {
            return Err(format!("{at:#x} no longer calls {target:#x}"));
        }
        Ok(())
    }

    /// Everything the group names was found, and the functions it calls are the ones it knows
    /// (`name # <code>`, one line per known form; `#>` for the function a thunk jumps to)
    pub(super) fn group(&self, group: &str) -> Result<(), String> {
        let mine: Vec<u32> = names().filter(|(_, g)| g.split(',').any(|g| g == group)).map(|n| n.0).collect();
        if let Some(lost) = mine.iter().find(|&&n| self.places.get(n as usize).is_none()) {
            return Err(format!("{lost:#x} isn't in this build"));
        }
        let mut same: HashMap<(u32, bool), bool> = HashMap::new();
        for line in TABLE.lines() {
            let mut w = line.split(' ');
            let (Some(name), Some(kind @ ("#" | "#>")), Some(code)) = (w.next().and_then(hex), w.next(), w.next()) else { continue };
            if !mine.contains(&(name as u32)) {
                continue;
            }
            let ok = Pattern::parse(code).is_some_and(|p| {
                let Some(mut at) = self.places.get(name) else { return false };
                if kind == "#>" {
                    // The thunk's jump is its last instruction; how long it is comes after the code
                    let Some(end) = w.next().and_then(hex) else { return false };
                    let Ok(thunk) = self.code(name, end) else { return false };
                    let d = i32::from_le_bytes(thunk[end - 4..].try_into().unwrap());
                    at = (at as i64 + end as i64 + d as i64) as usize;
                }
                at.checked_sub(self.start).and_then(|i| self.text.get(i..)).is_some_and(|t| p.matches(t))
            });
            *same.entry((name as u32, kind == "#>")).or_default() |= ok;
        }
        match same.iter().find(|e| !e.1) {
            Some(((name, _), _)) => Err(format!("Phoenix changed the function {name:#x}")),
            None => Ok(()),
        }
    }

    /// The slots' offsets in this build
    pub(super) fn slots(&self) -> Result<Vec<(&'static AtomicUsize, usize)>, String> {
        let mut out = Vec::new();
        for s in self.slots {
            let now = *self.learned.get(&s.was).ok_or_else(|| format!("slot {:#x} isn't in the evidence", s.was))?;
            if let Some(other) = s.beside {
                let near = *self.learned.get(&other).ok_or("slot without its neighbour")?;
                if now.wrapping_sub(near) != s.was.wrapping_sub(other) {
                    return Err(format!("slot {:#x} moved away from {other:#x}", s.was));
                }
            }
            if let Some(to) = s.to {
                out.push((to, now as i32 as isize as usize));
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// A PE file on disk, read as `Code` and by the offline checks
    pub(crate) struct File {
        data: Vec<u8>,
        base: u64,
        sections: Vec<(usize, usize, usize)>,
        text: (usize, usize, usize),
        functions: Vec<(usize, usize)>,
        pub(crate) id: u64,
    }

    impl File {
        pub(crate) fn open(path: &std::path::Path) -> Self {
            let data = std::fs::read(path).unwrap();
            let u32_at = |i: usize| u32::from_le_bytes(data[i..i + 4].try_into().unwrap()) as usize;
            let u16_at = |i: usize| u16::from_le_bytes(data[i..i + 2].try_into().unwrap()) as usize;
            let pe = u32_at(0x3c);
            assert_eq!(u32_at(pe), 0x4550);
            let first = pe + 24 + u16_at(pe + 20);
            let end = first + 40 * u16_at(pe + 6);
            let mut id = 0xcbf29ce484222325u64;
            for bytes in [&data[pe + 8..pe + 12], &data[pe + 80..pe + 84], &data[pe + 88..pe + 92], &data[first..end]] {
                for &b in bytes {
                    id = (id ^ b as u64).wrapping_mul(0x100000001b3);
                }
            }
            let header = |i: usize| (u32_at(i + 12), u32_at(i + 20), u32_at(i + 16).min(u32_at(i + 8)));
            let sections: Vec<_> = (first..end).step_by(40).map(header).collect();
            let text = (first..end).step_by(40).find(|&i| data[i..].starts_with(b".text\0")).map(header).unwrap();
            let base = u64::from_le_bytes(data[pe + 48..pe + 56].try_into().unwrap());
            let (at, len) = (u32_at(pe + 24 + 112 + 24), u32_at(pe + 24 + 112 + 28));
            let (va, raw, _) = *sections.iter().find(|s| (s.0..s.0 + s.2).contains(&at)).unwrap();
            let functions = (0..len / 12).map(|i| raw + at - va + i * 12).map(|i| (u32_at(i), u32_at(i + 4))).collect();
            Self { base, sections, text, functions, id, data }
        }
    }

    impl Code for File {
        fn text(&self) -> (usize, &[u8]) {
            (self.text.0, &self.data[self.text.1..self.text.1 + self.text.2])
        }
        fn bytes(&self, at: usize, len: usize) -> Option<&[u8]> {
            let &(va, raw, _) = self.sections.iter().find(|s| at >= s.0 && at + len <= s.0 + s.2)?;
            Some(&self.data[raw + at - va..][..len])
        }
        fn function(&self, at: usize) -> Option<(usize, usize)> {
            let i = self.functions.partition_point(|f| f.0 <= at).checked_sub(1)?;
            Some(self.functions[i]).filter(|f| at < f.1)
        }
        fn offset(&self, pointer: u64) -> Option<usize> {
            pointer.checked_sub(self.base).filter(|&o| o < 1 << 31).map(|o| o as usize)
        }
    }

    #[test]
    fn table_is_whole() {
        let (firsts, routes) = routes();
        let lines = TABLE.lines().filter(|l| l.contains(" = ")).count();
        assert_eq!(routes.len(), lines, "every route reads");
        assert!(firsts.iter().all(|p| p.key().is_some()), "every first pattern has four known bytes to search for");
        let names: Vec<u32> = names().map(|n| n.0).collect();
        assert!(names.is_sorted() && !names.is_empty());
        for r in &routes {
            assert!(names.binary_search(&r.name).is_ok(), "{:#x}", r.name);
        }
        for l in TABLE.lines().filter_map(|l| l.strip_prefix("! ")) {
            assert!(read(l.split_once(' ').unwrap().1).is_some());
        }
    }

    struct Fake {
        code: Vec<u8>,
        data: Vec<u8>,
    }
    const DATA: usize = 0x9000;
    impl Code for Fake {
        fn text(&self) -> (usize, &[u8]) {
            (0x1000, &self.code)
        }
        fn bytes(&self, at: usize, len: usize) -> Option<&[u8]> {
            if at >= DATA { self.data.get(at - DATA..at - DATA + len) } else { self.code.get(at - 0x1000..at - 0x1000 + len) }
        }
        fn function(&self, at: usize) -> Option<(usize, usize)> {
            (at >= 0x1100).then_some((0x1100, 0x1200))
        }
        fn offset(&self, pointer: u64) -> Option<usize> {
            Some(pointer as usize)
        }
    }

    #[test]
    fn routes_follow_calls_tables_and_code_inside() {
        let mut img = Fake { code: vec![0xcc; 0x400], data: vec![0; 0x20] };
        img.code[0x20..0x29].copy_from_slice(&[0x11, 0x22, 0x33, 0x44, 0xe8, 0xd7, 0, 0, 0]);
        img.code[0x130..0x133].copy_from_slice(&[0x48, 0x89, 0xf1]);
        img.data[8..16].copy_from_slice(&0x1130u64.to_le_bytes());
        let p = |s| Pattern::parse(s).unwrap();
        assert_eq!(scan(&img.code, &[p(".11223344e8????????"), p(".cccccccc"), p("??.223344e8")]), [Some(0x20), None, Some(0x20)]);
        let inside = [Step::Follow, Step::Code(p("4889f1"), 1)];
        assert_eq!(walk(&img, 0x1025, &inside), Some(0x1131));
        assert_eq!(walk(&img, 0x1025, &[Step::Follow, Step::Code(p("cc"), 0)]), None, "more than once isn't found");
        assert_eq!(walk(&img, 0x1145, &[Step::Start]), Some(0x1100));
        assert_eq!(walk(&img, DATA, &[Step::Pointer(8), Step::Add(3)]), Some(0x1133));
    }

    #[test]
    fn routes_must_agree() {
        let v = |x: &[(usize, usize)]| agreed(&x.iter().copied().collect());
        assert_eq!(v(&[]), None);
        assert_eq!(v(&[(5, 1)]), Some(5));
        assert_eq!(v(&[(5, 1), (6, 1)]), None);
        assert_eq!(v(&[(5, 3), (6, 1)]), Some(5));
        assert_eq!(v(&[(5, 3), (6, 2)]), None);
    }

    #[test]
    fn unknown_and_kept_builds() {
        let _env = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("evi-places-test-{}", std::process::id()));
        std::env::set_var("LOCALAPPDATA", &dir);
        assert_eq!(known(REF).unwrap().get(0x1234), Some(0x1234));
        let id = 0x0102_0304_0506_0708;
        assert!(known(id).is_none());
        let first = names().next().unwrap().0 as usize;
        let mut list = vec!["0"; names().count()];
        list[0] = "77";
        std::fs::create_dir_all(file(id).unwrap().parent().unwrap()).unwrap();
        let keep = |table: u64, line: &str| std::fs::write(file(id).unwrap(), format!("{table:016x} {line}\n")).unwrap();
        keep(version(), &list.join(","));
        assert_eq!(known(id).unwrap().get(first), Some(0x77));
        keep(version() ^ 1, &list.join(","));
        assert!(known(id).is_none(), "another table's answers aren't used");
        keep(version(), "1,2,3");
        assert!(known(id).is_none(), "a cut off file isn't used");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
