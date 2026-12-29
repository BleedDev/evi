//! Native Phoenix 2.0.101989 Quest REST execution & live in-memory `Quests` store reader.
//!
//! Pure `.text` verification group (0 patched sites) gated on `native_quests` + `native_history_ops`:
//! - `refresh_quests()`: sync `&Client` force-refresh (`0x10bdcf22`, `GET /quests/@me`)
//! - `enroll_quest(...)`: native `POST /quests/{id}/enroll` (`0x0d666f1a`) via `Client::spawn` (`0x0c2925e0`)
//! - `claim_quest_reward(...)`: native `POST /quests/{id}/claim-reward` (`0x0d667f1a`) via `Client::spawn`
//! - `heartbeat_quest(...)`: native `POST /quests/{id}/heartbeat` (`0x0d667bb9`) via `Client::spawn`
//! - `video_progress_quest(...)`: native `POST /quests/{id}/video-progress` (`0x0d669059`) via `Client::spawn`
//! - `read_live_quests()`: non-blocking `CacheLock::try_read` snapshot of the cache's `Quests`
//!
//! All HTTP routes run on Phoenix's own `HttpClient` (inside `ClientInner`) and Tokio runtime, so
//! zero credentials or tokens are ever read or exposed. Our spawned future wrapper sets vtable
//! `size = 0` so Tokio's `Box::drop` skips Phoenix's allocator and only invokes our `drop_in_place`
//! (which frees the wrapper via Rust's allocator and drops Phoenix's inner `BoxFuture` via `0x4a90`).
use super::{rest::CLIENT_HTTP, *};
use crate::gpui_abi::PhxString;
use evi_plugin::extensions::stores::{QuestRewardSummary, QuestSummary, QuestTaskSummary};
use std::{
    mem::transmute,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::mpsc::{self, SyncSender},
    time::Duration,
};

static READY: AtomicBool = AtomicBool::new(false);

/// Phoenix builds whose quest code is known to be as below, and where they keep the cache's `Quests`
/// and the client's `HttpClient`: 2.0.101989, which this was read from, 2.0.102170 and 2.0.102203.
/// Everything else Evi reads and calls there is the same in all three. Another build's quests stay
/// off until it's here: the evidence below doesn't show every offset (2.0.101652 keeps some elsewhere).
const CHECKED: [(u64, usize, usize); 3] = [
    (BUILD, 0x3120, 0x7e0),
    (0x078b_3d54_9525_5e1e, 0x3120, 0x7e0),
    (0xfcb9_1b92_87e7_3fd6, 0x1c20, 0x848),
];

/// Where a build keeps the cache's `Quests` and the client's `HttpClient`, if it's been checked
pub(super) fn fields(build: u64) -> Option<(usize, usize)> {
    CHECKED.iter().find(|c| c.0 == build).map(|c| (c.1, c.2))
}

/// `fields` of the Phoenix that's running, set before the group is on
static FIELDS: OnceLock<(usize, usize)> = OnceLock::new();

/// Looking up a quest: `mov ecx, 0x3120; add rcx, [cache]`, where the cache keeps its `Quests`
const CACHE_QUESTS: usize = 0x00a6_7e1e;

unsafe fn ready(img: &Image) -> Result<(), String> {
    let found = agreed(img.id, (value(CACHE_QUESTS, 0x3120), value(CLIENT_HTTP, 0x7e0)))?;
    FIELDS.get_or_init(|| found);
    Ok(())
}

/// What this Phoenix's code says its fields are, if that's also what was seen when it was checked
fn agreed(build: u64, read: (usize, usize)) -> Result<(usize, usize), String> {
    let known = fields(build).ok_or("it hasn't been checked on this Phoenix yet")?;
    if known == read { Ok(read) } else { Err(format!("its fields are at {read:x?}, not at {known:x?}")) }
}

// Verified against Phoenix 2.0.101989 (BUILD = 0x12b9_0a00_ca39_6af2).
const REFRESH_QUESTS_FN: usize = 0x10bd_cf22;
const QUESTS_GET_FN: usize = 0x10fd_09e0;

pub(super) const CLIENT_SPAWN_FN: usize = 0x0c29_25e0;
pub(super) const BOX_FUTURE_DROP_FN: usize = 0x0000_4a90;
const ENROLL_ROUTE_FN: usize = 0x0d66_6f1a;
const CLAIM_REWARD_ROUTE_FN: usize = 0x0d66_7f1a;
const HEARTBEAT_ROUTE_FN: usize = 0x0d66_7bb9;
/// The only call to it. Its own code changed too much in 2.0.102203 to be sure of it any other way.
const HEARTBEAT_ROUTE_CALL: usize = 0x10bc_752b;
const VIDEO_PROGRESS_ROUTE_FN: usize = 0x0d66_9059;
const HEARTBEAT_SER_FN: usize = 0x0d55_4728;
const AD_DECISION_SER_FN: usize = 0x0d54_61ad;
const HTTP_ERR_MATCH_FN: usize = 0x0f00_b0f0;
/// In it: a 429's code (+0x08, whether there is one, and +0x10) and its message (+0x18, -1 for none)
const RATE_LIMIT_READ: usize = 0x0f00_b125;
/// Where a 429 is made: how many seconds to wait, an `f64`, at +0x30
const RATE_LIMIT_WAIT: usize = 0x0d62_8b7c;

// Verified `Quests` + `Quest` (`0x428` bytes) offsets.
const QUESTS_VEC_PTR_OFF: usize = 0x18;
const QUESTS_VEC_LEN_OFF: usize = 0x20;
const QUEST_STRIDE: usize = 0x428;
const QUEST_STATUS_TAG_OFF: usize = 0x000;
const QUEST_PROGRESS_VEC_PTR_OFF: usize = 0x018;
const QUEST_PROGRESS_VEC_LEN_OFF: usize = 0x020;
const QUEST_ENROLLED_AT_OFF: usize = 0x028;
const QUEST_COMPLETED_AT_OFF: usize = 0x040;
const QUEST_CLAIMED_AT_OFF: usize = 0x058;
const QUEST_STREAM_PROGRESS_OFF: usize = 0x0a0;
const QUEST_STARTS_AT_OFF: usize = 0x0b0;
const QUEST_EXPIRES_AT_OFF: usize = 0x0c8;
const QUEST_NAME_OFF: usize = 0x0f8;
const QUEST_GAME_TITLE_OFF: usize = 0x110;
const QUEST_TASKS_VEC_PTR_OFF: usize = 0x280;
const QUEST_TASKS_VEC_LEN_OFF: usize = 0x288;
const QUEST_JOIN_OP_OFF: usize = 0x290;
const QUEST_REWARDS_VEC_PTR_OFF: usize = 0x2b8;
const QUEST_REWARDS_VEC_LEN_OFF: usize = 0x2c0;
const QUEST_ID_OFF: usize = 0x418;

// Verified nested entry strides & offsets inside `Quest` (`0x428` bytes).
const PROGRESS_STRIDE: usize = 0x98;
const PROGRESS_VALUE_OFF: usize = 0x90; // entry + 0x18 (TaskProgress) + 0x78
const TASK_STRIDE: usize = 0x290;
const TASK_APPS_PTR_OFF: usize = 0x20; // entry + 0x18 (Vec<u64>) + 0x08
const TASK_APPS_LEN_OFF: usize = 0x28; // entry + 0x18 (Vec<u64>) + 0x10
const TASK_TARGET_OFF: usize = 0x288; // entry + 0x18 (Task) + 0x270
const REWARD_STRIDE: usize = 0x110;
const REWARD_ORB_TAG_OFF: usize = 0x10;
const REWARD_ORB_QTY_OFF: usize = 0x18;
const REWARD_NAME_OFF: usize = 0x40;
const REWARD_NAME_WITH_ARTICLE_OFF: usize = 0x58;
const REWARD_KIND_OFF: usize = 0x10a;
const REWARD_KIND_ORBS: u8 = 3;

const TASKS_GET_FN: usize = 0x0d9d_694d;
const PROGRESS_GET_FN: usize = 0x0d9d_68da;
const QUEST_MSG_FN: usize = 0x0d9c_f1cf;
const QUEST_PROGRESS_FN: usize = 0x0d9d_00c1;

const MAX_QUEST_TASKS: usize = 16;
const MAX_QUEST_REWARDS: usize = 16;

const DEFAULT_QUEST_LOCATION: u16 = 11; // QUEST_HOME_DESKTOP
const DEFAULT_CLAIM_PLATFORM: u8 = 0; // Desktop / cross-platform
const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_LIVE_QUESTS: usize = 256;

// `#[repr(C)]` `Option<String>` niche layout verified in Phoenix 2.0.101989 (`cap == usize::MAX` => `None`).
#[repr(C)]
#[derive(Clone, Copy)]
struct PhxOptString {
    cap: usize,
    ptr: *const u8,
    len: usize,
}

impl PhxOptString {
    const fn none() -> Self {
        Self { cap: usize::MAX, ptr: std::ptr::null(), len: 0 }
    }

    fn from_opt(s: Option<&str>) -> Self {
        match s {
            Some(v) => Self { cap: v.len(), ptr: v.as_ptr(), len: v.len() },
            None => Self::none(),
        }
    }
}

// Verified 96-byte (`0x60`) `HeartbeatBody` (`0x0d55_4728`).
#[repr(C)]
struct HeartbeatBody {
    application_id_tag: u64, // 0 = None, 1 = Some
    application_id: u64,
    stream_key: PhxOptString,
    executable_path: PhxOptString,
    executable_fingerprint: PhxOptString,
    terminal: u8,
    _pad: [u8; 7],
}

// Verified empty `AdDecisionData` (`0x0d54_61ad`): 7 optional `PhxOptString`/Option slots at
// `+0x00, +0x18, +0x30, +0x48, +0x60, +0x78, +0x90` set to `usize::MAX`, `is_targeted` (`+0xd8`) = 0.
#[repr(C, align(8))]
struct AdDecisionData([u64; 32]);

impl AdDecisionData {
    const fn empty() -> Self {
        let mut raw = [0u64; 32];
        raw[0] = u64::MAX; // +0x00 ad_id
        raw[3] = u64::MAX; // +0x18 adset_id
        raw[6] = u64::MAX; // +0x30 ad_set_id
        raw[9] = u64::MAX; // +0x48 campaign_id
        raw[12] = u64::MAX; // +0x60 creative_id
        raw[15] = u64::MAX; // +0x78 decision_id
        raw[18] = u64::MAX; // +0x90 creative_type
        Self(raw)
    }
}

/// What a route is given by address. It's on the heap and goes with the request's future: that can
/// still read it after whoever asked has stopped waiting (HTTP_TIMEOUT).
enum OwnedRouteArgs {
    Ad(Box<AdDecisionData>),
    /// The body, and the texts it points into
    Heartbeat { body: Box<HeartbeatBody>, _texts: [Option<Box<str>>; 2] },
}
// SAFETY: the body's pointers are only to `_texts`, which move with it and are never written to
unsafe impl Send for OwnedRouteArgs {}

impl OwnedRouteArgs {
    fn empty_ad() -> Self {
        Self::Ad(Box::new(AdDecisionData::empty()))
    }

    fn heartbeat(application_id: Option<u64>, stream_key: Option<&str>, terminal: bool, executable_path: Option<&str>) -> Self {
        let stream_key: Option<Box<str>> = stream_key.map(Box::from);
        let executable_path: Option<Box<str>> = executable_path.map(Box::from);
        let body = Box::new(HeartbeatBody {
            application_id_tag: u64::from(application_id.is_some()),
            application_id: application_id.unwrap_or(0),
            stream_key: PhxOptString::from_opt(stream_key.as_deref()),
            executable_path: PhxOptString::from_opt(executable_path.as_deref()),
            executable_fingerprint: PhxOptString::none(),
            terminal: u8::from(terminal),
            _pad: [0; 7],
        });
        Self::Heartbeat { body, _texts: [stream_key, executable_path] }
    }

    /// Where the route finds it: the same for as long as this lives, wherever this is moved
    fn address(&self) -> u64 {
        match self {
            Self::Ad(ad) => &raw const **ad as u64,
            Self::Heartbeat { body, .. } => &raw const **body as u64,
        }
    }
}

// Verified `core::panic::Location` layout passed as `arg6` to `Client::spawn` (`0x0c29_25e0`).
#[repr(C)]
pub(super) struct PhxLocation {
    file_ptr: *const u8,
    file_len: usize,
    line: u32,
    col: u32,
}
unsafe impl Sync for PhxLocation {}

const EVI_LOC_FILE: &[u8] = b"evi/quests.rs";
pub(super) static EVI_LOCATION: PhxLocation = PhxLocation {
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

/// As many arguments as a route takes (claim)
const ROUTE_ARGS: usize = 11;

/// Calls one of Phoenix's routes with `args`, a word each (a number that isn't whole by its bits).
/// Phoenix returns the future's two words in rax and rdx. Declared `extern "C"`, a function returning
/// both would get a place for them as its first argument and every other argument one further on.
unsafe fn call_route<const N: usize>(route: usize, args: [u64; N]) -> PhxBoxFuture {
    let mut all = [0u64; ROUTE_ARGS];
    all[..N].copy_from_slice(&args);
    let mut future = PhxBoxFuture { ptr: std::ptr::null_mut(), vtable: std::ptr::null() };
    route_entry(route, &all, &mut future);
    future
}

/// As `call_route`, for a function that returns two numbers that way
pub(super) unsafe fn two_words<const N: usize>(function: usize, args: [u64; N]) -> [u64; 2] {
    let words = call_route(function, args);
    [words.ptr as u64, words.vtable as u64]
}

/// The first four arguments go in rcx, rdx, r8 (and xmm2, where a route takes a number that isn't
/// whole) and r9, the others on the stack after the 32 bytes that are the function's own.
#[unsafe(naked)]
unsafe extern "C" fn route_entry(_route: usize, _args: *const [u64; ROUTE_ARGS], _future: *mut PhxBoxFuture) {
    std::arch::naked_asm!(
        ".seh_proc {me}",
        "push rbx",
        ".seh_pushreg rbx",
        "sub rsp, 96",
        ".seh_stackalloc 96",
        ".seh_endprologue",
        "mov rbx, r8",
        "mov rax, rcx",
        "mov r10, rdx",
        "movups xmm0, [r10 + 32]",
        "movups [rsp + 32], xmm0",
        "movups xmm0, [r10 + 48]",
        "movups [rsp + 48], xmm0",
        "movups xmm0, [r10 + 64]",
        "movups [rsp + 64], xmm0",
        "mov rcx, [r10 + 80]",
        "mov [rsp + 80], rcx",
        "mov rcx, [r10]",
        "mov rdx, [r10 + 8]",
        "mov r8, [r10 + 16]",
        "movsd xmm2, [r10 + 16]",
        "mov r9, [r10 + 24]",
        "call rax",
        "mov [rbx], rax",
        "mov [rbx + 8], rdx",
        "add rsp, 96",
        "pop rbx",
        "ret",
        ".seh_endproc",
        me = sym route_entry,
    )
}

#[repr(C)]
struct TaskFutVtable {
    drop_in_place: Option<unsafe extern "C" fn(*mut u8)>,
    size: usize,
    align: usize,
    poll: unsafe extern "C" fn(*mut u8, *mut u8) -> u8, // 0 = Ready(()), 1 = Pending
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RoutePollLayout {
    /// `enroll` (`0xd666f1a`) & `heartbeat` (`0xd667bb9`): `-1` Pending, `0|1` Ok, `2` Err @ `+0x08`.
    EnrollOrHeartbeat,
    /// `claim_reward` (`0xd667f1a`) & `video_progress` (`0xd669059`): `-2` Pending, `-1` Ok, else Err @ `+0x00`.
    ClaimOrVideo,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct QuestOpError {
    pub(crate) status: Option<u16>,
    pub(crate) code: Option<u64>,
    pub(crate) retry_after_ms: Option<u64>,
    pub(crate) message: String,
}

impl QuestOpError {
    fn unavailable(msg: &str) -> Self {
        Self { status: None, code: None, retry_after_ms: None, message: msg.to_string() }
    }
}

/// Phoenix's client, kept as Phoenix's own requests keep it: the future uses the client's
/// `HttpClient` until it's done. If Phoenix has let go of it by then, it's left where it is, as only
/// Phoenix can free it.
pub(super) struct KeptClient(*const AtomicUsize);
unsafe impl Send for KeptClient {}

impl KeptClient {
    /// `arc_inner`: a client that's pinned right now
    pub(super) unsafe fn new(arc_inner: usize) -> Self {
        let strong = arc_inner as *const AtomicUsize;
        (*strong).fetch_add(1, Ordering::Relaxed);
        Self(strong)
    }
}

impl Drop for KeptClient {
    fn drop(&mut self) {
        unsafe { (*self.0).fetch_sub(1, Ordering::Release) };
    }
}

struct QuestOpFuture {
    inner: Option<PhxBoxFuture>,
    /// What `inner` may still read: `drop` below lets go of `inner` before any field goes
    _args: Option<OwnedRouteArgs>,
    _client: KeptClient,
    layout: RoutePollLayout,
    tx: Option<SyncSender<Result<(), QuestOpError>>>,
}

impl Drop for QuestOpFuture {
    fn drop(&mut self) {
        if let Some(mut inner) = self.inner.take() {
            unsafe {
                let drop_fn: unsafe extern "C" fn(*mut PhxBoxFuture) =
                    transmute(at(BOX_FUTURE_DROP_FN));
                drop_fn(&mut inner);
            }
        }
        if let Some(tx) = self.tx.take() {
            let _ = tx.try_send(Err(QuestOpError::unavailable("native quest request cancelled")));
        }
    }
}

unsafe fn parse_http_error(err_ptr: *const u8) -> QuestOpError {
    if !crate::frame::readable(err_ptr as usize, 0x78) {
        return QuestOpError::unavailable("native quest HTTP request failed");
    }
    let tag = std::ptr::read_unaligned(err_ptr as *const u64);
    match tag {
        // RateLimited (HTTP 429): Discord's code at +0x10 if +0x08 is 1 (else that's not written),
        // optional message PhxOptString at +0x18, how many seconds to wait (f64) at +0x30.
        7 => {
            let has_code = std::ptr::read_unaligned(err_ptr.add(0x08) as *const u64) == 1;
            let code = has_code.then(|| std::ptr::read_unaligned(err_ptr.add(0x10) as *const u64)).filter(|c| *c != 0);
            let retry_after_ms = super::rest::wait_ms(std::ptr::read_unaligned(err_ptr.add(0x30) as *const f64));
            let message = read_opt_phx_string(err_ptr.add(0x18) as usize)
                .unwrap_or_else(|| "rate limited".into());
            QuestOpError { status: Some(429), code, retry_after_ms, message }
        }
        // HTTP Status Error, told by every tag below 2 and by 3: 0 has no code of Discord's, else it's
        // at +0x08. Message PhxString at +0x10, status u16 at +0x70.
        0 | 1 | 3 => {
            let code = if tag == 0 { 0 } else { std::ptr::read_unaligned(err_ptr.add(0x08) as *const u64) };
            let status = std::ptr::read_unaligned(err_ptr.add(0x70) as *const u16);
            let message = read_phx_string(err_ptr.add(0x10) as usize)
                .unwrap_or_else(|| format!("HTTP {status}"));
            QuestOpError {
                status: (status != 0).then_some(status),
                code: (code != 0).then_some(code),
                retry_after_ms: None,
                message,
            }
        }
        _ => QuestOpError::unavailable("native quest HTTP request failed"),
    }
}

unsafe extern "C" fn quest_op_drop_in_place(ptr: *mut u8) {
    if !ptr.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            drop(Box::from_raw(ptr as *mut QuestOpFuture));
        }));
    }
}

unsafe extern "C" fn quest_op_poll(ptr: *mut u8, cx: *mut u8) -> u8 {
    let res = catch_unwind(AssertUnwindSafe(|| {
        let fut = &mut *(ptr as *mut QuestOpFuture);
        let Some(inner) = fut.inner else {
            return 0u8;
        };
        let mut out = [0u8; 0xc0];
        let vtable = &*inner.vtable;
        (vtable.poll)(out.as_mut_ptr(), inner.ptr, cx);
        let tag = std::ptr::read_unaligned(out.as_ptr() as *const i64);
        let outcome = match fut.layout {
            RoutePollLayout::EnrollOrHeartbeat => {
                if tag == -1 {
                    return 1u8; // Poll::Pending
                }
                if tag == 2 {
                    Err(parse_http_error(out.as_ptr().add(0x08)))
                } else {
                    Ok(())
                }
            }
            RoutePollLayout::ClaimOrVideo => {
                if tag == -2 {
                    return 1u8; // Poll::Pending
                }
                if tag == -1 {
                    Ok(())
                } else {
                    Err(parse_http_error(out.as_ptr()))
                }
            }
        };
        if let Some(mut done) = fut.inner.take() {
            let drop_fn: unsafe extern "C" fn(*mut PhxBoxFuture) =
                transmute(at(BOX_FUTURE_DROP_FN));
            drop_fn(&mut done);
        }
        if let Some(tx) = fut.tx.take() {
            let _ = tx.try_send(outcome);
        }
        0u8 // Poll::Ready(())
    }));
    res.unwrap_or(0u8)
}

// `size: 0` guarantees Tokio's `Box::drop` skips Phoenix's `__rust_dealloc` (`0x6990220`) and
// delegates all deallocation exclusively to `quest_op_drop_in_place` (Rust's allocator).
static QUEST_OP_VTABLE: TaskFutVtable = TaskFutVtable {
    drop_in_place: Some(quest_op_drop_in_place),
    size: 0,
    align: std::mem::align_of::<QuestOpFuture>(),
    poll: quest_op_poll,
};

type ClientSpawnFn = unsafe extern "C" fn(
    *const *const u8,
    u64,
    *mut u8,
    *const TaskFutVtable,
    u64,
    *const PhxLocation,
) -> *mut u8;

/// Runs the route `build` calls, given the `HttpClient` and the address of `args` (0 without any),
/// which are kept until Phoenix is done with the future
fn spawn_route(
    layout: RoutePollLayout,
    args: Option<OwnedRouteArgs>,
    build: impl FnOnce(*const u8, u64) -> PhxBoxFuture,
) -> Result<(), QuestOpError> {
    let http_off = match FIELDS.get() {
        Some(&(_, http)) if !cfg!(test) && available() => http,
        _ => return Err(QuestOpError::unavailable("native quest ops unavailable")),
    };
    let (tx, rx) = mpsc::sync_channel::<Result<(), QuestOpError>>(1);
    let spawned = super::history_ops::with_pinned_client(|client| unsafe {
        let arc_inner = client.read() as usize;
        if arc_inner == 0 || !crate::frame::readable(arc_inner + http_off, 8) {
            return false;
        }
        let http = (arc_inner + http_off) as *const u8;
        let inner = build(http, args.as_ref().map_or(0, OwnedRouteArgs::address));
        if inner.ptr.is_null() || inner.vtable.is_null() {
            return false;
        }
        let wrapper = Box::new(QuestOpFuture {
            inner: Some(inner),
            _args: args,
            _client: KeptClient::new(arc_inner),
            layout,
            tx: Some(tx),
        });
        let raw = Box::into_raw(wrapper) as *mut u8;
        let spawn: ClientSpawnFn = transmute(at(CLIENT_SPAWN_FN));
        let _task = spawn(client, 0, raw, &QUEST_OP_VTABLE, 0, &EVI_LOCATION);
        true
    })
    .unwrap_or(false);
    if !spawned {
        return Err(QuestOpError::unavailable("no active Phoenix client observed for confirmed account"));
    }
    match rx.recv_timeout(HTTP_TIMEOUT) {
        Ok(res) => res,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            Err(QuestOpError::unavailable("native quest request timed out"))
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            Err(QuestOpError::unavailable("native quest request channel closed"))
        }
    }
}

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire) && super::history_ops::available()
}

pub(super) fn group() -> Group {
    Group {
        name: "native_quests",
        active: &READY,
        layout: Layout { moves: &[&[0x0c84_5b92], &[0x0c84_5bb1], &[0x0c84_5bbe]], leads: &[(HEARTBEAT_ROUTE_CALL, HEARTBEAT_ROUTE_FN)], values: &[CLIENT_HTTP, CACHE_QUESTS], ..Default::default() },
        uses: &[REFRESH_QUESTS_FN, CLIENT_SPAWN_FN, BOX_FUTURE_DROP_FN, ENROLL_ROUTE_FN, CLAIM_REWARD_ROUTE_FN, HEARTBEAT_ROUTE_FN, VIDEO_PROGRESS_ROUTE_FN],
        sites: vec![],
        hook: Some(ready),
        data: &[],
        evidence: &[
            // `state_access::self_user_id`: whose client it is, read at the offsets it uses (history_ops.rs)
            (0x0c84_5b8f, &[0x48, 0x8b, 0x02, 0x48, 0x8b, 0x90, 0xe8, 0x07, 0x00, 0x00, 0x48, 0x83, 0xc2, 0x10]),
            (0x0c84_5bb1, &[0x4c, 0x8b, 0xb9, 0x80, 0x38, 0x00, 0x00, 0x49, 0x83, 0xff, 0x02, 0x74, 0x07, 0x4c, 0x8b, 0xb1, 0xa8, 0x38, 0x00, 0x00]),
            // `ops_quests` force-refresh (`extern "C" fn(&Client)`)
            (
                REFRESH_QUESTS_FN,
                &[
                    0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x48, 0x89, 0xce, 0x48, 0x8d, 0x15, 0xb6,
                    0xc7, 0x9d, 0x0f, 0xe8, 0xd1, 0x50, 0xfa, 0xff, 0x48, 0x89, 0xc7,
                ],
            ),
            // `Quests::get` layout anchor (`+0x20 len`, `+0x18 ptr`, stride `0x428`, id `+0x418`)
            (
                QUESTS_GET_FN,
                &[
                    0x4c, 0x8b, 0x41, 0x20, 0x4d, 0x85, 0xc0, 0x74, 0x2f, 0x48, 0x8b, 0x41, 0x18,
                    0x49, 0x69, 0xc8, 0x28, 0x04, 0x00, 0x00,
                ],
            ),
            // `Client::spawn` (`0x0c29_25e0`)
            (
                CLIENT_SPAWN_FN,
                &[
                    0x55, 0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x38, 0x01,
                    0x00, 0x00, 0x48, 0x8d, 0xac, 0x24, 0x80, 0x00, 0x00, 0x00, 0x48,
                ],
            ),
            // `Box<dyn Future>::drop` (`0x0000_4a90`)
            (
                BOX_FUTURE_DROP_FN,
                &[
                    0x55, 0x56, 0x48, 0x83, 0xec, 0x38, 0x48, 0x8d, 0x6c, 0x24, 0x30, 0x48, 0xc7,
                    0x45, 0x00, 0xfe, 0xff, 0xff, 0xff, 0x48, 0x89, 0xce, 0x48, 0x8b,
                ],
            ),
            // `POST /quests/{id}/enroll` (`0x0d66_6f1a`)
            (
                ENROLL_ROUTE_FN,
                &[
                    0x55, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x80, 0x04, 0x00, 0x00,
                    0x48, 0x8d, 0xac, 0x24, 0x80, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x85,
                ],
            ),
            // `POST /quests/{id}/claim-reward` (`0x0d66_7f1a`)
            (
                CLAIM_REWARD_ROUTE_FN,
                &[
                    0x55, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x80, 0x04, 0x00, 0x00,
                    0x48, 0x8d, 0xac, 0x24, 0x80, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x85,
                ],
            ),
            // `POST /quests/{id}/heartbeat` (`0x0d66_7bb9`)
            (
                HEARTBEAT_ROUTE_FN,
                &[
                    0x55, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0xe8, 0x03, 0x00, 0x00, 0x48, 0x8d,
                    0xac, 0x24, 0x80, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x85, 0x60, 0x03,
                ],
            ),
            // Its caller: where the client's `HttpClient` is, `mov r8, rbx` (the body), the call
            (CLIENT_HTTP, &[0xb9, 0xe0, 0x07, 0x00, 0x00, 0x48, 0x03, 0x08, 0x49, 0x89, 0xd8, 0xe8, 0x89, 0x06, 0xaa, 0xfc]),
            // Looking up a quest in the cache, up to the call of `Quests::get`
            (CACHE_QUESTS, &[0xb9, 0x20, 0x31, 0x00, 0x00, 0x48, 0x03, 0x0b, 0x48, 0x8b, 0x17]),
            // `POST /quests/{id}/video-progress` (`0x0d66_9059`)
            (
                VIDEO_PROGRESS_ROUTE_FN,
                &[
                    0x55, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0xa8, 0x04, 0x00, 0x00, 0x48, 0x8d,
                    0xac, 0x24, 0x80, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x85, 0x20, 0x04,
                ],
            ),
            // `HeartbeatBody` serde serializer layout anchor (`0x0d55_4728`)
            (
                HEARTBEAT_SER_FN,
                &[
                    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48,
                    0x81, 0xec, 0xf8, 0x00, 0x00, 0x00, 0x48, 0x8d, 0xac, 0x24, 0x80,
                ],
            ),
            // `AdDecisionData` serde serializer layout anchor (`0x0d54_61ad`)
            (
                AD_DECISION_SER_FN,
                &[
                    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48,
                    0x81, 0xec, 0x18, 0x01, 0x00, 0x00, 0x48, 0x8d, 0xac, 0x24, 0x80,
                ],
            ),
            // `HttpError` matcher layout anchor (`0x0f00_b0f0`)
            (
                HTTP_ERR_MATCH_FN,
                &[
                    0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x58, 0x0f, 0x29, 0x74, 0x24,
                    0x40, 0x48, 0x89, 0xce, 0x48, 0x8b, 0x3a, 0x48, 0x89, 0xf9, 0x48,
                ],
            ),
            // A 429 in there: `movups xmm6, [rdx+8]`, `cmp [rdx+0x18], -1`
            (RATE_LIMIT_READ, &[0x0f, 0x10, 0x72, 0x08, 0x48, 0x83, 0x7a, 0x18, 0xff]),
            // and where it's made: `movsd [r14+0x30], xmm6`
            (RATE_LIMIT_WAIT, &[0xf2, 0x41, 0x0f, 0x11, 0x76, 0x30]),
            // `TaskConfig::get` (`+0x10 len`, `+0x08 ptr`, stride `0x290`)
            (
                TASKS_GET_FN,
                &[
                    0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x28, 0x48, 0x8b, 0x41, 0x10,
                    0x48, 0x85, 0xc0, 0x74, 0x3a, 0x4c, 0x89,
                ],
            ),
            // `Progress::get` (`+0x10 len`, `+0x08 ptr`, stride `0x98`)
            (
                PROGRESS_GET_FN,
                &[
                    0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x28, 0x48, 0x8b, 0x41, 0x10,
                    0x48, 0x85, 0xc0, 0x74, 0x3a, 0x4c, 0x89,
                ],
            ),
            // `Quest` messages/rewards resolver (`+0xf8/+0x110/+0x2b0/+0x10a`)
            (
                QUEST_MSG_FN,
                &[
                    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48,
                    0x81, 0xec, 0xe8, 0x00, 0x00, 0x00, 0x48,
                ],
            ),
            // `Quest` progress calculation (`+0xa0 stream_progress`, `+0x278 tasks`, `+0x288 target f64`)
            (
                QUEST_PROGRESS_FN,
                &[
                    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48,
                    0x81, 0xec, 0x88, 0x01, 0x00, 0x00, 0x48,
                ],
            ),
        ],
    }
}

/// Triggers Phoenix's native `GET /quests/@me` refresh on the confirmed account's pinned `Client`.
pub(crate) fn refresh_quests() -> bool {
    if cfg!(test) || !available() {
        return false;
    }
    super::history_ops::with_pinned_client(|client| unsafe {
        let refresh: unsafe extern "C" fn(*const *const u8) = transmute(at(REFRESH_QUESTS_FN));
        refresh(client);
        true
    })
    .unwrap_or(false)
}

/// Enrolls in `quest_id` via `POST /quests/{id}/enroll` and triggers a native refresh on success.
pub(crate) fn enroll_quest(quest_id: u64, location: Option<u16>) -> Result<(), QuestOpError> {
    if quest_id == 0 {
        return Err(QuestOpError::unavailable("invalid quest id"));
    }
    let loc = location.unwrap_or(DEFAULT_QUEST_LOCATION);
    let res = spawn_route(RoutePollLayout::EnrollOrHeartbeat, Some(OwnedRouteArgs::empty_ad()), |http, ad| unsafe {
        // (http, quest id, location twice, ad, two texts that aren't there)
        call_route(at(ENROLL_ROUTE_FN), [http as u64, quest_id, loc.into(), loc.into(), ad, 0, 0, 0, 0])
    });
    if res.is_ok() {
        let _ = refresh_quests();
    }
    res
}

/// Claims `quest_id`'s reward via `POST /quests/{id}/claim-reward` and triggers a native refresh on success.
pub(crate) fn claim_quest_reward(
    quest_id: u64,
    platform: Option<u8>,
    location: Option<u16>,
) -> Result<(), QuestOpError> {
    if quest_id == 0 {
        return Err(QuestOpError::unavailable("invalid quest id"));
    }
    let plat = platform.unwrap_or(DEFAULT_CLAIM_PLATFORM);
    let loc = location.unwrap_or(DEFAULT_QUEST_LOCATION);
    let res = spawn_route(RoutePollLayout::ClaimOrVideo, Some(OwnedRouteArgs::empty_ad()), |http, ad| unsafe {
        // (http, quest id, platform twice, location twice, ad, two texts that aren't there)
        call_route(at(CLAIM_REWARD_ROUTE_FN), [http as u64, quest_id, plat.into(), plat.into(), loc.into(), loc.into(), ad, 0, 0, 0, 0])
    });
    if res.is_ok() {
        let _ = refresh_quests();
    }
    res
}

/// Reports video playback progress via `POST /quests/{id}/video-progress` (`0x0d66_9059`).
pub(crate) fn video_progress_quest(quest_id: u64, timestamp_secs: f64) -> Result<(), QuestOpError> {
    if quest_id == 0 || !timestamp_secs.is_finite() || !(0.0..=86_400.0).contains(&timestamp_secs) {
        return Err(QuestOpError::unavailable("invalid quest video progress arguments"));
    }
    spawn_route(RoutePollLayout::ClaimOrVideo, None, |http, _| unsafe {
        call_route(at(VIDEO_PROGRESS_ROUTE_FN), [http as u64, quest_id, timestamp_secs.to_bits()])
    })
}

/// Sends a quest heartbeat via `POST /quests/{id}/heartbeat` (`0x0d66_7bb9`).
pub(crate) fn heartbeat_quest(
    quest_id: u64,
    application_id: Option<u64>,
    stream_key: Option<&str>,
    terminal: bool,
    executable_path: Option<&str>,
) -> Result<(), QuestOpError> {
    if quest_id == 0 {
        return Err(QuestOpError::unavailable("invalid quest id"));
    }
    let args = OwnedRouteArgs::heartbeat(application_id, stream_key, terminal, executable_path);
    spawn_route(RoutePollLayout::EnrollOrHeartbeat, Some(args), |http, body| unsafe {
        call_route(at(HEARTBEAT_ROUTE_FN), [http as u64, quest_id, body])
    })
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

fn f64_to_secs(v: f64) -> u64 {
    if v.is_finite() && v > 0.0 {
        v.min(86_400_000.0).round() as u64
    } else {
        0
    }
}

unsafe fn read_progress_map(quest_addr: usize) -> Vec<(String, u64)> {
    let ptr = std::ptr::read_unaligned((quest_addr + QUEST_PROGRESS_VEC_PTR_OFF) as *const usize);
    let len = std::ptr::read_unaligned((quest_addr + QUEST_PROGRESS_VEC_LEN_OFF) as *const usize);
    if len == 0 || ptr == 0 || !ptr.is_multiple_of(8) {
        return Vec::new();
    }
    let count = len.min(MAX_QUEST_TASKS);
    let Some(total) = count.checked_mul(PROGRESS_STRIDE) else {
        return Vec::new();
    };
    if !crate::frame::readable(ptr, total) {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let entry = ptr + i * PROGRESS_STRIDE;
        if let Some(name) = read_phx_string(entry) {
            let val = f64_to_secs(std::ptr::read_unaligned((entry + PROGRESS_VALUE_OFF) as *const f64));
            out.push((name, val));
        }
    }
    out
}

unsafe fn read_quest_tasks(
    quest_addr: usize,
    progress: &[(String, u64)],
) -> (Vec<QuestTaskSummary>, Option<u64>) {
    let ptr = std::ptr::read_unaligned((quest_addr + QUEST_TASKS_VEC_PTR_OFF) as *const usize);
    let len = std::ptr::read_unaligned((quest_addr + QUEST_TASKS_VEC_LEN_OFF) as *const usize);
    if len == 0 || ptr == 0 || !ptr.is_multiple_of(8) {
        return (Vec::new(), None);
    }
    let count = len.min(MAX_QUEST_TASKS);
    let Some(total) = count.checked_mul(TASK_STRIDE) else {
        return (Vec::new(), None);
    };
    if !crate::frame::readable(ptr, total) {
        return (Vec::new(), None);
    }
    let mut tasks = Vec::with_capacity(count);
    let mut app_id = None;
    for i in 0..count {
        let entry = ptr + i * TASK_STRIDE;
        let Some(event_name) = read_phx_string(entry) else {
            continue;
        };
        let target_seconds = f64_to_secs(std::ptr::read_unaligned((entry + TASK_TARGET_OFF) as *const f64));
        let progress_seconds = progress
            .iter()
            .find(|(k, _)| k == &event_name)
            .map_or(0, |(_, v)| *v);
        if app_id.is_none() {
            let apps_ptr = std::ptr::read_unaligned((entry + TASK_APPS_PTR_OFF) as *const usize);
            let apps_len = std::ptr::read_unaligned((entry + TASK_APPS_LEN_OFF) as *const usize);
            if apps_len > 0 && apps_ptr != 0 && apps_ptr.is_multiple_of(8) && crate::frame::readable(apps_ptr, 8) {
                let first = std::ptr::read_unaligned(apps_ptr as *const u64);
                if first != 0 {
                    app_id = Some(first);
                }
            }
        }
        tasks.push(QuestTaskSummary {
            event_name,
            target_seconds,
            progress_seconds,
            completed_at: None,
        });
    }
    (tasks, app_id)
}

unsafe fn read_quest_rewards(quest_addr: usize) -> Vec<QuestRewardSummary> {
    let ptr = std::ptr::read_unaligned((quest_addr + QUEST_REWARDS_VEC_PTR_OFF) as *const usize);
    let len = std::ptr::read_unaligned((quest_addr + QUEST_REWARDS_VEC_LEN_OFF) as *const usize);
    if len == 0 || ptr == 0 || !ptr.is_multiple_of(8) {
        return Vec::new();
    }
    let count = len.min(MAX_QUEST_REWARDS);
    let Some(total) = count.checked_mul(REWARD_STRIDE) else {
        return Vec::new();
    };
    if !crate::frame::readable(ptr, total) {
        return Vec::new();
    }
    let mut rewards = Vec::with_capacity(count);
    for i in 0..count {
        let entry = ptr + i * REWARD_STRIDE;
        let kind = std::ptr::read_unaligned((entry + REWARD_KIND_OFF) as *const u8);
        let orb_quantity = if kind == REWARD_KIND_ORBS {
            let tag = std::ptr::read_unaligned((entry + REWARD_ORB_TAG_OFF) as *const u32);
            (tag == 1).then(|| std::ptr::read_unaligned((entry + REWARD_ORB_QTY_OFF) as *const u64))
        } else {
            None
        };
        let name = read_phx_string(entry + REWARD_NAME_OFF).unwrap_or_default();
        let name_with_article = read_opt_phx_string(entry + REWARD_NAME_WITH_ARTICLE_OFF);
        rewards.push(QuestRewardSummary { kind, orb_quantity, name, name_with_article });
    }
    rewards
}

unsafe fn parse_quest_entry(quest_addr: usize) -> Option<QuestSummary> {
    let id = std::ptr::read_unaligned((quest_addr + QUEST_ID_OFF) as *const u64);
    if id == 0 {
        return None;
    }
    let has_status = std::ptr::read_unaligned((quest_addr + QUEST_STATUS_TAG_OFF) as *const u32) != 2;
    let enrolled_at = has_status.then(|| read_opt_phx_string(quest_addr + QUEST_ENROLLED_AT_OFF)).flatten();
    let completed_at = has_status.then(|| read_opt_phx_string(quest_addr + QUEST_COMPLETED_AT_OFF)).flatten();
    let claimed_at = has_status.then(|| read_opt_phx_string(quest_addr + QUEST_CLAIMED_AT_OFF)).flatten();
    let stream_progress_seconds = if has_status {
        f64_to_secs(std::ptr::read_unaligned((quest_addr + QUEST_STREAM_PROGRESS_OFF) as *const f64))
    } else {
        0
    };
    let progress_map = if has_status { read_progress_map(quest_addr) } else { Vec::new() };
    let (tasks, application_id) = read_quest_tasks(quest_addr, &progress_map);
    let rewards = read_quest_rewards(quest_addr);
    let starts_at = read_phx_string(quest_addr + QUEST_STARTS_AT_OFF)
        .and_then(|s| crate::stores::parse_iso_secs(&s));
    let expires_at = read_phx_string(quest_addr + QUEST_EXPIRES_AT_OFF);
    let game_title = read_phx_string(quest_addr + QUEST_GAME_TITLE_OFF);
    let name = read_phx_string(quest_addr + QUEST_NAME_OFF)
        .or_else(|| game_title.clone())
        .unwrap_or_default();
    let task_name = tasks.first().map(|t| t.event_name.clone());
    let target_seconds = tasks.first().map_or(0, |t| t.target_seconds);
    let progress_seconds = tasks
        .first()
        .map_or(0, |t| t.progress_seconds)
        .max(stream_progress_seconds);
    let join_operator = match std::ptr::read_unaligned((quest_addr + QUEST_JOIN_OP_OFF) as *const u8) {
        0 => Some("and".into()),
        1 => Some("or".into()),
        _ => None,
    };
    Some(QuestSummary {
        id: id.to_string(),
        name,
        application_id,
        application_name: game_title,
        task_name,
        target_seconds,
        progress_seconds,
        starts_at,
        enrolled_at,
        completed_at,
        claimed_at,
        expires_at,
        tasks,
        rewards,
        stream_progress_seconds,
        excluded: false,
        join_operator,
        cta_link: None,
    })
}

unsafe fn read_quests_locked(lock_ptr: usize) -> Option<Vec<QuestSummary>> {
    let quests_base = lock_ptr.checked_add(FIELDS.get()?.0)?;
    if !crate::frame::readable(quests_base, QUESTS_VEC_LEN_OFF + 8) {
        return None;
    }
    let ptr = ((quests_base + QUESTS_VEC_PTR_OFF) as *const usize).read();
    let len = ((quests_base + QUESTS_VEC_LEN_OFF) as *const usize).read();
    if len == 0 {
        return Some(Vec::new());
    }
    let count = len.min(MAX_LIVE_QUESTS);
    let total_bytes = count.checked_mul(QUEST_STRIDE)?;
    if ptr == 0 || ptr % 8 != 0 || !crate::frame::readable(ptr, total_bytes) {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        if let Some(q) = parse_quest_entry(ptr + i * QUEST_STRIDE) {
            out.push(q);
        }
    }
    Some(out)
}

/// Reads the confirmed account's live in-memory `Quests` store without blocking.
pub(crate) fn read_live_quests() -> Option<Vec<QuestSummary>> {
    if cfg!(test) || !available() {
        return None;
    }
    super::history_ops::with_pinned_client(|client| unsafe {
        let arc_inner = client.read() as usize;
        super::history_ops::try_read_cache(arc_inner, |lock_ptr| {
            read_quests_locked(lock_ptr)
        })
        .flatten()
    })
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    #[test]
    fn every_status_error_keeps_its_status() {
        let mut err = [0u64; 0x10];
        err[0x08 / 8] = 50001;
        err[0x70 / 8] = 403;
        for (tag, code) in [(0, None), (1, Some(50001)), (3, Some(50001))] {
            err[0] = tag;
            let e = unsafe { parse_http_error(err.as_ptr().cast()) };
            assert_eq!((e.status, e.code), (Some(403), code), "{tag}");
        }
        err[0] = 4;
        assert_eq!(unsafe { parse_http_error(err.as_ptr().cast()) }.status, None);
    }

    /// Phoenix's error for a 429, as it lays it out
    fn rate_limited(code: Option<u64>, message: Option<&'static str>, wait: f64) -> QuestOpError {
        let mut err = [0u64; 0x10];
        err[0] = 7;
        err[0x08 / 8] = code.is_some().into();
        // Phoenix leaves what was there before when there's no code
        err[0x10 / 8] = code.unwrap_or(0x7ff6_1234_5678);
        err[0x18 / 8] = message.map_or(u64::MAX, |m| m.len() as u64);
        err[0x20 / 8] = message.map_or(0, |m| m.as_ptr() as u64);
        err[0x28 / 8] = message.map_or(0, |m| m.len() as u64);
        err[0x30 / 8] = wait.to_bits();
        unsafe { parse_http_error(err.as_ptr().cast()) }
    }

    #[test]
    fn a_rate_limit_says_how_long_to_wait() {
        let e = rate_limited(None, Some("You are being rate limited."), 1.5);
        assert_eq!((e.status, e.code, e.retry_after_ms), (Some(429), None, Some(1_500)));
        assert_eq!(e.message, "You are being rate limited.");
        let e = rate_limited(Some(20_028), None, 0.0301);
        assert_eq!((e.status, e.code, e.retry_after_ms), (Some(429), Some(20_028), Some(31)));
        assert_eq!(e.message, "rate limited");
        assert_eq!(rate_limited(None, None, 86_400.0).retry_after_ms, Some(86_400_000));
        for no_wait in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.0, -1.0, 86_400.5] {
            let e = rate_limited(Some(20_028), None, no_wait);
            assert_eq!((e.status, e.code, e.retry_after_ms), (Some(429), Some(20_028), None), "{no_wait}");
        }
    }

    #[test]
    fn group_structure_and_offsets() {
        let g = group();
        assert_eq!(g.name, "native_quests");
        assert!(g.sites.is_empty());
        assert_eq!(g.evidence.len(), 21);

        // Exact struct sizes & vtable invariants verified from Phoenix 2.0.101989 disassembly.
        assert_eq!(std::mem::size_of::<HeartbeatBody>(), 0x60);
        assert_eq!(std::mem::size_of::<PhxOptString>(), 0x18);
        assert_eq!(std::mem::size_of::<AdDecisionData>(), 0x100);
        assert_eq!(std::mem::size_of::<PhxBoxFuture>(), 0x10);
        assert_eq!(QUEST_OP_VTABLE.size, 0, "must stay 0 for cross-allocator safety");

        assert!(!available());
        assert!(!refresh_quests());
        assert!(enroll_quest(0, None).is_err());
        assert!(enroll_quest(123, Some(11)).is_err());
        assert!(claim_quest_reward(0, None, None).is_err());
        assert!(claim_quest_reward(123, Some(0), Some(11)).is_err());
        assert!(video_progress_quest(0, 10.0).is_err());
        assert!(video_progress_quest(123, -1.0).is_err());
        assert!(video_progress_quest(123, f64::NAN).is_err());
        assert!(heartbeat_quest(0, None, None, false, None).is_err());
        assert!(heartbeat_quest(123, Some(456), None, false, None).is_err());
        assert!(read_live_quests().is_none());
    }

    #[test]
    fn only_checked_builds_have_quests() {
        assert_eq!(fields(BUILD), Some((0x3120, 0x7e0)));
        assert_eq!(fields(0xfcb9_1b92_87e7_3fd6), Some((0x1c20, 0x848)));
        assert_eq!(fields(0), None);
        // The process running the tests isn't Phoenix
        assert!(unsafe { ready(&Image::current().unwrap()) }.is_err());
        assert!(FIELDS.get().is_none());
        // Checked, but its code says otherwise
        assert_eq!(agreed(BUILD, (0x3120, 0x7e0)), Ok((0x3120, 0x7e0)));
        assert!(agreed(BUILD, (0x3120, 0x848)).is_err());
        assert!(agreed(BUILD, (0x1c20, 0x7e0)).is_err());
        assert!(agreed(0, (0x3120, 0x7e0)).is_err());
    }

    /// What `like_a_route` was called with: rcx, rdx, r8, r9, xmm2, then seven words from the stack
    static SEEN: [AtomicU64; 12] = [const { AtomicU64::new(0) }; 12];

    /// Takes its arguments and returns two words where Phoenix's routes do
    #[unsafe(naked)]
    unsafe extern "C" fn like_a_route() {
        std::arch::naked_asm!(
            "lea rax, [rip + {seen}]",
            "mov [rax], rcx",
            "mov [rax + 8], rdx",
            "mov [rax + 16], r8",
            "mov [rax + 24], r9",
            "movsd [rax + 32], xmm2",
            "movups xmm0, [rsp + 40]",
            "movups [rax + 40], xmm0",
            "movups xmm0, [rsp + 56]",
            "movups [rax + 56], xmm0",
            "movups xmm0, [rsp + 72]",
            "movups [rax + 72], xmm0",
            "mov rcx, [rsp + 88]",
            "mov [rax + 88], rcx",
            "mov eax, 0x1110",
            "mov edx, 0x2220",
            "ret",
            seen = sym SEEN,
        )
    }

    #[test]
    fn routes_get_their_arguments_where_phoenix_reads_them() {
        let route = like_a_route as *const () as usize;
        let seen = || SEEN.each_ref().map(|s| s.load(Ordering::Relaxed));
        unsafe {
            let f = call_route(route, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
            assert_eq!((f.ptr as usize, f.vtable as usize), (0x1110, 0x2220));
            assert_eq!(seen(), [1, 2, 3, 4, 3, 5, 6, 7, 8, 9, 10, 11]);

            let f = call_route(route, [21, 22, 12.5f64.to_bits()]);
            assert_eq!((f.ptr as usize, f.vtable as usize), (0x1110, 0x2220));
            assert_eq!(seen(), [21, 22, 12.5f64.to_bits(), 0, 12.5f64.to_bits(), 0, 0, 0, 0, 0, 0, 0]);

            // Why they aren't called as `extern "C"` functions returning the future: rcx has where Rust
            // wants it, and the client and the quest id are in the registers after theirs
            let direct: unsafe extern "C" fn(u64, u64, u64) -> std::mem::MaybeUninit<PhxBoxFuture> = transmute(route);
            let _ = direct(31, 32, 33);
            assert_ne!(seen()[0], 31);
            assert_eq!(seen()[1..4], [31, 32, 33]);
        }
    }

    #[test]
    fn a_request_keeps_its_client() {
        let strong = AtomicUsize::new(2);
        let kept = unsafe { KeptClient::new(&strong as *const AtomicUsize as usize) };
        assert_eq!(strong.load(Ordering::Relaxed), 3);
        drop(kept);
        assert_eq!(strong.load(Ordering::Relaxed), 2);
    }

    /// A request whose caller stopped waiting: what its route was given stays where it was, whole,
    /// until Phoenix drops the future
    #[test]
    fn a_request_keeps_what_its_route_reads() {
        let strong = AtomicUsize::new(1);
        // As spawn_route does it: the address is taken first, then the arguments go into the future
        let start = |args: OwnedRouteArgs| {
            let (tx, rx) = mpsc::sync_channel(1);
            let address = args.address();
            let raw = Box::into_raw(Box::new(QuestOpFuture {
                inner: None,
                _args: Some(args),
                _client: unsafe { KeptClient::new(&strong as *const AtomicUsize as usize) },
                layout: RoutePollLayout::EnrollOrHeartbeat,
                tx: Some(tx),
            }));
            let future = unsafe { &*raw };
            assert_eq!(future._args.as_ref().map(OwnedRouteArgs::address), Some(address));
            (raw, address, rx)
        };
        let text = |s: &PhxOptString| unsafe { std::str::from_utf8(std::slice::from_raw_parts(s.ptr, s.len)).unwrap().to_owned() };

        let (heartbeat, body, body_rx) = {
            // The caller's own texts are gone after this
            let (key, path) = (String::from("call:1:2"), String::from("C:/Games/game.exe"));
            start(OwnedRouteArgs::heartbeat(Some(456), Some(&key), true, Some(&path)))
        };
        let (enroll, ad, ad_rx) = start(OwnedRouteArgs::empty_ad());
        assert!(matches!(body_rx.recv_timeout(Duration::ZERO), Err(mpsc::RecvTimeoutError::Timeout)));
        assert_eq!(strong.load(Ordering::Relaxed), 3);

        unsafe {
            let body = &*(body as *const HeartbeatBody);
            assert_eq!((body.application_id_tag, body.application_id, body.terminal), (1, 456, 1));
            assert_eq!((text(&body.stream_key), text(&body.executable_path)), ("call:1:2".to_owned(), "C:/Games/game.exe".to_owned()));
            assert_eq!(body.executable_fingerprint.cap, usize::MAX);
            assert_eq!((*(ad as *const AdDecisionData)).0, AdDecisionData::empty().0);

            // Phoenix is done with them: everything goes, once
            let done = QUEST_OP_VTABLE.drop_in_place.unwrap();
            done(heartbeat.cast());
            done(enroll.cast());
        }
        assert_eq!(strong.load(Ordering::Relaxed), 1);
        for rx in [body_rx, ad_rx] {
            assert_eq!(rx.try_recv().unwrap().unwrap_err().message, "native quest request cancelled");
        }
    }

    #[test]
    fn parse_quest_entry_reads_verified_offsets() {
        let enrolled = "2026-12-01T00:00:00Z";
        let starts = "2026-11-30T00:00:00Z";
        let expires = "2026-12-31T23:59:59Z";
        let qname = "Play Test Quest";
        let gtitle = "Cool Game";
        let tname = "PLAY_ON_DESKTOP";
        let rname = "700 Orbs";
        let rart = "700 Discord Orbs";
        let apps: [u64; 1] = [1_234_567_890];

        let mut progress_buf = vec![0u8; PROGRESS_STRIDE];
        let mut task_buf = vec![0u8; TASK_STRIDE];
        let mut reward_buf = vec![0u8; REWARD_STRIDE];
        let mut buf = vec![0u8; QUEST_STRIDE];
        let base = buf.as_mut_ptr() as usize;
        let pbase = progress_buf.as_mut_ptr() as usize;
        let tbase = task_buf.as_mut_ptr() as usize;
        let rbase = reward_buf.as_mut_ptr() as usize;

        unsafe {
            // TaskProgress entry: key = "PLAY_ON_DESKTOP", value = 120.0
            std::ptr::write_unaligned(
                pbase as *mut PhxString,
                PhxString { cap: tname.len(), ptr: tname.as_ptr(), len: tname.len() },
            );
            std::ptr::write_unaligned((pbase + PROGRESS_VALUE_OFF) as *mut f64, 120.0);

            // Task entry: key = "PLAY_ON_DESKTOP", apps = [1234567890], target = 900.0
            std::ptr::write_unaligned(
                tbase as *mut PhxString,
                PhxString { cap: tname.len(), ptr: tname.as_ptr(), len: tname.len() },
            );
            std::ptr::write_unaligned((tbase + TASK_APPS_PTR_OFF) as *mut usize, apps.as_ptr() as usize);
            std::ptr::write_unaligned((tbase + TASK_APPS_LEN_OFF) as *mut usize, apps.len());
            std::ptr::write_unaligned((tbase + TASK_TARGET_OFF) as *mut f64, 900.0);

            // Reward entry: kind = 3 (Orbs), orb_quantity = Some(700), name/name_with_article
            std::ptr::write_unaligned((rbase + REWARD_ORB_TAG_OFF) as *mut u32, 1);
            std::ptr::write_unaligned((rbase + REWARD_ORB_QTY_OFF) as *mut u64, 700);
            std::ptr::write_unaligned(
                (rbase + REWARD_NAME_OFF) as *mut PhxString,
                PhxString { cap: rname.len(), ptr: rname.as_ptr(), len: rname.len() },
            );
            std::ptr::write_unaligned(
                (rbase + REWARD_NAME_WITH_ARTICLE_OFF) as *mut PhxString,
                PhxString { cap: rart.len(), ptr: rart.as_ptr(), len: rart.len() },
            );
            std::ptr::write_unaligned((rbase + REWARD_KIND_OFF) as *mut u8, REWARD_KIND_ORBS);

            // Quest entry
            std::ptr::write_unaligned((base + QUEST_STATUS_TAG_OFF) as *mut u32, 0);
            std::ptr::write_unaligned((base + QUEST_PROGRESS_VEC_PTR_OFF) as *mut usize, pbase);
            std::ptr::write_unaligned((base + QUEST_PROGRESS_VEC_LEN_OFF) as *mut usize, 1);
            std::ptr::write_unaligned(
                (base + QUEST_ENROLLED_AT_OFF) as *mut PhxString,
                PhxString { cap: enrolled.len(), ptr: enrolled.as_ptr(), len: enrolled.len() },
            );
            std::ptr::write_unaligned(
                (base + QUEST_COMPLETED_AT_OFF) as *mut PhxString,
                PhxString { cap: usize::MAX, ptr: std::ptr::null(), len: 0 },
            );
            std::ptr::write_unaligned(
                (base + QUEST_CLAIMED_AT_OFF) as *mut PhxString,
                PhxString { cap: usize::MAX, ptr: std::ptr::null(), len: 0 },
            );
            std::ptr::write_unaligned((base + QUEST_STREAM_PROGRESS_OFF) as *mut f64, 42.0);
            std::ptr::write_unaligned(
                (base + QUEST_STARTS_AT_OFF) as *mut PhxString,
                PhxString { cap: starts.len(), ptr: starts.as_ptr(), len: starts.len() },
            );
            std::ptr::write_unaligned(
                (base + QUEST_EXPIRES_AT_OFF) as *mut PhxString,
                PhxString { cap: expires.len(), ptr: expires.as_ptr(), len: expires.len() },
            );
            std::ptr::write_unaligned(
                (base + QUEST_NAME_OFF) as *mut PhxString,
                PhxString { cap: qname.len(), ptr: qname.as_ptr(), len: qname.len() },
            );
            std::ptr::write_unaligned(
                (base + QUEST_GAME_TITLE_OFF) as *mut PhxString,
                PhxString { cap: gtitle.len(), ptr: gtitle.as_ptr(), len: gtitle.len() },
            );
            std::ptr::write_unaligned((base + QUEST_TASKS_VEC_PTR_OFF) as *mut usize, tbase);
            std::ptr::write_unaligned((base + QUEST_TASKS_VEC_LEN_OFF) as *mut usize, 1);
            std::ptr::write_unaligned((base + QUEST_JOIN_OP_OFF) as *mut u8, 1);
            std::ptr::write_unaligned((base + QUEST_REWARDS_VEC_PTR_OFF) as *mut usize, rbase);
            std::ptr::write_unaligned((base + QUEST_REWARDS_VEC_LEN_OFF) as *mut usize, 1);
            std::ptr::write_unaligned((base + QUEST_ID_OFF) as *mut u64, 987_654_321);

            let q = parse_quest_entry(base).expect("parsed quest");
            assert_eq!(q.id, "987654321");
            assert_eq!(q.name, qname);
            assert_eq!(q.application_id, Some(1_234_567_890));
            assert_eq!(q.application_name.as_deref(), Some(gtitle));
            assert_eq!(q.task_name.as_deref(), Some(tname));
            assert_eq!(q.target_seconds, 900);
            assert_eq!(q.progress_seconds, 120);
            assert_eq!(q.stream_progress_seconds, 42);
            assert_eq!(q.join_operator.as_deref(), Some("or"));
            assert_eq!(q.enrolled_at.as_deref(), Some(enrolled));
            assert_eq!(q.completed_at, None);
            assert_eq!(q.claimed_at, None);
            assert_eq!(q.expires_at.as_deref(), Some(expires));
            assert!(q.starts_at.is_some());
            assert_eq!(q.tasks.len(), 1);
            assert_eq!(q.tasks[0].event_name, tname);
            assert_eq!(q.tasks[0].target_seconds, 900);
            assert_eq!(q.tasks[0].progress_seconds, 120);
            assert_eq!(q.rewards.len(), 1);
            assert_eq!(q.rewards[0].kind, 3);
            assert_eq!(q.rewards[0].orb_quantity, Some(700));
            assert_eq!(q.rewards[0].name, rname);
            assert_eq!(q.rewards[0].name_with_article.as_deref(), Some(rart));

            std::ptr::write_unaligned((base + QUEST_STATUS_TAG_OFF) as *mut u32, 2);
            let unenrolled = parse_quest_entry(base).expect("parsed unenrolled quest");
            assert_eq!(unenrolled.enrolled_at, None);
            assert_eq!(unenrolled.progress_seconds, 0);
            assert_eq!(unenrolled.stream_progress_seconds, 0);
            assert_eq!(unenrolled.target_seconds, 900);
            assert_eq!(unenrolled.expires_at.as_deref(), Some(expires));
        }
    }
}
