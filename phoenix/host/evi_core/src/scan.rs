//! Finds things inside the running Phoenix image: strings, the code that loads them,
//! function bounds (from the exception directory), switch tables and calls.

use windows::Win32::System::LibraryLoader::GetModuleHandleW;

#[repr(C)]
struct RuntimeFunction {
    begin: u32,
    end: u32,
    unwind: u32,
}

#[link(name = "kernel32")]
extern "system" {
    fn RtlLookupFunctionEntry(pc: u64, base: *mut u64, history: *mut core::ffi::c_void) -> *const RuntimeFunction;
}

pub struct Image {
    pub base: usize,
    /// (start, len) of .text
    pub text: (usize, usize),
    /// read-only data sections
    data: Vec<(usize, usize)>,
    size: usize,
    /// Which Phoenix build this is (scans.rs keeps each build's answers under it)
    pub id: u64,
}

/// Searches of Phoenix's whole code or data this run: 0 on a build Evi knows (scans.rs)
static WALKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn walks() -> usize {
    WALKS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Counts a search of the whole image (menus.rs and bars.rs have their own)
pub(crate) fn walk() {
    WALKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    let first = needle[0];
    let mut i = 0;
    while i + needle.len() <= hay.len() {
        match hay[i..hay.len() - needle.len() + 1].iter().position(|&b| b == first) {
            Some(p) => {
                i += p;
                if &hay[i..i + needle.len()] == needle {
                    return Some(i);
                }
                i += 1;
            }
            None => return None,
        }
    }
    None
}

impl Image {
    pub unsafe fn current() -> Result<Image, String> {
        Self::at(GetModuleHandleW(None).map_err(|e| e.to_string())?.0 as usize)
    }

    /// A mapped image at `base` (the running exe, or one mapped for inspection).
    pub unsafe fn at(base: usize) -> Result<Image, String> {
        let rd32 = |o: usize| std::ptr::read_unaligned((base + o) as *const u32) as usize;
        let rd16 = |o: usize| std::ptr::read_unaligned((base + o) as *const u16) as usize;
        let pe = rd32(0x3c);
        if rd32(pe) != 0x4550 {
            return Err("not a PE image".into());
        }
        let nsec = rd16(pe + 6);
        let opt = rd16(pe + 20);
        let size = rd32(pe + 24 + 56);
        let mut text = None;
        let mut data = Vec::new();
        for i in 0..nsec {
            let s = pe + 24 + opt + 40 * i;
            let name = std::slice::from_raw_parts((base + s) as *const u8, 8);
            let vsize = rd32(s + 8);
            let va = rd32(s + 12);
            let chars = rd32(s + 36) as u32;
            if name.starts_with(b".text") {
                text = Some((base + va, vsize));
            } else if chars & 0x2000_0000 == 0 && chars & 0x4000_0000 != 0 {
                data.push((base + va, vsize));
            }
        }
        // The build: its timestamp, size, checksum and section table (not ImageBase, which the
        // loader rewrites to where it loaded the image)
        let mut id: u64 = 0xcbf29ce484222325;
        let mut mix = |b: &[u8]| {
            for &x in b {
                id = (id ^ x as u64).wrapping_mul(0x100000001b3);
            }
        };
        mix(&(rd32(pe + 8) as u32).to_le_bytes());
        mix(&(size as u32).to_le_bytes());
        mix(&(rd32(pe + 24 + 64) as u32).to_le_bytes());
        mix(std::slice::from_raw_parts((base + pe + 24 + opt) as *const u8, 40 * nsec));
        Ok(Image { base, text: text.ok_or("no .text")?, data, size, id })
    }

    /// This build's scans are known (Evi shipped them, or this PC did them before)
    pub fn known(&self) -> bool {
        crate::scans::known(self.id)
    }

    /// An address as a key part: its offset in the image, or the value itself outside it
    fn key_addr(&self, a: usize) -> String {
        if self.contains(a) { format!("{:x}", a - self.base) } else { format!("!{a:x}") }
    }

    /// `memo_addrs`: an empty answer counts only when this Evi version searched for it (scans.rs)
    pub fn memo_found(&self, key: &str, ok: impl Fn(usize) -> bool, find: impl FnOnce() -> Vec<usize>) -> Vec<usize> {
        self.memo_addrs(key, ok, find)
    }

    /// `memo_addrs` for one address (`what`), saying why there's none
    pub fn memo_one(&self, key: &str, what: &str, ok: impl Fn(usize) -> bool, find: impl FnOnce() -> Result<usize, String>) -> Result<usize, String> {
        let mut err = format!("{what} wasn't found");
        let found = self.memo_addrs(key, ok, || find().map_err(|e| err = e).into_iter().collect());
        match found[..] {
            [f] => Ok(f),
            _ => Err(err),
        }
    }

    /// A whole-image search, through scans.rs: addresses kept as offsets, each checked with `ok`
    pub fn memo_addrs(&self, key: &str, ok: impl Fn(usize) -> bool, find: impl FnOnce() -> Vec<usize>) -> Vec<usize> {
        let base = self.base;
        crate::scans::get(
            self.id,
            key,
            |v| v.iter().all(|&o| (o as usize) < self.size && ok(base + o as usize)),
            || find().into_iter().map(|a| (a - base) as u64).collect(),
        )
        .into_iter()
        .map(|o| base + o as usize)
        .collect()
    }

    unsafe fn bytes_at(&self, a: usize, n: usize) -> Option<&'static [u8]> {
        (self.contains(a) && self.contains(a + n.max(1) - 1)).then(|| std::slice::from_raw_parts(a as *const u8, n))
    }

    /// (start, len) of each read-only data section
    pub fn data_sections(&self) -> Vec<(usize, usize)> {
        self.data.clone()
    }

    pub fn contains(&self, a: usize) -> bool {
        a >= self.base && a < self.base + self.size
    }

    fn text_bytes(&self) -> &'static [u8] {
        unsafe { std::slice::from_raw_parts(self.text.0 as *const u8, self.text.1) }
    }

    /// First occurrence of `needle` in the read-only data sections.
    pub fn find_rdata(&self, needle: &[u8]) -> Option<usize> {
        let key = format!("rdata:{}", crate::scans::hex(needle));
        self.memo_addrs(&key, |a| unsafe { self.bytes_at(a, needle.len()) } == Some(needle), || self.find_rdata_scan(needle).into_iter().collect()).first().copied()
    }

    /// Bytes from `at` to the end of its read-only data section
    pub fn rdata_left(&self, at: usize) -> usize {
        self.data.iter().find(|&&(s, n)| at >= s && at < s + n).map_or(0, |&(s, n)| s + n - at)
    }

    fn find_rdata_scan(&self, needle: &[u8]) -> Option<usize> {
        walk();
        for &(s, n) in &self.data {
            let hay = unsafe { std::slice::from_raw_parts(s as *const u8, n) };
            if let Some(i) = find(hay, needle) {
                return Some(s + i);
            }
        }
        None
    }

    /// Every 8-aligned qword equal to `v` in the read-only data sections.
    pub fn find_qwords(&self, v: u64) -> Vec<usize> {
        let key = format!("qw:{}", self.key_addr(v as usize));
        self.memo_addrs(&key, |a| unsafe { self.bytes_at(a, 8) } == Some(&v.to_le_bytes()[..]), || self.find_qwords_scan(v))
    }

    fn find_qwords_scan(&self, v: u64) -> Vec<usize> {
        walk();
        let mut out = Vec::new();
        for &(s, n) in &self.data {
            let mut a = (s + 7) & !7;
            while a + 8 <= s + n {
                if unsafe { std::ptr::read(a as *const u64) } == v {
                    out.push(a);
                }
                a += 8;
            }
        }
        out
    }

    /// Every occurrence of `needle` (2-byte aligned) in the read-only data sections.
    pub fn find_bytes(&self, needle: &[u8]) -> Vec<usize> {
        let key = format!("bytes:{}", crate::scans::hex(needle));
        self.memo_addrs(&key, |a| unsafe { self.bytes_at(a, needle.len()) } == Some(needle), || self.find_bytes_scan(needle))
    }

    /// As find_bytes, at any address: text packed inside other strings (an i18n key after its
    /// English text, say) can start at an odd one
    pub fn find_bytes_anywhere(&self, needle: &[u8]) -> Vec<usize> {
        let key = format!("bytes1:{}", crate::scans::hex(needle));
        self.memo_addrs(&key, |a| unsafe { self.bytes_at(a, needle.len()) } == Some(needle), || self.find_bytes_scan_at(needle, 1))
    }

    fn find_bytes_scan(&self, needle: &[u8]) -> Vec<usize> {
        self.find_bytes_scan_at(needle, 2)
    }

    fn find_bytes_scan_at(&self, needle: &[u8], align: usize) -> Vec<usize> {
        walk();
        let mut out = Vec::new();
        if needle.is_empty() {
            return out;
        }
        for &(s, n) in &self.data {
            let hay = unsafe { std::slice::from_raw_parts(s as *const u8, n) };
            let mut i = 0;
            while let Some(k) = find(&hay[i..], needle) {
                if (s + i + k) % align == 0 {
                    out.push(s + i + k);
                }
                i += k + 1;
            }
        }
        out
    }

    /// Every place in .text matching `pat`: hex bytes with `??` for any byte ("48 8b 85 ?? ?? 00 00")
    pub fn find_text_hex(&self, pat: &str) -> Vec<usize> {
        let parsed: Vec<Option<u8>> = pat.split_whitespace().map(|t| u8::from_str_radix(t, 16).ok()).collect();
        let key = format!("thex:{}", pat.split_whitespace().collect::<Vec<_>>().join("_"));
        let ok = |a: usize| unsafe { self.bytes_at(a, parsed.len()) }.is_some_and(|b| parsed.iter().zip(b).all(|(p, x)| p.map_or(true, |p| p == *x)));
        self.memo_addrs(&key, ok, || self.find_text_hex_scan(pat))
    }

    fn find_text_hex_scan(&self, pat: &str) -> Vec<usize> {
        walk();
        let pat: Vec<Option<u8>> = pat.split_whitespace().map(|t| u8::from_str_radix(t, 16).ok()).collect();
        // The longest run of known bytes is searched for; the rest is checked around it
        let (mut best, mut run) = ((0, 0), (0, 0));
        for (i, b) in pat.iter().enumerate() {
            run = if b.is_some() { (if run.1 == 0 { i } else { run.0 }, run.1 + 1) } else { (0, 0) };
            if run.1 > best.1 {
                best = run;
            }
        }
        let mut out = Vec::new();
        if best.1 == 0 {
            return out;
        }
        let anchor: Vec<u8> = pat[best.0..best.0 + best.1].iter().map(|b| b.unwrap()).collect();
        let text = self.text_bytes();
        let mut i = 0;
        while let Some(k) = find(&text[i..], &anchor) {
            let at = i + k;
            if at >= best.0 && at - best.0 + pat.len() <= text.len() {
                let start = at - best.0;
                if pat.iter().enumerate().all(|(j, b)| b.map_or(true, |b| text[start + j] == b)) {
                    out.push(self.text.0 + start);
                }
            }
            i = at + 1;
        }
        out
    }

    /// The index of a theme colour token by name (Phoenix's token table: (ptr, len) per token,
    /// in the order its themes' colour tables use)
    pub unsafe fn token_index(&self, name: &[u8]) -> Option<usize> {
        let key = format!("tok:{}", crate::scans::hex(name));
        // Kept with where the table starts, so the name at that index can be checked (older Evis
        // kept, and read, just the index)
        let ok = |v: &[u64]| match *v {
            [] => true,
            [i, table] => (|| {
                let e = self.bytes_at((self.base + table as usize).checked_add((i as usize).checked_mul(16)?)?, 16)?;
                let word = |o: usize| usize::from_le_bytes(e[o..o + 8].try_into().unwrap());
                Some(word(8) == name.len() && self.bytes_at(word(0), name.len())? == name)
            })()
            .unwrap_or(false),
            _ => false,
        };
        crate::scans::get(self.id, &key, ok, || self.token_index_scan(name).map(|(i, table)| [i as u64, (table - self.base) as u64]).into_iter().flatten().collect()).first().map(|&i| i as usize)
    }

    /// Its index and the table's address
    unsafe fn token_index_scan(&self, name: &[u8]) -> Option<(usize, usize)> {
        walk();
        let plausible = |a: usize| {
            let (p, l) = (std::ptr::read(a as *const usize), std::ptr::read((a + 8) as *const usize));
            self.contains(p) && l > 0 && l < 96
        };
        for &(s, n) in &self.data {
            let hay = std::slice::from_raw_parts(s as *const u8, n);
            let mut i = 0;
            while let Some(k) = find(&hay[i..], name) {
                let at = s + i + k;
                i += k + 1;
                for e in self.find_qwords(at as u64) {
                    if std::ptr::read((e + 8) as *const usize) != name.len() {
                        continue;
                    }
                    let mut start = e;
                    while start >= s + 16 && plausible(start - 16) {
                        start -= 16;
                    }
                    if start + 16 * 100 < e {
                        return Some(((e - start) / 16, start));
                    }
                }
            }
        }
        None
    }

    pub fn find_text_pattern(&self, pat: &[u8]) -> Option<usize> {
        let key = format!("tpat:{}", crate::scans::hex(pat));
        self.memo_addrs(&key, |a| unsafe { self.bytes_at(a, pat.len()) } == Some(pat), || {
            walk();
            find(self.text_bytes(), pat).map(|i| self.text.0 + i).into_iter().collect()
        })
        .first()
        .copied()
    }

    pub fn rel32_target(&self, at: usize) -> usize {
        let d = unsafe { std::ptr::read_unaligned(at as *const i32) };
        (at as isize + 4 + d as isize) as usize
    }

    /// `lea/mov reg, [rip+disp]` (REX.W 8D/8B, modrm mod=00 rm=101) in [from, to) that points at `target`.
    pub fn find_lea_in(&self, target: usize, from: usize, to: usize) -> Option<usize> {
        let (ts, tn) = self.text;
        let from = from.max(ts);
        let to = to.min(ts + tn).saturating_sub(7);
        let b = self.text_bytes();
        let mut a = from;
        while a < to {
            let i = a - ts;
            // disp32 at +3 is relative to the end of the 7-byte instruction (= rel32_target(a + 3))
            if (b[i] & 0xFB) == 0x48
                && (b[i + 1] == 0x8D || b[i + 1] == 0x8B)
                && (b[i + 2] & 0xC7) == 0x05
                && self.rel32_target(a + 3) == target
            {
                return Some(a);
            }
            a += 1;
        }
        None
    }

    pub fn find_lea(&self, target: usize) -> Option<usize> {
        let key = format!("lea:{}", self.key_addr(target));
        self.memo_addrs(&key, |a| self.find_lea_in(target, a, a + 8) == Some(a), || {
            walk();
            self.find_lea_in(target, self.text.0, self.text.0 + self.text.1).into_iter().collect()
        })
        .first()
        .copied()
    }

    /// Every `lea/mov reg, [rip+disp]` that points at any of `targets`, in one pass over the code.
    pub fn find_leas(&self, targets: &[usize]) -> Vec<usize> {
        let key = format!("leas:{}", targets.iter().map(|&t| self.key_addr(t)).collect::<Vec<_>>().join("_"));
        self.memo_addrs(&key, |a| targets.iter().any(|&t| self.find_lea_in(t, a, a + 8) == Some(a)), || self.find_leas_scan(targets))
    }

    fn find_leas_scan(&self, targets: &[usize]) -> Vec<usize> {
        walk();
        let (ts, _) = self.text;
        let b = self.text_bytes();
        let mut out = Vec::new();
        for i in 0..b.len().saturating_sub(7) {
            if (b[i] & 0xFB) == 0x48 && (b[i + 1] == 0x8D || b[i + 1] == 0x8B) && (b[i + 2] & 0xC7) == 0x05 && targets.contains(&self.rel32_target(ts + i + 3)) {
                out.push(ts + i);
            }
        }
        out
    }

    /// Rust's panic locations (`core::panic::Location`: file ptr, file len, line, column) whose
    /// file ends with `suffix`, as (address, line), in the read-only data sections.
    pub fn panic_locations(&self, suffix: &[u8]) -> Vec<(usize, u32)> {
        let key = format!("panic:{}", crate::scans::hex(suffix));
        let base = self.base;
        let flat = crate::scans::get(
            self.id,
            &key,
            |v| v.chunks(2).all(|c| c.len() == 2 && (c[0] as usize) < self.size && unsafe { std::ptr::read((base + c[0] as usize + 16) as *const u32) } as u64 == c[1]),
            || self.panic_locations_scan(suffix).into_iter().flat_map(|(a, l)| [(a - base) as u64, l as u64]).collect(),
        );
        flat.chunks(2).map(|c| (base + c[0] as usize, c[1] as u32)).collect()
    }

    fn panic_locations_scan(&self, suffix: &[u8]) -> Vec<(usize, u32)> {
        walk();
        let mut ends = Vec::new();
        for &(s, n) in &self.data {
            let hay = unsafe { std::slice::from_raw_parts(s as *const u8, n) };
            let mut i = 0;
            while let Some(k) = find(&hay[i..], suffix) {
                ends.push(s + i + k + suffix.len());
                i += k + 1;
            }
        }
        let mut out = Vec::new();
        if ends.is_empty() {
            return out;
        }
        for &(s, n) in &self.data {
            let mut a = (s + 7) & !7;
            while a + 24 <= s + n {
                let (p, l) = unsafe { (std::ptr::read(a as *const usize), std::ptr::read((a + 8) as *const usize)) };
                if l >= suffix.len() && l < 1024 && ends.contains(&(p.wrapping_add(l))) {
                    out.push((a, unsafe { std::ptr::read((a + 16) as *const u32) }));
                }
                a += 8;
            }
        }
        out
    }

    /// Searches backwards from `from` (exclusive) up to `max` bytes for `pat`.
    pub fn find_back(&self, from: usize, max: usize, pat: &[u8]) -> Option<usize> {
        (from.saturating_sub(max)..from).rev().find(|&a| unsafe {
            std::slice::from_raw_parts(a as *const u8, pat.len()) == pat
        })
    }

    /// First direct call (E8) after the instruction at `from`, within `max` bytes, landing in .text.
    pub fn next_call(&self, from: usize, max: usize) -> Option<usize> {
        let (ts, tn) = self.text;
        (from + 1..from + max).find_map(|a| unsafe {
            if *(a as *const u8) == 0xE8 {
                let t = self.rel32_target(a + 1);
                (t >= ts && t < ts + tn).then_some(t)
            } else {
                None
            }
        })
    }

    /// Every direct call target (E8 rel32) inside `[from, to)` landing in `.text`.
    pub fn calls_in(&self, from: usize, to: usize) -> Vec<usize> {
        let (ts, tn) = self.text;
        let from = from.max(ts);
        let to = to.min(ts + tn).saturating_sub(5);
        let b = self.text_bytes();
        let mut out = Vec::new();
        for a in from..to {
            if b[a - ts] == 0xE8 {
                let t = self.rel32_target(a + 1);
                if t >= ts && t < ts + tn {
                    out.push(t);
                }
            }
        }
        out
    }

    /// Every function containing a `lea/mov [rip+disp]` to any occurrence of `needle` in read-only data.
    pub fn fns_referencing(&self, needle: &[u8]) -> std::collections::HashSet<usize> {
        let at = self.find_bytes_anywhere(needle);
        if at.is_empty() {
            return std::collections::HashSet::new();
        }
        self.find_leas(&at).into_iter().filter_map(|a| self.function_start(a)).collect()
    }

    /// Every direct call site (E8 rel32) to any of `targets`, as (site, target), in one pass
    /// (not kept: whoever asks keeps what it was for)
    pub fn calls_to_any(&self, targets: &std::collections::HashSet<usize>) -> Vec<(usize, usize)> {
        walk();
        let (ts, _) = self.text;
        let b = self.text_bytes();
        let mut out = Vec::new();
        for i in 0..b.len().saturating_sub(5) {
            if b[i] == 0xE8 {
                let d = i32::from_le_bytes([b[i + 1], b[i + 2], b[i + 3], b[i + 4]]);
                let t = (ts as isize + i as isize + 5 + d as isize) as usize;
                if targets.contains(&t) {
                    out.push((ts + i, t));
                }
            }
        }
        out
    }

    /// Every direct call site (E8 rel32) to `target`. Of a function called all over, only the first
    /// scans::MOST or so: nothing Evi looks for has that many, and such a list isn't kept.
    pub fn find_calls(&self, target: usize) -> Vec<usize> {
        let key = format!("calls:{}", self.key_addr(target));
        let ok = |a: usize| unsafe { self.bytes_at(a, 5) }.is_some_and(|b| b[0] == 0xE8 && self.rel32_target(a + 1) == target);
        self.memo_addrs(&key, ok, || self.find_calls_scan(target))
    }

    fn find_calls_scan(&self, target: usize) -> Vec<usize> {
        walk();
        let (ts, _) = self.text;
        let b = self.text_bytes();
        let mut out = Vec::new();
        for i in 0..b.len().saturating_sub(5) {
            if b[i] == 0xE8 {
                let d = i32::from_le_bytes([b[i + 1], b[i + 2], b[i + 3], b[i + 4]]);
                if (ts as isize + i as isize + 5 + d as isize) as usize == target {
                    out.push(ts + i);
                    if out.len() > crate::scans::MOST {
                        break;
                    }
                }
            }
        }
        out
    }

    /// (start, end) of the function containing `pc`, following chained unwind entries
    /// back to the primary one.
    pub fn function_bounds(&self, pc: usize) -> Option<(usize, usize)> {
        unsafe {
            let mut base = 0u64;
            let mut rf = RtlLookupFunctionEntry(pc as u64, &mut base, std::ptr::null_mut());
            if rf.is_null() {
                return None;
            }
            let end = base as usize + (*rf).end as usize;
            for _ in 0..8 {
                let ui = base as usize + ((*rf).unwind as usize & !1);
                let flags = *(ui as *const u8) >> 3;
                if flags & 0x4 == 0 {
                    break;
                }
                // UNW_FLAG_CHAININFO: the primary RUNTIME_FUNCTION follows the unwind codes.
                let count = *((ui + 2) as *const u8) as usize;
                let chained = ui + 4 + ((count + 1) & !1) * 2;
                rf = chained as *const RuntimeFunction;
            }
            Some((base as usize + (*rf).begin as usize, end))
        }
    }

    pub fn function_start(&self, pc: usize) -> Option<usize> {
        self.function_bounds(pc).map(|b| b.0)
    }

    /// For a function that starts by switching on its 2nd argument (`movzx eax, dl;
    /// lea rcx, [table]; movsxd rax, [rcx+rax*4]; add rax, rcx; jmp rax`), the address of
    /// each case, in case order.
    pub fn switch_cases(&self, func: usize) -> Option<Vec<usize>> {
        let (start, end) = self.function_bounds(func)?;
        let head = unsafe { std::slice::from_raw_parts(start as *const u8, 48) };
        let i = find(head, &[0x0f, 0xb6, 0xc2, 0x48, 0x8d, 0x0d])?;
        if head.get(i + 10..i + 18)? != [0x48, 0x63, 0x04, 0x81, 0x48, 0x01, 0xc8, 0xff] {
            return None;
        }
        let table = self.rel32_target(start + i + 6);
        let mut cases = Vec::new();
        for k in 0..256 {
            let e = unsafe { std::ptr::read_unaligned((table + 4 * k) as *const i32) };
            let t = (table as isize + e as isize) as usize;
            if t < start || t >= end {
                break;
            }
            cases.push(t);
        }
        (!cases.is_empty()).then_some(cases)
    }
}
