//! Shared Phoenix / GPUI ABI helpers: SmolStr/SharedString, Rust String,
//! Phoenix-allocated Rc<dyn Fn> owners, capped string interning, and HSLA.
use std::{
    mem::{align_of, size_of},
    panic::{catch_unwind, AssertUnwindSafe},
    ptr::{self, NonNull},
    sync::Mutex,
};

// Phoenix's allocator
#[cfg(windows)]
pub(crate) use crate::native_ui::menu as memory;
#[cfg(target_os = "linux")]
pub(crate) use crate::phoenix::memory;

pub(crate) unsafe fn rd<T: Copy>(p: *const u8, offset: usize) -> T {
    ptr::read_unaligned(p.add(offset).cast::<T>())
}

/// Reads a GPUI `SharedString` / `SmolStr` as bytes (0..=23 inline, 0x18 static, 0x19 Arc<str>).
/// Null-checks the Arc pointer *before* adding 16 and validates memory with `frame::readable`.
pub(crate) unsafe fn read_smol_bytes<'a>(p: *const u8, max_len: usize) -> Option<&'a [u8]> {
    if p.is_null() || !crate::frame::readable(p as usize, 24) {
        return None;
    }
    let (ptr, len) = match *p {
        tag @ 0..=23 => (p.add(1), usize::from(tag)),
        tag @ (0x18 | 0x19) => {
            let base = rd::<usize>(p, 8);
            let len = rd::<usize>(p, 16);
            let ptr = if tag == 0x18 { base } else { base.checked_add(16)? };
            if base == 0 || len > max_len || (len > 0 && !crate::frame::readable(ptr, len)) {
                return None;
            }
            (ptr as *const u8, len)
        }
        _ => return None,
    };
    (len <= max_len).then(|| std::slice::from_raw_parts(ptr, len))
}

/// `read_smol_bytes` without asking the system whether the memory is readable, for strings Phoenix
/// itself hands to a function Evi wraps (they're live for the call). Those run for every text and
/// row of every frame, and the two `VirtualQuery` calls took 40% of Phoenix's UI thread
/// (2026-12-22). Never for an address Evi worked out or found by searching.
pub(crate) unsafe fn passed_smol_bytes<'a>(p: *const u8, max_len: usize) -> Option<&'a [u8]> {
    if p.is_null() {
        return None;
    }
    let (ptr, len) = match *p {
        tag @ 0..=23 => (p.add(1), usize::from(tag)),
        tag @ (0x18 | 0x19) => {
            let base = rd::<usize>(p, 8);
            if base == 0 {
                return None;
            }
            (if tag == 0x18 { base } else { base.checked_add(16)? } as *const u8, rd::<usize>(p, 16))
        }
        _ => return None,
    };
    (len <= max_len).then(|| std::slice::from_raw_parts(ptr, len))
}

pub(crate) unsafe fn read_smol(p: *const u8, max_len: usize) -> Option<String> {
    read_smol_bytes(p, max_len).map(|b| String::from_utf8_lossy(b).into_owned())
}

pub(crate) fn encode_smol_inline(s: &str) -> Option<[u8; 24]> {
    if s.len() > 23 {
        return None;
    }
    let mut out = [0u8; 24];
    out[0] = s.len() as u8;
    out[1..=s.len()].copy_from_slice(s.as_bytes());
    Some(out)
}

/// Writes a `SmolStr` (24B, tail always zeroed). Resolves `intern` before touching `out`.
pub(crate) unsafe fn write_smol(
    out: *mut u8,
    s: &str,
    use_native: bool,
    intern: impl FnOnce(&str) -> Option<&'static str>,
) -> bool {
    if out.is_null() {
        return false;
    }
    if let Some(inline) = encode_smol_inline(s) {
        ptr::copy_nonoverlapping(inline.as_ptr(), out, 24);
        return true;
    }
    if use_native && memory::available() {
        ptr::write_bytes(out, 0, 24);
        memory::smol(out, s);
        return true;
    }
    let Some(static_s) = intern(s) else { return false };
    ptr::write_bytes(out, 0, 24);
    *out = 0x18;
    out.add(8).cast::<usize>().write_unaligned(static_s.as_ptr() as usize);
    out.add(16).cast::<usize>().write_unaligned(static_s.len());
    true
}

/// Bounded deduplicating static-str interner for older builds.
pub(crate) fn intern_capped(store: &Mutex<Vec<&'static str>>, cap: usize, s: &str, blocking: bool) -> Option<&'static str> {
    let mut g = if blocking { store.lock().unwrap_or_else(|e| e.into_inner()) } else { store.try_lock().ok()? };
    if let Some(&existing) = g.iter().find(|&&old| old == s) {
        return Some(existing);
    }
    if g.len() >= cap {
        return None;
    }
    let leaked: &'static str = Box::leak(s.to_owned().into_boxed_str());
    g.push(leaked);
    Some(leaked)
}

/// Phoenix's Rust `String` layout (`cap`, `ptr`, `len`), the same on Windows and Linux x64.
#[repr(C)]
pub(crate) struct PhxString {
    pub cap: usize,
    pub ptr: *const u8,
    pub len: usize,
}

impl PhxString {
    pub(crate) unsafe fn as_str(&self, min_len: usize, max_len: usize) -> Option<&str> {
        if self.ptr.is_null()
            || !(min_len..=max_len).contains(&self.len)
            || self.len > self.cap
            || self.cap > isize::MAX as usize
            || (self.len > 0 && !crate::frame::readable(self.ptr as usize, self.len))
        {
            return None;
        }
        std::str::from_utf8(std::slice::from_raw_parts(self.ptr, self.len)).ok()
    }

    /// Allocates a genuine Phoenix-owned Rust `String` (`align = 1`) via Phoenix's allocator.
    pub(crate) unsafe fn clone_to_phoenix(s: &str) -> Option<Self> {
        if s.is_empty() {
            return Some(Self { cap: 0, ptr: NonNull::<u8>::dangling().as_ptr(), len: 0 });
        }
        if !memory::available() {
            return None;
        }
        let ptr = memory::allocate_aligned(s.len(), 1);
        if ptr.is_null() {
            return None;
        }
        ptr::copy_nonoverlapping(s.as_ptr(), ptr, s.len());
        Some(Self { cap: s.len(), ptr, len: s.len() })
    }
}

/// Rust `dyn Fn` vtable: `[drop_in_place, size, align, call_once, call_mut, call]`.
#[repr(C)]
pub(crate) struct DynVt(pub [usize; 6]);

/// Phoenix-compatible `RcBox<*mut T>` (`strong`, `weak`, `data`).
#[repr(C)]
pub(crate) struct RcOwner<T> {
    pub strong: usize,
    pub weak: usize,
    pub data: *mut T,
}

/// Idempotent drop glue for `*mut T` inside `RcOwner<T>` (null-swaps to prevent double-free).
pub(crate) unsafe extern "C" fn drop_boxed<T>(data: *mut *mut T) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !data.is_null() {
            let ptr = ptr::replace(data, ptr::null_mut());
            if !ptr.is_null() {
                drop(Box::from_raw(ptr));
            }
        }
    }));
}

pub(crate) fn make_vtable<T>(call_once: usize, call: usize) -> DynVt {
    DynVt([drop_boxed::<T> as *const () as usize, size_of::<*mut T>(), align_of::<*mut T>(), call_once, call, call])
}

/// RAII guard for a Phoenix-allocated `RcOwner<T>` (frees boxed `T` on early unwind).
pub(crate) struct OwnedRc<T> {
    owner: *mut RcOwner<T>,
}

impl<T> OwnedRc<T> {
    pub(crate) unsafe fn new(value: T) -> Option<Self> {
        if !memory::available() {
            return None;
        }
        let owner = memory::allocate(size_of::<RcOwner<T>>()).cast::<RcOwner<T>>();
        if owner.is_null() {
            return None;
        }
        owner.write(RcOwner { strong: 1, weak: 1, data: Box::into_raw(Box::new(value)) });
        Some(Self { owner })
    }
    pub(crate) fn as_ptr(&self) -> *mut RcOwner<T> {
        self.owner
    }
    pub(crate) unsafe fn data(&self) -> &T {
        &*(*self.owner).data
    }
    pub(crate) fn into_raw(self) -> *mut RcOwner<T> {
        let owner = self.owner;
        std::mem::forget(self);
        owner
    }
}

impl<T> Drop for OwnedRc<T> {
    fn drop(&mut self) {
        unsafe {
            if !self.owner.is_null() {
                drop_boxed(&mut (*self.owner).data);
            }
        }
    }
}

/// Converts straight 8-bit RGBA to GPUI `Hsla` `[h, s, l, a]` (`0.0..=1.0`).
pub(crate) fn rgb_to_hsla([r, g, b, a]: [u8; 4]) -> [f32; 4] {
    let [r, g, b] = [r, g, b].map(|n| f32::from(n) / 255.0);
    let (hi, lo) = (r.max(g).max(b), r.min(g).min(b));
    let (l, d, alpha) = ((hi + lo) * 0.5, hi - lo, f32::from(a) / 255.0);
    if d == 0.0 {
        return [0.0, 0.0, l, alpha];
    }
    let h = if hi == r { (g - b) / d } else if hi == g { 2.0 + (b - r) / d } else { 4.0 + (r - g) / d };
    [(h / 6.0).rem_euclid(1.0), d / (1.0 - (2.0 * l - 1.0).abs()), l, alpha]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smol_rejects_null_arc_before_offset() {
        let mut bad = [0u8; 24];
        bad[0] = 0x19;
        bad[16..24].copy_from_slice(&4usize.to_le_bytes());
        assert_eq!(unsafe { read_smol_bytes(bad.as_ptr(), 64) }, None);
        assert_eq!(unsafe { passed_smol_bytes(bad.as_ptr(), 64) }, None);
        let mut inline = [0xAAu8; 24];
        assert!(unsafe { write_smol(inline.as_mut_ptr(), "hi", false, |_| None) });
        assert_eq!(inline[0], 2);
        assert_eq!(&inline[1..3], b"hi");
        assert!(inline[3..].iter().all(|&b| b == 0));
        assert_eq!(unsafe { read_smol(inline.as_ptr(), 64).as_deref() }, Some("hi"));
        assert_eq!(unsafe { passed_smol_bytes(inline.as_ptr(), 64) }, Some(&b"hi"[..]));
        // Over the limit, and a tag that isn't a string's
        assert_eq!(unsafe { passed_smol_bytes(inline.as_ptr(), 1) }, None);
        bad[0] = 0xff;
        assert_eq!(unsafe { passed_smol_bytes(bad.as_ptr(), 64) }, None);
        // An Arc<str>'s text is 16 bytes in, after its counts
        let arc = *b"0123456789abcdefthe text";
        bad[0] = 0x19;
        bad[8..16].copy_from_slice(&(arc.as_ptr() as usize).to_le_bytes());
        bad[16..24].copy_from_slice(&8usize.to_le_bytes());
        assert_eq!(unsafe { passed_smol_bytes(bad.as_ptr(), 64) }, Some(&b"the text"[..]));
        assert_eq!(unsafe { read_smol_bytes(bad.as_ptr(), 64) }, Some(&b"the text"[..]));
    }

    #[test]
    fn drop_boxed_is_idempotent() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Count<'a>(&'a AtomicUsize);
        impl Drop for Count<'_> {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let drops = AtomicUsize::new(0);
        let mut slot = Box::into_raw(Box::new(Count(&drops)));
        unsafe {
            drop_boxed(&mut slot);
            drop_boxed(&mut slot);
        }
        assert!(slot.is_null());
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }
}
