//! Native Phoenix 2.0.101989 Quest REST execution & live in-memory `Quests` store reader.
//!
//! Pure `.text` verification group (0 patched sites) gated on `native_quests` + `native_history_ops`:
//! - `refresh_quests()`: sync `&Client` force-refresh (`0x10bdcf22`, `GET /quests/@me`)
//! - `enroll_quest(...)`: native `POST /quests/{id}/enroll` (`0x0d666f1a`) via `Client::spawn` (`0x0c2925e0`)
//! - `claim_quest_reward(...)`: native `POST /quests/{id}/claim-reward` (`0x0d667f1a`) via `Client::spawn`
//! - `heartbeat_quest(...)`: native `POST /quests/{id}/heartbeat` (`0x0d667bb9`) via `Client::spawn`
//! - `video_progress_quest(...)`: native `POST /quests/{id}/video-progress` (`0x0d669059`) via `Client::spawn`
//! - `read_live_quests()`: non-blocking `CacheLock::try_read` snapshot of `Cache + 0x3120`
//!
//! All HTTP routes run on Phoenix's own `HttpClient` (`ClientInner + 0x7e0`) and Tokio runtime, so
//! zero credentials or tokens are ever read or exposed. Route constructors use Rust's ABI returning
//! `BoxFuture` in `(rax, rdx)` with NO hidden Windows x64 `sret` pointer, so we invoke them through
//! explicit `core::arch::asm!` trampolines. Our spawned future wrapper sets vtable `size = 0` so
//! Tokio's `Box::drop` skips Phoenix's allocator and only invokes our `drop_in_place` (which frees
//! the wrapper via Rust's allocator and drops Phoenix's inner `BoxFuture` via `0x4a90`).
use super::{history_ops::{slot, CLIENT_HTTP}, *};
use crate::gpui_abi::PhxString;
use evi_plugin::extensions::stores::{QuestRewardSummary, QuestSummary, QuestTaskSummary};
use std::{
    mem::transmute,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::mpsc::{self, SyncSender},
    time::Duration,
};

static READY: AtomicBool = AtomicBool::new(false);

// Offsets in 2.0.101989, used as names (sigs.rs finds them in the build that's running).
const REFRESH_QUESTS_FN: usize = 0x10bd_cf22;
const QUEST_HEARTBEAT_FN: usize = 0x10c0_3630;
const VIDEO_PROGRESS_FN: usize = 0x112f_26b9;
const QUESTS_GET_FN: usize = 0x10fd_09e0;

const CLIENT_SPAWN_FN: usize = 0x0c29_25e0;
const BOX_FUTURE_DROP_FN: usize = 0x0000_4a90;
const ENROLL_ROUTE_FN: usize = 0x0d66_6f1a;
const CLAIM_REWARD_ROUTE_FN: usize = 0x0d66_7f1a;
const HEARTBEAT_ROUTE_FN: usize = 0x0d66_7bb9;
const VIDEO_PROGRESS_ROUTE_FN: usize = 0x0d66_9059;
const HEARTBEAT_SER_FN: usize = 0x0d55_4728;
const AD_DECISION_SER_FN: usize = 0x0d54_61ad;
const HTTP_ERR_MATCH_FN: usize = 0x0f00_b0f0;


// Verified `Cache` + `Quests` + `Quest` (`0x428` bytes) offsets.
static CACHE_QUESTS: AtomicUsize = AtomicUsize::new(0x3120);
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

const VIDEO_STUB_LEN: usize = 34;
const VIDEO_STUB_CLIENT_IDX: usize = 31; // 31 * 8 = 0xf8
const VIDEO_STUB_QUEST_ID_IDX: usize = 32; // 32 * 8 = 0x100
const VIDEO_STUB_GUARD_IDX: usize = 33; // 33 * 8 = 0x108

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

// Verified `core::panic::Location` layout passed as `arg6` to `Client::spawn` (`0x0c29_25e0`).
#[repr(C)]
struct PhxLocation {
    file_ptr: *const u8,
    file_len: usize,
    line: u32,
    col: u32,
}
unsafe impl Sync for PhxLocation {}

const EVI_LOC_FILE: &[u8] = b"evi/quests.rs";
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

struct QuestOpFuture {
    op: &'static str,
    quest_id: u64,
    inner: Option<PhxBoxFuture>,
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
            crate::log(&format!("quests: {} q={} cancelled on drop", self.op, self.quest_id));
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
            QuestOpError { status: Some(429), code: None, retry_after_ms, message }
        }
        // HTTP Status Error: code at +0x08, message PhxString at +0x10, status u16 at +0x70.
        3 => {
            let code = std::ptr::read_unaligned(err_ptr.add(0x08) as *const u64);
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
            match &outcome {
                Ok(()) => crate::log(&format!("quests: {} q={} ok", fut.op, fut.quest_id)),
                Err(e) => crate::log(&format!(
                    "quests: {} q={} err status={:?} code={:?} msg={}",
                    fut.op, fut.quest_id, e.status, e.code, e.message
                )),
            }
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

// Verified against Phoenix 2.0.101989 call sites: all four quest route constructors return
// `Pin<Box<dyn Future>>` in `(rax, rdx)` (Rust ABI) with NO hidden Windows x64 `sret` in `rcx`.
#[inline(never)]
unsafe fn call_enroll_route(
    func: usize,
    http: *const u8,
    quest_id: u64,
    loc1: u16,
    loc2: u16,
    ad: *const AdDecisionData,
) -> PhxBoxFuture {
    let ptr: *mut u8;
    let vtable: *const PhxRouteVtable;
    std::arch::asm!(
        "sub rsp, 0x50",
        "mov [rsp + 0x20], r11",
        "mov qword ptr [rsp + 0x28], 0",
        "mov qword ptr [rsp + 0x30], 0",
        "mov qword ptr [rsp + 0x38], 0",
        "mov qword ptr [rsp + 0x40], 0",
        "call rax",
        "add rsp, 0x50",
        inout("rax") func => ptr,
        in("rcx") http,
        inout("rdx") quest_id => vtable,
        in("r8") u64::from(loc1),
        in("r9") u64::from(loc2),
        in("r11") ad,
        clobber_abi("win64"),
    );
    PhxBoxFuture { ptr, vtable }
}

#[inline(never)]
unsafe fn call_claim_reward_route(
    func: usize,
    http: *const u8,
    quest_id: u64,
    plat1: u8,
    plat2: u8,
    loc1: u16,
    loc2: u16,
    ad: *const AdDecisionData,
) -> PhxBoxFuture {
    let ptr: *mut u8;
    let vtable: *const PhxRouteVtable;
    let locs = u64::from(loc1) | (u64::from(loc2) << 32);
    std::arch::asm!(
        "sub rsp, 0x60",
        "mov [rsp + 0x20], r10",
        "and qword ptr [rsp + 0x20], 0xffff",
        "shr r10, 32",
        "mov [rsp + 0x28], r10",
        "mov [rsp + 0x30], r11",
        "mov qword ptr [rsp + 0x38], 0",
        "mov qword ptr [rsp + 0x40], 0",
        "mov qword ptr [rsp + 0x48], 0",
        "mov qword ptr [rsp + 0x50], 0",
        "call rax",
        "add rsp, 0x60",
        inout("rax") func => ptr,
        in("rcx") http,
        inout("rdx") quest_id => vtable,
        in("r8") u64::from(plat1),
        in("r9") u64::from(plat2),
        inout("r10") locs => _,
        in("r11") ad,
        clobber_abi("win64"),
    );
    PhxBoxFuture { ptr, vtable }
}

#[inline(never)]
unsafe fn call_heartbeat_route(
    func: usize,
    http: *const u8,
    quest_id: u64,
    body: *const HeartbeatBody,
) -> PhxBoxFuture {
    let ptr: *mut u8;
    let vtable: *const PhxRouteVtable;
    std::arch::asm!(
        "sub rsp, 0x20",
        "call rax",
        "add rsp, 0x20",
        inout("rax") func => ptr,
        in("rcx") http,
        inout("rdx") quest_id => vtable,
        in("r8") body,
        clobber_abi("win64"),
    );
    PhxBoxFuture { ptr, vtable }
}

#[inline(never)]
unsafe fn call_video_progress_route(
    func: usize,
    http: *const u8,
    quest_id: u64,
    timestamp_secs: f64,
) -> PhxBoxFuture {
    let ptr: *mut u8;
    let vtable: *const PhxRouteVtable;
    std::arch::asm!(
        "sub rsp, 0x20",
        "call rax",
        "add rsp, 0x20",
        inout("rax") func => ptr,
        in("rcx") http,
        inout("rdx") quest_id => vtable,
        in("xmm2") timestamp_secs,
        clobber_abi("win64"),
    );
    PhxBoxFuture { ptr, vtable }
}

fn spawn_route(
    op: &'static str,
    quest_id: u64,
    layout: RoutePollLayout,
    build: impl FnOnce(*const u8) -> PhxBoxFuture,
) -> Result<(), QuestOpError> {
    if cfg!(test) || !available() {
        return Err(QuestOpError::unavailable("native quest ops unavailable"));
    }
    crate::log(&format!("quests: {op} q={quest_id} start"));
    let (tx, rx) = mpsc::sync_channel::<Result<(), QuestOpError>>(1);
    let spawned = super::history_ops::with_pinned_client(|client| unsafe {
        let arc_inner = client.read() as usize;
        if arc_inner == 0 || !crate::frame::readable(arc_inner + slot(&CLIENT_HTTP), 8) {
            return false;
        }
        let http = (arc_inner + slot(&CLIENT_HTTP)) as *const u8;
        let inner = build(http);
        if inner.ptr.is_null() || inner.vtable.is_null() {
            crate::log(&format!("quests: {op} q={quest_id} route returned null future"));
            return false;
        }
        let wrapper = Box::new(QuestOpFuture {
            op,
            quest_id,
            inner: Some(inner),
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
        crate::log(&format!("quests: {op} q={quest_id} failed to spawn"));
        return Err(QuestOpError::unavailable("no active Phoenix client observed for confirmed account"));
    }
    match rx.recv_timeout(HTTP_TIMEOUT) {
        Ok(res) => res,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            crate::log(&format!("quests: {op} q={quest_id} timeout"));
            Err(QuestOpError::unavailable("native quest request timed out"))
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            crate::log(&format!("quests: {op} q={quest_id} channel closed"));
            Err(QuestOpError::unavailable("native quest request channel closed"))
        }
    }
}

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire) && super::history_ops::available()
}

static SLOTS: [Slot; 2] = [
    Slot::new(0x7e0, &CLIENT_HTTP),
    Slot::new(0x3120, &CACHE_QUESTS),
];

pub(super) fn group() -> Group {
    Group {
        name: "native_quests",
        active: &READY,
        sites: vec![],
        hook: None,
        data: &[],
        slots: &SLOTS,
        evidence: &[
            // A quest heartbeat's call: `mov ecx, 0x7e0; add rcx, [client]`, the client's `HttpClient`
            (0x10bc_7520, &[0xb9, 0xe0, 0x07, 0x00, 0x00, 0x48, 0x03, 0x08, 0x49, 0x89, 0xd8, 0xe8]),
            // Looking up a quest: `mov ecx, 0x3120; add rcx, [cache]`, the cache's `Quests`
            (0x00a6_7e1e, &[0xb9, 0x20, 0x31, 0x00, 0x00, 0x48, 0x03, 0x0b, 0x48, 0x8b, 0x17, 0xe8]),
            // `ops_quests` force-refresh (`extern "C" fn(&Client)`)
            (
                REFRESH_QUESTS_FN,
                &[
                    0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x48, 0x89, 0xce, 0x48, 0x8d, 0x15, 0xb6,
                    0xc7, 0x9d, 0x0f, 0xe8, 0xd1, 0x50, 0xfa, 0xff, 0x48, 0x89, 0xc7,
                ],
            ),
            // `ops_quests::quests::heartbeat` sync wrapper (`extern "C" fn(&Client, quest_id: u64)`)
            (
                QUEST_HEARTBEAT_FN,
                &[
                    0x55, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x60, 0x48, 0x8d, 0x6c,
                    0x24, 0x60, 0x48, 0xc7, 0x45, 0xf8, 0xfe, 0xff, 0xff, 0xff, 0x48,
                ],
            ),
            // `ops_quests::quests::video` progress spawner (`extern "C" fn(*const VideoStub, ts_sec: f64)`)
            (
                VIDEO_PROGRESS_FN,
                &[
                    0x48, 0x81, 0xec, 0xd8, 0x00, 0x00, 0x00, 0x48, 0x83, 0xb9, 0x08, 0x01, 0x00,
                    0x00, 0x00, 0x75, 0x51, 0x48, 0x8b, 0x81, 0xf8, 0x00, 0x00, 0x00,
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
    let ad = AdDecisionData::empty();
    let res = spawn_route("enroll", quest_id, RoutePollLayout::EnrollOrHeartbeat, |http| unsafe {
        call_enroll_route(at(ENROLL_ROUTE_FN), http, quest_id, loc, loc, &ad)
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
    let ad = AdDecisionData::empty();
    let res = spawn_route("claim_reward", quest_id, RoutePollLayout::ClaimOrVideo, |http| unsafe {
        call_claim_reward_route(at(CLAIM_REWARD_ROUTE_FN), http, quest_id, plat, plat, loc, loc, &ad)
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
    spawn_route("video_progress", quest_id, RoutePollLayout::ClaimOrVideo, |http| unsafe {
        call_video_progress_route(at(VIDEO_PROGRESS_ROUTE_FN), http, quest_id, timestamp_secs)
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
    let body = HeartbeatBody {
        application_id_tag: u64::from(application_id.is_some()),
        application_id: application_id.unwrap_or(0),
        stream_key: PhxOptString::from_opt(stream_key),
        executable_path: PhxOptString::from_opt(executable_path),
        executable_fingerprint: PhxOptString::none(),
        terminal: u8::from(terminal),
        _pad: [0; 7],
    };
    spawn_route("heartbeat", quest_id, RoutePollLayout::EnrollOrHeartbeat, |http| unsafe {
        call_heartbeat_route(at(HEARTBEAT_ROUTE_FN), http, quest_id, &body)
    })
}

/// Legacy fire-and-forget spawner (`0x112f_26b9`); kept for reference/direct callers.
#[allow(dead_code)]
pub(crate) fn video_progress(quest_id: u64, timestamp_secs: f64) -> bool {
    if cfg!(test)
        || !available()
        || quest_id == 0
        || !timestamp_secs.is_finite()
        || !(0.0..=86_400.0).contains(&timestamp_secs)
    {
        return false;
    }
    super::history_ops::with_pinned_client(|client| unsafe {
        let arc_inner = client.read() as usize;
        let mut stub = [0u64; VIDEO_STUB_LEN];
        stub[VIDEO_STUB_CLIENT_IDX] = arc_inner as u64;
        stub[VIDEO_STUB_QUEST_ID_IDX] = quest_id;
        stub[VIDEO_STUB_GUARD_IDX] = 0;
        let report: unsafe extern "C" fn(*const u64, f64) = transmute(at(VIDEO_PROGRESS_FN));
        report(stub.as_ptr(), timestamp_secs);
        true
    })
    .unwrap_or(false)
}

/// Legacy fire-and-forget heartbeat wrapper (`0x10c0_3630`); kept for reference/direct callers.
#[allow(dead_code)]
pub(crate) fn heartbeat(quest_id: u64) -> bool {
    if cfg!(test) || !available() || quest_id == 0 {
        return false;
    }
    super::history_ops::with_pinned_client(|client| unsafe {
        let beat: unsafe extern "C" fn(*const *const u8, u64) =
            transmute(at(QUEST_HEARTBEAT_FN));
        beat(client, quest_id);
        true
    })
    .unwrap_or(false)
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
    let quests_base = lock_ptr.checked_add(slot(&CACHE_QUESTS))?;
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

/// Reads the confirmed account's live in-memory `Quests` store (`Cache + 0x3120`) without blocking.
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

    #[test]
    fn group_structure_offsets_and_checks() {
        let g = group();
        assert_eq!(g.name, "native_quests");
        assert!(g.sites.is_empty());
        assert!(g.hook.is_none());
        assert_eq!(g.evidence.len(), 19);
        assert!(g.verify_text(&sigs::Places::reference(), 0, &[]).is_err());

        // Exact struct sizes & vtable invariants verified from Phoenix 2.0.101989 disassembly.
        assert_eq!(std::mem::size_of::<HeartbeatBody>(), 0x60);
        assert_eq!(std::mem::size_of::<PhxOptString>(), 0x18);
        assert_eq!(std::mem::size_of::<AdDecisionData>(), 0x100);
        assert_eq!(std::mem::size_of::<PhxBoxFuture>(), 0x10);
        assert_eq!(QUEST_OP_VTABLE.size, 0, "must stay 0 for cross-allocator safety");
        assert_eq!(VIDEO_STUB_CLIENT_IDX * std::mem::size_of::<u64>(), 0xf8);
        assert_eq!(VIDEO_STUB_QUEST_ID_IDX * std::mem::size_of::<u64>(), 0x100);
        assert_eq!(VIDEO_STUB_GUARD_IDX * std::mem::size_of::<u64>(), 0x108);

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

    #[repr(C)]
    struct TestAbiCapture {
        rsp_mod16: u64,
        rcx: u64,
        rdx: u64,
        r8: u64,
        r9: u64,
        xmm2: u64,
        arg5: u64,
        arg6: u64,
        arg7: u64,
        arg8: u64,
        arg9: u64,
        arg10: u64,
        arg11: u64,
    }

    static mut TEST_CAP: TestAbiCapture = TestAbiCapture {
        rsp_mod16: 0, rcx: 0, rdx: 0, r8: 0, r9: 0, xmm2: 0,
        arg5: 0, arg6: 0, arg7: 0, arg8: 0, arg9: 0, arg10: 0, arg11: 0,
    };

    // Records entry registers, stack args [rsp+0x28..0x60], and (rsp % 16), then returns
    // (0x1122334455667788, 0x99aabbccddeeff00) in (rax, rdx) like Phoenix's Rust ABI.
    std::arch::global_asm!(
        ".globl evi_test_quest_abi_stub",
        "evi_test_quest_abi_stub:",
        "lea r10, [rip + {cap}]",
        "mov rax, rsp",
        "and rax, 15",
        "mov [r10 + 0x00], rax",
        "mov [r10 + 0x08], rcx",
        "mov [r10 + 0x10], rdx",
        "mov [r10 + 0x18], r8",
        "mov [r10 + 0x20], r9",
        "movsd [r10 + 0x28], xmm2",
        "mov rax, [rsp + 0x28]",
        "mov [r10 + 0x30], rax",
        "mov rax, [rsp + 0x30]",
        "mov [r10 + 0x38], rax",
        "mov rax, [rsp + 0x38]",
        "mov [r10 + 0x40], rax",
        "mov rax, [rsp + 0x40]",
        "mov [r10 + 0x48], rax",
        "mov rax, [rsp + 0x48]",
        "mov [r10 + 0x50], rax",
        "mov rax, [rsp + 0x50]",
        "mov [r10 + 0x58], rax",
        "mov rax, [rsp + 0x58]",
        "mov [r10 + 0x60], rax",
        "mov rax, 0x1122334455667788",
        "mov rdx, 0x99aabbccddeeff00",
        "ret",
        cap = sym TEST_CAP,
    );

    #[test]
    fn route_trampolines_pass_exact_win64_abi_without_sret() {
        extern "C" {
            fn evi_test_quest_abi_stub();
        }
        let stub = evi_test_quest_abi_stub as *const () as usize;
        let http = 0x1000_2000usize as *const u8;
        let ad = AdDecisionData::empty();
        let ad_ptr = &ad as *const AdDecisionData;
        let body = HeartbeatBody {
            application_id_tag: 1,
            application_id: 42,
            stream_key: PhxOptString::none(),
            executable_path: PhxOptString::none(),
            executable_fingerprint: PhxOptString::none(),
            terminal: 0,
            _pad: [0; 7],
        };
        let body_ptr = &body as *const HeartbeatBody;

        unsafe {
            let f = call_enroll_route(stub, http, 99, 11, 12, ad_ptr);
            assert_eq!(f.ptr as usize, 0x1122_3344_5566_7788);
            assert_eq!(f.vtable as usize, 0x99aa_bbcc_ddee_ff00);
            assert_eq!(TEST_CAP.rsp_mod16, 8);
            assert_eq!(TEST_CAP.rcx, http as u64);
            assert_eq!(TEST_CAP.rdx, 99);
            assert_eq!(TEST_CAP.r8, 11);
            assert_eq!(TEST_CAP.r9, 12);
            assert_eq!(TEST_CAP.arg5, ad_ptr as u64);
            assert_eq!((TEST_CAP.arg6, TEST_CAP.arg7, TEST_CAP.arg8, TEST_CAP.arg9), (0, 0, 0, 0));

            let f = call_claim_reward_route(stub, http, 100, 3, 4, 13, 14, ad_ptr);
            assert_eq!(f.ptr as usize, 0x1122_3344_5566_7788);
            assert_eq!(f.vtable as usize, 0x99aa_bbcc_ddee_ff00);
            assert_eq!(TEST_CAP.rsp_mod16, 8);
            assert_eq!(TEST_CAP.rcx, http as u64);
            assert_eq!(TEST_CAP.rdx, 100);
            assert_eq!(TEST_CAP.r8, 3);
            assert_eq!(TEST_CAP.r9, 4);
            assert_eq!(TEST_CAP.arg5, 13);
            assert_eq!(TEST_CAP.arg6, 14);
            assert_eq!(TEST_CAP.arg7, ad_ptr as u64);
            assert_eq!((TEST_CAP.arg8, TEST_CAP.arg9, TEST_CAP.arg10, TEST_CAP.arg11), (0, 0, 0, 0));

            let f = call_heartbeat_route(stub, http, 101, body_ptr);
            assert_eq!(f.ptr as usize, 0x1122_3344_5566_7788);
            assert_eq!(f.vtable as usize, 0x99aa_bbcc_ddee_ff00);
            assert_eq!(TEST_CAP.rsp_mod16, 8);
            assert_eq!(TEST_CAP.rcx, http as u64);
            assert_eq!(TEST_CAP.rdx, 101);
            assert_eq!(TEST_CAP.r8, body_ptr as u64);

            let ts = 123.5f64;
            let f = call_video_progress_route(stub, http, 102, ts);
            assert_eq!(f.ptr as usize, 0x1122_3344_5566_7788);
            assert_eq!(f.vtable as usize, 0x99aa_bbcc_ddee_ff00);
            assert_eq!(TEST_CAP.rsp_mod16, 8);
            assert_eq!(TEST_CAP.rcx, http as u64);
            assert_eq!(TEST_CAP.rdx, 102);
            assert_eq!(TEST_CAP.xmm2, ts.to_bits());
        }
    }
}
