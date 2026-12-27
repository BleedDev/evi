//! Phoenix's gateway, for plugins (plugins.rs).
//!
//! Phoenix unpacks each gateway message (zstd-stream, with Discord's bundled ruzstd; zlib-stream as a
//! fallback) in one function, `inflate(&mut self, wire: &[u8]) -> Result<Option<Vec<u8>>, _>`, whose
//! only caller is the gateway session. Evi hooks it: every whole unpacked message (JSON) goes to the
//! plugins that asked for its event, in place, before Phoenix reads it.

use std::ffi::c_void;
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Duration;

use crate::log;
pub(crate) use crate::phoenix::gateway::CloneFn;
use crate::phoenix::gateway::{clone_with, string_clone, unpacker};
use crate::scan::Image;

/// What the inflater returns through its hidden return pointer (Rust's ABI on x64 Windows: rcx =
/// return slot, rdx = self, r8/r9 = the wire bytes; on Linux the same four in rdi, rsi, rdx, rcx).
/// `tag` 0 is Ok, 1 is Err; for Ok, a `cap` past isize::MAX is None (a message still incomplete),
/// otherwise the message's Vec<u8> is (cap, ptr, len).
#[repr(C)]
struct Inflated {
    tag: usize,
    cap: usize,
    ptr: *mut u8,
    len: usize,
}

#[cfg(not(mac))]
type InflateFn = unsafe extern "C" fn(*mut Inflated, *mut c_void, *const u8, usize) -> *mut Inflated;
/// On the Mac the return pointer has a register of its own (x8), which is what returning the whole thing
/// does; the others are in x0, x1, x2
#[cfg(mac)]
type InflateFn = unsafe extern "C" fn(*mut c_void, *const u8, usize) -> std::mem::MaybeUninit<Inflated>;
#[cfg(windows)]
static HOOK: OnceLock<retour::GenericDetour<InflateFn>> = OnceLock::new();
#[cfg(not(windows))]
static HOOK: OnceLock<InflateFn> = OnceLock::new();

/// Phoenix's `String::clone` (std's, the same in every build). A gateway message a
/// plugin replaced goes to Phoenix as a clone of Evi's bytes, so its buffer comes from Phoenix's own
/// allocator and Phoenix frees it as it frees any message. (The message it replaces, also Phoenix's,
/// is left alone on Windows: a few KB for each message a plugin changed.)
static CLONE: OnceLock<CloneFn> = OnceLock::new();

/// Phoenix gets `v` as the message: in place when it fits, else in a buffer of Phoenix's own
unsafe fn put(o: &mut Inflated, v: &[u8]) {
    if v.len() <= o.cap {
        std::ptr::copy_nonoverlapping(v.as_ptr(), o.ptr, v.len());
        o.len = v.len();
        return;
    }
    let Some(&clone) = CLONE.get() else { return };
    if let Some(out) = vec(clone, v) {
        #[cfg(elf)]
        crate::phoenix::memory::release(o.ptr, o.cap, 1);
        (o.cap, o.ptr, o.len) = (out[0], out[1] as *mut u8, out[2]);
    }
}

/// Phoenix's own `Vec<u8>` (cap, ptr, len) of these bytes
pub(crate) unsafe fn vec(clone: CloneFn, v: &[u8]) -> Option<[usize; 3]> {
    let out = clone_with(clone, &[v.len(), v.as_ptr() as usize, v.len()]);
    (out[1] != 0 && out[2] == v.len()).then_some(out)
}

/// Closed until Evi's plugins have started. Discord can sign in before they have, and READY isn't
/// sent twice, so its events wait here.
struct StartGate(Mutex<bool>, Condvar);

static PLUGINS_STARTED: StartGate = StartGate::new();
const LONGEST_HOLD: Duration = Duration::from_secs(5);

impl StartGate {
    const fn new() -> Self {
        Self(Mutex::new(false), Condvar::new())
    }

    fn open(&self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.1.notify_all();
    }

    /// Opens by itself after `limit`: Discord must sign in even when a plugin hangs while starting.
    fn pass(&self, limit: Duration) {
        let open = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if !*open {
            let (mut open, _) = self.1.wait_timeout_while(open, limit, |open| !*open).unwrap_or_else(|e| e.into_inner());
            *open = true;
        }
    }
}

pub fn plugins_started() {
    PLUGINS_STARTED.open();
}

pub unsafe fn install(img: &Image) -> Result<(), String> {
    let f = unpacker(img)?;
    #[cfg(windows)]
    crate::hook::install(&HOOK, std::mem::transmute::<usize, InflateFn>(f), inflate_hook as InflateFn)?;
    #[cfg(not(windows))]
    crate::hook::install(&HOOK, img, f, inflate_hook as InflateFn)?;
    log(&format!("plugins: reading the gateway at {:#x}", f - img.base));
    match string_clone(img) {
        Ok(c) => {
            let _ = CLONE.set(std::mem::transmute::<usize, CloneFn>(c));
            crate::host::able("rewrite", true);
        }
        Err(e) => log(&format!("plugins: gateway messages can't be replaced: {e}")),
    }
    Ok(())
}

#[cfg(not(mac))]
unsafe extern "C" fn inflate_hook(out: *mut Inflated, this: *mut c_void, wire: *const u8, len: usize) -> *mut Inflated {
    #[cfg(windows)]
    let r = HOOK.get().unwrap().call(out, this, wire, len);
    #[cfg(elf)]
    let r = HOOK.get().unwrap()(out, this, wire, len);
    if !r.is_null() {
        pass_on(this as usize, &mut *r);
    }
    r
}

#[cfg(mac)]
unsafe extern "C" fn inflate_hook(this: *mut c_void, wire: *const u8, len: usize) -> std::mem::MaybeUninit<Inflated> {
    let mut r = HOOK.get().unwrap()(this, wire, len);
    pass_on(this as usize, &mut *r.as_mut_ptr());
    r
}

/// What was unpacked, if it's a whole message, to the plugins that want it. `connection` tells one from another
unsafe fn pass_on(connection: usize, o: &mut Inflated) {
    if o.tag == 0 && (o.cap as isize) >= 0 && !o.ptr.is_null() && o.len > 0 && o.len <= o.cap {
        PLUGINS_STARTED.pass(LONGEST_HOLD);
        if let Some(v) = crate::plugins::gateway_on(connection, std::slice::from_raw_parts_mut(o.ptr, o.len)) {
            put(o, &v);
        }
    }
}

#[cfg(test)]
mod tests;
