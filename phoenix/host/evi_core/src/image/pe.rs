//! Windows' programs: sections and build from the PE headers, functions from the exception directory.

use windows::Win32::System::LibraryLoader::GetModuleHandleW;

use super::{walk, Image};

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

    pub(super) fn find_leas_scan(&self, targets: &[usize]) -> Vec<usize> {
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
}
