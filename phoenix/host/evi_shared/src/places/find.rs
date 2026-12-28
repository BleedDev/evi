//! Finds the atlas's places in any Phoenix. A function is recognised by its marks (runs of
//! instructions found almost nowhere else) and, separately, by who calls it: a call lines up with
//! the same call in the known build, so where it goes is the function. Both have to agree.
//!
//! Rust compiles generic code once per type, so many functions have near copies that differ in a size
//! or two. Callers can lead to the wrong copy (when Discord changed the type they use), so a function
//! that isn't exactly as it was is held against every other function in the build (`rivals`).
use super::{
    atlas::Atlas,
    code::{align, leads_to, memory, run, Memory, Program, Step, RUN},
};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Debug, Default)]
pub struct Found {
    /// Where it is in this build
    pub at: u32,
    /// Calls and uses that say so, and that say otherwise
    pub agree: usize,
    pub differ: usize,
    /// How much of the function (the longer of the two) is as it was, 0-100
    pub same: u32,
}

impl Found {
    /// Sure enough to call it: most of it is as it was, and those who use it agree
    pub fn sure(&self) -> bool {
        self.same >= 70 && self.differ * 3 <= self.agree
    }
}

pub struct Answer {
    pub places: BTreeMap<u32, Found>,
    /// (function, offset) -> the offset in this build
    pub fields: BTreeMap<(u32, i32), i32>,
}

struct Match {
    start: u32,
    steps: Vec<Step>,
    map: Vec<Option<u32>>,
    /// Steps that are as they were, out of all in the longer of the two
    fit: Fit,
    /// Recognised by its marks alone
    marked: bool,
}

/// How well two functions fit: this many steps the same, out of this many
#[derive(Clone, Copy, Debug)]
struct Fit(usize, usize);
impl Fit {
    fn of(known: &[Step], steps: &[Step], map: &[Option<u32>]) -> Self {
        let same = map.iter().zip(known).filter(|(m, k)| m.is_some_and(|m| steps[m as usize].alike(k))).count();
        Self(same, known.len().max(steps.len()).max(1))
    }
    fn percent(self) -> u32 {
        (self.0 * 100 / self.1) as u32
    }
    fn cmp(self, other: Self) -> std::cmp::Ordering {
        (self.0 * other.1).cmp(&(other.0 * self.1))
    }
}

/// Runs `each` on a few threads, for every 2000 of `n` things. Each thread starts with `begin`.
fn share<T: Send + Default>(n: usize, begin: fn(), each: impl Fn(&mut T, std::ops::Range<usize>) + Sync) -> Vec<T> {
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get() / 2).clamp(1, 6);
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        let all: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    begin();
                    let mut mine = T::default();
                    loop {
                        let from = next.fetch_add(2000, std::sync::atomic::Ordering::Relaxed);
                        if from >= n {
                            return mine;
                        }
                        each(&mut mine, from..n.min(from + 2000));
                    }
                })
            })
            .collect();
        all.into_iter().map(|t| t.join().unwrap()).collect()
    })
}

/// What reading all of Phoenix's code once says
struct Read {
    /// For each function of the atlas: (function here, how many of its marks that has), most first
    marks: Vec<Vec<(u32, usize)>>,
    /// (function here, how many steps of which kinds it has), in order
    kinds: Vec<(u32, Kinds)>,
}

/// How many steps a function has, in groups by what they do. Quick to compare: two functions have at
/// most `Kinds::fit` steps the same.
#[derive(Clone, Copy, Default)]
struct Kinds([u16; 16]);
impl Kinds {
    fn of(steps: &[Step]) -> Self {
        let mut kinds = Self::default();
        steps.iter().for_each(|s| kinds.add(s.full as usize % 16, 1));
        kinds
    }
    fn add(&mut self, kind: usize, n: u16) {
        self.0[kind] = self.0[kind].saturating_add(n);
    }
    fn fit(&self, other: &Self) -> Fit {
        let of = |f: fn(u16, u16) -> u16| self.0.iter().zip(&other.0).map(|(&a, &b)| f(a, b) as usize).sum();
        let len = |k: &Self| k.0.iter().map(|&n| n as usize).sum::<usize>();
        Fit(of(u16::min), len(self).max(len(other)).max(1))
    }
}

fn read(atlas: &Atlas, p: &Program, begin: fn()) -> Read {
    let mut marks: HashMap<u32, Vec<u16>> = HashMap::new();
    for (i, f) in atlas.functions.iter().enumerate() {
        f.marks.iter().for_each(|&m| marks.entry(m).or_default().push(i as u16));
    }
    // Most runs are none of them: one bit says so
    let mut maybe = vec![0u64; 1 << 16];
    marks.keys().for_each(|&m| maybe[(m >> 6) as usize & 0xffff] |= 1 << (m & 63));
    type Mine = (HashMap<(u16, u32), HashSet<u32>>, Vec<(u32, Kinds)>);
    let all: Vec<Mine> = share(p.functions.len(), begin, |(hits, kinds): &mut Mine, which| {
        let mut steps: Vec<Step> = Vec::new();
        for &(start, end, own) in &p.functions[which] {
            steps.clear();
            p.decode(start, end, |i| steps.push(Step::of(i)));
            kinds.push((own, Kinds::of(&steps)));
            for w in steps.windows(RUN) {
                let m = run(w);
                if maybe[(m >> 6) as usize & 0xffff] >> (m & 63) & 1 != 0 {
                    for &f in marks.get(&m).into_iter().flatten() {
                        hits.entry((f, own)).or_default().insert(m);
                    }
                }
            }
        }
    });
    let mut hits: HashMap<(u16, u32), HashSet<u32>> = HashMap::new();
    let mut kinds: Vec<(u32, Kinds)> = Vec::with_capacity(p.functions.len());
    for (h, l) in all {
        h.into_iter().for_each(|(k, v)| hits.entry(k).or_default().extend(v));
        kinds.extend(l);
    }
    let mut marks = vec![Vec::new(); atlas.functions.len()];
    for ((f, own), m) in hits {
        marks[f as usize].push((own, m.len()));
    }
    marks.iter_mut().for_each(|c| c.sort_by_key(|&(own, n)| (std::cmp::Reverse(n), own)));
    // Parts of one function count together
    kinds.sort_unstable_by_key(|k| k.0);
    kinds.dedup_by(|b, a| {
        let one = a.0 == b.0;
        if one {
            b.1.0.iter().enumerate().for_each(|(k, &n)| a.1.add(k, n));
        }
        one
    });
    Read { marks, kinds }
}

/// A function of the atlas, and the one taken for it here
struct Taken {
    function: usize,
    start: u32,
    fit: Fit,
}

/// For each of `taken`: the other functions here that fit the known one best, when that's at least
/// as well as the one taken for it does. Under 70% it's another function altogether.
fn rivals(atlas: &Atlas, p: &Program, parts: &HashMap<u32, Vec<(u32, u32)>>, read: &Read, taken: &[Taken], begin: fn()) -> Vec<Option<(Fit, Vec<u32>)>> {
    let sorted = |steps: &[Step]| {
        let mut v: Vec<(u16, u16)> = steps.iter().map(|s| (s.shape, s.full)).collect();
        v.sort_unstable();
        v
    };
    let known: Vec<_> = taken.iter().map(|t| sorted(&atlas.functions[t.function].steps)).collect();
    let least: Vec<Fit> = taken.iter().map(|t| if t.fit.cmp(Fit(70, 100)).is_lt() { Fit(70, 100) } else { t.fit }).collect();
    let kinds: Vec<Kinds> = taken.iter().map(|t| Kinds::of(&atlas.functions[t.function].steps)).collect();
    let fit = |i: usize, steps: &[Step], bag: &[(u16, u16)]| {
        // The same steps in any order, first: lining them up can only leave fewer
        let (k, mut x, mut y, mut same) = (&known[i], 0, 0, 0);
        while x < k.len() && y < bag.len() {
            match k[x].cmp(&bag[y]) {
                std::cmp::Ordering::Less => x += 1,
                std::cmp::Ordering::Greater => y += 1,
                std::cmp::Ordering::Equal => (x, y, same) = (x + 1, y + 1, same + 1),
            }
        }
        let was = &atlas.functions[taken[i].function].steps;
        Fit(same, k.len().max(steps.len())).cmp(least[i]).is_ge().then(|| Fit::of(was, steps, &align(was, steps))).filter(|f| f.cmp(least[i]).is_ge())
    };
    // A near copy of one with many marks has some of them. One with few may be any.
    let mut some: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    let mut any = Vec::new();
    for (i, t) in taken.iter().enumerate() {
        if atlas.functions[t.function].marks.len() < 12 {
            any.push(i);
            continue;
        }
        read.marks[t.function].iter().for_each(|c| some.entry(c.0).or_default().push(i));
    }
    let all = share(read.kinds.len(), begin, |mine: &mut Vec<(usize, Fit, u32)>, which| {
        for (start, has) in &read.kinds[which] {
            let among = some.get(start).into_iter().flatten().chain(&any).copied();
            let among: Vec<usize> = among.filter(|&i| taken[i].start != *start && has.fit(&kinds[i]).cmp(least[i]).is_ge()).collect();
            if let (false, Some(own)) = (among.is_empty(), parts.get(start)) {
                let steps = p.stream(own);
                let bag = sorted(&steps);
                mine.extend(among.into_iter().filter_map(|i| Some((i, fit(i, &steps, &bag)?, *start))));
            }
        }
    });
    let mut best: Vec<Option<(Fit, Vec<u32>)>> = taken.iter().map(|_| None).collect();
    for (i, fit, start) in all.into_iter().flatten() {
        match &mut best[i] {
            Some((f, starts)) if f.cmp(fit).is_eq() => starts.push(start),
            Some((f, _)) if f.cmp(fit).is_gt() => {}
            b => *b = Some((fit, vec![start])),
        }
    }
    best
}

/// `begin` runs first on each thread this starts, to set its priority: Phoenix may be waiting for the
/// answer, or nobody is and it should stay out of the way
pub fn find(atlas: &Atlas, p: &Program, begin: fn()) -> Answer {
    let parts = p.parts();
    let read = read(atlas, p, begin);
    let line_up = |f: usize, start: u32, marked: bool| -> Option<Match> {
        let steps = match parts.get(&start) {
            Some(own) => p.stream(own),
            None => p.untabled(start)?,
        };
        let known = &atlas.functions[f].steps;
        let map = align(known, &steps);
        let fit = Fit::of(known, &steps, &map);
        Some(Match { start, steps, map, fit, marked })
    };
    let mut matches: Vec<Option<Match>> = atlas
        .functions
        .iter()
        .enumerate()
        .map(|(f, a)| {
            let c = &read.marks[f];
            let &(start, n) = c.first()?;
            let second = c.get(1).map_or(0, |c| c.1);
            // Many marks, some gone; or a small function with few, nearly all there and nowhere else
            let many = n >= 6 && n * 5 >= a.marks.len() && n * 2 >= second * 3;
            let few = n >= 3 && n * 5 >= a.marks.len() * 4 && n >= second * 2;
            // Rewritten in part, but far ahead of every other function
            let ahead = n >= 5 && n >= second * 3;
            (many || few || ahead).then(|| line_up(f, start, true)).flatten().filter(|m| m.fit.percent() >= if many || ahead { 30 } else { 70 })
        })
        .collect();
    let index: HashMap<u32, usize> = atlas.functions.iter().enumerate().map(|(i, f)| (f.start, i)).collect();
    // Every pointer to the start of a function in Phoenix's data
    let mut kept: Vec<(u32, u32)> = Vec::new();
    if !atlas.neighbours.is_empty() {
        p.pointers(|at, to| if p.is_code(to as usize) { kept.push((at, to)) });
    }
    let votes = |matches: &[Option<Match>]| {
        let mut votes: HashMap<u32, HashMap<u32, usize>> = HashMap::new();
        for e in &atlas.edges {
            let Some(m) = &matches[e.function as usize] else { continue };
            let Some(j) = m.map[e.step as usize] else { continue };
            if m.steps[j as usize].shape != atlas.functions[e.function as usize].steps[e.step as usize].shape {
                continue;
            }
            let to = p.instruction(m.steps[j as usize].rva).as_ref().and_then(leads_to);
            if let Some(to) = if e.slot == 0 { to } else { to.and_then(|t| p.pointer(t as usize + 8 * (e.slot as usize - 1))) } {
                *votes.entry(e.to).or_default().entry(to).or_default() += 1;
            }
        }
        let mut tables: HashMap<u32, Vec<(u32, u32, i8)>> = HashMap::new();
        for e in &atlas.neighbours {
            if let Some(m) = &matches[e.function as usize] {
                tables.entry(m.start).or_default().push((e.to, m.start, e.by));
            }
        }
        let mut said: HashSet<(u32, u32, u32)> = HashSet::new();
        for &(at, s) in &kept {
            for &(target, _, by) in tables.get(&s).into_iter().flatten() {
                if let Some(to) = p.pointer((at as i32 + 8 * by as i32) as usize).filter(|&t| p.is_code(t as usize)) {
                    if said.insert((target, s, to)) {
                        *votes.entry(target).or_default().entry(to).or_default() += 1;
                    }
                }
            }
        }
        votes
    };
    // (the one it was last held against all others as, whether it stays what it is then)
    let mut checked: Vec<(Option<u32>, bool)> = vec![(None, false); matches.len()];
    for _ in 0..4 {
        // Those without marks of their own (small, or alike), through their callers
        for _ in 0..8 {
            let v = votes(&matches);
            let mut more = false;
            for (f, a) in atlas.functions.iter().enumerate() {
                let Some(v) = v.get(&a.start) else { continue };
                let total: usize = v.values().sum();
                let Some((&to, &n)) = v.iter().max_by_key(|(&to, &n)| (n, to)) else { continue };
                if n * 4 < total * 3 || checked[f].1 || matches[f].as_ref().is_some_and(|m| m.start == to) {
                    continue;
                }
                // Its marks said another: only believed with several callers against it
                if matches[f].as_ref().is_some_and(|m| m.marked) && n < 3 {
                    continue;
                }
                let new = match p.owner(to) {
                    Some(own) if own == to => line_up(f, to, false),
                    // Not in the table: only when it's plainly this one
                    None if matches[f].is_none() => line_up(f, to, false).filter(|m| m.fit.percent() >= 70),
                    _ => None,
                };
                if new.is_some() {
                    matches[f] = new;
                    more = true;
                }
            }
            if !more {
                break;
            }
        }
        // One that isn't exactly as it was may be a near copy of the right one: is there a better?
        let taken: Vec<Taken> = matches.iter().enumerate().filter_map(|(function, m)| {
            let m = m.as_ref()?;
            (m.fit.0 < m.fit.1 && checked[function].0 != Some(m.start)).then_some(Taken { function, start: m.start, fit: m.fit })
        }).collect();
        if taken.is_empty() {
            break;
        }
        let v = votes(&matches);
        for (t, best) in taken.iter().zip(rivals(atlas, p, &parts, &read, &taken, begin)) {
            checked[t.function].0 = Some(t.start);
            let Some((fit, mut starts)) = best else { continue };
            let tie = fit.cmp(t.fit).is_eq();
            if tie {
                starts.push(t.start);
            }
            // The only one of the best that callers lead to is it. Otherwise nobody can say, unless
            // they fit alike and its marks said this one.
            let called = v.get(&atlas.functions[t.function].start);
            let mut called = starts.iter().filter(|s| called.is_some_and(|c| c.contains_key(s)));
            let it = match (called.next(), called.next()) {
                (Some(&s), None) => Some(s),
                (None, _) if tie && matches[t.function].as_ref().is_some_and(|m| m.marked) => Some(t.start),
                _ => None,
            };
            if it == Some(t.start) {
                continue;
            }
            matches[t.function] = it.and_then(|s| line_up(t.function, s, false));
            checked[t.function].1 = true;
        }
    }
    // Still changing at the end: never held against the others as what it is now
    for (m, c) in matches.iter_mut().zip(&checked) {
        if m.as_ref().is_some_and(|m| m.fit.0 < m.fit.1 && !c.1 && c.0 != Some(m.start)) {
            *m = None;
        }
    }
    let votes = votes(&matches);
    let mut places = BTreeMap::new();
    for &r in &atlas.places {
        // Which of the atlas's functions it's in: the last that starts at or before it and has it
        let inside = index.get(&r).copied().or_else(|| atlas.functions.iter().position(|f| f.steps.iter().any(|s| s.rva == r)));
        let v = votes.get(&inside.map_or(r, |f| atlas.functions[f].start));
        let tally = |to: u32| v.map_or((0, 0), |v| (v.get(&to).copied().unwrap_or(0), v.iter().filter(|x| *x.0 != to).map(|x| *x.1).sum()));
        let found = match inside {
            Some(f) => {
                let Some(m) = &matches[f] else { continue };
                let at = if atlas.functions[f].start == r { Some(m.start) } else {
                    atlas.functions[f].steps.iter().position(|s| s.rva == r).and_then(|k| m.map[k]).map(|j| m.steps[j as usize].rva)
                };
                let (agree, differ) = tally(m.start);
                at.map(|at| Found { at, agree: agree + usize::from(m.marked), differ, same: m.fit.percent() })
            }
            None => v.and_then(|v| v.iter().max_by_key(|(&to, &n)| (n, to))).map(|(&to, _)| {
                let (agree, differ) = tally(to);
                Found { at: to, agree, differ, same: 100 }
            }),
        };
        if let Some(found) = found {
            places.insert(r, found);
        }
    }
    let mut fields = BTreeMap::new();
    for f in &atlas.fields {
        let mut now: HashMap<i64, usize> = HashMap::new();
        for &(function, step) in &f.steps {
            let Some(m) = &matches[function as usize] else { continue };
            let Some(j) = m.map[step as usize] else { continue };
            if let Some(Memory::Field(d)) = p.instruction(m.steps[j as usize].rva).as_ref().map(memory) {
                *now.entry(d).or_default() += 1;
            }
        }
        // Every one of them has to say the same
        if let (1, Some((&d, _))) = (now.len(), now.iter().next()) {
            fields.insert((f.start, f.offset), d as i32);
        }
    }
    Answer { places, fields }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Forty instructions like nobody else's, but for three that say how big the thing is; then calls
    struct Made {
        name: char,
        like: char,
        size: u32,
        calls: &'static str,
        /// In the table of functions, or a small one between them
        tabled: bool,
    }

    fn made(name: char, like: char, size: u32, calls: &'static str) -> Made {
        Made { name, like, size, calls, tabled: true }
    }

    /// A program file with these functions, and where each is
    fn program(test: &str, functions: &[Made]) -> (Program, HashMap<char, u32>) {
        let mut code = Vec::new();
        let (mut starts, mut table, mut calls) = (HashMap::new(), Vec::new(), Vec::new());
        for f in functions {
            code.resize(code.len().next_multiple_of(16) + if f.tabled { 16 } else { 24 }, 0xcc);
            let start = 0x1000 + code.len() as u32;
            starts.insert(f.name, start);
            for k in 0..40u32 {
                // mov dword ptr [rcx+8*k], value
                code.extend([0xc7, 0x81]);
                code.extend((8 * k).to_le_bytes());
                code.extend(if k % 16 == 5 { f.size } else { f.like as u32 * 0x1000 + k }.to_le_bytes());
            }
            for to in f.calls.chars() {
                code.extend([0xe8, 0, 0, 0, 0]);
                calls.push((code.len(), to));
            }
            code.push(0xc3);
            if f.tabled {
                table.extend([start, 0x1000 + code.len() as u32, 0x9000]);
            }
        }
        for (end, to) in calls {
            code[end - 4..end].copy_from_slice(&starts[&to].wrapping_sub(0x1000 + end as u32).to_le_bytes());
        }
        let mut file = vec![0u8; 0x400];
        let mut put = |at: usize, v: u32| file[at..at + 4].copy_from_slice(&v.to_le_bytes());
        put(0x3c, 0x40);
        put(0x40, 0x4550);
        put(0x46, 2);
        put(0x54, 240);
        put(0x40 + 24 + 112 + 24, 0x9010);
        put(0x40 + 24 + 112 + 28, 4 * table.len() as u32);
        // (address, length, where in the file, code or data)
        for (k, (rva, offset, kind)) in [(0x1000, 0x400, 0x6000_0020), (0x9000, 0x8400, 0x4000_0040)].into_iter().enumerate() {
            let at = 0x40 + 24 + 240 + 40 * k;
            [(8, 0x8000), (12, rva), (16, 0x8000), (20, offset), (36, kind)].into_iter().for_each(|(by, v)| put(at + by, v));
        }
        assert!(code.len() < 0x8000);
        file.extend(&code);
        file.resize(0x8400, 0xcc);
        // What unwinding any of them takes (nothing), then the table
        file.push(1);
        file.resize(0x8410, 0);
        table.iter().for_each(|v| file.extend(v.to_le_bytes()));
        file.resize(0x1_0400, 0);
        let path = std::env::temp_dir().join(format!("evi-find-{test}-{}.exe", std::process::id()));
        std::fs::write(&path, file).unwrap();
        (Program::open(&path).unwrap(), starts)
    }

    /// Where 't' (called by a, b, c and d) is found in a build with these functions
    fn found(test: &str, now: &[Made]) -> (Option<Found>, HashMap<char, u32>) {
        let callers = ['a', 'b', 'c', 'd'].map(|c| made(c, c, 1, "t"));
        let (p, starts) = program(&format!("{test}-was"), &callers.into_iter().chain([made('t', 't', 0x568, "")]).collect::<Vec<_>>());
        let atlas = Atlas::make(&p, 1, &BTreeSet::from([starts[&'t']]), &BTreeSet::new(), |_| {});
        let (p, now) = program(test, now);
        let found = find(&atlas, &p, || {}).places.remove(&starts[&'t']);
        for name in [format!("{test}-was"), test.to_string()] {
            let _ = std::fs::remove_file(std::env::temp_dir().join(format!("evi-find-{name}-{}.exe", std::process::id())));
        }
        (found, now)
    }

    #[test]
    fn found_through_its_callers_when_there_is_a_near_copy() {
        let (t, at) = found("both", &[made('w', 't', 0x598, ""), made('t', 't', 0x568, ""), made('a', 'a', 1, "t"), made('b', 'b', 1, "t"), made('c', 'c', 1, "t"), made('d', 'd', 1, "t")]);
        let t = t.unwrap();
        assert_eq!((t.at, t.same, t.sure()), (at[&'t'], 100, true));
    }

    /// Most of its callers moved on to a copy for a bigger thing
    #[test]
    fn a_near_copy_is_not_taken_for_it() {
        let copy = |d: &'static str| [made('w', 't', 0x598, ""), made('t', 't', 0x568, ""), made('a', 'a', 1, "w"), made('b', 'b', 1, "w"), made('c', 'c', 1, "w"), made('d', 'd', 1, d)];
        let (t, at) = found("one", &copy("t"));
        let t = t.unwrap();
        // The right one, but too few say so
        assert_eq!((t.at, t.agree, t.differ, t.sure()), (at[&'t'], 1, 3, false));
        // Nobody says so
        assert!(found("none", &copy("w")).0.is_none());
        // Two that fit alike, and its callers are split over them
        let two = [made('w', 't', 0x598, ""), made('x', 't', 0x5a0, ""), made('a', 'a', 1, "w"), made('b', 'b', 1, "x"), made('c', 'c', 1, "w"), made('d', 'd', 1, "w")];
        assert!(found("two", &two).0.is_none());
    }

    #[test]
    fn one_that_is_not_in_the_table_is_found() {
        let calls = ['a', 'b', 'c', 'd'].map(|c| made(c, c, 1, "t"));
        let [a, b, c, d] = calls;
        let (t, at) = found("small", &[a, b, Made { tabled: false, ..made('t', 't', 0x568, "") }, c, d]);
        let t = t.unwrap();
        assert_ne!(at[&'t'] % 16, 0);
        assert_eq!((t.at, t.same, t.sure()), (at[&'t'], 100, true));
        // Something else there: not it
        let [a, b, c, d] = ['a', 'b', 'c', 'd'].map(|c| made(c, c, 1, "t"));
        assert!(found("other", &[a, b, Made { tabled: false, ..made('t', 'o', 0x568, "") }, c, d]).0.is_none());
    }

    /// `Kinds` only ever says too much, or a better one would be passed over
    #[test]
    fn kinds_never_say_too_little() {
        let steps = |seed: u64| -> Vec<Step> { (0..200u64).map(|k| super::super::code::mix(seed, k)).map(|h| Step { rva: 0, shape: 1, full: h as u16 % 40 }).collect() };
        for seed in 1..20 {
            let (a, b) = (steps(seed), steps(seed + 100));
            let fit = Fit::of(&a, &b, &align(&a, &b));
            assert!(Kinds::of(&a).fit(&Kinds::of(&b)).cmp(fit).is_ge());
        }
    }
}
