//! Memory Phoenix itself frees (Linux; Windows: native_ui/menu.rs). What Evi hands over for good (a
//! string, a click's handler) has to come from Phoenix's own allocator.

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::scan::Image;

type Allocate = unsafe extern "C" fn(usize, usize) -> *mut u8;
type Release = unsafe extern "C" fn(*mut u8, usize, usize);

static ALLOCATE: AtomicUsize = AtomicUsize::new(0);
static RELEASE: AtomicUsize = AtomicUsize::new(0);

/// `test rax,rax` after a call: nothing back means there's no memory
const CHECKS: [u8; 3] = [0x48, 0x85, 0xc0];

/// Phoenix's `__rust_alloc(size, align)`: what its String::clone calls for the copy (its shape, which
/// `string_clone` goes by, ends with that call)
fn allocate_in(img: &Image) -> Result<usize, String> {
    let (start, end) = img.function_bounds(super::gateway::string_clone(img)?).ok_or("Phoenix's String::clone has no end")?;
    let found: Vec<usize> = (start..end.saturating_sub(9)).filter(|&a| unsafe { img.bytes_at(a + 6, 3) } == Some(&CHECKS[..])).filter_map(|a| img.goes_to(a)).collect();
    match found[..] {
        [one] if img.function_start(one) == Some(one) => Ok(one),
        _ => Err(format!("Phoenix's allocator: {} candidates", found.len())),
    }
}

/// `__rust_dealloc(ptr, size, align)`, in what Rust puts right after the allocator: `push rbx;
/// mov rbx,rsi; mov rsi,rdi; lea rdi,[the same heap]`, then the size from rbx for the call that frees
fn release_after(img: &Image, allocate: usize) -> Result<usize, String> {
    let unlike = || "Phoenix's allocator isn't followed by what frees".to_string();
    let (_, next) = img.function_bounds(allocate).ok_or_else(unlike)?;
    let heaps = |f: usize| -> Vec<usize> {
        let Some((s, e)) = img.function_bounds(f) else { return Vec::new() };
        (s..e.saturating_sub(7)).filter(|&a| unsafe { img.bytes_at(a, 3) } == Some(&[0x48, 0x8d, 0x3d])).map(|a| img.rel32_target(a + 3)).collect()
    };
    let takes = unsafe { img.bytes_at(next, 7) } == Some(&[0x53, 0x48, 0x89, 0xf3, 0x48, 0x89, 0xfe]);
    match heaps(next)[..] {
        [heap] if takes && img.function_start(next) == Some(next) && heaps(allocate).contains(&heap) => Ok(next),
        _ => Err(unlike()),
    }
}

/// [what allocates, what frees]
pub fn find(img: &Image) -> Result<[usize; 2], String> {
    let allocate = allocate_in(img)?;
    Ok([allocate, release_after(img, allocate)?])
}

/// Before any hook that hands Phoenix something of Evi's
pub(crate) fn install(img: &Image) -> Result<(), String> {
    let [allocate, release] = find(img)?;
    RELEASE.store(release, Ordering::Relaxed);
    ALLOCATE.store(allocate, Ordering::Release);
    Ok(())
}

pub(crate) fn available() -> bool {
    ALLOCATE.load(Ordering::Acquire) != 0
}

pub(crate) unsafe fn allocate(len: usize) -> *mut u8 {
    allocate_aligned(len, 8)
}

/// Null when there's no memory (or Phoenix's allocator isn't known)
pub(crate) unsafe fn allocate_aligned(len: usize, align: usize) -> *mut u8 {
    match ALLOCATE.load(Ordering::Acquire) {
        0 => std::ptr::null_mut(),
        f => std::mem::transmute::<usize, Allocate>(f)(len, align),
    }
}

/// Gives back what Phoenix allocated, with the size and alignment it was asked for
pub(crate) unsafe fn release(p: *mut u8, len: usize, align: usize) {
    match RELEASE.load(Ordering::Acquire) {
        0 => {}
        f => std::mem::transmute::<usize, Release>(f)(p, len, align),
    }
}

/// How big an `Arc<str>` is in memory: two counts, the text, and rounded up to its alignment (8)
fn arc_len(text: usize) -> usize {
    (16 + text).next_multiple_of(8)
}

/// `text` as a SmolStr Phoenix frees: up to 23 bytes in itself, longer ones as an `Arc<str>`
pub(crate) unsafe fn smol(out: *mut u8, text: &str) {
    let mut own = crate::gpui_abi::encode_smol_inline(text).unwrap_or_default();
    if text.len() > 23 {
        let arc = allocate(arc_len(text.len()));
        // (without memory it's empty, never a pointer to nothing)
        if !arc.is_null() {
            arc.cast::<[usize; 2]>().write([1, 1]);
            arc.add(16).copy_from_nonoverlapping(text.as_ptr(), text.len());
            own[0] = 0x19;
            own[8..16].copy_from_slice(&(arc as usize).to_le_bytes());
            own[16..24].copy_from_slice(&text.len().to_le_bytes());
        }
    }
    out.copy_from_nonoverlapping(own.as_ptr(), own.len());
}

/// The tests' own allocator, as if it were Phoenix's
#[cfg(test)]
pub(crate) fn for_tests() {
    unsafe extern "C" fn give(len: usize, align: usize) -> *mut u8 {
        std::alloc::alloc(std::alloc::Layout::from_size_align(len, align).unwrap())
    }
    unsafe extern "C" fn take(p: *mut u8, len: usize, align: usize) {
        std::alloc::dealloc(p, std::alloc::Layout::from_size_align(len, align).unwrap())
    }
    RELEASE.store(take as *const () as usize, Ordering::Relaxed);
    ALLOCATE.store(give as *const () as usize, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Texts are as Phoenix's own function for it makes them (2.0.102204: 0x1676dbf6)
    #[test]
    fn texts_phoenix_can_free() {
        for_tests();
        for text in ["", "short", "exactly twenty-three by", "one of twenty-four bytes", "a text that's longer than fits in itself"] {
            let mut out = [0xaau8; 24];
            unsafe { smol(out.as_mut_ptr(), text) };
            assert_eq!(out[0], if text.len() < 24 { text.len() as u8 } else { 0x19 });
            assert_eq!(unsafe { crate::gpui_abi::read_smol(out.as_ptr(), 100) }.as_deref(), Some(text));
            if out[0] == 0x19 {
                let arc = usize::from_le_bytes(out[8..16].try_into().unwrap());
                assert_eq!(unsafe { (arc as *const [usize; 2]).read() }, [1, 1]);
                assert!(arc_len(text.len()) >= 16 + text.len());
                // As dropping its Arc does
                unsafe { release(arc as *mut u8, arc_len(text.len()), 8) };
            }
        }
        let s = unsafe { crate::gpui_abi::PhxString::clone_to_phoenix("kept") }.unwrap();
        assert_eq!(unsafe { s.as_str(1, 10) }, Some("kept"));
        unsafe { release(s.ptr.cast_mut(), s.cap, 1) };
    }
}
