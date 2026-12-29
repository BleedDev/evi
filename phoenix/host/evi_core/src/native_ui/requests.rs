//! Where every request of Phoenix's API client leaves.
//!
//! `HttpClient` builds a `Request` (address, headers, body) for each try and gives it to one small
//! function, `dispatch(&HttpClient, &Arc<dyn Transport>, Request) -> BoxFuture`, which only picks
//! the transport and starts it. Rate limits, retries and captchas are all behind it, encoding and
//! the network ahead. Evi reads the method, the address and, for a message, the body there, never
//! the headers: your token is in them.
use super::*;
use crate::{gateway, gpui_abi::PhxString, plugins::services::rest::outgoing};
use retour::GenericDetour;

/// A boxed future: its data and its vtable. Phoenix returns the two in rax and rdx, as Rust does
/// (`extern "C"` would return them through a pointer the caller doesn't pass).
pub(super) type Pair = (usize, usize);
type DispatchFn = unsafe fn(usize, usize, *mut Request) -> Pair;
type FromVecFn = unsafe extern "C" fn(*mut PhxBytes, *const [usize; 3]) -> *mut PhxBytes;

/// `bytes::Bytes`
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct PhxBytes {
    vtable: *const [usize; 5],
    pub(super) ptr: *const u8,
    pub(super) len: usize,
    data: usize,
}

impl PhxBytes {
    /// Drop takes `data` itself; clone, the first in the table, takes its address
    pub(super) unsafe fn release(&self) {
        let drop: unsafe extern "C" fn(usize, *const u8, usize) = std::mem::transmute((*self.vtable)[4]);
        drop(self.data, self.ptr, self.len);
    }
}

/// The parts of Phoenix's request that Evi reads
#[repr(C)]
struct Request {
    _headers: [u8; 0x60],
    /// 1 and 3 are bytes, 3 with someone watching their progress
    body: usize,
    bytes: PhxBytes,
    _progress: [usize; 2],
    url: PhxString,
    _timeouts: [usize; 4],
    method: u8,
}

const BYTES: usize = 1;
const WATCHED_BYTES: usize = 3;

/// Phoenix's numbers for them
pub(super) const METHODS: [&str; 9] = ["OPTIONS", "GET", "POST", "PUT", "DELETE", "HEAD", "TRACE", "CONNECT", "PATCH"];

static HOOK: OnceLock<GenericDetour<DispatchFn>> = OnceLock::new();
static MAKES_BYTES: OnceLock<(gateway::CloneFn, FromVecFn)> = OnceLock::new();
static READY: AtomicBool = AtomicBool::new(false);

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire)
}

pub(crate) struct Found {
    pub(crate) dispatch: usize,
    pub(crate) from_vec: usize,
    clone: usize,
}

/// `dispatch` asks whether a request may be sent twice: `hedge: Option<Duration>` (+0xc0, nanos -1
/// for None) and the method (+0xd0) is GET (1)
const HEDGES_GET: &str = "45 8b b1 c8 00 00 00 41 83 fe ff 74 ?? 41 80 b9 d0 00 00 00 01 75 ?? 4d 8b b9 c0 00 00 00";
/// The transport `dispatch` calls clones the body: `(vtable +0x68)[0](out, &data +0x80, ptr +0x70, len +0x78)`
const CLONES_BODY: &str = "49 8b 41 68 4d 8b 41 70 48 8b 00 49 8d 91 80 00 00 00 4d 8b 49 78";
/// and reads the address, a `String` at +0x98 (the second since 2.0.102203)
const READS_URL: [&str; 2] = [
    "49 8b 82 a8 00 00 00 ?? ?? ?? ?? 49 89 41 10 4c 89 95 ?? ?? ?? ?? 41 0f 10 82 98 00 00 00",
    "48 8b 82 a8 00 00 00 ?? ?? ?? ?? 49 89 41 10 0f 10 82 98 00 00 00 41 0f 29 01",
];
/// Where a JSON body is made: `Bytes::from(vec)`, then its tag, 1, in front of it
const JSON_BODY: &str = "48 8d 7d 68 48 89 f9 e8 ?? ?? ?? ?? 48 c7 47 f8 01 00 00 00";
/// Letting go of a body: `(vtable)[4](data, ptr, len)`, after a call that loads `data` into rax
const DROPS_BYTES: &str = "48 8b 4e 08 48 8b 56 10 4c 8b 49 20 4c 8b 46 18 48 89 c1 4c 89 c8";

pub(crate) fn find(img: &Image) -> Result<Found, String> {
    let one = |what: &str, patterns: &[&str]| match patterns.iter().flat_map(|p| img.find_text_hex(p)).collect::<Vec<_>>()[..] {
        [at] => Ok(at),
        ref many => Err(format!("{} places look like {what}", many.len())),
    };
    let holding = |what: &str, patterns: &[&str]| {
        let at = one(what, patterns)?;
        img.function_bounds(at).ok_or_else(|| format!("{what} isn't in a function"))
    };
    let dispatch = holding("where Phoenix's requests leave", &[HEDGES_GET])?;
    let transport = holding("a request's body", &[CLONES_BODY])?;
    let address = holding("a request's address", &READS_URL)?;
    // One request goes through all three, so what each says of it holds for the first
    if !img.calls_in(dispatch.0, dispatch.1).contains(&transport.0) || !img.calls_in(transport.0, transport.1).contains(&address.0) {
        return Err("Phoenix's requests leave another way".into());
    }
    let loads_data = |at: usize| {
        let code = |a: usize, n| unsafe { std::slice::from_raw_parts(a as *const u8, n) };
        // `call f`, where f is `mov rax, [rcx]; ret`
        code(at - 5, 1) == [0xe8] && code(img.rel32_target(at - 4), 4) == [0x48, 0x8b, 0x01, 0xc3]
    };
    let drops = img.find_text_hex(DROPS_BYTES);
    if drops.is_empty() || !drops.into_iter().all(loads_data) {
        return Err("Phoenix lets go of bytes another way".into());
    }
    let from_vec = img.rel32_target(one("a JSON body", &[JSON_BODY])? + 8);
    if img.function_start(from_vec) != Some(from_vec) {
        return Err("Phoenix makes bytes another way".into());
    }
    Ok(Found { dispatch: dispatch.0, from_vec, clone: crate::phoenix::gateway::string_clone(img)? })
}

pub(crate) unsafe fn install(img: &Image) -> Result<(), String> {
    let f = find(img)?;
    let _ = MAKES_BYTES.set((std::mem::transmute::<usize, gateway::CloneFn>(f.clone), std::mem::transmute::<usize, FromVecFn>(f.from_vec)));
    crate::hook::install(&HOOK, std::mem::transmute::<usize, DispatchFn>(f.dispatch), dispatch as DispatchFn).map_err(|e| format!("requests {e}"))?;
    READY.store(true, Ordering::Release);
    Ok(())
}

/// Phoenix's `Bytes` of these bytes, in memory of Phoenix's own
pub(super) unsafe fn bytes(v: &[u8]) -> Option<PhxBytes> {
    let &(clone, from_vec) = MAKES_BYTES.get()?;
    let vec = gateway::vec(clone, v)?;
    let mut out = PhxBytes { vtable: std::ptr::null(), ptr: std::ptr::null(), len: 0, data: 0 };
    from_vec(&mut out, &vec);
    Some(out)
}

/// Called as Rust's, so a panic would go on into Phoenix: Evi's own work is guarded, Phoenix's isn't
unsafe fn dispatch(client: usize, transport: usize, request: *mut Request) -> Pair {
    // (there since before the hook went in: hook.rs)
    let send = || HOOK.get().unwrap().call(client, transport, request);
    // A plugin's own request isn't news, and its answer is read on the way back
    if let Some(answers) = rest::guarded("knowing a plugin's request", rest::polling).flatten() {
        let sent = send();
        return rest::guarded("listening to a request", || rest::listen(answers, sent)).unwrap_or(sent);
    }
    rest::guarded("looking at a request", || look(client, &mut *request));
    send()
}

unsafe fn look(client: usize, r: &mut Request) {
    let (Some(method), Some(url)) = (METHODS.get(r.method as usize), r.url.as_str(1, 8192)) else { return };
    let has_bytes = matches!(r.body, BYTES | WATCHED_BYTES) && r.bytes.len > 0 && crate::frame::readable(r.bytes.ptr as usize, r.bytes.len);
    let body = has_bytes.then(|| std::slice::from_raw_parts(r.bytes.ptr, r.bytes.len));
    let by_shown = || history_ops::shown_is_behind(client) || crate::discord::only_account().is_some();
    let Some(new) = outgoing(method, url, body, by_shown).and_then(|v| bytes(&v)) else { return };
    // This try's own handle on the body: Phoenix keeps the one it makes later tries from
    r.bytes.release();
    r.bytes = new;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    #[test]
    fn requests_are_read_where_phoenix_keeps_them() {
        assert_eq!(offset_of!(Request, body), 0x60);
        assert_eq!(offset_of!(Request, bytes), 0x68);
        assert_eq!(offset_of!(Request, url), 0x98);
        assert_eq!(offset_of!(Request, method), 0xd0);
    }

    #[test]
    fn releasing_passes_the_data_itself() {
        static GOT: Mutex<Option<(usize, usize, usize)>> = Mutex::new(None);
        unsafe extern "C" fn drop(data: usize, ptr: *const u8, len: usize) {
            *GOT.lock().unwrap() = Some((data, ptr as usize, len));
        }
        let vtable = [0, 0, 0, 0, drop as *const () as usize];
        unsafe { PhxBytes { vtable: &vtable, ptr: 0x10 as _, len: 3, data: 0x21 }.release() };
        assert_eq!(*GOT.lock().unwrap(), Some((0x21, 0x10, 3)));
        assert_eq!(std::mem::size_of::<PhxBytes>(), 0x20);
    }

    #[test]
    fn futures_come_back_in_two_registers() {
        #[unsafe(naked)]
        unsafe extern "C" fn phoenix(_: usize, _: usize, _: usize) {
            core::arch::naked_asm!("lea rax, [rcx + rdx]", "lea rdx, [r8 + 1]", "ret")
        }
        let as_rust: DispatchFn = unsafe { std::mem::transmute(phoenix as *const ()) };
        assert_eq!(unsafe { as_rust(3, 4, 8 as *mut Request) }, (7, 9));
    }
}
