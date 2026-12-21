//! Substitute only Phoenix's default inline font families during GPUI font resolution.
//! Found dynamically via GPUI's "failed to load font " error path (scans.rs) and hooked
//! via 2 GenericDetours (`LOCAL` + `SHARED`) with a TLS-safe re-entry guard.
use super::*;
use retour::GenericDetour;
use std::{
    cell::Cell,
    collections::HashSet,
    mem::MaybeUninit,
    panic::catch_unwind,
    ptr,
    sync::RwLock,
};

type ResolveFn = unsafe extern "C" fn(*mut u8, *const u8) -> usize;
type Families = [[u8; 24]; 2];
static LOCAL_HOOK: OnceLock<GenericDetour<ResolveFn>> = OnceLock::new();
static SHARED_HOOK: OnceLock<GenericDetour<ResolveFn>> = OnceLock::new();
static READY: AtomicBool = AtomicBool::new(false);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static CURRENT: RwLock<Option<Families>> = RwLock::new(None);

thread_local! {
    static IN_LOCAL: Cell<bool> = const { Cell::new(false) };
}
struct LocalGuard(bool);
impl Drop for LocalGuard {
    fn drop(&mut self) {
        let _ = IN_LOCAL.try_with(|c| c.set(self.0));
    }
}

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire) || cfg!(test) && crate::host::has("fixture_phoenix_fonts")
}

pub(crate) fn find(img: &Image) -> Result<(usize, usize), String> {
    let mut err = String::new();
    let found = img.memo_found(
        "fonts:resolve1",
        |f| img.function_start(f) == Some(f),
        || match scan_resolvers(img) {
            Ok((local, shared)) => vec![local, shared],
            Err(e) => {
                err = e;
                Vec::new()
            }
        },
    );
    match found[..] {
        [local, shared] => Ok((local, shared)),
        _ => Err(if err.is_empty() { "GPUI font resolvers not found".into() } else { err }),
    }
}

fn scan_resolvers(img: &Image) -> Result<(usize, usize), String> {
    let mut targets = Vec::new();
    for a in img.find_bytes_anywhere(b"failed to load font ") {
        targets.push(a);
        if a > img.base {
            // Rust fmt::Arguments stores the 1-byte length prefix immediately before the piece.
            targets.push(a - 1);
        }
    }
    let loaders: Vec<usize> = img
        .find_leas(&targets)
        .into_iter()
        .filter_map(|a| img.function_start(a))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let [loader] = loaders[..] else {
        return Err(format!("GPUI font loader ambiguous ({} candidates)", loaders.len()));
    };
    let shared_cands: HashSet<usize> = img
        .find_calls(loader)
        .into_iter()
        .filter_map(|c| img.function_start(c))
        .collect();
    let mut pairs = Vec::new();
    for shared in shared_cands {
        let Some((ss, se)) = img.function_bounds(shared) else { continue };
        let shared_callees: HashSet<usize> = img.calls_in(ss, se).into_iter().collect();
        let local_cands: HashSet<usize> = img
            .find_calls(shared)
            .into_iter()
            .filter_map(|c| img.function_start(c))
            .collect();
        for local in local_cands {
            let Some((ls, le)) = img.function_bounds(local) else { continue };
            let overlap = img.calls_in(ls, le).into_iter().collect::<HashSet<_>>().intersection(&shared_callees).count();
            if overlap >= 2 {
                pairs.push((local, shared));
            }
        }
    }
    match pairs[..] {
        [pair] => Ok(pair),
        _ => Err(format!("GPUI font resolvers ambiguous ({} pairs)", pairs.len())),
    }
}

pub(crate) unsafe fn install(img: &Image) -> Result<(), String> {
    let (local_addr, shared_addr) = find(img)?;
    let local_hook = GenericDetour::<ResolveFn>::new(std::mem::transmute::<usize, ResolveFn>(local_addr), local)
        .map_err(|e| format!("local font hook: {e}"))?;
    let shared_hook = GenericDetour::<ResolveFn>::new(std::mem::transmute::<usize, ResolveFn>(shared_addr), shared)
        .map_err(|e| format!("shared font hook: {e}"))?;
    LOCAL_HOOK.set(local_hook).map_err(|_| "local font hook already installed")?;
    SHARED_HOOK.set(shared_hook).map_err(|_| "shared font hook already installed")?;
    LOCAL_HOOK.get().unwrap().enable().map_err(|e| e.to_string())?;
    if let Err(e) = SHARED_HOOK.get().unwrap().enable() {
        let _ = LOCAL_HOOK.get().unwrap().disable();
        return Err(e.to_string());
    }
    READY.store(true, Ordering::Release);
    if ACTIVE.load(Ordering::Acquire) {
        crate::colours::repaint();
    }
    Ok(())
}

fn inline(name: &str) -> Option<[u8; 24]> {
    crate::gpui_abi::encode_smol_inline(name)
}

pub(crate) fn pair(main: &str, mono: &str) -> Option<Families> {
    Some([inline(main)?, inline(mono)?])
}

pub(crate) fn configure(families: Option<Families>) {
    let Ok(mut slot) = CURRENT.write() else { return };
    if *slot == families {
        return;
    }
    *slot = families;
    ACTIVE.store(families.is_some(), Ordering::Release);
    drop(slot);
    if READY.load(Ordering::Acquire) {
        crate::colours::repaint();
    }
}

#[repr(C, align(8))]
struct Font {
    family: [u8; 24],
    style: [MaybeUninit<u8>; 24],
}

unsafe fn substitute(src: *const u8, pair: Families) -> Option<Font> {
    if src.is_null() {
        return None;
    }
    let tag = *src;
    let (text, len) = if tag <= 23 {
        (src.add(1), usize::from(tag))
    } else if tag == 0x18 {
        (src.add(8).cast::<*const u8>().read_unaligned(), src.add(16).cast::<usize>().read_unaligned())
    } else {
        return None;
    };
    if text.is_null() || len == 0 || len > 23 {
        return None;
    }
    let family = match std::slice::from_raw_parts(text, len) {
        b"gg sans" => pair[0],
        b"gg sans mono" | b"Source Code Pro" => pair[1],
        _ => return None,
    };
    let mut font = Font { family, style: [MaybeUninit::uninit(); 24] };
    ptr::copy_nonoverlapping(src.add(24).cast(), font.style.as_mut_ptr(), 21);
    Some(font)
}

unsafe fn substituted(src: *const u8) -> Option<Font> {
    if !READY.load(Ordering::Acquire) || !ACTIVE.load(Ordering::Acquire) {
        return None;
    }
    substitute(src, CURRENT.try_read().ok().and_then(|s| *s)?)
}

unsafe extern "C" fn local(system: *mut u8, font: *const u8) -> usize {
    let orig = LOCAL_HOOK.get().unwrap();
    let _guard = LocalGuard(IN_LOCAL.try_with(|c| c.replace(true)).unwrap_or(false));
    let replaced = catch_unwind(|| substituted(font)).ok().flatten();
    orig.call(system, replaced.as_ref().map_or(font, |f| ptr::from_ref(f).cast()))
}

unsafe extern "C" fn shared(system: *mut u8, font: *const u8) -> usize {
    let orig = SHARED_HOOK.get().unwrap();
    let replaced = catch_unwind(|| {
        if IN_LOCAL.try_with(Cell::get).unwrap_or(false) {
            return None;
        }
        substituted(font)
    })
    .ok()
    .flatten();
    orig.call(system, replaced.as_ref().map_or(font, |f| ptr::from_ref(f).cast()))
}

#[test]
fn only_default_families_change_and_style_bytes_stay_owned_by_phoenix() {
    let fonts = pair("Segoe UI", "Consolas").unwrap();
    for (name, slot) in [("gg sans", 0), ("gg sans mono", 1), ("Source Code Pro", 1)] {
        let mut src = [0x53u8; 48];
        src[..24].copy_from_slice(&inline(name).unwrap());
        let old = src;
        let out = unsafe { substitute(src.as_ptr(), fonts) }.unwrap();
        assert_eq!(out.family, fonts[slot]);
        let style = unsafe { std::slice::from_raw_parts(out.style.as_ptr().cast::<u8>(), 21) };
        assert_eq!(style, &old[24..45]);
        assert_eq!(src, old);
    }
    let mut static_name = [0u8; 48];
    static_name[0] = 0x18;
    unsafe {
        static_name.as_mut_ptr().add(8).cast::<*const u8>().write_unaligned(b"gg sans".as_ptr());
        static_name.as_mut_ptr().add(16).cast::<usize>().write_unaligned(7);
        assert_eq!(substitute(static_name.as_ptr(), fonts).unwrap().family, fonts[0]);
    }
    let mut other = [0u8; 48];
    other[..24].copy_from_slice(&inline("Georgia").unwrap());
    assert!(unsafe { substitute(other.as_ptr(), fonts) }.is_none());
    other[0] = 0x19;
    assert!(unsafe { substitute(other.as_ptr(), fonts) }.is_none());
}
