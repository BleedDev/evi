//! A hook by changing the one pointer that all calls of a function go through (Linux: image/elf.rs).
//! No code is changed, and calls that are on their way go to one function or the other, never to half
//! of one, so it can go in while Phoenix runs.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::scan::Image;

/// The pointers Evi changed, and what they held: calls through them still belong to the original.
/// Locked while one is changed, so whoever saw the change finds it here
static CHANGED: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

pub(crate) fn originals() -> Vec<(usize, usize)> {
    CHANGED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// What the pointer at `slot` held before Evi changed it
pub(crate) fn original(slot: usize) -> Option<usize> {
    originals().into_iter().find(|c| c.0 == slot).map(|c| c.1)
}

/// `hook::install`, refused when some calls would go past the pointer
pub(crate) unsafe fn install<F: Copy>(kept: &OnceLock<F>, img: &Image, target: usize, hook: F) -> Result<(), String> {
    let slot = img.only_pointer(target).map_err(|e| format!("hook: {e}"))?;
    install_at(kept, img, &[slot], target, hook)
}

/// The same for a function several pointers lead to (one in the vtable of a closure): all of them are
/// changed. Failing halfway leaves the hook on in some
pub(crate) unsafe fn install_all<F: Copy>(kept: &OnceLock<F>, img: &Image, target: usize, hook: F) -> Result<(), String> {
    let slots = img.only_pointers(target).map_err(|e| format!("hook: {e}"))?;
    install_at(kept, img, &slots, target, hook)
}

unsafe fn install_at<F: Copy>(kept: &OnceLock<F>, img: &Image, slots: &[usize], target: usize, hook: F) -> Result<(), String> {
    const { assert!(size_of::<F>() == size_of::<usize>()) };
    kept.set(std::mem::transmute_copy(&target)).map_err(|_| "hook: already in")?;
    // One at a time: two pointers can share a page, which one hook would close on the other
    let mut changed = CHANGED.lock().unwrap_or_else(|e| e.into_inner());
    for &slot in slots {
        opened(img, slot, size_of::<usize>(), || {
            AtomicUsize::from_ptr(slot as *mut usize)
                .compare_exchange(target, std::mem::transmute_copy(&hook), Ordering::SeqCst, Ordering::SeqCst)
                .map_err(|_| "hook: the pointer was changed by something else".to_string())?;
            changed.push((slot, target));
            Ok(())
        })?;
    }
    Ok(())
}

/// Writes over Phoenix's own data (never code), also where it can only be read. What reads it meanwhile
/// can see half of a value that's longer than a pointer
pub(crate) unsafe fn write<T>(img: &Image, at: *mut T, value: T) -> Result<(), String> {
    let (from, to) = (at as usize, at as usize + size_of::<T>().max(1) - 1);
    let code = |a: usize| a.wrapping_sub(img.text.0) < img.text.1;
    if !img.contains(from) || !img.contains(to) || code(from) || code(to) {
        return Err("write: not in Phoenix's data".into());
    }
    let _one_at_a_time = CHANGED.lock().unwrap_or_else(|e| e.into_inner());
    opened(img, at as usize, size_of::<T>(), || {
        at.write_unaligned(value);
        Ok(())
    })
}

/// Runs `change` with the pages of the `n` bytes at `at` open for writing, and closes them again if
/// they were closed. For whoever holds CHANGED
unsafe fn opened(img: &Image, at: usize, n: usize, change: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    let page = at & !0xfff;
    let protect = |how: i32| match libc::mprotect(page as *mut libc::c_void, (at + n).next_multiple_of(0x1000) - page, how) {
        0 => Ok(()),
        _ => Err(format!("hook: {}", std::io::Error::last_os_error())),
    };
    let closed = img.read_only(at);
    if closed {
        protect(libc::PROT_READ | libc::PROT_WRITE)?;
    }
    let r = change();
    if closed {
        if let Err(e) = protect(libc::PROT_READ) {
            crate::log(&format!("{e}: {:#x} stays writable", at - img.base));
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    type Add = extern "C" fn(usize) -> usize;

    #[inline(never)]
    extern "C" fn add(n: usize) -> usize {
        std::hint::black_box(n) + std::hint::black_box(1)
    }

    #[inline(never)]
    extern "C" fn add_two(n: usize) -> usize {
        std::hint::black_box(n) + std::hint::black_box(2)
    }

    /// As in Phoenix's table: read-only once the program runs. `add_two` is called directly as well
    static TABLE: [Add; 2] = [add, add_two];
    static ORIGINAL: OnceLock<Add> = OnceLock::new();
    static NEVER: OnceLock<Add> = OnceLock::new();

    extern "C" fn hook(n: usize) -> usize {
        ORIGINAL.get().unwrap()(n) * 10
    }

    fn through(i: usize) -> Add {
        unsafe { std::ptr::read_volatile(&TABLE[i]) }
    }

    fn flags(at: usize) -> String {
        let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
        let line = maps.lines().find(|l| {
            let (from, to) = l.split(' ').next().unwrap().split_once('-').unwrap();
            (usize::from_str_radix(from, 16).unwrap()..usize::from_str_radix(to, 16).unwrap()).contains(&at)
        });
        line.unwrap().split(' ').nth(1).unwrap().into()
    }

    #[test]
    fn a_pointer_is_changed_and_closed_again() {
        // (its answers are kept in a folder of the test's)
        let _env = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("evi-got-test-{}", std::process::id()));
        std::env::set_var(crate::sys::EVI_LOCAL_VAR, &root);
        let img = unsafe { Image::current() }.unwrap();
        let (target, slot) = (through(0) as usize, &raw const TABLE[0] as usize);
        assert_eq!(img.function_start(target + 1), Some(target));
        assert_eq!(img.only_pointer(target), Ok(slot));
        assert_eq!(flags(slot), "r--p");
        assert_eq!(through(0)(1), 2);
        unsafe { install(&ORIGINAL, &img, target, hook as Add) }.unwrap();
        assert_eq!(through(0)(1), 20);
        assert_eq!(flags(slot), "r--p");
        // Calls through it are still the original's
        assert_eq!(original(slot), Some(target));
        assert_eq!(img.only_pointer(target), Ok(slot));
        assert!(unsafe { install(&ORIGINAL, &img, target, hook as Add) }.is_err());
        assert_eq!(through(0)(1), 20);
        // A hook that would miss calls isn't put in
        assert_eq!(add_two(1), 3);
        let e = unsafe { install(&NEVER, &img, through(1) as usize, hook as Add) }.unwrap_err();
        assert!(e.contains("without its pointer"), "{e}");
        assert_eq!(through(1)(1), 3);
        let _ = std::fs::remove_dir_all(&root);
    }
}
