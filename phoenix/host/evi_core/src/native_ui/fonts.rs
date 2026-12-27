//! Substitute only Phoenix's default inline font families during GPUI font resolution.
//! Found dynamically via GPUI's "failed to load font " error path (scans.rs) and hooked
//! via 2 GenericDetours (`LOCAL` + `SHARED`) with a TLS-safe re-entry guard.
//! On Linux (phoenix/views.rs) they're found by how they call each other, a font is laid out the same,
//! and GPUI's `font_id` is asked for as well.
use crate::scan::Image;
#[cfg(windows)]
use retour::GenericDetour;
#[cfg(windows)]
use std::collections::HashSet;
use std::{
    cell::Cell,
    mem::MaybeUninit,
    panic::catch_unwind,
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        OnceLock, RwLock,
    },
};

type ResolveFn = unsafe extern "C" fn(*mut u8, *const u8) -> usize;
/// `(out, system, font) -> out`
#[cfg(target_os = "linux")]
type FontIdFn = unsafe extern "C" fn(*mut u8, *mut u8, *const u8) -> *mut u8;
type Families = [[u8; 24]; 2];
#[cfg(target_os = "linux")]
static FONT_ID: OnceLock<FontIdFn> = OnceLock::new();
#[cfg(target_os = "linux")]
static LOCAL_HOOK: OnceLock<ResolveFn> = OnceLock::new();
#[cfg(target_os = "linux")]
static SHARED_HOOK: OnceLock<ResolveFn> = OnceLock::new();
#[cfg(windows)]
static LOCAL_HOOK: OnceLock<GenericDetour<ResolveFn>> = OnceLock::new();
#[cfg(windows)]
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

#[cfg(windows)]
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

#[cfg(windows)]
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

#[cfg(windows)]
pub(crate) unsafe fn install(img: &Image) -> Result<(), String> {
    let (local_addr, shared_addr) = find(img)?;
    crate::hook::install(&LOCAL_HOOK, std::mem::transmute::<usize, ResolveFn>(local_addr), local as ResolveFn).map_err(|e| format!("local font {e}"))?;
    if let Err(e) = crate::hook::install(&SHARED_HOOK, std::mem::transmute::<usize, ResolveFn>(shared_addr), shared as ResolveFn) {
        let _ = LOCAL_HOOK.get().unwrap().disable();
        return Err(format!("shared font {e}"));
    }
    READY.store(true, Ordering::Release);
    if ACTIVE.load(Ordering::Acquire) {
        crate::colours::repaint();
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(crate) unsafe fn install(img: &Image) -> Result<(), String> {
    put_in(img, crate::phoenix::views::fonts(img)?)
}

#[cfg(target_os = "linux")]
unsafe fn put_in(img: &Image, [id, resolve, window]: [usize; 3]) -> Result<(), String> {
    // All or none: with some of them a font would be another one here and there
    for f in [id, resolve, window] {
        img.only_pointer(f)?;
    }
    crate::hook::install(&LOCAL_HOOK, img, window, local as ResolveFn).map_err(|e| format!("local font {e}"))?;
    crate::hook::install(&SHARED_HOOK, img, resolve, shared as ResolveFn).map_err(|e| format!("shared font {e}"))?;
    crate::hook::install(&FONT_ID, img, id, font_id as FontIdFn).map_err(|e| format!("font_id {e}"))?;
    READY.store(true, Ordering::Release);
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
    // (on Linux what's on the screen gets the new ones as Phoenix draws it again)
    #[cfg(windows)]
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
    let Some(orig) = LOCAL_HOOK.get() else { return 0 };
    let _guard = LocalGuard(IN_LOCAL.try_with(|c| c.replace(true)).unwrap_or(false));
    let replaced = catch_unwind(|| substituted(font)).ok().flatten();
    let font = replaced.as_ref().map_or(font, |f| ptr::from_ref(f).cast());
    #[cfg(windows)]
    let id = orig.call(system, font);
    #[cfg(target_os = "linux")]
    let id = orig(system, font);
    id
}

unsafe extern "C" fn shared(system: *mut u8, font: *const u8) -> usize {
    let Some(orig) = SHARED_HOOK.get() else { return 0 };
    let replaced = catch_unwind(|| {
        if IN_LOCAL.try_with(Cell::get).unwrap_or(false) {
            return None;
        }
        substituted(font)
    })
    .ok()
    .flatten();
    let font = replaced.as_ref().map_or(font, |f| ptr::from_ref(f).cast());
    #[cfg(windows)]
    let id = orig.call(system, font);
    #[cfg(target_os = "linux")]
    let id = orig(system, font);
    id
}

#[cfg(target_os = "linux")]
unsafe extern "C" fn font_id(out: *mut u8, system: *mut u8, font: *const u8) -> *mut u8 {
    let Some(orig) = FONT_ID.get() else { return out };
    let replaced = catch_unwind(|| substituted(font)).ok().flatten();
    orig(out, system, replaced.as_ref().map_or(font, |f| ptr::from_ref(f).cast()))
}

/// All of GPUI's functions, called through pointers, are asked for the plugin's fonts
#[cfg(target_os = "linux")]
#[test]
fn phoenix_looks_up_the_plugins_fonts() {
    static ASKED: std::sync::Mutex<Vec<(String, [u8; 21])>> = std::sync::Mutex::new(Vec::new());
    unsafe fn asked(system: *mut u8, font: *const u8) {
        assert_eq!(system as usize, 0x55);
        let name = crate::gpui_abi::passed_smol_bytes(font, 100).unwrap();
        ASKED.lock().unwrap().push((String::from_utf8(name.to_vec()).unwrap(), font.add(24).cast::<[u8; 21]>().read()));
    }
    #[inline(never)]
    unsafe extern "C" fn id(out: *mut u8, system: *mut u8, font: *const u8) -> *mut u8 {
        asked(system, font);
        out.write(7);
        out
    }
    #[inline(never)]
    unsafe extern "C" fn resolve(system: *mut u8, font: *const u8) -> usize {
        asked(system, font);
        42
    }
    /// The window's own, which asks the one for all when it doesn't have it yet
    #[inline(never)]
    unsafe extern "C" fn window(system: *mut u8, font: *const u8) -> usize {
        std::ptr::read_volatile(&RESOLVES[0])(system, font) + 1
    }
    static ID: [FontIdFn; 1] = [id];
    static RESOLVES: [ResolveFn; 2] = [resolve, window];
    let all = unsafe { [std::ptr::read_volatile(&ID[0]) as usize, std::ptr::read_volatile(&RESOLVES[0]) as usize, std::ptr::read_volatile(&RESOLVES[1]) as usize] };
    let ask = |name: &str| unsafe {
        let mut font = [0x53u8; 48];
        font[..24].copy_from_slice(&inline(name).unwrap());
        let mut out = 0u8;
        let at = &raw mut out;
        assert_eq!(std::ptr::read_volatile(&ID[0])(at, 0x55 as *mut u8, font.as_ptr()), at);
        assert_eq!(out, 7);
        assert_eq!(std::ptr::read_volatile(&RESOLVES[0])(0x55 as *mut u8, font.as_ptr()), 42);
        assert_eq!(std::ptr::read_volatile(&RESOLVES[1])(0x55 as *mut u8, font.as_ptr()), 43);
        let [a, b, c] = <[_; 3]>::try_from(std::mem::take(&mut *ASKED.lock().unwrap())).unwrap();
        assert!(a == b && b == c && a.1 == [0x53; 21]);
        a.0
    };

    let _env = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
    let root = std::env::temp_dir().join(format!("evi-fonts-test-{}", std::process::id()));
    std::env::set_var(crate::sys::EVI_LOCAL_VAR, &root);
    unsafe { put_in(&Image::current().unwrap(), all) }.unwrap();
    assert_eq!(ask("gg sans"), "gg sans");
    configure(pair("Inter", "Fira Code"));
    for (name, gets) in [("gg sans", "Inter"), ("gg sans mono", "Fira Code"), ("Noto Sans", "Noto Sans")] {
        assert_eq!(ask(name), gets);
    }
    // Replaced once, not the replacement as well
    configure(pair("gg sans mono", "Fira Code"));
    ASKED.lock().unwrap().clear();
    let font = inline("gg sans").unwrap();
    let mut whole = [0x53u8; 48];
    whole[..24].copy_from_slice(&font);
    unsafe { std::ptr::read_volatile(&RESOLVES[1])(0x55 as *mut u8, whole.as_ptr()) };
    assert_eq!(std::mem::take(&mut *ASKED.lock().unwrap())[0].0, "gg sans mono");
    configure(None);
    assert_eq!(ask("gg sans"), "gg sans");
    READY.store(false, Ordering::Release);
    let _ = std::fs::remove_dir_all(&root);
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
