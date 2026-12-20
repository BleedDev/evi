//! phx: find things in Discord Phoenix's code, for porting Evi's patches to a new Phoenix build.
//!
//!   phx info                         the build, its sections, how many functions
//!   phx find "<pattern>" [opts]      instruction sequences, with captures (below)
//!   phx fn <rva> [--all]             the function containing rva, calls and strings labelled
//!   phx at <rva> [n]                 n instructions from rva (code with no unwind info)
//!   phx callers <rva>                who calls (or jumps to) rva
//!   phx refs <rva>                   every reference to rva (calls, jumps, lea/mov rip-relative)
//!   phx str <text>                   where a string is, and the code that uses it, also through
//!                                    pointer tables (Rust's format pieces, &'static str tables)
//!   phx tokens [name|index]          Discord's colour tokens by index (a context's colours are
//!                                    u32s in this order: +4*index from where its copy starts)
//!
//! A pattern is instructions separated by `;`, each matched against the instruction as phx prints
//! it (Intel syntax, lower case, "0x" hex, no "ptr", no spaces after commas):
//!   lea rdx,[r13+{pair}];mov byte [rbp+{flag}],1;lea rcx,[rbp+?]
//!   {name}  captures a number or register; the same name twice must be the same value
//!   ?       any one operand (or part of one)
//!   *       anything (within the instruction)
//!   ...     up to 8 instructions of anything in between (`...20`: up to 20)
//!   re:<regex>  a regex for one instruction (named groups capture)
//! `[rbp+{x}]` also matches `[rbp-0x18]` (the capture is then negative).
//! Options: --in <rva> (only the function containing rva), --limit <n> (default 30), --count.
//!
//! RVAs are hex (0x optional). The build is the newest %LOCALAPPDATA%\Discord\phoenix-*\Discord.exe,
//! or $PHX. References are indexed once per build (a few seconds) into %TEMP%\phx-cache.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// println! that stops quietly when the reader went away (`phx ... | head`)
macro_rules! out {
    ($($t:tt)*) => {{
        if writeln!(std::io::stdout(), $($t)*).is_err() {
            std::process::exit(0);
        }
    }};
}

use iced_x86::{Decoder, DecoderOptions, FlowControl, Formatter, Instruction, IntelFormatter};
use rayon::prelude::*;
use regex::Regex;

struct Sec {
    name: String,
    va: u32,
    vsize: u32,
    raw: u32,
    rsize: u32,
}

struct Pe {
    path: PathBuf,
    data: Vec<u8>,
    base: u64,
    secs: Vec<Sec>,
    /// Unwind ranges (begin, end), sorted, merged when equal
    funcs: Vec<(u32, u32)>,
}

impl Pe {
    fn load(path: &Path) -> Pe {
        let data = std::fs::read(path).unwrap_or_else(|e| die(&format!("can't read {}: {e}", path.display())));
        let u16_at = |o: usize| u16::from_le_bytes([data[o], data[o + 1]]) as usize;
        let u32_at = |o: usize| u32::from_le_bytes(data[o..o + 4].try_into().unwrap());
        let pe = u32_at(0x3c) as usize;
        let nsec = u16_at(pe + 6);
        let optsz = u16_at(pe + 20);
        let opt = pe + 24;
        let base = u64::from_le_bytes(data[opt + 24..opt + 32].try_into().unwrap());
        let mut secs = Vec::new();
        for i in 0..nsec {
            let o = opt + optsz + i * 40;
            let name = String::from_utf8_lossy(&data[o..o + 8]).trim_end_matches('\0').to_string();
            secs.push(Sec { name, vsize: u32_at(o + 8), va: u32_at(o + 12), rsize: u32_at(o + 16), raw: u32_at(o + 20) });
        }
        let mut pe = Pe { path: path.to_path_buf(), data, base, secs, funcs: Vec::new() };
        if let Some(p) = pe.sec(".pdata") {
            let (raw, n) = (p.raw as usize, p.vsize as usize / 12);
            let mut f: Vec<(u32, u32)> = (0..n)
                .map(|i| (u32_at_slice(&pe.data, raw + i * 12), u32_at_slice(&pe.data, raw + i * 12 + 4)))
                .filter(|&(b, e)| b != 0 && e > b)
                .collect();
            f.sort_unstable();
            f.dedup();
            pe.funcs = f;
        }
        pe
    }
    fn sec(&self, name: &str) -> Option<&Sec> {
        self.secs.iter().find(|s| s.name == name)
    }
    fn sec_of(&self, rva: u32) -> Option<&Sec> {
        self.secs.iter().find(|s| rva >= s.va && rva < s.va + s.vsize.max(s.rsize))
    }
    fn off(&self, rva: u32) -> Option<usize> {
        let s = self.sec_of(rva)?;
        let o = (rva - s.va) as usize;
        (o < s.rsize as usize).then(|| s.raw as usize + o)
    }
    fn bytes(&self, rva: u32, len: usize) -> &[u8] {
        match self.off(rva) {
            Some(o) => &self.data[o..(o + len).min(self.data.len())],
            None => &[],
        }
    }
    fn text(&self) -> &Sec {
        self.sec(".text").unwrap_or_else(|| die("no .text"))
    }
    /// The function (unwind range) containing rva, or the code around it between unwind ranges
    /// (leaf functions have none): from after the int3 padding before it to the next padding
    fn func_of(&self, rva: u32) -> (u32, u32, bool) {
        let i = self.funcs.partition_point(|f| f.0 <= rva);
        if i > 0 && rva < self.funcs[i - 1].1 {
            return (self.funcs[i - 1].0, self.funcs[i - 1].1, true);
        }
        let lo = if i > 0 { self.funcs[i - 1].1 } else { self.text().va };
        let hi = if i < self.funcs.len() { self.funcs[i].0 } else { self.text().va + self.text().vsize };
        let mut b = rva;
        while b > lo && self.bytes(b - 1, 1).first() != Some(&0xcc) {
            b -= 1;
        }
        let mut e = rva;
        while e < hi && !(self.bytes(e, 2) == [0xcc, 0xcc]) {
            e += 1;
        }
        (b, e.max(rva + 1), false)
    }
    /// Every code range to decode: unwind ranges, and the gaps between them (leaf code)
    fn ranges(&self) -> Vec<(u32, u32)> {
        let t = self.text();
        let (start, end) = (t.va, t.va + t.vsize);
        let mut out = Vec::with_capacity(self.funcs.len() * 2);
        let mut at = start;
        for &(b, e) in &self.funcs {
            if b < at || b >= end {
                continue;
            }
            if b > at {
                out.push((at, b));
            }
            out.push((b, e.min(end)));
            at = e.min(end);
        }
        if at < end {
            out.push((at, end));
        }
        out
    }
    /// A printable string at rva (4+ chars), if there is one
    fn string_at(&self, rva: u32) -> Option<String> {
        let b = self.bytes(rva, 80);
        let n = b.iter().take_while(|&&c| (0x20..0x7f).contains(&c)).count();
        (n >= 4).then(|| String::from_utf8_lossy(&b[..n.min(60)]).into_owned())
    }
    /// What a data address holds, for labels: a string, or a pointer to one
    fn describe(&self, rva: u32) -> Option<String> {
        let s = self.sec_of(rva)?;
        if s.name == ".text" {
            return None;
        }
        if let Some(t) = self.string_at(rva) {
            return Some(format!("{:?}", t));
        }
        let p = self.bytes(rva, 16);
        if p.len() == 16 {
            let ptr = u64::from_le_bytes(p[..8].try_into().unwrap());
            let len = u64::from_le_bytes(p[8..].try_into().unwrap());
            if ptr > self.base && ptr - self.base < u32::MAX as u64 {
                let to = (ptr - self.base) as u32;
                if let Some(t) = self.string_at(to) {
                    let t: String = if len > 0 && (len as usize) < t.len() { t[..len as usize].to_string() } else { t };
                    return Some(format!("&{:?}", t));
                }
                return Some(format!("&{to:#x}"));
            }
        }
        None
    }
}

fn u32_at_slice(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}

fn die(msg: &str) -> ! {
    eprintln!("phx: {msg}");
    std::process::exit(2)
}

fn exe() -> PathBuf {
    if let Some(p) = std::env::var_os("PHX") {
        return PathBuf::from(p);
    }
    let root = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("Discord");
    let mut best: Option<(Vec<u32>, PathBuf)> = None;
    for e in std::fs::read_dir(&root).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(v) = name.strip_prefix("phoenix-") else { continue };
        let ver: Vec<u32> = v.split('.').filter_map(|x| x.parse().ok()).collect();
        let p = e.path().join("Discord.exe");
        if p.is_file() && best.as_ref().map_or(true, |b| ver > b.0) {
            best = Some((ver, p));
        }
    }
    best.map(|b| b.1).unwrap_or_else(|| die("no %LOCALAPPDATA%\\Discord\\phoenix-*\\Discord.exe (set PHX)"))
}

fn formatter() -> IntelFormatter {
    let mut f = IntelFormatter::new();
    let o = f.options_mut();
    o.set_hex_prefix("0x");
    o.set_hex_suffix("");
    o.set_uppercase_hex(false);
    o.set_space_after_operand_separator(false);
    o.set_show_branch_size(false);
    o.set_branch_leading_zeros(false);
    o.set_leading_zeros(false);
    f
}

fn fmt(f: &mut IntelFormatter, ins: &Instruction, out: &mut String) {
    out.clear();
    f.format(ins, out);
    if out.contains(" ptr ") {
        *out = out.replace(" ptr ", " ");
    }
}

fn decode_range(pe: &Pe, b: u32, e: u32, mut each: impl FnMut(&Instruction)) {
    let code = pe.bytes(b, (e - b) as usize);
    let mut d = Decoder::with_ip(64, code, b as u64, DecoderOptions::NONE);
    let mut ins = Instruction::default();
    while d.can_decode() {
        d.decode_out(&mut ins);
        each(&ins);
    }
}

// ---- the reference index -----------------------------------------------------------------------

const CALL: u8 = 0;
const JMP: u8 = 1;
const MEM: u8 = 2;

/// Every call, jump out of its range and rip-relative operand: sorted by target
struct Index {
    to: Vec<u32>,
    from: Vec<u32>,
    kind: Vec<u8>,
}

impl Index {
    fn load(pe: &Pe) -> Index {
        let meta = std::fs::metadata(&pe.path).ok();
        let stamp = meta.and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
        let dir = std::env::temp_dir().join("phx-cache");
        let file = dir.join(format!("{}-{stamp}-v1.idx", pe.data.len()));
        if let Ok(mut f) = std::fs::File::open(&file) {
            let mut buf = Vec::new();
            if f.read_to_end(&mut buf).is_ok() && buf.len() >= 8 {
                let n = u64::from_le_bytes(buf[..8].try_into().unwrap()) as usize;
                if buf.len() == 8 + n * 9 {
                    let u32s = |o: usize| (0..n).map(|i| u32_at_slice(&buf, o + i * 4)).collect::<Vec<u32>>();
                    return Index { to: u32s(8), from: u32s(8 + n * 4), kind: buf[8 + n * 8..].to_vec() };
                }
            }
        }
        eprintln!("phx: indexing {} (once per build)...", pe.path.display());
        let t = std::time::Instant::now();
        let ranges = pe.ranges();
        let mut all: Vec<(u32, u32, u8)> = ranges
            .par_iter()
            .flat_map_iter(|&(b, e)| {
                let mut v = Vec::new();
                decode_range(pe, b, e, |ins| {
                    let at = ins.ip() as u32;
                    match ins.flow_control() {
                        FlowControl::Call => v.push((ins.near_branch_target() as u32, at, CALL)),
                        FlowControl::UnconditionalBranch => {
                            let to = ins.near_branch_target() as u32;
                            if to < b || to >= e {
                                v.push((to, at, JMP));
                            }
                        }
                        _ => {}
                    }
                    if ins.is_ip_rel_memory_operand() {
                        v.push((ins.ip_rel_memory_address() as u32, at, MEM));
                    }
                });
                v
            })
            .collect();
        all.par_sort_unstable();
        let idx = Index { to: all.iter().map(|r| r.0).collect(), from: all.iter().map(|r| r.1).collect(), kind: all.iter().map(|r| r.2).collect() };
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(mut f) = std::fs::File::create(&file) {
            let mut buf = Vec::with_capacity(8 + all.len() * 9);
            buf.extend_from_slice(&(all.len() as u64).to_le_bytes());
            idx.to.iter().for_each(|x| buf.extend_from_slice(&x.to_le_bytes()));
            idx.from.iter().for_each(|x| buf.extend_from_slice(&x.to_le_bytes()));
            buf.extend_from_slice(&idx.kind);
            let _ = f.write_all(&buf);
        }
        eprintln!("phx: {} references in {:.1} s", all.len(), t.elapsed().as_secs_f32());
        idx
    }
    fn to(&self, rva: u32) -> impl Iterator<Item = (u32, u8)> + '_ {
        let a = self.to.partition_point(|&t| t < rva);
        let b = self.to.partition_point(|&t| t <= rva);
        (a..b).map(move |i| (self.from[i], self.kind[i]))
    }
    fn callers(&self, rva: u32) -> usize {
        self.to(rva).filter(|r| r.1 != MEM).count()
    }
}

// ---- patterns ----------------------------------------------------------------------------------

enum Elem {
    Gap(usize),
    /// The regex, and its captures as (group name in the regex, the name the user gave)
    One(Regex, Vec<(String, String)>),
}

fn parse_pattern(p: &str) -> Vec<Elem> {
    let mut out = Vec::new();
    for raw in p.split(';') {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(n) = t.strip_prefix("...") {
            out.push(Elem::Gap(if n.is_empty() { 8 } else { n.parse().unwrap_or_else(|_| die(&format!("bad gap {t}"))) }));
            continue;
        }
        let mut names = Vec::new();
        let re = if let Some(r) = t.strip_prefix("re:") {
            let re = Regex::new(&format!("^(?:{r})$")).unwrap_or_else(|e| die(&e.to_string()));
            for n in re.capture_names().flatten() {
                names.push((n.to_string(), n.to_string()));
            }
            re
        } else {
            let mut s = String::from("^");
            let cs: Vec<char> = t.chars().collect();
            let mut i = 0;
            while i < cs.len() {
                let c = cs[i];
                if c == '{' {
                    let end = cs[i..].iter().position(|&x| x == '}').map(|p| i + p).unwrap_or_else(|| die("unclosed {"));
                    let name: String = cs[i + 1..end].iter().collect();
                    let group = format!("g{}", names.len());
                    s.push_str(&format!("(?P<{group}>-?0x[0-9a-f]+|-?[0-9]+|[a-z][a-z0-9]*)"));
                    names.push((group, name));
                    i = end + 1;
                    continue;
                }
                match c {
                    '?' => s.push_str("[^,\\[\\]\\s+*]+"),
                    '*' => s.push_str(".*"),
                    ' ' => {
                        while i + 1 < cs.len() && cs[i + 1] == ' ' {
                            i += 1;
                        }
                        s.push_str("\\s+");
                    }
                    ',' => s.push_str("\\s*,\\s*"),
                    '+' if cs.get(i + 1) == Some(&'{') => s.push_str("[+-]"),
                    _ => s.push_str(&regex::escape(&c.to_string())),
                }
                i += 1;
            }
            s.push('$');
            Regex::new(&s).unwrap_or_else(|e| die(&e.to_string()))
        };
        out.push(Elem::One(re, names));
    }
    if out.is_empty() || matches!(out[0], Elem::Gap(_)) {
        die("a pattern starts with an instruction");
    }
    out
}

struct Hit {
    at: u32,
    func: u32,
    caps: Vec<(String, String)>,
    lines: Vec<(u32, String)>,
}

/// Matches the pattern from instruction i: the captures and the matched lines
fn match_at(elems: &[Elem], text: &[(u32, String)], i: usize, e: usize, caps: &mut Vec<(String, String)>, lines: &mut Vec<(u32, String)>) -> bool {
    if e == elems.len() {
        return true;
    }
    match &elems[e] {
        Elem::Gap(n) => {
            for skip in 0..=*n {
                let (cl, ll) = (caps.len(), lines.len());
                if i + skip <= text.len() && match_at(elems, text, i + skip, e + 1, caps, lines) {
                    return true;
                }
                caps.truncate(cl);
                lines.truncate(ll);
            }
            false
        }
        Elem::One(re, names) => {
            let Some((at, line)) = text.get(i) else { return false };
            let Some(m) = re.captures(line) else { return false };
            let (cl, ll) = (caps.len(), lines.len());
            for (group, name) in names {
                let v = m.name(group).map(|g| g.as_str().to_string()).unwrap_or_default();
                // A value sign: [rbp-0x18] matched by [rbp+{x}] captures -0x18
                let v = if line[..m.name(group).map_or(0, |g| g.start())].ends_with('-') && !v.starts_with('-') { format!("-{v}") } else { v };
                if let Some(prev) = caps.iter().find(|c| c.0 == *name) {
                    if prev.1 != v {
                        caps.truncate(cl);
                        return false;
                    }
                } else {
                    caps.push((name.clone(), v));
                }
            }
            lines.push((*at, line.clone()));
            if match_at(elems, text, i + 1, e + 1, caps, lines) {
                return true;
            }
            caps.truncate(cl);
            lines.truncate(ll);
            false
        }
    }
}

fn find(pe: &Pe, pattern: &str, within: Option<u32>, limit: usize, count_only: bool) {
    let elems = parse_pattern(pattern);
    let ranges = match within {
        Some(r) => {
            let (b, e, _) = pe.func_of(r);
            vec![(b, e)]
        }
        None => pe.ranges(),
    };
    let t = std::time::Instant::now();
    let mut hits: Vec<Hit> = ranges
        .par_iter()
        .flat_map_iter(|&(b, e)| {
            let mut f = formatter();
            let mut text = Vec::new();
            let mut s = String::new();
            decode_range(pe, b, e, |ins| {
                fmt(&mut f, ins, &mut s);
                text.push((ins.ip() as u32, s.clone()));
            });
            let mut out = Vec::new();
            for i in 0..text.len() {
                let (mut caps, mut lines) = (Vec::new(), Vec::new());
                if match_at(&elems, &text, i, 0, &mut caps, &mut lines) {
                    out.push(Hit { at: text[i].0, func: pe.func_of(text[i].0).0, caps, lines });
                }
            }
            out
        })
        .collect();
    hits.sort_by_key(|h| h.at);
    eprintln!("phx: {} matches in {:.1} s", hits.len(), t.elapsed().as_secs_f32());
    if count_only {
        out!("{}", hits.len());
        return;
    }
    for h in hits.iter().take(limit) {
        let caps: Vec<String> = h.caps.iter().map(|(n, v)| format!("{n}={v}")).collect();
        out!("{:#x} in fn {:#x}  {}", h.at, h.func, caps.join(" "));
        for (a, l) in &h.lines {
            out!("    {a:#x}: {l}");
        }
    }
    if hits.len() > limit {
        out!("... {} more (--limit)", hits.len() - limit);
    }
}

// ---- listings ----------------------------------------------------------------------------------

fn annotate(pe: &Pe, idx: &Index, ins: &Instruction) -> String {
    let mut notes = Vec::new();
    match ins.flow_control() {
        FlowControl::Call | FlowControl::UnconditionalBranch => {
            let to = ins.near_branch_target() as u32;
            let (fb, _, unwind) = pe.func_of(to);
            if ins.flow_control() == FlowControl::Call || fb == to {
                notes.push(format!("fn{} {} callers", if unwind { "" } else { " (leaf)" }, idx.callers(to)));
            }
        }
        _ => {}
    }
    if ins.is_ip_rel_memory_operand() {
        let to = ins.ip_rel_memory_address() as u32;
        if let Some(d) = pe.describe(to) {
            notes.push(d);
        } else if let Some(s) = pe.sec_of(to) {
            notes.push(s.name.clone());
        }
    }
    if notes.is_empty() {
        String::new()
    } else {
        format!("   ; {}", notes.join(", "))
    }
}

fn list(pe: &Pe, idx: &Index, b: u32, e: u32, mark: Option<u32>, max: usize) {
    let mut f = formatter();
    let mut s = String::new();
    let mut n = 0;
    decode_range(pe, b, e, |ins| {
        if n >= max {
            return;
        }
        n += 1;
        fmt(&mut f, ins, &mut s);
        let m = if mark.is_some_and(|m| m >= ins.ip() as u32 && m < ins.next_ip() as u32) { ">>> " } else { "    " };
        out!("{m}{:#x}: {s}{}", ins.ip(), annotate(pe, idx, ins));
    });
}

fn print_refs(pe: &Pe, idx: &Index, rva: u32, only_calls: bool) {
    let mut n = 0;
    for (from, kind) in idx.to(rva) {
        if only_calls && kind == MEM {
            continue;
        }
        n += 1;
        let k = ["call", "jmp", "mem"][kind as usize];
        out!("  {k} at {from:#x} in fn {:#x}", pe.func_of(from).0);
    }
    if n == 0 {
        out!("  none");
    }
}

fn strings(pe: &Pe, idx: &Index, text: &str) {
    let needle = text.as_bytes();
    let mut hits = Vec::new();
    for s in pe.secs.iter().filter(|s| s.name != ".text") {
        let d = &pe.data[s.raw as usize..(s.raw + s.rsize) as usize];
        let mut at = 0;
        while let Some(p) = d[at..].windows(needle.len()).position(|w| w == needle) {
            hits.push(s.va + (at + p) as u32);
            at += p + 1;
            if hits.len() > 50 {
                break;
            }
        }
    }
    if hits.is_empty() {
        out!("not found");
        return;
    }
    // Pointers to each hit, in the data sections (8-aligned)
    let data_secs: Vec<&Sec> = pe.secs.iter().filter(|s| s.name == ".rdata" || s.name == ".data").collect();
    for h in hits {
        let around = pe.string_at(h.saturating_sub(0)).unwrap_or_default();
        out!("{h:#x} {:?}", around);
        for (from, kind) in idx.to(h) {
            out!("  {} at {from:#x} in fn {:#x}", ["call", "jmp", "mem"][kind as usize], pe.func_of(from).0);
        }
        // Strings are packed without separators, and a longer one can hold this one: code using the
        // longer one refers to its start, a little before
        let lo = idx.to.partition_point(|&t| t < h.saturating_sub(96));
        let hi = idx.to.partition_point(|&t| t < h);
        for i in lo..hi {
            let t = idx.to[i];
            out!("  {} {t:#x} ({} bytes before, {:?}) at {:#x} in fn {:#x}", ["call", "jmp", "mem"][idx.kind[i] as usize], h - t, pe.string_at(t).unwrap_or_default(), idx.from[i], pe.func_of(idx.from[i]).0);
        }
        let want = (pe.base + h as u64).to_le_bytes();
        for s in &data_secs {
            let d = &pe.data[s.raw as usize..(s.raw + s.rsize) as usize];
            for (i, w) in d.chunks_exact(8).enumerate() {
                if w != want {
                    continue;
                }
                let slot = s.va + (i * 8) as u32;
                // The table this slot is in: (ptr, len) pairs back to its start
                let mut start = slot;
                while start >= s.va + 16 {
                    let p = pe.bytes(start - 16, 16);
                    let ptr = u64::from_le_bytes(p[..8].try_into().unwrap());
                    let len = u64::from_le_bytes(p[8..].try_into().unwrap());
                    if ptr > pe.base && ptr - pe.base < u32::MAX as u64 && len < 0x10000 {
                        start -= 16;
                    } else {
                        break;
                    }
                }
                out!("  pointed to from {slot:#x} (a table from {start:#x})");
                let mut any = false;
                for t in [slot, start] {
                    for (from, kind) in idx.to(t) {
                        any = true;
                        out!("    {} {t:#x} at {from:#x} in fn {:#x}", ["call", "jmp", "mem"][kind as usize], pe.func_of(from).0);
                    }
                    if start == slot {
                        break;
                    }
                }
                if !any {
                    out!("    no code refers to it directly");
                }
            }
        }
    }
}

/// Discord's colour token names, in table order (found through "status-danger")
fn tokens(pe: &Pe) -> Vec<String> {
    let needle = b"status-danger";
    let rdata = pe.sec(".rdata").unwrap_or_else(|| die("no .rdata"));
    let d = &pe.data[rdata.raw as usize..(rdata.raw + rdata.rsize) as usize];
    let entry = |rva: u32| -> Option<(u32, usize)> {
        let p = pe.bytes(rva, 16);
        if p.len() < 16 {
            return None;
        }
        let ptr = u64::from_le_bytes(p[..8].try_into().unwrap());
        let len = u64::from_le_bytes(p[8..].try_into().unwrap()) as usize;
        (ptr > pe.base && ptr - pe.base < u32::MAX as u64 && len > 0 && len < 96).then(|| ((ptr - pe.base) as u32, len))
    };
    let mut at = 0;
    while let Some(k) = d[at..].windows(needle.len()).position(|w| w == needle) {
        let hit = (pe.base + (rdata.va as usize + at + k) as u64).to_le_bytes();
        at += k + 1;
        for (i, w) in d.chunks_exact(8).enumerate() {
            if w != hit || entry(rdata.va + (i * 8) as u32).map(|e| e.1) != Some(needle.len()) {
                continue;
            }
            let slot = rdata.va + (i * 8) as u32;
            let mut start = slot;
            while start >= rdata.va + 16 && entry(start - 16).is_some() {
                start -= 16;
            }
            let mut end = slot;
            while entry(end).is_some() {
                end += 16;
            }
            if (end - start) / 16 > 100 {
                return (start..end).step_by(16).map(|e| {
                    let (p, l) = entry(e).unwrap();
                    String::from_utf8_lossy(pe.bytes(p, l)).into_owned()
                }).collect();
            }
        }
    }
    die("no colour token table")
}

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|_| die(&format!("not a hex rva: {s}")))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        out!("{}", include_str!("main.rs").lines().take_while(|l| l.starts_with("//!")).map(|l| l.trim_start_matches("//!").strip_prefix(' ').unwrap_or("")).collect::<Vec<_>>().join("\n"));
        return;
    };
    let opt = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let pe = Pe::load(&exe());
    match cmd.as_str() {
        "info" => {
            out!("{} (image base {:#x}, {} unwind ranges)", pe.path.display(), pe.base, pe.funcs.len());
            for s in &pe.secs {
                out!("  {:8} {:#x}..{:#x}", s.name, s.va, s.va + s.vsize);
            }
        }
        "tokens" => {
            let t = tokens(&pe);
            let q = args.get(1);
            for (i, n) in t.iter().enumerate() {
                let show = match q {
                    None => true,
                    Some(q) => q.parse::<usize>().map_or(n.contains(q.as_str()), |x| x == i),
                };
                if show {
                    out!("{i:4} (+{:#x})  {n}", i * 4);
                }
            }
        }
        "find" => {
            let pat = args.get(1).unwrap_or_else(|| die("find \"<pattern>\""));
            find(&pe, pat, opt("--in").map(|s| hex(&s)), opt("--limit").and_then(|s| s.parse().ok()).unwrap_or(30), args.iter().any(|a| a == "--count"));
        }
        "fn" | "at" | "callers" | "refs" | "str" => {
            let idx = Index::load(&pe);
            let a = args.get(1).unwrap_or_else(|| die("which rva?"));
            match cmd.as_str() {
                "fn" => {
                    let r = hex(a);
                    let (b, e, unwind) = pe.func_of(r);
                    out!("fn {b:#x}..{e:#x} ({} bytes{}), {} callers", e - b, if unwind { "" } else { ", no unwind info: bounds guessed" }, idx.callers(b));
                    list(&pe, &idx, b, e, Some(r), if args.iter().any(|a| a == "--all") { usize::MAX } else { 4000 });
                }
                "at" => {
                    let r = hex(a);
                    let n = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(40);
                    list(&pe, &idx, r, r + n as u32 * 15, None, n);
                }
                "callers" => print_refs(&pe, &idx, hex(a), true),
                "refs" => print_refs(&pe, &idx, hex(a), false),
                _ => strings(&pe, &idx, a),
            }
        }
        _ => die(&format!("unknown command {cmd} (run phx with nothing for help)")),
    }
}
