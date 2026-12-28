//! What Evi knows about Phoenix's code from the build it was written against: each function it needs
//! (as steps, code.rs), and who calls or uses what. Made by `atlas` (evi_core's bin/atlas.rs), kept in Evi.
use super::code::{leads_to, memory, mix, run, Memory, Program, Step, RUN};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub struct Function {
    pub start: u32,
    pub steps: Vec<Step>,
    /// Runs of steps found almost nowhere else: what it's recognised by
    pub marks: Vec<u32>,
}

/// `function`'s step number `step` leads to `to` (a function, or data), or to a table of functions
/// whose `slot`th (from 1; 0: no table) is `to`
pub struct Edge {
    pub to: u32,
    pub slot: u8,
    pub function: u16,
    pub step: u32,
}

/// `to` is in a table of functions, `by` places after `function` (before, when negative)
pub struct Neighbour {
    pub to: u32,
    pub function: u16,
    pub by: i8,
}

/// The steps of a function that read or write the field at `offset`
pub struct Field {
    pub start: u32,
    pub offset: i32,
    pub steps: Vec<(u16, u32)>,
}

#[derive(Default)]
pub struct Atlas {
    pub build: u64,
    /// The places wanted, in order: answers are kept in this order
    pub places: Vec<u32>,
    pub functions: Vec<Function>,
    pub edges: Vec<Edge>,
    pub neighbours: Vec<Neighbour>,
    pub fields: Vec<Field>,
}

const MAGIC: u32 = 0x5e71_0001;
const MARKS: usize = 224;
const CALLERS: usize = 7;
/// The longest table of functions looked at (a trait's methods, after drop, size and align)
const SLOTS: u32 = 12;

struct Out(Vec<u8>);
impl Out {
    fn n(&mut self, mut v: u64) {
        while v >= 0x80 {
            self.0.push(v as u8 | 0x80);
            v >>= 7;
        }
        self.0.push(v as u8);
    }
}
struct In<'a>(&'a [u8]);
impl In<'_> {
    fn n(&mut self) -> Option<u64> {
        let (mut v, mut shift) = (0u64, 0);
        loop {
            let (&b, rest) = self.0.split_first()?;
            self.0 = rest;
            v |= u64::from(b & 0x7f).checked_shl(shift)?;
            if b < 0x80 {
                return Some(v);
            }
            shift += 7;
        }
    }
    fn u16(&mut self) -> Option<u16> {
        let (a, rest) = self.0.split_first_chunk::<2>()?;
        self.0 = rest;
        Some(u16::from_le_bytes(*a))
    }
}

impl Atlas {
    pub fn save(&self) -> Vec<u8> {
        let mut o = Out(Vec::new());
        o.n(MAGIC as u64);
        o.n(self.build);
        o.n(self.places.len() as u64);
        self.places.iter().for_each(|&p| o.n(p as u64));
        o.n(self.functions.len() as u64);
        for f in &self.functions {
            o.n(f.start as u64);
            o.n(f.steps.len() as u64);
            let mut last = f.start as i64;
            for s in &f.steps {
                let d = s.rva as i64 - last;
                o.n(((d << 1) ^ (d >> 63)) as u64);
                last = s.rva as i64;
            }
            f.steps.iter().for_each(|s| o.0.extend(s.shape.to_le_bytes()));
            // Most have no constant or field: said with the same number as the shape's own
            f.steps.iter().for_each(|s| o.0.extend(s.full.to_le_bytes()));
            o.n(f.marks.len() as u64);
            f.marks.iter().for_each(|&m| o.n(m as u64));
        }
        o.n(self.edges.len() as u64);
        for e in &self.edges {
            [e.to as u64, e.slot as u64, e.function as u64, e.step as u64].into_iter().for_each(|v| o.n(v));
        }
        o.n(self.neighbours.len() as u64);
        for e in &self.neighbours {
            [e.to as u64, e.function as u64, e.by as u8 as u64].into_iter().for_each(|v| o.n(v));
        }
        o.n(self.fields.len() as u64);
        for f in &self.fields {
            [f.start as u64, f.offset as u64, f.steps.len() as u64].into_iter().for_each(|v| o.n(v));
            f.steps.iter().for_each(|&(f, s)| {
                o.n(f as u64);
                o.n(s as u64);
            });
        }
        o.0
    }

    pub fn read(bytes: &[u8]) -> Option<Self> {
        let mut i = In(bytes);
        if i.n()? != MAGIC as u64 {
            return None;
        }
        let build = i.n()?;
        let places = (0..i.n()?).map(|_| i.n().map(|v| v as u32)).collect::<Option<_>>()?;
        let mut functions = Vec::new();
        for _ in 0..i.n()? {
            let start = i.n()? as u32;
            let n = i.n()? as usize;
            let mut last = start as i64;
            let mut steps = Vec::with_capacity(n);
            for _ in 0..n {
                let z = i.n()?;
                last += (z >> 1) as i64 ^ -((z & 1) as i64);
                steps.push(Step { rva: last as u32, shape: 0, full: 0 });
            }
            for s in &mut steps {
                s.shape = i.u16()?;
            }
            for s in &mut steps {
                s.full = i.u16()?;
            }
            let marks = (0..i.n()?).map(|_| i.n().map(|v| v as u32)).collect::<Option<_>>()?;
            functions.push(Function { start, steps, marks });
        }
        let edges = (0..i.n()?).map(|_| Some(Edge { to: i.n()? as u32, slot: i.n()? as u8, function: i.n()? as u16, step: i.n()? as u32 })).collect::<Option<_>>()?;
        let neighbours = (0..i.n()?).map(|_| Some(Neighbour { to: i.n()? as u32, function: i.n()? as u16, by: i.n()? as u8 as i8 })).collect::<Option<_>>()?;
        let mut fields = Vec::new();
        for _ in 0..i.n()? {
            let (start, offset) = (i.n()? as u32, i.n()? as i32);
            let steps = (0..i.n()?).map(|_| Some((i.n()? as u16, i.n()? as u32))).collect::<Option<_>>()?;
            fields.push(Field { start, offset, steps });
        }
        Some(Self { build, places, functions, edges, neighbours, fields })
    }

    /// From the build Evi's hooks were written against. `fields`: (function, offset)
    pub fn make(p: &Program, build: u64, places: &BTreeSet<u32>, fields: &BTreeSet<(u32, i32)>, say: impl Fn(String)) -> Self {
        let parts = p.parts();
        let mut wanted: BTreeSet<u32> = places.iter().chain(fields.iter().map(|f| &f.0)).filter_map(|&r| p.owner(r)).collect();
        let mut often = vec![0u8; 1 << 27];
        for list in parts.values() {
            p.stream(list).windows(RUN).for_each(|w| {
                let n = &mut often[run(w) as usize >> 5];
                *n = n.saturating_add(1);
            });
        }
        let mut good: HashMap<u32, (usize, usize)> = HashMap::new();
        let mut rare = |own: u32| {
            *good.entry(own).or_insert_with(|| {
                let steps = p.stream(&parts[&own]);
                (steps.windows(RUN).filter(|w| often[run(w) as usize >> 5] == 1).count(), steps.len())
            })
        };
        // What has to be found through others: functions, the tiny ones without an entry, data.
        // Those others may need finding through their own users first, a few steps up
        let mut users: BTreeMap<u32, Vec<(u32, u32, u8)>> = BTreeMap::new();
        let mut targets: BTreeSet<u32> = wanted.iter().copied().chain(places.iter().copied().filter(|&r| p.owner(r).is_none())).collect();
        let mut beside: Vec<(u32, u32, i8)> = Vec::new();
        for round in 0..4 {
            let new: BTreeSet<u32> = targets.iter().copied().filter(|t| !users.contains_key(t)).collect();
            if new.is_empty() {
                break;
            }
            users.extend(new.iter().map(|&t| (t, Vec::new())));
            // Tables a new target is in: (where a table may start) -> (target, slot)
            let mut tables: HashMap<u32, Vec<(u32, u8)>> = HashMap::new();
            p.pointers(|at, to| {
                if new.contains(&to) && p.is_code(to as usize) {
                    (0..SLOTS).for_each(|k| tables.entry(at - 8 * k).or_default().push((to, k as u8 + 1)));
                }
            });
            for &(start, end, own) in &p.functions {
                p.decode(start, end, |i| {
                    let Some(to) = leads_to(i) else { return };
                    if new.contains(&to) {
                        users.get_mut(&to).unwrap().push((own, i.ip() as u32, 0));
                    }
                    for &(target, slot) in tables.get(&to).into_iter().flatten() {
                        users.get_mut(&target).unwrap().push((own, i.ip() as u32, slot));
                    }
                });
            }
            // Those with too few users: easily recognised functions in the same table
            let few: HashSet<u32> = new.iter().copied().filter(|t| p.is_code(*t as usize) && users[t].iter().filter(|u| rare(u.0).0 >= 12).map(|u| u.0).collect::<BTreeSet<_>>().len() < 2).collect();
            let mut near: BTreeMap<u32, Vec<(usize, u32, i8)>> = BTreeMap::new();
            p.pointers(|at, to| {
                if few.contains(&to) {
                    for by in -(SLOTS as i32)..=SLOTS as i32 {
                        let Some(s) = p.pointer((at as i32 + 8 * by) as usize).filter(|&s| s != to && p.owner(s) == Some(s)) else { continue };
                        let (n, len) = rare(s);
                        if n >= 20 && len < 9000 {
                            // `to` from `s`: the other way
                            near.entry(to).or_default().push((n.min(200), s, -by as i8));
                        }
                    }
                }
            });
            for (to, mut list) in near {
                list.sort_unstable_by_key(|&(n, s, by)| (std::cmp::Reverse(n), by.unsigned_abs(), s));
                list.dedup_by_key(|l| l.1);
                for (_, s, by) in list.into_iter().take(3) {
                    wanted.insert(s);
                    beside.push((to, s, by));
                }
            }
            for &t in &new {
                // The table that starts closest is the one it's in
                if let Some(least) = users[&t].iter().map(|u| u.2).filter(|&s| s > 0).min() {
                    users.get_mut(&t).unwrap().retain(|u| u.2 == 0 || u.2 == least);
                }
                let by: BTreeSet<u32> = users[&t].iter().map(|u| u.0).filter(|&u| u != t).collect();
                let mut by: Vec<(usize, u32)> = by.into_iter().take(600).map(|u| {
                    let (n, len) = rare(u);
                    (if (40..4000).contains(&len) { (n * 1000 / len + n.min(400)) * usize::from(n >= 12) } else { 0 }, u)
                }).collect();
                by.sort_unstable_by_key(|&(n, u)| (!wanted.contains(&u) || n == 0, std::cmp::Reverse(n), u));
                let sure = by.iter().filter(|b| b.0 > 0).count();
                if by.is_empty() && !beside.iter().any(|b| b.0 == t) {
                    say(format!("{t:#x}: nothing uses it"));
                }
                // Not recognisable itself: taken when there's too little else, and found through its own users
                let take = if sure >= 2 { CALLERS.min(sure) } else { (sure + 2).min(by.len()) };
                for &(n, u) in &by[..take] {
                    wanted.insert(u);
                    if n == 0 && round < 3 {
                        targets.insert(u);
                    }
                }
            }
        }
        let functions: Vec<Function> = wanted
            .iter()
            .map(|&start| {
                let steps = p.stream(&parts[&start]);
                let mut runs: Vec<(u8, usize, u32)> = steps.windows(RUN).enumerate().map(|(i, w)| (run(w), i)).map(|(h, i)| (often[h as usize >> 5], i, h)).collect();
                // The rarest, spread over the function
                let ones = runs.iter().filter(|r| r.0 == 1).count();
                let every = (ones / MARKS).max(1);
                runs.sort_by_key(|&(n, i, _)| (n, i % every, i));
                let mut marks: Vec<u32> = runs.into_iter().take_while(|r| r.0 <= 4).map(|r| r.2).take(MARKS).collect();
                marks.sort_unstable();
                marks.dedup();
                Function { start, steps, marks }
            })
            .collect();
        let index: HashMap<u32, usize> = functions.iter().enumerate().map(|(i, f)| (f.start, i)).collect();
        let neighbours = beside.iter().filter_map(|&(to, s, by)| Some(Neighbour { to, function: *index.get(&s)? as u16, by })).collect();
        let mut edges = Vec::new();
        for (&to, list) in &users {
            let mut per: HashMap<u32, usize> = HashMap::new();
            for &(own, at, slot) in list {
                let Some(&function) = index.get(&own) else { continue };
                let n = per.entry(own).or_default();
                *n += 1;
                if *n > 6 {
                    continue;
                }
                if let Some(step) = functions[function].steps.iter().position(|s| s.rva == at) {
                    edges.push(Edge { to, slot, function: function as u16, step: step as u32 });
                }
            }
        }
        let fields = fields
            .iter()
            .map(|&(start, offset)| {
                let mut steps = Vec::new();
                if let Some(&f) = p.owner(start).and_then(|o| index.get(&o)) {
                    for (k, s) in functions[f].steps.iter().enumerate() {
                        if p.instruction(s.rva).is_some_and(|i| memory(&i) == Memory::Field(offset as i64)) {
                            steps.push((f as u16, k as u32));
                        }
                    }
                }
                if steps.is_empty() {
                    say(format!("{start:#x}: nothing in it uses field {offset:#x}"));
                }
                Field { start, offset, steps }
            })
            .collect();
        for &r in places {
            if let Some(&f) = p.owner(r).and_then(|o| index.get(&o)) {
                if !functions[f].steps.iter().any(|s| s.rva == r) {
                    say(format!("{r:#x}: not the start of an instruction"));
                }
            }
        }
        Self { build, places: places.iter().copied().collect(), functions, edges, neighbours, fields }
    }

    /// Changes with what's in it: answers found with another atlas aren't mixed up with this one's
    pub fn mark(bytes: &[u8]) -> u32 {
        bytes.chunks(8).fold(11, |h, c| mix(h, c.iter().fold(0, |v, &b| v << 8 | b as u64))) as u32
    }
}
