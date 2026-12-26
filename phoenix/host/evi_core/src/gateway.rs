//! Phoenix's gateway, for plugins (plugins.rs).
//!
//! Phoenix unpacks each gateway message (zstd-stream, with Discord's bundled ruzstd; zlib-stream as a
//! fallback) in one function, `inflate(&mut self, wire: &[u8]) -> Result<Option<Vec<u8>>, _>`, whose
//! only caller is the gateway session. Evi hooks it: every whole unpacked message (JSON) goes to the
//! plugins that asked for its event, in place, before Phoenix reads it.

use std::ffi::c_void;
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Duration;

use retour::GenericDetour;

use crate::log;
use crate::scan::Image;

/// The first 48 bytes of Phoenix 2.0.101321's gateway inflater (RVA 0xd4de710). Its only caller is
/// the gateway session (it logs "gateway: zstd-stream failed; reconnecting with zlib-stream" on Err).
const INFLATE: [u8; 48] = [
    0x55, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0xc8, 0x00, 0x00, 0x00, 0x48, 0x8d, 0xac, 0x24, 0x80, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x45, 0x40, 0xfe,
    0xff, 0xff, 0xff, 0x48, 0x89, 0xce, 0x0f, 0x10, 0x02, 0x0f, 0x29, 0x45, 0xf0, 0x48, 0xc7, 0x02, 0x00, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x42, 0x08,
];

/// What the inflater returns through its hidden return pointer (Rust's ABI on x64 Windows: rcx =
/// return slot, rdx = self, r8/r9 = the wire bytes). `tag` 0 is Ok, 1 is Err; for Ok, a `cap` past
/// isize::MAX is None (a message still incomplete), otherwise the message's Vec<u8> is (cap, ptr, len).
#[repr(C)]
struct Inflated {
    tag: usize,
    cap: usize,
    ptr: *mut u8,
    len: usize,
}

type InflateFn = unsafe extern "C" fn(*mut Inflated, *mut c_void, *const u8, usize) -> *mut Inflated;
static HOOK: OnceLock<GenericDetour<InflateFn>> = OnceLock::new();

/// Phoenix's `String::clone` (std's, the same in every build): `(out, from)`. A gateway message a
/// plugin replaced goes to Phoenix as a clone of Evi's bytes, so its buffer comes from Phoenix's own
/// allocator and Phoenix frees it as it frees any message. (The message it replaces, also Phoenix's,
/// is left alone: a few KB for each message a plugin changed.)
pub(crate) type CloneFn = unsafe extern "win64" fn(*mut [usize; 3], *const [usize; 3]) -> *mut [usize; 3];
static CLONE: OnceLock<CloneFn> = OnceLock::new();

/// `push rbp; push r14; push rsi; push rdi; push rbx; sub rsp,0x20; lea rbp,[rsp+0x20]; mov rdi,rcx;
/// mov rsi,[rdx+0x10]; test rsi,rsi; je ..; mov r14,[rdx+8]; call ..; mov edx,1; mov rcx,rsi; call
/// <alloc>`: String::clone (its source's len, its ptr, then the allocation, align 1)
const STRING_CLONE: &str = "55 41 56 56 57 53 48 83 ec 20 48 8d 6c 24 20 48 89 cf 48 8b 72 10 48 85 f6 74 ?? 4c 8b 72 08 e8 ?? ?? ?? ?? ba 01 00 00 00 48 89 f1 e8";

/// String::clone, for replacing gateway messages (exactly one in Phoenix)
pub fn string_clone(img: &Image) -> Result<usize, String> {
    match img.find_text_hex(STRING_CLONE).as_slice() {
        [one] => Ok(*one),
        [] => Err("Phoenix's String::clone wasn't found".into()),
        many => Err(format!("{} places look like Phoenix's String::clone", many.len())),
    }
}

/// Phoenix gets `v` as the message: in place when it fits, else in a buffer of Phoenix's own
unsafe fn put(o: &mut Inflated, v: &[u8]) {
    if v.len() <= o.cap {
        std::ptr::copy_nonoverlapping(v.as_ptr(), o.ptr, v.len());
        o.len = v.len();
        return;
    }
    let Some(&clone) = CLONE.get() else { return };
    if let Some(out) = vec(clone, v) {
        (o.cap, o.ptr, o.len) = (out[0], out[1] as *mut u8, out[2]);
    }
}

/// Phoenix's own `Vec<u8>` (cap, ptr, len) of these bytes
pub(crate) unsafe fn vec(clone: CloneFn, v: &[u8]) -> Option<[usize; 3]> {
    let from = [v.len(), v.as_ptr() as usize, v.len()];
    let mut out = [0usize; 3];
    clone(&mut out, &from);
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

/// Finds everything `install` patches, changing nothing (for checking a Phoenix build)
pub unsafe fn check(img: &Image) -> Result<usize, String> {
    img.find_text_pattern(&INFLATE).ok_or_else(|| "Phoenix's gateway inflater wasn't found".to_string())
}

pub unsafe fn install(img: &Image) -> Result<(), String> {
    let f = check(img)?;
    crate::hook::install(&HOOK, std::mem::transmute::<usize, InflateFn>(f), inflate_hook as InflateFn)?;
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

unsafe extern "C" fn inflate_hook(out: *mut Inflated, this: *mut c_void, wire: *const u8, len: usize) -> *mut Inflated {
    let r = HOOK.get().unwrap().call(out, this, wire, len);
    if !r.is_null() {
        let o = &*r;
        if o.tag == 0 && (o.cap as isize) >= 0 && !o.ptr.is_null() && o.len > 0 && o.len <= o.cap {
            PLUGINS_STARTED.pass(LONGEST_HOLD);
            if let Some(v) = crate::plugins::gateway_on(this as usize, std::slice::from_raw_parts_mut(o.ptr, o.len)) {
                put(&mut *r, &v);
            }
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn events_wait_for_plugins_but_not_forever() {
        let gate = StartGate::new();
        std::thread::scope(|s| {
            let event = s.spawn(|| gate.pass(Duration::from_secs(30)));
            std::thread::sleep(Duration::from_millis(50));
            assert!(!event.is_finished());
            gate.open();
        });
        gate.pass(Duration::from_secs(30));

        let hung = StartGate::new();
        hung.pass(Duration::from_millis(20));
        let after = Instant::now();
        hung.pass(Duration::from_secs(30));
        assert!(after.elapsed() < Duration::from_secs(5), "one timeout opens it for every later event");
    }
}
