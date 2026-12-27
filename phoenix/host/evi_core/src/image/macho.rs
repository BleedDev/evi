//! The Mac's programs (Mach-O): sections, build and functions from the load commands. Everything is read
//! from memory as the system's loader laid it out, so pointers in it are real ones already; `map` lays a
//! file out the same way without running it.

use std::ops::Range;
use std::os::unix::fs::FileExt;

use super::Image;

const MAGIC: u32 = 0xfeed_facf;
/// Several programs in one file, for different processors (its numbers are written the other way round)
const FAT: u32 = 0xcafe_babe;
const ARM64: u32 = 0x0100_000c;
const PROGRAM: u32 = 2;
const SEGMENT: u32 = 0x19;
const UUID: u32 = 0x1b;
const FUNCTION_STARTS: u32 = 0x26;
const CHAINED_FIXUPS: u32 = 0x8000_0034;
const HEAD: usize = 32;
/// More than any program's commands take
const COMMANDS: usize = 1 << 20;

/// What only the Mac's programs have
pub(super) struct Layout {
    /// Every function's start from `base`, in order
    pub(super) functions: Vec<u32>,
    /// What the linker left free between the load commands and the code
    pub(super) spare: Range<usize>,
}

struct Section {
    segment: String,
    name: String,
    at: usize,
    size: usize,
}

struct Segment {
    name: String,
    at: usize,
    size: usize,
    offset: usize,
    in_file: usize,
}

/// What the load commands say. Addresses are the ones the linker gave
#[derive(Default)]
struct Head {
    segments: Vec<Segment>,
    sections: Vec<Section>,
    id: Option<u64>,
    /// (offset in the file, size)
    functions: Option<(usize, usize)>,
    fixups: Option<(usize, usize)>,
    /// Where the commands end
    end: usize,
}

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o.checked_add(4)?)?.try_into().ok()?))
}

fn u64_at(b: &[u8], o: usize) -> Option<usize> {
    Some(u64::from_le_bytes(b.get(o..o.checked_add(8)?)?.try_into().ok()?) as usize)
}

fn name(b: &[u8], o: usize) -> Option<String> {
    Some(b.get(o..o + 16)?.iter().take_while(|&&c| c != 0).map(|&c| c as char).collect())
}

/// How long the commands of the program that starts with these bytes are
fn commands(b: &[u8]) -> Result<usize, String> {
    let is = |o: usize, v: u32| u32_at(b, o) == Some(v);
    if !is(0, MAGIC) {
        return Err("not a Mac program".into());
    }
    if !is(4, ARM64) {
        return Err("only programs for Apple's own processors are read so far".into());
    }
    u32_at(b, 20).map(|n| n as usize).filter(|&n| n <= COMMANDS).ok_or("its commands are too long".into())
}

impl Head {
    /// `b`: the program's start, with all its commands
    fn read(b: &[u8]) -> Result<Head, String> {
        let end = HEAD + commands(b)?;
        let mut h = Head { end, ..Head::default() };
        let b = b.get(..end).ok_or("its commands are cut off")?;
        let mut at = HEAD;
        for _ in 0..u32_at(b, 16).unwrap_or(0) {
            let len = u32_at(b, at + 4).unwrap_or(0) as usize;
            let c = b.get(at..at + len).filter(|_| len >= 8).ok_or("one of its commands is damaged")?;
            h.command(c).ok_or("one of its commands is damaged")?;
            at += len;
        }
        Ok(h)
    }

    fn command(&mut self, c: &[u8]) -> Option<()> {
        let part = || Some((u32_at(c, 8)? as usize, u32_at(c, 12)? as usize));
        match u32_at(c, 0)? {
            UUID => self.id = Some(u64::from_be_bytes(c.get(8..16)?.try_into().ok()?)),
            FUNCTION_STARTS => self.functions = Some(part()?),
            CHAINED_FIXUPS => self.fixups = Some(part()?),
            SEGMENT => {
                self.segments.push(Segment { name: name(c, 8)?, at: u64_at(c, 24)?, size: u64_at(c, 32)?, offset: u64_at(c, 40)?, in_file: u64_at(c, 48)? });
                for i in 0..u32_at(c, 64)? as usize {
                    let s = c.get(72 + 80 * i..)?;
                    self.sections.push(Section { name: name(s, 0)?, segment: name(s, 16)?, at: u64_at(s, 32)?, size: u64_at(s, 40)? });
                }
            }
            _ => {}
        }
        Some(())
    }

    /// Where the linker put the program's first byte
    fn first(&self) -> Result<usize, String> {
        self.segments.iter().find(|s| s.name == "__TEXT").map(|s| s.at).ok_or("it has no code".into())
    }

    /// How much address space it takes from there
    fn span(&self) -> Result<usize, String> {
        let first = self.first()?;
        let end = self.segments.iter().filter(|s| s.name != "__PAGEZERO").filter_map(|s| s.at.checked_add(s.size)).max();
        // (Phoenix takes 0.45 GB)
        end.and_then(|e| e.checked_sub(first)).filter(|&n| n > 0 && n < 1 << 32).ok_or("its parts are damaged".into())
    }

    /// The address of what's at `offset` in the file, if `n` bytes of it are laid out there
    fn place(&self, offset: usize, n: usize) -> Option<usize> {
        let s = self.segments.iter().find(|s| offset >= s.offset && offset.checked_add(n).is_some_and(|e| e <= s.offset + s.in_file.min(s.size)))?;
        Some(s.at + (offset - s.offset))
    }
}

/// The function starts: how far each is from the one before, seven bits a byte
fn starts(b: &[u8]) -> Vec<u32> {
    let (mut all, mut at, mut d, mut shift) = (Vec::with_capacity(b.len() / 2), 0u64, 0u64, 0);
    for x in b {
        d |= ((x & 0x7f) as u64) << shift;
        shift += 7;
        if x & 0x80 == 0 {
            // (0 ends the list)
            at = at.saturating_add(d);
            match u32::try_from(at) {
                Ok(a) if d != 0 => all.push(a),
                _ => break,
            }
            (d, shift) = (0, 0);
        } else if shift > 56 {
            break;
        }
    }
    all.shrink_to_fit();
    all
}

/// Whether this file is a library for this Mac and all of it is there. One that was cut off (a full disk,
/// a copy that was stopped) could end Phoenix at the first part that's missing.
pub(crate) fn whole(path: &std::path::Path) -> Result<(), String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut size = file.metadata().map_err(|e| e.to_string())?.len() as usize;
    let mut from = 0;
    let mut start = read(&file, 0, 4096.min(size))?;
    if start.get(..4) == Some(&FAT.to_be_bytes()) {
        let be = |o: usize| u32_at(&start, o).map(u32::swap_bytes);
        let ours = (0..be(4).unwrap_or(0).min(16) as usize).map(|i| 8 + 20 * i).find(|&o| be(o) == Some(ARM64));
        let (at, n) = ours.and_then(|o| Some((be(o + 8)? as usize, be(o + 12)? as usize))).ok_or("it isn't for this kind of Mac")?;
        if at.saturating_add(n) > size {
            return Err("a part of its file is missing".into());
        }
        (from, size) = (at, n);
        start = read(&file, from, 4096.min(size))?;
    }
    let cut = || "a part of its file is missing".to_string();
    let n = HEAD + commands(&start).map_err(|e| if start.len() < HEAD { "it's no library".into() } else { e })?;
    if n > size {
        return Err(cut());
    }
    let h = Head::read(&read(&file, from, n)?)?;
    if h.segments.iter().any(|s| s.offset.saturating_add(s.in_file) > size) { Err(cut()) } else { Ok(()) }
}

/// `n` bytes of a file, from `at`
fn read(file: &std::fs::File, at: usize, n: usize) -> Result<Vec<u8>, String> {
    let mut b = vec![0; n];
    file.read_exact_at(&mut b, at as u64).map(|_| b).map_err(|e| e.to_string())
}

/// The parts of a program that hold its strings and constants. (Not the exception tables, nor the lists
/// only the system reads)
fn is_data(s: &Section) -> bool {
    matches!((s.segment.as_str(), s.name.as_str()), ("__TEXT", "__const" | "__cstring") | ("__DATA_CONST", "__const") | ("__DATA", "__const" | "__data"))
}

impl Image {
    /// The running program
    #[cfg(target_os = "macos")]
    pub unsafe fn current() -> Result<Image, String> {
        extern "C" {
            fn _dyld_image_count() -> u32;
            fn _dyld_get_image_header(i: u32) -> *const u32;
        }
        let headers = (0.._dyld_image_count()).map(|i| _dyld_get_image_header(i));
        let program = headers.filter(|h| !h.is_null()).find(|h| *h.add(3) == PROGRAM).ok_or("this program isn't listed")?;
        Self::at(program as usize)
    }

    /// A program loaded at `base` (the running one, or one from `map`)
    pub unsafe fn at(base: usize) -> Result<Image, String> {
        let bytes = |at: usize, n: usize| std::slice::from_raw_parts(at as *const u8, n);
        let h = Head::read(bytes(base, HEAD + commands(bytes(base, HEAD))?))?;
        let (first, size) = (h.first()?, h.span()?);
        // (every part is inside what the program takes: nothing past it is read)
        let place = |at: usize, n: usize| at.checked_sub(first).filter(|&o| o.checked_add(n).is_some_and(|e| e <= size)).map(|o| base + o);
        let (mut text, mut data) = (None, Vec::new());
        for s in &h.sections {
            let at = place(s.at, s.size).ok_or("one of its parts is damaged")?;
            if s.segment == "__TEXT" && s.name == "__text" {
                text = Some((at, s.size & !3));
            } else if is_data(s) {
                data.push((at, s.size));
            }
        }
        let text = text.ok_or("it has no code")?;
        let (offset, n) = h.functions.ok_or("no list of functions")?;
        let list = h.place(offset, n).and_then(|at| place(at, n)).ok_or("its list of functions isn't there")?;
        let functions = starts(bytes(list, n));
        let spare = (base + h.end).next_multiple_of(16)..text.0 & !15;
        Ok(Image { base, text, data, size, id: h.id.ok_or("no build id")?, layout: Layout { functions, spare } })
    }

    /// Lays out a program's file as the system's loader would, pointers filled in, and runs nothing.
    /// Stays for good (for checking a build).
    pub unsafe fn map(path: &std::path::Path) -> Result<Image, String> {
        Self::map_with(path, |_| 0)
    }

    /// `map`, with `find` saying where the functions are that it takes from the system's libraries
    pub unsafe fn map_with(path: &std::path::Path, find: impl Fn(&str) -> usize) -> Result<Image, String> {
        use std::os::fd::AsRawFd;
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let h = Head::read(&read(&file, 0, HEAD + commands(&read(&file, 0, HEAD)?)?)?)?;
        let (first, size) = (h.first()?, h.span()?);
        // (a Mac's own page is 16 KB, and so are the program's)
        let room = libc::mmap(std::ptr::null_mut(), size + 0x4000, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_NORESERVE, -1, 0);
        if room == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let base = (room as usize).next_multiple_of(0x4000);
        for s in h.segments.iter().filter(|s| s.name != "__PAGEZERO" && s.in_file > 0) {
            let at = s.at.checked_sub(first).filter(|&o| o.checked_add(s.in_file).is_some_and(|e| e <= size)).ok_or("one of its parts is damaged")?;
            let p = libc::mmap((base + at) as *mut _, s.in_file, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_FIXED, file.as_raw_fd(), s.offset as i64);
            if p == libc::MAP_FAILED {
                return Err(std::io::Error::last_os_error().to_string());
            }
        }
        let (offset, n) = h.fixups.ok_or("its pointers are listed in a way Evi doesn't know")?;
        let list = h.place(offset, n).ok_or("its pointers aren't listed")? - first + base;
        let fixups = std::slice::from_raw_parts(list as *const u8, n);
        fill(fixups, std::slice::from_raw_parts_mut(base as *mut u8, size), base, first, find)?;
        Self::at(base)
    }

    /// (start, end) of the function containing `pc`. The end is the next one's start, without the
    /// zeros that only fill up to it
    pub fn function_bounds(&self, pc: usize) -> Option<(usize, usize)> {
        let (i, start) = self.function_at(pc)?;
        let mut end = self.function(i + 1);
        while end - 4 > start && unsafe { ((end - 4) as *const u32).read() } == 0 {
            end -= 4;
        }
        (pc < end).then_some((start, end))
    }

    /// Which function `pc` is in, or follows, and where that starts
    pub(super) fn function_at(&self, pc: usize) -> Option<(usize, usize)> {
        let o = pc.checked_sub(self.text.0).filter(|&o| o < self.text.1)? + self.text.0 - self.base;
        let i = self.layout.functions.partition_point(|&f| f as usize <= o).checked_sub(1)?;
        Some((i, self.function(i))).filter(|f| f.1 >= self.text.0)
    }

    /// Where function `i` starts; the code's end for one after the last
    pub(super) fn function(&self, i: usize) -> usize {
        let end = self.text.0 + self.text.1;
        self.layout.functions.get(i).map_or(end, |&f| (self.base + f as usize).min(end))
    }

    /// Sixteen bytes of nothing that can be run, in reach of a jump from `at`: after the load commands, or
    /// what fills up to the next function
    pub(crate) fn island(&self, at: usize, reach: usize) -> Option<usize> {
        const ROOM: usize = 16;
        let empty = |a: usize| unsafe { std::slice::from_raw_parts(a as *const u32, ROOM / 4) }.iter().all(|&w| w == 0);
        if let Some(a) = self.layout.spare.clone().step_by(ROOM).find(|&a| a + ROOM <= self.layout.spare.end && empty(a)) {
            if a.abs_diff(at) < reach {
                return Some(a);
            }
        }
        // The nearest one, on either side
        let here = self.function_at(at)?.0;
        let after = |i: usize| {
            let next = self.function(i + 1);
            let start = self.function(i).max(self.text.0);
            let free = (next.saturating_sub(start) / 4).min(1024);
            let zeros = (1..=free).take_while(|k| unsafe { ((next - 4 * k) as *const u32).read() } == 0).count() * 4;
            let last = next.wrapping_sub(zeros + 4);
            // As much as starting the next one at a round address takes, after something nobody runs past.
            // Zeros that mean something wouldn't be both
            let filling = zeros >= ROOM && last >= start && zeros < 1 << next.trailing_zeros().min(20) && super::code_arm64::ends(unsafe { (last as *const u32).read() });
            filling.then(|| next - zeros)
        };
        let (mut below, mut above) = (Some(here), here + 1);
        loop {
            let near = |i: usize| self.function(i + 1).abs_diff(at) < reach;
            let (b, a) = (below.filter(|&i| near(i)), Some(above).filter(|&i| i < self.layout.functions.len() && near(i)));
            if b.is_none() && a.is_none() {
                return None;
            }
            if let Some(found) = b.and_then(after).or_else(|| a.and_then(after)) {
                return Some(found);
            }
            below = b.and_then(|i| i.checked_sub(1));
            above += 1;
        }
    }

    /// Some functions as if they were a program, for tests: from the page the first is on, to the end of
    /// what follows the last (`end`)
    #[cfg(test)]
    pub(crate) fn of_functions(functions: &[usize], end: usize) -> Image {
        let first = *functions.iter().min().unwrap();
        let base = first & !0x3fff;
        let mut starts: Vec<u32> = functions.iter().map(|f| (f - base) as u32).collect();
        starts.sort_unstable();
        Image { base, text: (first, end - first), data: Vec::new(), size: end - base, id: 0, layout: Layout { functions: starts, spare: 0..0 } }
    }
}

/// Fills in a laid out program's pointers from its list of them: in each page the first is given, and each
/// says how far the next is. `memory` is the program at `base`, `first` where the linker had put it
fn fill(list: &[u8], memory: &mut [u8], base: usize, first: usize, find: impl Fn(&str) -> usize) -> Result<(), String> {
    const DAMAGED: &str = "its list of pointers is damaged";
    let half = |b: &[u8], o: usize| Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?) as usize);
    let word = |o: usize| u32_at(list, o).map(|n| n as usize);
    let (images, imports, symbols) = (word(4).ok_or(DAMAGED)?, word(8).ok_or(DAMAGED)?, word(12).ok_or(DAMAGED)?);
    let (count, kind) = (word(16).ok_or(DAMAGED)?, word(20).ok_or(DAMAGED)?);
    // What it takes from elsewhere, by its place in the list
    let taken: Vec<usize> = (0..count)
        .map(|i| {
            let named = list.get(symbols..)?.get(word(imports + 4 * i)? >> 9..)?;
            let end = named.iter().position(|&c| c == 0)?;
            Some(find(std::str::from_utf8(&named[..end]).ok()?))
        })
        .collect::<Option<_>>()
        .filter(|_| kind == 1)
        .ok_or(DAMAGED)?;
    for k in 0..word(images).ok_or(DAMAGED)? {
        let Some(o) = word(images + 4 + 4 * k).filter(|&o| o != 0) else { continue };
        let s = list.get(images + o..).ok_or(DAMAGED)?;
        let (page, how) = (half(s, 4).ok_or(DAMAGED)?, half(s, 6).ok_or(DAMAGED)?);
        let (from, pages) = (u64_at(s, 8).ok_or(DAMAGED)?, half(s, 20).ok_or(DAMAGED)?);
        // Two ways to write the same: an address, or a distance from the program's start
        if how != 2 && how != 6 {
            return Err("its pointers are written in a way Evi doesn't know".into());
        }
        for p in 0..pages {
            let start = half(s, 22 + 2 * p).ok_or(DAMAGED)?;
            if start == 0xffff {
                continue;
            }
            let mut at = from + p * page + start;
            loop {
                let slot = memory.get_mut(at..at + 8).ok_or(DAMAGED)?;
                let v = u64::from_le_bytes(slot.try_into().unwrap());
                let is = if v >> 63 == 1 {
                    taken.get(v as usize & 0xff_ffff).ok_or(DAMAGED)? + (v as usize >> 24 & 0xff)
                } else {
                    let to = v as usize & 0xf_ffff_ffff;
                    let to = if how == 6 { base + to } else { base.wrapping_add(to.wrapping_sub(first)) };
                    to | (v as usize >> 36 & 0xff) << 56
                };
                slot.copy_from_slice(&is.to_le_bytes());
                match v >> 51 & 0xfff {
                    0 => break,
                    next => at += 4 * next as usize,
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program with two functions, a text and three pointers, as the Mac's linker writes one: `__TEXT`
    /// (0x4000), `__DATA_CONST` (0x4000) and `__LINKEDIT`
    fn program() -> Vec<u8> {
        let mut b = vec![0u8; 0xc000];
        let put = |b: &mut Vec<u8>, at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
        let words = |v: &[u32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        let named = |n: &str| {
            let mut x = n.as_bytes().to_vec();
            x.resize(16, 0);
            x
        };
        let base = 0x1_0000_0000u64;
        let segment = |n: &str, at: u64, size: u64, offset: u64, in_file: u64, sections: &[(&str, u64, u64)]| {
            let mut c = words(&[SEGMENT, 72 + 80 * sections.len() as u32]);
            c.extend(named(n));
            for v in [at, size, offset, in_file] {
                c.extend(v.to_le_bytes());
            }
            c.extend(words(&[5, 5, sections.len() as u32, 0]));
            for (s, at, size) in sections {
                c.extend(named(s));
                c.extend(named(n));
                c.extend(at.to_le_bytes());
                c.extend(size.to_le_bytes());
                c.extend(words(&[0; 8]));
            }
            c
        };
        let commands = [
            segment("__PAGEZERO", 0, base, 0, 0, &[]),
            segment("__TEXT", base, 0x4000, 0, 0x4000, &[("__text", base + 0x1000, 0x90), ("__const", base + 0x2000, 0x40)]),
            segment("__DATA_CONST", base + 0x4000, 0x4000, 0x4000, 0x4000, &[("__const", base + 0x4000, 0x100)]),
            segment("__LINKEDIT", base + 0x8000, 0x4000, 0x8000, 0x4000, &[]),
            [words(&[UUID, 24]), (1..=16).collect()].concat(),
            words(&[FUNCTION_STARTS, 16, 0x9000, 8]),
            words(&[CHAINED_FIXUPS, 16, 0x8000, 0x200]),
        ];
        let n = commands.len() as u32;
        let commands = commands.concat();
        put(&mut b, 0, &words(&[MAGIC, ARM64, 0, PROGRAM, n, commands.len() as u32, 0, 0]));
        put(&mut b, HEAD, &commands);
        // Two functions: `ret` and zeros up to the second at 0x1040, which fills the rest
        put(&mut b, 0x1000, &words(&[0xaa00_03e8, 0xd65f_03c0]));
        put(&mut b, 0x1040, &words(&[0xd503_201f; 20]));
        put(&mut b, 0x2000, b"only this test says so");
        // Pointers: to the text (the next is 16 bytes on), to something from elsewhere, to the first function
        let to = |t: u64, next: u64| (t | next << 51).to_le_bytes();
        put(&mut b, 0x4008, &to(0x2000, 4));
        put(&mut b, 0x4018, &to(1 | 1 << 63, 2));
        put(&mut b, 0x4020, &to(0x1000 | 0x80 << 36, 0));
        // The list: header, segments, one page, names
        put(&mut b, 0x8000, &words(&[0, 32, 0x80, 0x90, 2, 1, 0]));
        put(&mut b, 0x8020, &words(&[4, 0, 0, 24, 0]));
        put(&mut b, 0x8038, &words(&[24]));
        put(&mut b, 0x803c, &[0x00, 0x40, 6, 0]);
        put(&mut b, 0x8040, &0x4000u64.to_le_bytes());
        put(&mut b, 0x804c, &[1, 0, 8, 0]);
        put(&mut b, 0x8080, &words(&[1 << 9, 8 << 9]));
        put(&mut b, 0x8090, b"\0_first\0_second\0");
        // 0x1000 from the start, then 0x40
        put(&mut b, 0x9000, &[0x80, 0x20, 0x40, 0]);
        b
    }

    fn file(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("evi-macho-{name}-{}", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn a_program_is_laid_out_and_read() {
        let path = file("reads", &program());
        let img = unsafe { Image::map_with(&path, |n| if n == "_second" { 0x7777 } else { 0x1111 }) }.unwrap();
        let _ = std::fs::remove_file(&path);
        let b = img.base;
        assert_eq!((img.id, img.size, img.text), (0x0102_0304_0506_0708, 0xc000, (b + 0x1000, 0x90)));
        assert_eq!(img.data, [(b + 0x2000, 0x40), (b + 0x4000, 0x100)]);
        let slot = |o: usize| unsafe { ((b + o) as *const usize).read() };
        assert_eq!((slot(0x4008), slot(0x4018), slot(0x4020)), (b + 0x2000, 0x7777, (b + 0x1000) | 0x80 << 56));
        // The first function without what fills up to the second
        assert_eq!(img.function_bounds(b + 0x1004), Some((b + 0x1000, b + 0x1008)));
        assert_eq!(img.function_bounds(b + 0x1040), Some((b + 0x1040, b + 0x1090)));
        for outside in [b, b + 0xfff, b + 0x1008, b + 0x1090, 0, usize::MAX] {
            assert_eq!(img.function_bounds(outside), None, "{outside:#x}");
        }
        // Room for a jump: after the commands when that's near enough, else between the functions
        let spare = img.island(b + 0x1040, 0x10000).unwrap();
        assert!(spare > b + HEAD && spare < b + 0x1000);
        assert_eq!(img.island(b + 0x1040, 0x100), Some(b + 0x1008));
        assert_eq!(img.island(b + 0x1080, 0x20), None);
    }

    #[test]
    fn a_damaged_program_is_refused() {
        let good = program();
        // Any one byte of the commands or the lists that's something else: read, or refused, never worse
        for at in (0..0x400).chain(0x8000..0x80b0).chain(0x9000..0x9004) {
            for x in [0, 0x7f, 0xff] {
                let mut b = good.clone();
                b[at] = x;
                let h = Head::read(&b);
                assert!(h.is_err() || h.unwrap().segments.len() < 100);
                let mut memory = vec![0u8; 0xc000];
                memory.copy_from_slice(&b);
                let _ = fill(&b[0x8000..0x8200], &mut memory, 0x10_0000, 1 << 32, |_| 0);
            }
        }
        assert!(Head::read(&good[..100]).is_err());
        assert!(starts(&[0xff; 100]).is_empty() && starts(&[]).is_empty());
        assert_eq!(starts(&[0x80, 0x20, 0x40, 0, 5]), [0x1000, 0x1040]);
    }

    #[test]
    fn a_library_is_whole_or_told_why_not() {
        let good = program();
        let with = |b: &[u8]| {
            let path = file("whole", b);
            let r = whole(&path);
            let _ = std::fs::remove_file(path);
            r
        };
        assert_eq!(with(&good), Ok(()));
        for cut in [100, 0x1000, 0xbfff] {
            assert_eq!(with(&good[..cut]), Err("a part of its file is missing".into()), "{cut}");
        }
        for b in [&b""[..], b"\xcf\xfa\xed\xfe", b"not a library", &[b'x'; 5000]] {
            assert!(with(b).is_err());
        }
        // For two kinds of Mac, ours the second
        let be = |v: &[u32]| v.iter().flat_map(|x| x.to_be_bytes()).collect::<Vec<u8>>();
        let mut both = be(&[FAT, 2, 0x0100_0007, 3, 0x4000, 0x1000, 14, ARM64, 0, 0x8000, 0xc000, 14]);
        both.resize(0x8000, 0);
        both.extend(&good);
        assert_eq!(with(&both), Ok(()));
        assert!(with(&both[..both.len() - 1]).is_err());
        both[28..32].fill(0);
        assert_eq!(with(&both), Err("it isn't for this kind of Mac".into()));
    }

    /// A program's file laid out here reads as the same program does when it runs
    #[test]
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    fn a_file_reads_as_when_it_runs() {
        static SAYS: &str = "only this running test says so";
        let (runs, file) = unsafe { (Image::current().unwrap(), Image::map(&std::env::current_exe().unwrap()).unwrap()) };
        assert!(runs.base != file.base && runs.id == file.id && runs.size == file.size);
        let there = |a: usize| a - runs.base + file.base;
        let this = a_file_reads_as_when_it_runs as *const () as usize;
        let (start, end) = runs.function_bounds(this + 4).unwrap();
        assert!(start == this && end > this);
        assert_eq!(file.function_bounds(there(this) + 4), Some((there(start), there(end))));
        let text = std::hint::black_box(SAYS).as_ptr() as usize;
        assert!(runs.find_rdata_scan(SAYS.as_bytes()).is_some());
        // The pointer to it, which only the loader (or `map`) fills in
        let pointer = there(&raw const SAYS as usize);
        assert_eq!(unsafe { (pointer as *const usize).read() }, there(text));
        assert!(runs.find_leas_scan(&[&raw const SAYS as usize, text]).iter().any(|&a| runs.function_start(a) == Some(this)));
    }
}
