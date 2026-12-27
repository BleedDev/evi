//! Phoenix's program file as code: its sections, its functions (from the exception table) and their
//! instructions, each boiled down to what stays the same when Phoenix is built again. Addresses,
//! registers and places on the stack move with every build; what an instruction does, the constants
//! it uses and the fields it reads don't, unless Discord changed that code.
use iced_x86::{Decoder, DecoderOptions, FlowControl, Instruction, Mnemonic, OpKind, Register};
use std::{collections::HashMap, fs::File, path::Path};
#[cfg(windows)]
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::Memory::{CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READONLY},
};

// (this file is the starter's too, where it has another name's folder)
#[path = "elf.rs"]
mod elf;

struct Section {
    rva: usize,
    len: usize,
    offset: usize,
    code: bool,
}

/// The file on disk, not the running copy: Evi's own hooks (and anyone else's) aren't in it
pub struct Program {
    view: *const u8,
    len: usize,
    sections: Vec<Section>,
    /// Where the file says it wants to be loaded: pointers in its data count from here
    pub prefers: u64,
    /// (start, end, start of the function it belongs to)
    pub functions: Vec<(u32, u32, u32)>,
    /// Linux's: every pointer in its data, as (where it is, where it points), and which of them are the
    /// table that calls go through
    links: Vec<(u32, u32)>,
    table: std::ops::Range<u32>,
}
unsafe impl Send for Program {}
unsafe impl Sync for Program {}

impl Drop for Program {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.view as *mut _ });
        }
        #[cfg(unix)]
        unsafe {
            libc::munmap(self.view as *mut _, self.len);
        }
    }
}

impl Program {
    pub fn open(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| e.to_string())?;
        let len = file.metadata().map_err(|e| e.to_string())?.len() as usize;
        #[cfg(windows)]
        let view = unsafe {
            use std::os::windows::io::AsRawHandle;
            let map = CreateFileMappingW(HANDLE(file.as_raw_handle()), None, PAGE_READONLY, 0, 0, None).map_err(|e| e.to_string())?;
            let view = MapViewOfFile(map, FILE_MAP_READ, 0, 0, 0);
            let _ = CloseHandle(map);
            view.Value as *const u8
        };
        #[cfg(unix)]
        let view = unsafe {
            use std::os::fd::AsRawFd;
            let view = libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_PRIVATE, file.as_raw_fd(), 0);
            if view == libc::MAP_FAILED { std::ptr::null() } else { view as *const u8 }
        };
        if view.is_null() {
            return Err("Phoenix's file can't be read".into());
        }
        let mut p = Self { view, len, sections: Vec::new(), prefers: 0, functions: Vec::new(), links: Vec::new(), table: 0..0 };
        p.headers().ok_or("not a program file")?;
        Ok(p)
    }

    fn file(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.view, self.len) }
    }

    fn headers(&mut self) -> Option<()> {
        let f = self.file();
        if f.starts_with(b"\x7fELF") {
            let read = elf::read(f)?;
            (self.sections, self.functions, self.links, self.table) = (read.sections, read.functions, read.links, read.table);
            return Some(());
        }
        let u16_at = |i: usize| Some(u16::from_le_bytes(f.get(i..i + 2)?.try_into().ok()?) as usize);
        let u32_at = |i: usize| Some(u32::from_le_bytes(f.get(i..i + 4)?.try_into().ok()?) as usize);
        let pe = u32_at(0x3c)?;
        if u32_at(pe)? != 0x4550 {
            return None;
        }
        let first = pe + 24 + u16_at(pe + 20)?;
        let prefers = u64::from_le_bytes(f.get(pe + 48..pe + 56)?.try_into().ok()?);
        let (table, size) = (u32_at(pe + 24 + 112 + 24)?, u32_at(pe + 24 + 112 + 28)?);
        let mut sections = Vec::new();
        for i in 0..u16_at(pe + 6)? {
            let s = first + 40 * i;
            sections.push(Section { rva: u32_at(s + 12)?, len: u32_at(s + 8)?.min(u32_at(s + 16)?), offset: u32_at(s + 20)?, code: u32_at(s + 36)? & 0x2000_0000 != 0 });
        }
        self.sections = sections;
        self.prefers = prefers;
        let entries = self.at(table, size)?;
        let word = |b: &[u8], i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        let mut functions = Vec::with_capacity(size / 12);
        for e in entries.chunks_exact(12) {
            let (start, end) = (word(e, 0), word(e, 4));
            if end <= start {
                continue;
            }
            let (mut own, mut unwind) = (start, word(e, 8));
            for _ in 0..8 {
                let Some(head) = self.at(unwind as usize & !1, 4) else { break };
                if (head[0] >> 3) & 4 == 0 {
                    break;
                }
                let Some(up) = self.at((unwind as usize & !1) + 4 + ((head[2] as usize + 1) & !1) * 2, 12) else { break };
                (own, unwind) = (word(up, 0), word(up, 8));
            }
            functions.push((start, end, own));
        }
        functions.sort_unstable();
        // The tiniest functions (no frame, nothing to unwind) aren't in the table: they're what's
        // between the others, with padding around each
        let mut tiny = Vec::new();
        for pair in functions.windows(2) {
            let (from, to) = (pair[0].1, pair[1].0);
            if to <= from || !self.is_code(from as usize) {
                continue;
            }
            let Some(gap) = self.at(from as usize, (to - from) as usize) else { continue };
            let mut i = 0;
            while i < gap.len() {
                if gap[i] == 0xcc {
                    i += 1;
                    continue;
                }
                // Padding is at least two of them, up to the next multiple of 16
                let end = (i + 1..gap.len()).find(|&k| gap[k] == 0xcc && gap[k..].iter().position(|&b| b != 0xcc).is_none_or(|n| (from as usize + k + n) % 16 == 0)).unwrap_or(gap.len());
                let start = from + i as u32;
                if start % 16 == 0 {
                    tiny.push((start, from + end as u32, start));
                }
                i = end;
            }
        }
        functions.extend(tiny);
        functions.sort_unstable();
        self.functions = functions;
        Some(())
    }

    pub fn at(&self, rva: usize, n: usize) -> Option<&[u8]> {
        let s = self.sections.iter().find(|s| rva >= s.rva && rva - s.rva + n <= s.len)?;
        self.file().get(s.offset + rva - s.rva..)?.get(..n)
    }

    /// The address kept in Phoenix's data at `rva` (a table of functions, say), as an offset
    pub fn pointer(&self, rva: usize) -> Option<u32> {
        if !self.links.is_empty() {
            let i = self.links.binary_search_by_key(&u32::try_from(rva).ok()?, |l| l.0).ok()?;
            return Some(self.links[i].1);
        }
        let v = u64::from_le_bytes(self.at(rva, 8)?.try_into().ok()?);
        u32::try_from(v.checked_sub(self.prefers)?).ok()
    }

    /// Every pointer in the data sections, as (where it is, where it points)
    pub fn pointers(&self, mut each: impl FnMut(u32, u32)) {
        if !self.links.is_empty() {
            return self.links.iter().for_each(|l| each(l.0, l.1));
        }
        for s in self.sections.iter().filter(|s| !s.code) {
            let Some(bytes) = self.at(s.rva, s.len & !7) else { continue };
            for (k, b) in bytes.chunks_exact(8).enumerate() {
                let v = u64::from_le_bytes(b.try_into().unwrap()).wrapping_sub(self.prefers);
                if v > 0 && v < u32::MAX as u64 {
                    each((s.rva + k * 8) as u32, v as u32);
                }
            }
        }
    }

    pub fn is_code(&self, rva: usize) -> bool {
        self.sections.iter().any(|s| s.code && rva >= s.rva && rva - s.rva < s.len)
    }

    /// The start of the function `rva` is in. A few tiny ones have no entry in the table: None
    pub fn owner(&self, rva: u32) -> Option<u32> {
        let i = self.functions.partition_point(|f| f.0 <= rva).checked_sub(1)?;
        (rva < self.functions[i].1).then_some(self.functions[i].2)
    }

    /// Every part of each function, by its start
    pub fn parts(&self) -> HashMap<u32, Vec<(u32, u32)>> {
        let mut parts: HashMap<u32, Vec<(u32, u32)>> = HashMap::with_capacity(self.functions.len());
        for &(start, end, own) in &self.functions {
            parts.entry(own).or_default().push((start, end));
        }
        parts
    }

    pub fn decode(&self, start: u32, end: u32, mut each: impl FnMut(&Instruction)) {
        let Some(bytes) = self.at(start as usize, (end - start) as usize) else { return };
        let mut d = Decoder::with_ip(64, bytes, start as u64, DecoderOptions::NONE);
        let mut i = Instruction::default();
        while d.can_decode() {
            d.decode_out(&mut i);
            if i.is_invalid() {
                return;
            }
            // Padding between instructions; the one-byte kind after a call is part of the code
            if i.mnemonic() != Mnemonic::Int3 && (i.mnemonic() != Mnemonic::Nop || i.len() == 1) {
                each(&i);
            }
        }
    }

    pub fn stream(&self, parts: &[(u32, u32)]) -> Vec<Step> {
        let mut out = Vec::new();
        for &(start, end) in parts {
            self.decode(start, end, |i| out.push(self.step(i)));
        }
        out
    }

    /// Whether `i` calls, or goes on at, what a pointer in Linux's table leads to. Another program there
    /// would name it directly, and the next build may too
    fn goes_through(&self, i: &Instruction) -> bool {
        !self.links.is_empty() && matches!(i.mnemonic(), Mnemonic::Call | Mnemonic::Jmp) && matches!(memory(i), Memory::Address(_))
    }

    pub fn step(&self, i: &Instruction) -> Step {
        if self.goes_through(i) { Step::direct(i) } else { Step::of(i) }
    }

    /// `leads_to`, up to the function (or the data) itself where that's through Linux's table
    pub fn leads_to(&self, i: &Instruction) -> Option<u32> {
        let to = leads_to(i)?;
        let through = self.goes_through(i) || i.mnemonic() == Mnemonic::Mov && self.table.contains(&to);
        Some(if through { self.pointer(to as usize).unwrap_or(to) } else { to })
    }

    /// The function at `rva` when it's one of the smallest: they aren't in the table (nothing to
    /// unwind) and may start anywhere. Up to where it returns or goes on elsewhere for good.
    pub fn untabled(&self, rva: u32) -> Option<Vec<Step>> {
        if !self.is_code(rva as usize) || self.owner(rva).is_some() {
            return None;
        }
        let next = self.functions.get(self.functions.partition_point(|f| f.0 <= rva))?.0;
        let mut steps = Vec::new();
        // How far its own jumps reach
        let mut reach = 0;
        let mut ended = false;
        self.decode(rva, next.min(rva + 0x1000), |i| {
            if ended {
                return;
            }
            steps.push(self.step(i));
            let to = if is_branch(i) && i.mnemonic() != Mnemonic::Call { i.near_branch_target() } else { 0 };
            if to < next as u64 {
                reach = reach.max(to);
            }
            ended = matches!(i.flow_control(), FlowControl::Return | FlowControl::UnconditionalBranch | FlowControl::IndirectBranch) && reach <= i.ip();
        });
        ended.then_some(steps)
    }

    pub fn instruction(&self, rva: u32) -> Option<Instruction> {
        let bytes = (1..=15).rev().find_map(|n| self.at(rva as usize, n))?;
        let i = Decoder::with_ip(64, bytes, rva as u64, DecoderOptions::NONE).decode();
        (!i.is_invalid()).then_some(i)
    }
}

/// One instruction as it's compared between builds
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    pub rva: u32,
    /// What it does and to what kind of thing
    pub shape: u16,
    /// That, and its constants and field offsets
    pub full: u16,
}

pub fn mix(mut h: u64, v: u64) -> u64 {
    h = (h ^ v).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    h ^ (h >> 29)
}

/// Memory it names: on the stack (its place moves), at an address (moves too), or a field
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Memory {
    None,
    Stack(Register, i64),
    Address(u64),
    Field(i64),
}

pub fn memory(i: &Instruction) -> Memory {
    if !(0..i.op_count()).any(|k| i.op_kind(k) == OpKind::Memory) {
        return Memory::None;
    }
    if i.is_ip_rel_memory_operand() {
        return Memory::Address(i.memory_displacement64());
    }
    match i.memory_base() {
        b @ (Register::RSP | Register::RBP) => Memory::Stack(b, i.memory_displacement64() as i64),
        _ => Memory::Field(i.memory_displacement64() as i64),
    }
}

pub fn is_branch(i: &Instruction) -> bool {
    (0..i.op_count()).any(|k| matches!(i.op_kind(k), OpKind::NearBranch64 | OpKind::NearBranch32 | OpKind::NearBranch16))
}

/// The constant it uses, but not the size of a stack frame
pub fn constant(i: &Instruction) -> Option<u64> {
    if i.op_count() > 0 && i.op_kind(0) == OpKind::Register && i.op0_register() == Register::RSP {
        return None;
    }
    (0..i.op_count()).find_map(|k| match i.op_kind(k) {
        OpKind::Immediate8 | OpKind::Immediate16 | OpKind::Immediate32 | OpKind::Immediate64 | OpKind::Immediate8to16 | OpKind::Immediate8to32 | OpKind::Immediate8to64 | OpKind::Immediate32to64 => Some(i.immediate(k)),
        _ => None,
    })
}

/// Where a call, jump or `lea` leads: another function, or a piece of data
pub fn leads_to(i: &Instruction) -> Option<u32> {
    if is_branch(i) && matches!(i.mnemonic(), Mnemonic::Call | Mnemonic::Jmp) {
        return u32::try_from(i.near_branch_target()).ok();
    }
    match memory(i) {
        Memory::Address(a) => u32::try_from(a).ok(),
        _ => None,
    }
}

/// The whole instructions in `bytes`, found at `rva`; a cut-off last one is left out
pub fn instructions(rva: u32, bytes: &[u8]) -> Vec<Instruction> {
    Decoder::with_ip(64, bytes, rva as u64, DecoderOptions::NONE).into_iter().take_while(|i| !i.is_invalid()).collect()
}

/// The same work in two builds: the same operation on the same kinds of things, with the same
/// constants and field offsets. Registers, places on the stack and addresses may differ.
pub fn alike(a: &Instruction, b: &Instruction) -> bool {
    alike_but_moved(a, b) && match (memory(a), memory(b)) {
        (Memory::Field(p), Memory::Field(q)) => p == q,
        _ => true,
    }
}

/// The same, but the field it uses may be at another offset
pub fn alike_but_moved(a: &Instruction, b: &Instruction) -> bool {
    a.mnemonic() == b.mnemonic() && Step::of(a).shape == Step::of(b).shape && constant(a) == constant(b)
}

/// The same, but the constant it uses may be another: where a field is, added to an address after
pub fn alike_but_for_the_constant(a: &Instruction, b: &Instruction) -> bool {
    a.mnemonic() == b.mnemonic() && Step::of(a).shape == Step::of(b).shape && constant(a).is_some() && constant(b).is_some()
}

impl Step {
    /// The same work, with the same constants and field offsets
    pub fn alike(&self, other: &Self) -> bool {
        self.full == other.full && self.shape == other.shape
    }

    /// A call or jump, however it's written, as `of` has the plain kind
    fn direct(i: &Instruction) -> Self {
        let h = mix(mix(1, i.mnemonic() as u64), 0x300);
        Self { rva: i.ip() as u32, shape: (h >> 16) as u16, full: (h >> 24) as u16 }
    }

    pub fn of(i: &Instruction) -> Self {
        let mut h = mix(1, i.mnemonic() as u64);
        let mem = memory(i);
        for k in 0..i.op_count() {
            h = mix(h, match i.op_kind(k) {
                OpKind::Register => 0x100 + i.op_register(k).size() as u64,
                OpKind::Memory => 0x200 + i.memory_size().size() as u64 * 4 + match mem {
                    Memory::Stack(..) => 1,
                    Memory::Address(_) => 2,
                    _ => 3,
                },
                OpKind::NearBranch16 | OpKind::NearBranch32 | OpKind::NearBranch64 => 0x300,
                _ => 0x400,
            });
        }
        let shape = (h >> 16) as u16;
        if let Memory::Field(d) = mem {
            h = mix(h, d as u64 ^ 0x5555);
        }
        if let Some(c) = constant(i) {
            h = mix(h, c ^ 0x7777);
        }
        Self { rva: i.ip() as u32, shape, full: (h >> 24) as u16 }
    }
}

/// A run of `N` instructions, as one number
pub const RUN: usize = 4;
pub fn run(s: &[Step]) -> u32 {
    let mut h = 7;
    for x in &s[..RUN] {
        h = mix(h, (x.shape as u64) << 16 | x.full as u64);
    }
    (h >> 20) as u32
}

/// The same code in two builds: for each instruction of `a`, its place in `b`
pub fn align(a: &[Step], b: &[Step]) -> Vec<Option<u32>> {
    let mut out = vec![None; a.len()];
    segment(a, b, 0, a.len(), 0, b.len(), &mut out, 0);
    out
}

#[allow(clippy::too_many_arguments)]
fn segment(a: &[Step], b: &[Step], mut a0: usize, mut a1: usize, mut b0: usize, mut b1: usize, out: &mut [Option<u32>], depth: usize) {
    let same = Step::alike;
    while a0 < a1 && b0 < b1 && same(&a[a0], &b[b0]) {
        out[a0] = Some(b0 as u32);
        (a0, b0) = (a0 + 1, b0 + 1);
    }
    while a0 < a1 && b0 < b1 && same(&a[a1 - 1], &b[b1 - 1]) {
        (a1, b1) = (a1 - 1, b1 - 1);
        out[a1] = Some(b1 as u32);
    }
    let (n, m) = (a1 - a0, b1 - b0);
    if n == 0 || m == 0 {
        return;
    }
    if n * m <= 400_000 {
        return table(a, b, a0, a1, b0, b1, out);
    }
    if depth > 40 {
        return;
    }
    // Runs that are in both once, in the same order in both
    for len in [12, 8, 5, 3] {
        let once = |s: &[Step], from: usize, to: usize| {
            let mut seen: HashMap<u64, Option<usize>> = HashMap::new();
            for i in from..(to + 1).saturating_sub(len) {
                let h = s[i..i + len].iter().fold(3, |h, x| mix(h, (x.shape as u64) << 16 | x.full as u64));
                seen.entry(h).and_modify(|e| *e = None).or_insert(Some(i));
            }
            seen
        };
        let (left, right) = (once(a, a0, a1), once(b, b0, b1));
        let mut pairs: Vec<(usize, usize)> = left.iter().filter_map(|(h, i)| Some(((*i)?, (*right.get(h)?)?))).collect();
        if pairs.is_empty() {
            continue;
        }
        pairs.sort_unstable();
        // The longest list of them that goes forward in both
        let (mut tails, mut before): (Vec<usize>, Vec<usize>) = (Vec::new(), vec![usize::MAX; pairs.len()]);
        for i in 0..pairs.len() {
            let at = tails.partition_point(|&t| pairs[t].1 < pairs[i].1);
            if at > 0 {
                before[i] = tails[at - 1];
            }
            if at == tails.len() { tails.push(i) } else { tails[at] = i }
        }
        let mut chain = Vec::new();
        let mut i = *tails.last().unwrap();
        while i != usize::MAX {
            chain.push(pairs[i]);
            i = before[i];
        }
        chain.reverse();
        let (mut pa, mut pb) = (a0, b0);
        for (x, y) in chain {
            if x < pa || y < pb {
                continue;
            }
            segment(a, b, pa, x, pb, y, out, depth + 1);
            for k in 0..len {
                out[x + k] = Some((y + k) as u32);
            }
            (pa, pb) = (x + len, y + len);
        }
        return segment(a, b, pa, a1, pb, b1, out, depth + 1);
    }
}

/// Small pieces: the best way to line them up, a changed constant or field still counting for some
fn table(a: &[Step], b: &[Step], a0: usize, a1: usize, b0: usize, b1: usize, out: &mut [Option<u32>]) {
    let (n, m) = (a1 - a0, b1 - b0);
    let w = m + 1;
    let mut best = vec![0i32; (n + 1) * w];
    let score = |x: &Step, y: &Step| if x.shape != y.shape { -9 } else if x.full == y.full { 6 } else { 3 };
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            let s = score(&a[a0 + i], &b[b0 + j]);
            // Neighbours that go together count a little more than ones that don't
            let next = i + 1 < n && j + 1 < m && score(&a[a0 + i + 1], &b[b0 + j + 1]) > 0;
            let pair = if s > 0 { best[(i + 1) * w + j + 1] + s + i32::from(next) } else { i32::MIN / 2 };
            best[i * w + j] = pair.max(best[(i + 1) * w + j]).max(best[i * w + j + 1]);
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        let here = best[i * w + j];
        if here == best[(i + 1) * w + j] {
            i += 1;
        } else if here == best[i * w + j + 1] {
            j += 1;
        } else {
            out[a0 + i] = Some((b0 + j) as u32);
            (i, j) = (i + 1, j + 1);
        }
    }
}
