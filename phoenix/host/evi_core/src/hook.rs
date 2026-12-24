//! Putting Evi's functions in front of Phoenix's.
//!
//! Phoenix's threads run while most hooks go in, so a hook can be called the moment it's on. What
//! it needs, the original function above all, has to be there by then: a hook that finds none
//! panics, and that closes Discord. So the two steps are only ever done here, in this order.

use std::sync::OnceLock;

use retour::{Function, GenericDetour, HookableWith, RawDetour};

/// Puts `hook` in front of `target`, with the original in `slot` before the first call can come.
/// Failing leaves Phoenix as it was, but `slot` may be filled: it doesn't say the hook is on.
pub(crate) unsafe fn install<F: Function + HookableWith<F>>(slot: &OnceLock<GenericDetour<F>>, target: F, hook: F) -> Result<(), String> {
    let detour = GenericDetour::new(target, hook).map_err(|e| format!("hook: {e}"))?;
    slot.set(detour).map_err(|_| "hook: already in")?;
    slot.get().ok_or("hook: not kept")?.enable().map_err(|e| format!("hook: {e}"))
}

/// The same for a stub in machine code, which finds the original in `original`. Stays for good.
pub(crate) unsafe fn install_raw(original: *mut usize, target: usize, stub: usize) -> Result<(), String> {
    let detour = RawDetour::new(target as *const (), stub as *const ()).map_err(|e| format!("hook: {e}"))?;
    *original = detour.trampoline() as *const () as usize;
    if let Err(e) = detour.enable() {
        // It never went in, and what it kept of the original goes with it
        *original = 0;
        return Err(format!("hook: {e}"));
    }
    // Dropping it would take the hook out again
    std::mem::forget(detour);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    type Add = extern "C" fn(usize) -> usize;
    static SLOT: OnceLock<GenericDetour<Add>> = OnceLock::new();

    #[inline(never)]
    extern "C" fn add(n: usize) -> usize {
        std::hint::black_box(n) + std::hint::black_box(1)
    }

    extern "C" fn add_hook(n: usize) -> usize {
        SLOT.get().unwrap().call(n) * 10
    }

    #[test]
    fn hooks_find_the_original() {
        let target: Add = std::hint::black_box(add);
        assert_eq!(target(1), 2);
        unsafe { install(&SLOT, target, add_hook as Add) }.unwrap();
        assert_eq!(target(1), 20);
        assert!(unsafe { install(&SLOT, target, add_hook as Add) }.is_err());
        assert_eq!(target(1), 20);
    }

    /// Nothing turns a hook on before its original is stored: outside this file `enable()` is only
    /// called on a slot that's filled (`SLOT.get()...enable()`), and no slot is a `static mut`
    #[test]
    fn no_hook_goes_in_the_wrong_way_round() {
        fn sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    sources(&p, out);
                } else if p.extension().is_some_and(|e| e == "rs") && !p.ends_with("hook.rs") {
                    out.push(p);
                }
            }
        }
        let mut files = Vec::new();
        sources(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
        assert!(files.len() > 50);
        for p in files {
            for (i, l) in std::fs::read_to_string(&p).unwrap().lines().enumerate() {
                let slot = l.contains(".get()");
                assert!(!l.contains(".enable()") || slot, "{}:{}: use hook::install", p.display(), i + 1);
                assert!(!(l.contains("static mut") && l.contains("Detour")), "{}:{}: a hook's slot is a OnceLock", p.display(), i + 1);
            }
        }
    }
}
