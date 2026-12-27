//! A hook by changing the first instruction of the function itself, for Apple's processors.
//!
//! It becomes a jump (`b`). That's one instruction in one write, so Phoenix's threads run the old one or
//! the new one, never half of it, and none can be in the middle of what changed. It reaches 128 MB, and
//! Phoenix's code is twice as long: so it leads to sixteen bytes nobody uses in reach of it (after the
//! load commands, or what fills up to a next function), which have the way on to Evi's function.
//!
//! Code can't be written to and run at the same time on these processors, not even by different threads. So
//! no page of Phoenix's is ever opened for writing: a changed copy of the page takes its place at once.

use std::sync::{Mutex, OnceLock};

use crate::image::code_arm64::{jump, makes, writes};
use crate::scan::Image;

/// How far a jump reaches, less a page
const REACH: usize = (128 << 20) - 0x4000;
/// `ldr x16, [pc, #8]; br x16`, then the address. (x16 is for this: whoever calls a function expects it
/// to change on the way)
const ON: [u32; 2] = [0x5800_0050, 0xd61f_0200];

fn way_to(address: usize) -> [u32; 4] {
    [ON[0], ON[1], address as u32, (address >> 32) as u32]
}

/// The functions Evi is in front of, and one change at a time: two can share a page
static CHANGED: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// The instruction `w` from `at`, written so that it does the same anywhere else. What follows it there is
/// the way back
fn moved(w: u32, at: usize) -> Result<Vec<u32>, String> {
    if let Some((reg, address)) = makes(w, at) {
        // ldr reg, [pc, #8]; b over the address
        return Ok(vec![0x5800_0040 | reg, 0x1400_0003, address as u32, (address >> 32) as u32]);
    }
    if let Some((call, to)) = jump(w, at) {
        return if call { Err("hook: it starts with a call".into()) } else { Ok(way_to(to).to_vec()) };
    }
    // Jumps on a condition: `b.cond`, `cbz` and `cbnz` have 19 bits of distance, `tbz` and `tbnz` 14
    let bits = match w {
        _ if w & 0xff00_0010 == 0x5400_0000 || w & 0x7e00_0000 == 0x3400_0000 => 19,
        _ if w & 0x7e00_0000 == 0x3600_0000 => 14,
        // A load from beside the code, hints that aren't `nop` or `paciasp`, traps, system calls
        _ if w & 0x3b00_0000 == 0x1800_0000 => return Err("hook: it starts with something from beside its code".into()),
        _ if w >> 25 == 0x6b => return Err("hook: it's too short".into()),
        _ if w & 0xfc00_0000 == 0xd400_0000 && w != 0xd503_201f && w != 0xd503_233f || w >> 16 == 0 => return Err("hook: it doesn't start as a function does".into()),
        _ if writes(w, 16) => return Err("hook: it uses the register a jump needs".into()),
        _ => return Ok(vec![w]),
    };
    let mask = (1u32 << bits) - 1;
    let distance = (((w >> 5 & mask) << (32 - bits)) as i32 >> (32 - bits)) as isize * 4;
    // To the way there (two on), or over it
    let mut out = vec![w & !(mask << 5) | 2 << 5, 0x1400_0005];
    out.extend(way_to(at.wrapping_add_signed(distance)));
    Ok(out)
}

/// What a hook at the function `f` needs: its first instruction for elsewhere, and room for the way on
fn plan(img: &Image, f: usize) -> Result<(Vec<u32>, usize), String> {
    let (_, end) = img.function_bounds(f).filter(|b| b.0 == f).ok_or("hook: no function starts there")?;
    let words = img.words(f, end);
    let first = moved(*words.first().ok_or("hook: its code isn't there")?, f)?;
    // A round that begins with its first instruction isn't a call
    if words.iter().enumerate().any(|(i, &w)| back_to(w, f + 4 * i) == Some(f)) {
        return Err("hook: it jumps back to its first instruction".into());
    }
    let island = img.island(f, REACH).ok_or("hook: no room near it")?;
    Ok((first, island))
}

/// Where a jump that's no call goes
fn back_to(w: u32, at: usize) -> Option<usize> {
    let bits = match w {
        _ if w >> 26 == 0x05 => return jump(w, at).map(|j| j.1),
        _ if w & 0xff00_0010 == 0x5400_0000 || w & 0x7e00_0000 == 0x3400_0000 => 19,
        _ if w & 0x7e00_0000 == 0x3600_0000 => 14,
        _ => return None,
    };
    Some(at.wrapping_add_signed((((w >> 5) << (32 - bits)) as i32 >> (32 - bits)) as isize * 4))
}

/// How a hook in front of `target` would go in, or why it can't. Changes nothing
pub(crate) fn way(img: &Image, target: usize) -> Result<String, String> {
    plan(img, target).map(|(_, island)| format!("by its code, through {:#x}", island - img.base))
}

/// Puts `hook` in front of the function at `target`, with the original in `kept` before the first call can
/// come. `F` is the function's type (`extern "C"`; what a function returns through a pointer has to be its
/// return type, as that pointer has a register of its own here). Failing leaves Phoenix as it was, but
/// `kept` may be filled: it doesn't say the hook is on.
pub unsafe fn install<F: Copy>(kept: &OnceLock<F>, img: &Image, target: usize, hook: F) -> Result<(), String> {
    const { assert!(size_of::<F>() == size_of::<usize>()) };
    let mut changed = CHANGED.lock().unwrap_or_else(|e| e.into_inner());
    if changed.contains(&target) {
        return Err("hook: there's one already".into());
    }
    let (mut original, island) = plan(img, target)?;
    original.extend(way_to(target + 4));
    let original = memory::code(&original)?;
    // Nobody comes here yet
    memory::put(island, &way_to(std::mem::transmute_copy(&hook)))?;
    kept.set(std::mem::transmute_copy(&original)).map_err(|_| "hook: already in")?;
    let distance = (island.wrapping_sub(target) >> 2) as u32 & 0x3ff_ffff;
    memory::put(target, &[0x1400_0000 | distance])?;
    changed.push(target);
    Ok(())
}

/// The system's part: memory with code in it
mod memory {
    use std::ffi::c_void;

    fn failed(what: &str) -> String {
        format!("hook: {what}: {}", std::io::Error::last_os_error())
    }

    fn page() -> usize {
        unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(0x1000) as usize
    }

    /// Empty memory, to be written to and then `close`d
    unsafe fn open(n: usize) -> Result<usize, String> {
        let p = libc::mmap(std::ptr::null_mut(), n, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANON, -1, 0);
        if p == libc::MAP_FAILED { Err(failed("no memory for code")) } else { Ok(p as usize) }
    }

    /// From now on it can be run, and not written to
    unsafe fn close(at: usize, n: usize) -> Result<(), String> {
        if libc::mprotect(at as *mut c_void, n, libc::PROT_READ | libc::PROT_EXEC) != 0 {
            let e = failed("the system doesn't allow new code");
            libc::munmap(at as *mut c_void, n);
            return Err(e);
        }
        read_again(at, n);
        Ok(())
    }

    /// New code of Evi's own
    pub(super) unsafe fn code(words: &[u32]) -> Result<usize, String> {
        let n = page();
        let at = open(n)?;
        std::ptr::copy_nonoverlapping(words.as_ptr(), at as *mut u32, words.len());
        close(at, n)?;
        Ok(at)
    }

    /// Writes instructions into Phoenix's code: a copy of the page with them in it takes the page's place.
    /// They have to be in one page
    pub(super) unsafe fn put(at: usize, words: &[u32]) -> Result<(), String> {
        let n = page();
        let from = at & !(n - 1);
        if at + 4 * words.len() > from + n {
            return Err("hook: its place is on two pages".into());
        }
        let copy = open(n)?;
        std::ptr::copy_nonoverlapping(from as *const u8, copy as *mut u8, n);
        std::ptr::copy_nonoverlapping(words.as_ptr(), (copy + (at - from)) as *mut u32, words.len());
        close(copy, n)?;
        let r = replace(from, copy, n);
        libc::munmap(copy as *mut c_void, n);
        r?;
        read_again(from, n);
        Ok(())
    }

    /// `copy` is what's at `to` from now on, for every thread at once
    #[cfg(target_os = "macos")]
    unsafe fn replace(to: usize, copy: usize, n: usize) -> Result<(), String> {
        extern "C" {
            static mach_task_self_: u32;
            #[allow(clippy::too_many_arguments)]
            fn mach_vm_remap(task: u32, to: *mut u64, n: u64, mask: u64, flags: i32, from_task: u32, from: u64, copy: u32, now: *mut i32, most: *mut i32, inherit: u32) -> i32;
        }
        // VM_FLAGS_FIXED | VM_FLAGS_OVERWRITE, and a fork gets a copy
        let (mut at, mut now, mut most) = (to as u64, 0, 0);
        let r = mach_vm_remap(mach_task_self_, &mut at, n as u64, 0, 0x4000, mach_task_self_, copy as u64, 0, &mut now, &mut most, 1);
        if r != 0 { Err(format!("hook: the system doesn't let Phoenix's code be changed ({r})")) } else { Ok(()) }
    }

    /// (Not for users: where the tests run without a Mac)
    #[cfg(not(target_os = "macos"))]
    unsafe fn replace(to: usize, copy: usize, n: usize) -> Result<(), String> {
        let p = libc::mremap(copy as *mut c_void, n, n, libc::MREMAP_MAYMOVE | libc::MREMAP_FIXED, to as *mut c_void);
        if p == libc::MAP_FAILED { Err(failed("the page can't be replaced")) } else { Ok(()) }
    }

    /// Every processor forgets the instructions it read ahead
    unsafe fn read_again(at: usize, n: usize) {
        #[cfg(target_os = "macos")]
        {
            extern "C" {
                fn sys_icache_invalidate(at: *mut c_void, n: usize);
            }
            sys_icache_invalidate(at as *mut c_void, n);
        }
        #[cfg(all(not(target_os = "macos"), target_arch = "aarch64"))]
        {
            for line in (at..at + n).step_by(16) {
                std::arch::asm!("dc cvau, {0}", "ic ivau, {0}", in(reg) line);
            }
            std::arch::asm!("dsb ish", "isb");
        }
        let _ = (at, n);
    }
}

#[cfg(test)]
#[path = "arm64/tests.rs"]
mod tests;
