//! Evi with a hook in Phoenix's `String::clone`, the function called most of those Evi knows: shows in
//! the running client that hooks go in, get every call and change nothing. With EVI_IN_CODE=1 by the
//! function's own code, which it doesn't need. Not for users.
#![cfg(target_os = "linux")]

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use evi_core::{hook, log, phoenix::gateway::string_clone, scan::Image};

/// (capacity, bytes, length)
type RustString = [usize; 3];
type Clone = unsafe extern "C" fn(*mut RustString, *const RustString) -> *mut RustString;

static ORIGINAL: OnceLock<Clone> = OnceLock::new();
static CALLS: AtomicUsize = AtomicUsize::new(0);
static WRONG: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn clone(out: *mut RustString, from: *const RustString) -> *mut RustString {
    let r = ORIGINAL.get().unwrap()(out, from);
    let bytes = |s: *const RustString| std::slice::from_raw_parts((*s)[1] as *const u8, (*s)[2]);
    if bytes(out) != bytes(from) {
        WRONG.fetch_add(1, Relaxed);
    }
    CALLS.fetch_add(1, Relaxed);
    r
}

unsafe fn install() -> Result<String, String> {
    let img = Image::current()?;
    let t = Instant::now();
    let f = string_clone(&img)?;
    if std::env::var_os("EVI_IN_CODE").is_some() {
        hook::install_in_code(&ORIGINAL, &img, f, clone as Clone)?;
        let first = |at: usize| std::slice::from_raw_parts(at as *const u8, 8);
        log(&format!("count_clones: it starts with {:02x?}, the original's first instructions are at {:#x} from Phoenix", first(f), *ORIGINAL.get().unwrap() as usize as isize - img.base as isize));
    } else {
        hook::install(&ORIGINAL, &img, f, clone as Clone)?;
    }
    Ok(format!("{:#x} hooked in {} ms", f - img.base, t.elapsed().as_millis()))
}

extern "C" fn entry() {
    if !evi_core::in_phoenix() {
        return;
    }
    evi_core::start();
    std::thread::spawn(|| {
        let r = unsafe { install() };
        log(&format!("count_clones: String::clone at {}", r.unwrap_or_else(|e| e)));
        loop {
            std::thread::sleep(Duration::from_secs(5));
            log(&format!("count_clones: {} calls, {} not a copy", CALLS.load(Relaxed), WRONG.load(Relaxed)));
        }
    });
}

#[used]
#[link_section = ".init_array"]
static ENTRY: extern "C" fn() = entry;
