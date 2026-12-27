//! A hook by changing the first bytes of the function itself.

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
}
