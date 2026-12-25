//! Native Phoenix 2.0.101989 message REST operations via `HttpClient` (`ClientInner + 0x7e0`).
//!
//! Pure `.text` verification group (0 patched sites) gated on `native_messages_http` +
//! `native_history_ops`:
//! - `delete_message(channel_id, message_id)` -> `DELETE /channels/{ch}/messages/{msg}` (`method = 4`)
//! - `edit_message(channel_id, message_id, content)` -> `PATCH /channels/{ch}/messages/{msg}` (`method = 8`)
//! - `fetch_messages(channel_id, before, after, around, limit)` -> `GET /channels/{ch}/messages?...` (`method = 1`)
//! - `search_messages(guild_id, channel_id, query_string)` -> `GET /{guilds|channels}/{id}/messages/search?...` (`method = 1`)
//!
//! All requests execute on Phoenix's own `HttpClient` and Tokio runtime via `Client::spawn`
//! (`0x0c29_25e0`) and `RAW_HTTP_BOX_NEW_FN` (`0x0d4f_4818`). Zero tokens or credentials are ever
//! read or exposed. `RAW_HTTP_BOX_NEW_FN` returns `BoxFuture` in `(rax, rdx)` (Rust ABI, no hidden
//! Windows x64 `sret` pointer), so we invoke it via an explicit `core::arch::asm!` trampoline.
//! Cross-allocator safety mirrors `native_ui::quests`: our outer task future sets
//! `size = 0` so Tokio delegates deallocation exclusively to our Rust `drop_in_place`, while all
//! Phoenix-owned buffers (`RequestOptions`, JSON `Map`/`String` body, `inner` `BoxFuture`, and
//! response `bytes::Bytes`) are allocated and dropped exclusively through Phoenix's own helpers.
use super::{history_ops::{slot, CLIENT_HTTP}, *};
use crate::gpui_abi::PhxString;
use serde_json::Value;
use std::{
    mem::transmute,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::mpsc::{self, SyncSender},
    time::Duration,
};

static READY: AtomicBool = AtomicBool::new(false);

// Offsets in 2.0.101989, used as names (sigs.rs finds them in the build that's running).
const CLIENT_SPAWN_FN: usize = 0x0c29_25e0;
const BOX_FUTURE_DROP_FN: usize = 0x0000_4a90;
const HTTP_ERR_MATCH_FN: usize = 0x0f00_b0f0;
const HTTP_ERR_DROP_FN: usize = 0x0d51_fa9f;
const HEADER_MAP_DROP_FN: usize = 0x0a37_4950;

const RAW_HTTP_BOX_NEW_FN: usize = 0x0d4f_4818;
const RAW_HTTP_POLL_FN: usize = 0x0d61_eef0;
const SEND_NO_BODY_FN: usize = 0x0d6b_f357;
const SEND_JSON_FN: usize = 0x0d6b_ceb2;
const GET_MSGS_WRAPPER_FN: usize = 0x0d2f_c930;
const PATCH_WRAPPER_FN: usize = 0x0d2f_c980;
const METHOD_MATCH_DISPATCH: usize = 0x0d62_1bf0;

const REQUEST_OPTS_NEW_FN: usize = 0x0d6b_a1fe;
const REQUEST_OPTS_DROP_FN: usize = 0x0d51_fd6e;
const MAP_NEW_FN: usize = 0x1084_d9b3;
const MAP_INSERT_FN: usize = 0x0d3a_8790;
const VAL_FROM_STR_FN: usize = 0x0d3e_8ee0;
const VAL_DROP_FN: usize = 0x0072_cea0;
const PHX_ALLOC_FN: usize = 0x0a33_7213;

const SEARCH_URL_FMT_FN: usize = 0x113f_41b2;
const SEARCH_GUILD_POLL_FN: usize = 0x0d5d_4fe0;
const SEARCH_CHAN_POLL_FN: usize = 0x0d5d_54a0;
const SEARCH_INNER_POLL_FN: usize = 0x0d5d_451b;


// Verified Phoenix `Method` enum values (jump table `0x180abf2c` inside `0x0d62_1bf0`).
const METHOD_GET: u8 = 1;
const METHOD_DELETE: u8 = 4;
const METHOD_PATCH: u8 = 8;

const REQUEST_OPTS_LEN: usize = 0x2b8;
const REQUEST_PRIORITY_NORMAL: u8 = 2;
const JSON_VALUE_LEN: usize = 0x48;
#[cfg(test)]
const RAW_HTTP_INPUT_LEN: usize = 0x1f10;
const MAX_SEARCH_BODY_BYTES: usize = 16 * 1024 * 1024;
const MAX_SEARCH_202_RETRIES: u32 = 3;
const HTTP_TIMEOUT: Duration = Duration::from_secs(20);

#[repr(C)]
struct PhxLocation {
    file_ptr: *const u8,
    file_len: usize,
    line: u32,
    col: u32,
}
unsafe impl Sync for PhxLocation {}

const EVI_LOC_FILE: &[u8] = b"evi/messages_http.rs";
static EVI_LOCATION: PhxLocation = PhxLocation {
    file_ptr: EVI_LOC_FILE.as_ptr(),
    file_len: EVI_LOC_FILE.len(),
    line: 1,
    col: 1,
};

#[repr(C)]
struct PhxRouteVtable {
    drop_in_place: Option<unsafe extern "C" fn(*mut u8)>,
    size: usize,
    align: usize,
    poll: unsafe extern "C" fn(*mut u8, *mut u8, *mut u8),
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PhxBoxFuture {
    ptr: *mut u8,
    vtable: *const PhxRouteVtable,
}
unsafe impl Send for PhxBoxFuture {}

#[repr(C)]
struct TaskFutVtable {
    drop_in_place: Option<unsafe extern "C" fn(*mut u8)>,
    size: usize,
    align: usize,
    poll: unsafe extern "C" fn(*mut u8, *mut u8) -> u8, // 0 = Ready(()), 1 = Pending
}

#[repr(C)]
struct PhxAllocResult {
    tag: u32,
    _pad: u32,
    cap: usize,
    ptr: *mut u8,
}

#[repr(C)]
struct PhxStrSlice {
    ptr: *const u8,
    len: usize,
}

#[repr(C, align(8))]
struct PhxJsonVal([u8; JSON_VALUE_LEN]);

impl PhxJsonVal {
    fn empty() -> Self {
        let mut bytes = [0u8; JSON_VALUE_LEN];
        bytes[..8].copy_from_slice(&u64::MAX.to_le_bytes());
        Self(bytes)
    }

    fn is_none(&self) -> bool {
        u64::from_le_bytes(self.0[..8].try_into().unwrap()) == u64::MAX
    }
}

#[repr(C, align(8))]
struct RawHttpInput {
    method: u8,
    _pad0: [u8; 23],
    http: *const u8,
    path_ptr: *const u8,
    path_len: usize,
    opts: *const u8,
    body: *const u8,
    _state_buf: [u8; 0x1f08 - 0x40],
    state: u8,
    _pad_end: [u8; 7],
}

#[repr(C)]
struct BytesVtable {
    clone: usize,
    to_vec: usize,
    to_mut: usize,
    is_unique: usize,
    drop: Option<unsafe extern "C" fn(*mut *mut u8, *const u8, usize)>,
}

/// Structured HTTP error parsed from Phoenix's `HttpError` (`0x0f00_b0f0`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HttpOpError {
    pub(crate) status: Option<u16>,
    pub(crate) code: Option<u64>,
    pub(crate) retry_after_ms: Option<u64>,
    pub(crate) message: String,
}

impl HttpOpError {
    fn unavailable(msg: &str) -> Self {
        Self { status: None, code: None, retry_after_ms: None, message: msg.to_string() }
    }

    /// Nothing was sent, so the same request can be made again in a moment
    fn not_sent(why: &str) -> Self {
        Self { status: Some(503), code: None, retry_after_ms: Some(2_000), message: format!("Discord isn't ready, nothing was sent: {why}") }
    }

    pub(crate) fn format_for_plugin(&self) -> String {
        let mut msg = self.message.clone();
        if let Some(status) = self.status {
            let prefix = format!("HTTP {status}");
            if !msg.starts_with(&prefix) {
                msg = format!("{prefix}: {msg}");
            }
        }
        if let Some(code) = self.code {
            msg = format!("{msg} (code={code})");
        }
        if let Some(ms) = self.retry_after_ms {
            msg = format!("{msg} (retry_after_ms={ms})");
        }
        msg
    }
}

/// Raw HTTP response returned by `messages_http`.
#[derive(Clone, Debug)]
pub(crate) struct HttpResponse {
    pub(crate) status: u16,
    pub(crate) body: Vec<u8>,
}

/// Parsed search response from Discord's `/guilds/{id}/messages/search` or `/channels/{id}/messages/search`.
#[derive(Clone, Debug)]
pub(crate) struct SearchResponse {
    pub(crate) messages: Vec<Value>,
    pub(crate) total_results: Option<u64>,
    pub(crate) indexing_retry_after_ms: Option<u64>,
}

struct OwnedPhxOpts {
    raw: Box<[u8; REQUEST_OPTS_LEN]>,
}

impl OwnedPhxOpts {
    unsafe fn new() -> Self {
        let mut raw = Box::new([0u8; REQUEST_OPTS_LEN]);
        let init: unsafe extern "C" fn(*mut u8, u8) = transmute(at(REQUEST_OPTS_NEW_FN));
        init(raw.as_mut_ptr(), REQUEST_PRIORITY_NORMAL);
        Self { raw }
    }

    fn as_ptr(&self) -> *const u8 {
        self.raw.as_ptr()
    }
}

impl Drop for OwnedPhxOpts {
    fn drop(&mut self) {
        unsafe {
            let drop_fn: unsafe extern "C" fn(*mut u8) = transmute(at(REQUEST_OPTS_DROP_FN));
            drop_fn(self.raw.as_mut_ptr());
        }
    }
}

/// What `MAP_INSERT_FN` writes: `(index: usize, Option<Value>)`, the value it replaced last.
#[repr(C, align(8))]
struct PhxInsertOut {
    index: usize,
    old: PhxJsonVal,
}

struct OwnedPhxJsonMap {
    // Boxed: the request keeps this address while the map's owner moves into the task.
    val: Box<PhxJsonVal>,
}

impl OwnedPhxJsonMap {
    /// `{key: content}`
    unsafe fn new_text(key: &str, content: &str) -> Option<Self> {
        let map_new: unsafe extern "C" fn(*mut PhxJsonVal) = transmute(at(MAP_NEW_FN));
        let phx_alloc: unsafe extern "C" fn(*mut PhxAllocResult, usize, usize, usize, usize) =
            transmute(at(PHX_ALLOC_FN));
        let val_from_str: unsafe extern "C" fn(*mut PhxJsonVal, *const PhxStrSlice) =
            transmute(at(VAL_FROM_STR_FN));
        let map_insert: unsafe extern "C" fn(
            *mut PhxInsertOut,
            *mut PhxJsonVal,
            *const PhxString,
            *const PhxJsonVal,
        ) = transmute(at(MAP_INSERT_FN));
        let val_drop: unsafe extern "C" fn(*mut PhxJsonVal) = transmute(at(VAL_DROP_FN));

        let mut guard = Self { val: Box::new(PhxJsonVal::empty()) };
        map_new(&mut *guard.val);

        // Allocate the key via Phoenix's own allocator.
        let name = key.as_bytes();
        let mut key_alloc = PhxAllocResult { tag: 1, _pad: 0, cap: 0, ptr: std::ptr::null_mut() };
        phx_alloc(&mut key_alloc, name.len(), 0, 1, 1);
        if key_alloc.tag == 1 || key_alloc.ptr.is_null() {
            return None;
        }
        std::ptr::copy_nonoverlapping(name.as_ptr(), key_alloc.ptr, name.len());
        let key = PhxString { cap: key_alloc.cap, ptr: key_alloc.ptr, len: name.len() };

        // Convert content &str into Phoenix-owned serde_json::Value::String.
        let slice = PhxStrSlice { ptr: content.as_ptr(), len: content.len() };
        let mut val = PhxJsonVal::empty();
        val_from_str(&mut val, &slice);
        if val.is_none() {
            let mut key_val = PhxJsonVal::empty();
            std::ptr::copy_nonoverlapping(
                &key as *const PhxString as *const u8,
                key_val.0.as_mut_ptr(),
                std::mem::size_of::<PhxString>(),
            );
            // Key is leaked only on OOM fallback; normal path transfers ownership to `map_insert`.
            let _ = key_val;
            return None;
        }

        // Insert key/value; `map_insert` consumes both `key` and `val`.
        let mut out = PhxInsertOut { index: 0, old: PhxJsonVal::empty() };
        map_insert(&mut out, &mut *guard.val, &key, &val);
        if !out.old.is_none() {
            val_drop(&mut out.old);
        }
        Some(guard)
    }

    fn as_ptr(&self) -> *const u8 {
        self.val.0.as_ptr()
    }
}

impl Drop for OwnedPhxJsonMap {
    fn drop(&mut self) {
        if !self.val.is_none() {
            unsafe {
                let val_drop: unsafe extern "C" fn(*mut PhxJsonVal) =
                    transmute(at(VAL_DROP_FN));
                val_drop(&mut *self.val);
            }
        }
    }
}

#[repr(C, align(16))]
struct RawPollOut([u8; 0x90]);

struct MessageHttpFuture {
    method: u8,
    inner: Option<PhxBoxFuture>,
    // Keep borrowed inputs alive until after `BOX_FUTURE_DROP_FN(&mut inner)` runs.
    path: String,
    _opts: OwnedPhxOpts,
    _body: Option<OwnedPhxJsonMap>,
    tx: Option<SyncSender<Result<HttpResponse, HttpOpError>>>,
}

impl Drop for MessageHttpFuture {
    fn drop(&mut self) {
        if let Some(mut inner) = self.inner.take() {
            unsafe {
                let drop_fn: unsafe extern "C" fn(*mut PhxBoxFuture) =
                    transmute(at(BOX_FUTURE_DROP_FN));
                drop_fn(&mut inner);
            }
        }
        if let Some(tx) = self.tx.take() {
            crate::log(&format!(
                "messages_http: m={} {} cancelled on drop",
                self.method, loggable(&self.path)
            ));
            let _ = tx.try_send(Err(HttpOpError::unavailable("native HTTP request cancelled")));
        }
    }
}

unsafe fn read_phx_string(addr: usize) -> Option<String> {
    if !crate::frame::readable(addr, std::mem::size_of::<PhxString>()) {
        return None;
    }
    let s = std::ptr::read_unaligned(addr as *const PhxString);
    s.as_str(1, 256).map(str::to_owned)
}

unsafe fn read_opt_phx_string(addr: usize) -> Option<String> {
    if !crate::frame::readable(addr, std::mem::size_of::<PhxString>()) {
        return None;
    }
    let s = std::ptr::read_unaligned(addr as *const PhxString);
    if s.cap == usize::MAX {
        return None;
    }
    s.as_str(1, 256).map(str::to_owned)
}

unsafe fn parse_http_error(err_ptr: *const u8) -> HttpOpError {
    if !crate::frame::readable(err_ptr as usize, 0x78) {
        return HttpOpError::unavailable("native HTTP request failed");
    }
    let tag = std::ptr::read_unaligned(err_ptr as *const u64);
    match tag {
        // RateLimited (HTTP 429): retry_after at +0x08, optional message PhxOptString at +0x18.
        7 => {
            let raw_secs = std::ptr::read_unaligned(err_ptr.add(0x08) as *const u64);
            let raw_nanos = std::ptr::read_unaligned(err_ptr.add(0x10) as *const u32);
            let retry_after_ms = if raw_secs <= 86_400 && raw_nanos < 1_000_000_000 {
                Some(raw_secs.saturating_mul(1_000).saturating_add((raw_nanos / 1_000_000) as u64))
            } else {
                let f = f64::from_bits(raw_secs);
                (f.is_finite() && (0.0..=86_400.0).contains(&f)).then_some((f * 1_000.0).ceil() as u64)
            };
            let message = read_opt_phx_string(err_ptr.add(0x18) as usize)
                .unwrap_or_else(|| "rate limited".into());
            HttpOpError { status: Some(429), code: None, retry_after_ms, message }
        }
        // HTTP status error, the enum's niche variant (`0x0f00_b107..0x0f00_b118` maps every tag below 2,
        // and 3, to it). The tag is the `Option` discriminant of Discord's own error code: 1 = the code
        // is at +0x08, 0 = none. Message PhxString at +0x10, status u16 at +0x70.
        0 | 1 | 3 => {
            let code = if tag == 0 { 0 } else { std::ptr::read_unaligned(err_ptr.add(0x08) as *const u64) };
            let status = std::ptr::read_unaligned(err_ptr.add(0x70) as *const u16);
            let message = read_phx_string(err_ptr.add(0x10) as usize)
                .unwrap_or_else(|| format!("HTTP {status}"));
            HttpOpError {
                status: (status != 0).then_some(status),
                code: (code != 0).then_some(code),
                retry_after_ms: None,
                message,
            }
        }
        _ => HttpOpError::unavailable("native HTTP request failed"),
    }
}

/// What one poll of `RAW_HTTP_BOX_NEW_FN`'s future wrote, as Phoenix's own caller
/// (`SEARCH_INNER_POLL_FN`) reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RawPoll {
    Pending,
    /// `Err(HttpError)`, with the error at `out + 8`.
    Failed,
    /// `Ok(Response)`, whose header map starts at `out`: its first word is never a niche value.
    Response,
}

const RAW_ERR_OFF: usize = 0x08;

fn classify_raw_poll(tag: i64) -> RawPoll {
    match tag {
        -2 => RawPoll::Pending,
        -1 => RawPoll::Failed,
        _ => RawPoll::Response,
    }
}

/// Whether what's at `out` is a response as this file knows it: an HTTP status, and a body whose
/// functions are Phoenix's own (`in_phoenix`). Anything else isn't read, called or dropped.
unsafe fn is_response(out_ptr: *const u8, in_phoenix: impl Fn(usize) -> bool) -> bool {
    let status = std::ptr::read_unaligned(out_ptr.add(0x60) as *const u16);
    let vtable = std::ptr::read_unaligned(out_ptr.add(0x68) as *const usize);
    (100..600).contains(&status)
        && vtable % 8 == 0
        && in_phoenix(vtable)
        && crate::frame::readable(vtable, std::mem::size_of::<BytesVtable>())
        && (*(vtable as *const BytesVtable)).drop.is_some_and(|f| in_phoenix(f as usize))
}

/// Reads the response's status and body and drops the body. The caller drops the header map.
unsafe fn read_and_drop_response(out_ptr: *const u8) -> HttpResponse {
    let status = std::ptr::read_unaligned(out_ptr.add(0x60) as *const u16);
    let vt_ptr = std::ptr::read_unaligned(out_ptr.add(0x68) as *const usize) as *const BytesVtable;
    let data_ptr = std::ptr::read_unaligned(out_ptr.add(0x70) as *const *const u8);
    let data_len = std::ptr::read_unaligned(out_ptr.add(0x78) as *const usize);
    let mut handle = std::ptr::read_unaligned(out_ptr.add(0x80) as *const *mut u8);

    let body = if !data_ptr.is_null()
        && data_len > 0
        && data_len <= MAX_SEARCH_BODY_BYTES
        && crate::frame::readable(data_ptr as usize, data_len)
    {
        std::slice::from_raw_parts(data_ptr, data_len).to_vec()
    } else {
        Vec::new()
    };

    if !vt_ptr.is_null() && crate::frame::readable(vt_ptr as usize, std::mem::size_of::<BytesVtable>()) {
        if let Some(drop_fn) = (*vt_ptr).drop {
            drop_fn(&mut handle, data_ptr, data_len);
        }
    }

    HttpResponse { status, body }
}

unsafe extern "C" fn msg_http_drop_in_place(ptr: *mut u8) {
    if !ptr.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            drop(Box::from_raw(ptr as *mut MessageHttpFuture));
        }));
    }
}

unsafe extern "C" fn msg_http_poll(ptr: *mut u8, cx: *mut u8) -> u8 {
    let res = catch_unwind(AssertUnwindSafe(|| {
        let fut = &mut *(ptr as *mut MessageHttpFuture);
        let Some(inner) = fut.inner else {
            return 0u8;
        };
        let mut out = RawPollOut([0u8; 0x90]);
        let out = out.0.as_mut_ptr();
        let vtable = &*inner.vtable;
        (vtable.poll)(out, inner.ptr, cx);
        let outcome = match classify_raw_poll(std::ptr::read_unaligned(out as *const i64)) {
            RawPoll::Pending => return 1u8, // Poll::Pending
            RawPoll::Failed => {
                let err = out.add(RAW_ERR_OFF);
                let parsed = parse_http_error(err);
                let drop_fn: unsafe extern "C" fn(*mut u8) = transmute(at(HTTP_ERR_DROP_FN));
                drop_fn(err);
                Err(parsed)
            }
            RawPoll::Response if !is_response(out, |a| crate::scan::Image::current().is_ok_and(|i| i.contains(a))) => {
                crate::log("messages_http: Phoenix's response isn't shaped as expected; left alone");
                Err(HttpOpError::unavailable("this Discord version answers differently; Evi needs an update for this"))
            }
            RawPoll::Response => {
                let resp = read_and_drop_response(out);
                let drop_fn: unsafe extern "C" fn(*mut u8) = transmute(at(HEADER_MAP_DROP_FN));
                drop_fn(out);
                Ok(resp)
            }
        };
        if let Some(mut done) = fut.inner.take() {
            let drop_fn: unsafe extern "C" fn(*mut PhxBoxFuture) =
                transmute(at(BOX_FUTURE_DROP_FN));
            drop_fn(&mut done);
        }
        if let Some(tx) = fut.tx.take() {
            match &outcome {
                Ok(resp) => crate::log(&format!(
                    "messages_http: m={} {} -> {} ({}B)",
                    fut.method,
                    loggable(&fut.path),
                    resp.status,
                    resp.body.len()
                )),
                Err(e) => crate::log(&format!(
                    "messages_http: m={} {} err status={:?} code={:?} msg={}",
                    fut.method, loggable(&fut.path), e.status, e.code, e.message
                )),
            }
            let _ = tx.try_send(outcome);
        }
        0u8 // Poll::Ready(())
    }));
    res.unwrap_or(0u8)
}

// `size: 0` guarantees Tokio skips Phoenix's `__rust_dealloc` and invokes `msg_http_drop_in_place`.
static MSG_HTTP_VTABLE: TaskFutVtable = TaskFutVtable {
    drop_in_place: Some(msg_http_drop_in_place),
    size: 0,
    align: std::mem::align_of::<MessageHttpFuture>(),
    poll: msg_http_poll,
};

type ClientSpawnFn = unsafe extern "C" fn(
    *const *const u8,
    u64,
    *mut u8,
    *const TaskFutVtable,
    u64,
    *const PhxLocation,
) -> *mut u8;

// Verified against Phoenix 2.0.101989 (`0x0d4f_485c..0x0d4f_486d`): returns `Pin<Box<dyn Future>>`
// in `(rax, rdx)` (Rust ABI) with NO hidden Windows x64 `sret` pointer in `rcx`.
#[inline(never)]
unsafe fn call_raw_http_box_new(func: usize, input: *mut RawHttpInput) -> PhxBoxFuture {
    let ptr: *mut u8;
    let vtable: *const PhxRouteVtable;
    std::arch::asm!(
        "sub rsp, 0x20",
        "call rax",
        "add rsp, 0x20",
        inout("rax") func => ptr,
        in("rcx") input,
        lateout("rdx") vtable,
        clobber_abi("win64"),
    );
    PhxBoxFuture { ptr, vtable }
}

/// How long a request waits for Phoenix's client. Callers are on worker threads.
const CLIENT_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

fn spawn_raw_http(
    method: u8,
    path: String,
    json_text: Option<(&'static str, &str)>,
) -> Result<HttpResponse, HttpOpError> {
    if cfg!(test) || !available() {
        return Err(HttpOpError::unavailable("native message HTTP ops unavailable"));
    }
    crate::log(&format!("messages_http: m={method} {} start", loggable(&path)));
    let content_owned = json_text.map(|(key, text)| (key, text.to_owned()));
    let (tx, rx) = mpsc::sync_channel::<Result<HttpResponse, HttpOpError>>(1);
    let spawned = super::history_ops::with_client_within(CLIENT_WAIT, |client| unsafe {
        let arc_inner = client.read() as usize;
        if arc_inner == 0 || !crate::frame::readable(arc_inner + slot(&CLIENT_HTTP), 8) {
            return false;
        }
        let http = (arc_inner + slot(&CLIENT_HTTP)) as *const u8;
        let opts = OwnedPhxOpts::new();
        let body = match &content_owned {
            Some((key, text)) => match OwnedPhxJsonMap::new_text(key, text) {
                Some(b) => Some(b),
                None => return false,
            },
            None => None,
        };
        let mut input = Box::new(RawHttpInput {
            method,
            _pad0: [0; 23],
            http,
            path_ptr: path.as_ptr(),
            path_len: path.len(),
            opts: opts.as_ptr(),
            body: body.as_ref().map_or(std::ptr::null(), OwnedPhxJsonMap::as_ptr),
            _state_buf: [0; 0x1f08 - 0x40],
            state: 0,
            _pad_end: [0; 7],
        });
        let inner = call_raw_http_box_new(at(RAW_HTTP_BOX_NEW_FN), &mut *input);
        if inner.ptr.is_null() || inner.vtable.is_null() {
            crate::log(&format!("messages_http: m={method} {} box_new returned null", loggable(&path)));
            return false;
        }
        let wrapper = Box::new(MessageHttpFuture {
            method,
            inner: Some(inner),
            path,
            _opts: opts,
            _body: body,
            tx: Some(tx),
        });
        let raw = Box::into_raw(wrapper) as *mut u8;
        let spawn: ClientSpawnFn = transmute(at(CLIENT_SPAWN_FN));
        let _task = spawn(client, 0, raw, &MSG_HTTP_VTABLE, 0, &EVI_LOCATION);
        true
    });
    match spawned {
        Ok(Some(true)) => {}
        Ok(_) => {
            crate::log(&format!("messages_http: m={method} failed to spawn"));
            return Err(HttpOpError::unavailable("the request couldn't be made"));
        }
        Err(why) => {
            crate::log(&format!("messages_http: m={method} not sent: {}", why.why()));
            return Err(HttpOpError::not_sent(why.why()));
        }
    }
    match rx.recv_timeout(HTTP_TIMEOUT) {
        Ok(res) => res,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            crate::log(&format!("messages_http: m={method} timeout"));
            Err(HttpOpError::unavailable("native message HTTP request timed out"))
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            crate::log(&format!("messages_http: m={method} channel closed"));
            Err(HttpOpError::unavailable("native message HTTP channel closed"))
        }
    }
}

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire) && super::history_ops::available()
}

static SLOTS: [Slot; 1] = [
    Slot::new(0x7e0, &CLIENT_HTTP),
];

pub(super) fn group() -> Group {
    Group {
        name: "native_messages_http",
        active: &READY,
        sites: vec![],
        hook: None,
        data: &[],
        slots: &SLOTS,
        evidence: &[
            // A quest heartbeat's call: `mov ecx, 0x7e0; add rcx, [client]`, the client's `HttpClient`
            (0x10bc_7520, &[0xb9, 0xe0, 0x07, 0x00, 0x00, 0x48, 0x03, 0x08, 0x49, 0x89, 0xd8, 0xe8]),
            (
                CLIENT_SPAWN_FN,
                &[
                    0x55, 0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x38, 0x01,
                    0x00, 0x00, 0x48, 0x8d, 0xac, 0x24, 0x80, 0x00, 0x00, 0x00, 0x48,
                ],
            ),
            (
                BOX_FUTURE_DROP_FN,
                &[
                    0x55, 0x56, 0x48, 0x83, 0xec, 0x38, 0x48, 0x8d, 0x6c, 0x24, 0x30, 0x48, 0xc7,
                    0x45, 0x00, 0xfe, 0xff, 0xff, 0xff, 0x48, 0x89, 0xce, 0x48, 0x8b,
                ],
            ),
            (
                HTTP_ERR_MATCH_FN,
                &[
                    0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x58, 0x0f, 0x29, 0x74, 0x24,
                    0x40, 0x48, 0x89, 0xce, 0x48, 0x8b, 0x3a, 0x48, 0x89, 0xf9, 0x48,
                ],
            ),
            (
                HTTP_ERR_DROP_FN,
                &[
                    0x55, 0x48, 0x83, 0xec, 0x30, 0x48, 0x8d, 0x6c, 0x24, 0x30, 0x48, 0xc7, 0x45,
                    0xf8, 0xfe, 0xff, 0xff, 0xff, 0x48, 0x89, 0xca, 0x48, 0x8b, 0x09,
                ],
            ),
            (
                HEADER_MAP_DROP_FN,
                &[
                    0x55, 0x56, 0x48, 0x83, 0xec, 0x38, 0x48, 0x8d, 0x6c, 0x24, 0x30, 0x48, 0xc7,
                    0x45, 0x00, 0xfe, 0xff, 0xff, 0xff, 0x48, 0x89, 0xce, 0x48, 0x8b,
                ],
            ),
            (
                RAW_HTTP_BOX_NEW_FN,
                &[
                    0x55, 0x56, 0x57, 0x48, 0x83, 0xec, 0x30, 0x48, 0x8d, 0x6c, 0x24, 0x30, 0x48,
                    0xc7, 0x45, 0xf8, 0xfe, 0xff, 0xff, 0xff, 0x48, 0x89, 0xcf, 0xe8,
                ],
            ),
            (
                RAW_HTTP_POLL_FN,
                &[
                    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48,
                    0x81, 0xec, 0x88, 0x07, 0x00, 0x00, 0x48, 0x8d, 0xac, 0x24, 0x80,
                ],
            ),
            (
                SEND_NO_BODY_FN,
                &[
                    0x48, 0x83, 0xec, 0x78, 0x4c, 0x8b, 0x94, 0x24, 0xa8, 0x00, 0x00, 0x00, 0x4c,
                    0x8b, 0x9c, 0x24, 0xa0, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x44, 0x24,
                ],
            ),
            (
                SEND_JSON_FN,
                &[
                    0xb8, 0x38, 0x1f, 0x00, 0x00, 0xe8, 0x44, 0x05, 0x25, 0x06, 0x48, 0x29, 0xc4,
                    0x4c, 0x8b, 0x94, 0x24, 0x68, 0x1f, 0x00, 0x00, 0x4c, 0x8b, 0x9c,
                ],
            ),
            (
                GET_MSGS_WRAPPER_FN,
                &[
                    0x56, 0x48, 0x83, 0xec, 0x30, 0x48, 0x89, 0xd0, 0x48, 0x89, 0xce, 0x48, 0x8b,
                    0x4c, 0x24, 0x60, 0x48, 0x89, 0x4c, 0x24, 0x28, 0x48, 0xc7, 0x44,
                ],
            ),
            (
                PATCH_WRAPPER_FN,
                &[
                    0x56, 0x48, 0x83, 0xec, 0x30, 0x48, 0x89, 0xd0, 0x48, 0x89, 0xce, 0x0f, 0x28,
                    0x44, 0x24, 0x60, 0x0f, 0x11, 0x44, 0x24, 0x20, 0x48, 0x8d, 0x15,
                ],
            ),
            (
                METHOD_MATCH_DISPATCH,
                &[
                    0x48, 0x8d, 0x0d, 0x35, 0xa3, 0xa8, 0x0a, 0x48, 0x63, 0x04, 0x81, 0x48, 0x01,
                    0xc8, 0xff, 0xe0, 0x48, 0x8d, 0x05, 0x51, 0x94, 0xa7, 0x0a, 0xe9,
                ],
            ),
            (
                REQUEST_OPTS_NEW_FN,
                &[
                    0x48, 0x89, 0xc8, 0x31, 0xc9, 0x48, 0x89, 0x88, 0xd0, 0x00, 0x00, 0x00, 0x41,
                    0xb8, 0x08, 0x00, 0x00, 0x00, 0x4c, 0x89, 0x80, 0xd8, 0x00, 0x00,
                ],
            ),
            (
                REQUEST_OPTS_DROP_FN,
                &[
                    0x55, 0x56, 0x48, 0x83, 0xec, 0x38, 0x48, 0x8d, 0x6c, 0x24, 0x30, 0x48, 0xc7,
                    0x45, 0x00, 0xfe, 0xff, 0xff, 0xff, 0x48, 0x89, 0x4d, 0xf8, 0x48,
                ],
            ),
            (
                MAP_NEW_FN,
                &[
                    0x56, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xce, 0x48, 0x8d, 0x0d, 0x06, 0x1a,
                    0x09, 0x09, 0xe8, 0xe6, 0xb3, 0x85, 0xfe, 0x49, 0x89, 0xd0, 0x48,
                ],
            ),
            (
                MAP_INSERT_FN,
                &[
                    0x55, 0x56, 0x57, 0x48, 0x81, 0xec, 0xc0, 0x00, 0x00, 0x00, 0x48, 0x8d, 0xac,
                    0x24, 0x80, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x45, 0x38, 0xfe, 0xff,
                ],
            ),
            (
                VAL_FROM_STR_FN,
                &[
                    0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x40, 0x48, 0x89,
                    0xce, 0x48, 0x8b, 0x1a, 0x48, 0x8b, 0x7a, 0x08, 0x48, 0xc7, 0x44,
                ],
            ),
            (
                VAL_DROP_FN,
                &[
                    0x48, 0x8b, 0x01, 0x48, 0x89, 0xc2, 0x48, 0x0f, 0xba, 0xfa, 0x3f, 0x48, 0x85,
                    0xc0, 0xb8, 0x05, 0x00, 0x00, 0x00, 0x48, 0x0f, 0x48, 0xc2, 0x48,
                ],
            ),
            (
                PHX_ALLOC_FN,
                &[
                    0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xd3,
                    0x48, 0x89, 0xce, 0x48, 0x89, 0xd0, 0x48, 0xf7, 0x64, 0x24, 0x70,
                ],
            ),
            (
                SEARCH_URL_FMT_FN,
                &[
                    0x55, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0xa8, 0x00, 0x00, 0x00, 0x48, 0x8d,
                    0xac, 0x24, 0x80, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x45, 0x20, 0xfe,
                ],
            ),
            (
                SEARCH_GUILD_POLL_FN,
                &[
                    0x55, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x80, 0x02, 0x00, 0x00,
                    0x48, 0x8d, 0xac, 0x24, 0x80, 0x00, 0x00, 0x00, 0x0f, 0x29, 0xb5,
                ],
            ),
            (
                SEARCH_CHAN_POLL_FN,
                &[
                    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec,
                    0x20, 0x02, 0x00, 0x00, 0x48, 0x8d, 0xac, 0x24, 0x80, 0x00, 0x00,
                ],
            ),
            (
                SEARCH_INNER_POLL_FN,
                &[
                    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0xb8,
                    0x88, 0x20, 0x00, 0x00, 0xe8, 0xcf, 0x8e, 0x33, 0x06, 0x48, 0x29,
                ],
            ),
        ],
    }
}

/// Deletes a message via `DELETE /channels/{channel_id}/messages/{message_id}`.
/// An already deleted message comes back as an error with status 404.
pub(crate) fn delete_message(channel_id: u64, message_id: u64) -> Result<(), HttpOpError> {
    if channel_id == 0 || message_id == 0 {
        return Err(HttpOpError::unavailable("invalid channel or message id"));
    }
    let path = format!("/channels/{channel_id}/messages/{message_id}");
    match spawn_raw_http(METHOD_DELETE, path, None) {
        Ok(resp) if (200..300).contains(&resp.status) || resp.status == 404 => Ok(()),
        Ok(resp) => Err(HttpOpError {
            status: Some(resp.status),
            code: None,
            retry_after_ms: None,
            message: format!("HTTP {}", resp.status),
        }),
        Err(err) => Err(err),
    }
}

fn json_body(resp: HttpResponse) -> Result<Value, HttpOpError> {
    if !(200..300).contains(&resp.status) {
        return Err(HttpOpError {
            status: Some(resp.status),
            code: None,
            retry_after_ms: None,
            message: format!("HTTP {}", resp.status),
        });
    }
    // Without the parser's words: they can quote the answer
    serde_json::from_slice(&resp.body).map_err(|_| HttpOpError::unavailable("Discord's answer couldn't be read"))
}

/// `GET` of anything of your own that answers with JSON
pub(super) fn get_json(path: String) -> Result<Value, HttpOpError> {
    json_body(spawn_raw_http(METHOD_GET, path, None)?)
}

/// `PATCH` with one text in the body, `{key: text}`
pub(super) fn patch_json(path: String, key: &'static str, text: &str) -> Result<Value, HttpOpError> {
    json_body(spawn_raw_http(METHOD_PATCH, path, Some((key, text)))?)
}

/// The path as the log shows it: a connection's id is an account name elsewhere
fn loggable(path: &str) -> &str {
    path.find("/connections/").map_or(path, |i| &path[..i + "/connections".len()])
}

/// Edits a message's text content via `PATCH /channels/{channel_id}/messages/{message_id}`.
pub(crate) fn edit_message(
    channel_id: u64,
    message_id: u64,
    content: &str,
) -> Result<Value, HttpOpError> {
    if channel_id == 0 || message_id == 0 {
        return Err(HttpOpError::unavailable("invalid channel or message id"));
    }
    if content.trim().is_empty() || content.contains('\0') {
        return Err(HttpOpError::unavailable("invalid message content"));
    }
    let path = format!("/channels/{channel_id}/messages/{message_id}");
    let resp = spawn_raw_http(METHOD_PATCH, path, Some(("content", content)))?;
    if !(200..300).contains(&resp.status) {
        return Err(HttpOpError {
            status: Some(resp.status),
            code: None,
            retry_after_ms: None,
            message: format!("HTTP {}", resp.status),
        });
    }
    serde_json::from_slice::<Value>(&resp.body)
        .map_err(|e| HttpOpError::unavailable(&format!("invalid edit response JSON: {e}")))
}

/// Fetches a page of messages via `GET /channels/{channel_id}/messages`.
pub(crate) fn fetch_messages(
    channel_id: u64,
    before: Option<u64>,
    after: Option<u64>,
    around: Option<u64>,
    limit: u16,
) -> Result<Vec<Value>, HttpOpError> {
    if channel_id == 0 {
        return Err(HttpOpError::unavailable("invalid channel id"));
    }
    let clamped = limit.clamp(1, 100);
    let mut path = format!("/channels/{channel_id}/messages?limit={clamped}");
    if let Some(id) = before.filter(|&v| v != 0) {
        path.push_str(&format!("&before={id}"));
    }
    if let Some(id) = after.filter(|&v| v != 0) {
        path.push_str(&format!("&after={id}"));
    }
    if let Some(id) = around.filter(|&v| v != 0) {
        path.push_str(&format!("&around={id}"));
    }
    let resp = spawn_raw_http(METHOD_GET, path, None)?;
    if !(200..300).contains(&resp.status) {
        return Err(HttpOpError {
            status: Some(resp.status),
            code: None,
            retry_after_ms: None,
            message: format!("HTTP {}", resp.status),
        });
    }
    serde_json::from_slice::<Vec<Value>>(&resp.body)
        .map_err(|e| HttpOpError::unavailable(&format!("invalid messages JSON: {e}")))
}

/// Searches messages via `GET /guilds/{guild_id}/messages/search` or
/// `GET /channels/{channel_id}/messages/search`, automatically retrying HTTP 202 indexing responses.
pub(crate) fn search_messages(
    guild_id: Option<u64>,
    channel_id: Option<u64>,
    query_string: &str,
) -> Result<SearchResponse, HttpOpError> {
    let base_path = match (guild_id, channel_id) {
        (Some(g), _) if g != 0 => format!("/guilds/{g}/messages/search"),
        (None, Some(c)) if c != 0 => format!("/channels/{c}/messages/search"),
        _ => return Err(HttpOpError::unavailable("search requires a guild or channel id")),
    };
    let qs = query_string.trim_start_matches('?');
    let path = if qs.is_empty() {
        base_path
    } else {
        format!("{base_path}?{qs}")
    };

    for attempt in 0..=MAX_SEARCH_202_RETRIES {
        let resp = spawn_raw_http(METHOD_GET, path.clone(), None)?;
        if resp.status == 202 {
            let retry_after_ms = serde_json::from_slice::<Value>(&resp.body)
                .ok()
                .and_then(|v| v["retry_after"].as_f64())
                .filter(|f| f.is_finite() && *f > 0.0)
                .map_or(2_000, |f| (f * 1_000.0).ceil().clamp(250.0, 10_000.0) as u64);
            if attempt >= MAX_SEARCH_202_RETRIES {
                return Ok(SearchResponse {
                    messages: Vec::new(),
                    total_results: None,
                    indexing_retry_after_ms: Some(retry_after_ms),
                });
            }
            std::thread::sleep(Duration::from_millis(retry_after_ms));
            continue;
        }
        if !(200..300).contains(&resp.status) {
            return Err(HttpOpError {
                status: Some(resp.status),
                code: None,
                retry_after_ms: None,
                message: format!("HTTP {}", resp.status),
            });
        }
        let body: Value = serde_json::from_slice(&resp.body)
            .map_err(|e| HttpOpError::unavailable(&format!("invalid search response JSON: {e}")))?;
        let total_results = body["total_results"].as_u64();
        let mut messages = Vec::new();
        if let Some(groups) = body["messages"].as_array() {
            for group in groups {
                if let Some(arr) = group.as_array() {
                    let hit = arr
                        .iter()
                        .find(|m| m["hit"].as_bool() == Some(true))
                        .or_else(|| arr.first());
                    if let Some(msg) = hit {
                        messages.push(msg.clone());
                    }
                }
            }
        }
        return Ok(SearchResponse {
            messages,
            total_results,
            indexing_retry_after_ms: None,
        });
    }
    Err(HttpOpError::unavailable("search indexing did not complete"))
}

/// Percent-encodes a query component safely (RFC 3986 unreserved characters left unencoded).
pub(crate) fn encode_query_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0xf) as usize] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_structure_layouts_and_checks() {
        let g = group();
        assert_eq!(g.name, "native_messages_http");
        assert!(g.sites.is_empty());
        assert!(g.hook.is_none());
        assert_eq!(g.evidence.len(), 24);
        assert!(g.verify_text(&sigs::Places::reference(), 0, &[]).is_err());

        // Exact struct sizes & vtable invariants verified from Phoenix 2.0.101989 disassembly.
        assert_eq!(std::mem::size_of::<RawHttpInput>(), RAW_HTTP_INPUT_LEN);
        assert_eq!(std::mem::size_of::<PhxJsonVal>(), JSON_VALUE_LEN);
        assert_eq!(std::mem::size_of::<PhxBoxFuture>(), 0x10);
        assert_eq!(std::mem::offset_of!(RawHttpInput, method), 0x00);
        assert_eq!(std::mem::offset_of!(RawHttpInput, http), 0x18);
        assert_eq!(std::mem::offset_of!(RawHttpInput, path_ptr), 0x20);
        assert_eq!(std::mem::offset_of!(RawHttpInput, path_len), 0x28);
        assert_eq!(std::mem::offset_of!(RawHttpInput, opts), 0x30);
        assert_eq!(std::mem::offset_of!(RawHttpInput, body), 0x38);
        assert_eq!(std::mem::offset_of!(RawHttpInput, state), 0x1f08);
        assert_eq!(MSG_HTTP_VTABLE.size, 0, "must stay 0 for cross-allocator safety");

        assert!(!available());
        assert!(delete_message(0, 1).is_err());
        assert!(delete_message(1, 2).is_err());
        assert!(edit_message(0, 1, "hi").is_err());
        assert!(edit_message(1, 2, "   ").is_err());
        assert!(edit_message(1, 2, "hi").is_err());
        assert!(fetch_messages(0, None, None, None, 50).is_err());
        assert!(fetch_messages(1, Some(10), None, None, 50).is_err());
        assert!(search_messages(None, None, "author_id=1").is_err());
        assert!(search_messages(Some(1), None, "author_id=1").is_err());
    }

    /// An edit's request keeps the body's address after the body moved into the task: a stale one
    /// crashed Phoenix on the first edit.
    #[test]
    fn body_address_survives_moving_its_owner() {
        let body = Some(OwnedPhxJsonMap { val: Box::new(PhxJsonVal::empty()) });
        let sent = body.as_ref().unwrap().as_ptr();
        let moved = Box::new((0u64, body));
        assert_eq!(moved.1.as_ref().unwrap().as_ptr(), sent);
    }

    #[test]
    fn insert_result_has_room_for_the_index_and_the_replaced_value() {
        assert_eq!(std::mem::size_of::<PhxInsertOut>(), 0x50);
        assert_eq!(std::mem::offset_of!(PhxInsertOut, old), 8);
    }

    #[test]
    fn raw_poll_result_reads_success_and_failure_the_way_phoenix_does() {
        assert_eq!(classify_raw_poll(-2), RawPoll::Pending);
        assert_eq!(classify_raw_poll(-1), RawPoll::Failed);
        for header_map_word in [0, 1, 3, 7] {
            assert_eq!(classify_raw_poll(header_map_word), RawPoll::Response);
        }

        let body = br#"{"total_results":3}"#;
        let mut out = RawPollOut([0; 0x90]);
        out.0[0x60..0x62].copy_from_slice(&200u16.to_le_bytes());
        out.0[0x70..0x78].copy_from_slice(&(body.as_ptr() as usize).to_le_bytes());
        out.0[0x78..0x80].copy_from_slice(&body.len().to_le_bytes());
        let resp = unsafe { read_and_drop_response(out.0.as_ptr()) };
        assert_eq!((resp.status, resp.body.as_slice()), (200, &body[..]));
    }

    #[test]
    fn only_a_whole_response_is_read() {
        unsafe extern "C" fn drop_body(_: *mut *mut u8, _: *const u8, _: usize) {}
        let mut table: [usize; 8] = [0; 8];
        let at = std::mem::offset_of!(BytesVtable, drop) / 8;
        table[at] = drop_body as *const () as usize;
        let ours = [table.as_ptr() as usize, table[at]];
        let out = |status: u16, vtable: usize| {
            let mut out = RawPollOut([0; 0x90]);
            out.0[0x60..0x62].copy_from_slice(&status.to_le_bytes());
            out.0[0x68..0x70].copy_from_slice(&vtable.to_le_bytes());
            out
        };
        let ok = |o: &RawPollOut| unsafe { is_response(o.0.as_ptr(), |a| ours.contains(&a)) };
        assert!(ok(&out(200, ours[0])));
        assert!(!ok(&out(0, ours[0])), "no status");
        assert!(!ok(&out(60_000, ours[0])), "no HTTP status");
        assert!(!ok(&out(200, 0)), "no body functions");
        assert!(!ok(&out(200, &ours as *const _ as usize)), "functions outside Phoenix");
        let empty = [0usize; 8];
        assert!(!unsafe { is_response(out(200, empty.as_ptr() as usize).0.as_ptr(), |_| true) }, "no drop function");
    }

    #[test]
    fn status_errors_keep_their_status_and_discords_code() {
        let text = "Missing Access";
        let mut err = RawPollOut([0; 0x90]);
        err.0[0x10..0x18].copy_from_slice(&text.len().to_le_bytes());
        err.0[0x18..0x20].copy_from_slice(&(text.as_ptr() as usize).to_le_bytes());
        err.0[0x20..0x28].copy_from_slice(&text.len().to_le_bytes());
        err.0[0x70..0x72].copy_from_slice(&403u16.to_le_bytes());
        err.0[0x08..0x10].copy_from_slice(&50001u64.to_le_bytes());

        // Tag 0: the code slot is uninitialised, so it isn't read.
        let parsed = unsafe { parse_http_error(err.0.as_ptr()) };
        assert_eq!((parsed.status, parsed.code), (Some(403), None));
        err.0[0] = 1;
        let parsed = unsafe { parse_http_error(err.0.as_ptr()) };
        assert_eq!((parsed.status, parsed.code), (Some(403), Some(50001)));
        assert_eq!(parsed.message, text);
        assert_eq!(parsed.format_for_plugin(), "HTTP 403: Missing Access (code=50001)");
    }

    #[test]
    fn the_log_never_names_a_connected_account() {
        assert_eq!(loggable("/users/@me/connections/spotify/someone/access-token"), "/users/@me/connections");
        assert_eq!(loggable("/channels/1/messages/2"), "/channels/1/messages/2");
    }

    #[test]
    fn encodes_query_components_and_formats_errors() {
        assert_eq!(encode_query_value("hello world&a=b"), "hello%20world%26a%3Db");
        assert_eq!(encode_query_value("abc-123_4.5~"), "abc-123_4.5~");
        assert_eq!(
            HttpOpError::not_sent("x").format_for_plugin(),
            "HTTP 503: Discord isn't ready, nothing was sent: x (retry_after_ms=2000)"
        );
        let err = HttpOpError {
            status: Some(429),
            code: Some(50013),
            retry_after_ms: Some(1500),
            message: "rate limited".into(),
        };
        let formatted = err.format_for_plugin();
        assert!(formatted.contains("HTTP 429"));
        assert!(formatted.contains("code=50013"));
        assert!(formatted.contains("retry_after_ms=1500"));
    }

    #[repr(C)]
    struct RawHttpAbiCapture {
        rsp_mod16: u64,
        rcx: u64,
    }

    static mut RAW_HTTP_TEST_CAP: RawHttpAbiCapture = RawHttpAbiCapture { rsp_mod16: 0, rcx: 0 };

    std::arch::global_asm!(
        ".globl evi_test_raw_http_abi_stub",
        "evi_test_raw_http_abi_stub:",
        "lea r10, [rip + {cap}]",
        "mov rax, rsp",
        "and rax, 15",
        "mov [r10 + 0x00], rax",
        "mov [r10 + 0x08], rcx",
        "mov rax, 0x0102030405060708",
        "mov rdx, 0x090a0b0c0d0e0f10",
        "ret",
        cap = sym RAW_HTTP_TEST_CAP,
    );

    #[test]
    fn raw_http_box_new_trampoline_passes_rcx_and_returns_rax_rdx() {
        extern "C" {
            fn evi_test_raw_http_abi_stub();
        }
        let fake_input = 0xdead_beef_1234_5678usize as *mut RawHttpInput;
        unsafe {
            let fut = call_raw_http_box_new(evi_test_raw_http_abi_stub as *const () as usize, fake_input);
            assert_eq!(RAW_HTTP_TEST_CAP.rsp_mod16, 8);
            assert_eq!(RAW_HTTP_TEST_CAP.rcx, fake_input as u64);
            assert_eq!(fut.ptr as usize, 0x0102_0304_0506_0708);
            assert_eq!(fut.vtable as usize, 0x090a_0b0c_0d0e_0f10);
        }
    }
}
