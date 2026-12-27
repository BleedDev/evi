//! Putting Evi's functions in front of Phoenix's.
//!
//! Phoenix's threads run while most hooks go in, so a hook can be called the moment it's on. What
//! it needs, the original function above all, has to be there by then: a hook that finds none
//! panics, and that closes Discord. So the two steps are only ever done here, in this order.

#[cfg(windows)]
mod code;
#[cfg(windows)]
pub(crate) use code::{install, install_raw};

#[cfg(mac)]
mod arm64;
#[cfg(mac)]
pub use arm64::install;
#[cfg(mac)]
pub(crate) use arm64::way;
#[cfg(elf)]
mod got;
#[cfg(elf)]
pub(crate) use got::{install_all, original, originals, write};
#[cfg(elf)]
pub(crate) mod call;
#[cfg(elf)]
mod patch;
#[cfg(elf)]
pub use patch::install as install_in_code;
#[cfg(elf)]
pub(crate) use patch::install_raw;

/// Puts `hook` in front of the function at `target`, with the original in `kept` before the first call
/// can come: through the one pointer all its calls go through, or by its code when some go past it.
/// `F` is the function's type (`extern "C"` where only simple arguments are passed: that's how Rust
/// passes them too). Failing leaves Phoenix as it was, but `kept` may be filled: it doesn't say the
/// hook is on.
#[cfg(elf)]
pub unsafe fn install<F: Copy>(kept: &std::sync::OnceLock<F>, img: &crate::scan::Image, target: usize, hook: F) -> Result<(), String> {
    match img.only_pointer(target) {
        Ok(_) => got::install(kept, img, target, hook),
        Err(_) => patch::install(kept, img, target, hook),
    }
}

/// How a hook in front of `target` would go in, or why it can't. Changes nothing
#[cfg(elf)]
pub(crate) fn way(img: &crate::scan::Image, target: usize) -> Result<String, String> {
    match img.only_pointer(target) {
        Ok(slot) => Ok(format!("through {:#x}", slot - img.base)),
        Err(_) => patch::fits(img, target).map(|_| "by its code".into()),
    }
}

#[cfg(test)]
mod tests {
    /// Nothing turns a hook on before its original is stored: outside this folder `enable()` is only
    /// called on a slot that's filled (`SLOT.get()...enable()`), and no slot is a `static mut`
    #[test]
    fn no_hook_goes_in_the_wrong_way_round() {
        fn sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            if dir.ends_with("src/hook") {
                return;
            }
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    sources(&p, out);
                } else if p.extension().is_some_and(|e| e == "rs") {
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
