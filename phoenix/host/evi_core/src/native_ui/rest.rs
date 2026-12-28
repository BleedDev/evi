//! A plugin's own request to Discord's API, made by the confirmed account's `Client`.
//!
//! Every route of Phoenix's ends in one future, `HttpClient::execute(&self, method, path, options,
//! json)`, which signs the request, waits behind the route's rate limits and tries again as
//! Phoenix's own requests do. Evi builds that future with Phoenix's constructor, runs it with
//! `Client::spawn`, and reads the answer where the network hands it over (`listen`), so an error
//! has its status, rate limits and body too. Evi never sees your token: `execute` adds it.
//!
//! `start` answers through a callback; `ask` waits for the answer, for Evi's own worker threads.
use super::*;
use crate::{
    gpui_abi::PhxString,
    plugins::services::rest::{Answer, Done, Request},
};
use quests::{KeptClient, PhxLocation, BOX_FUTURE_DROP_FN, CLIENT_SPAWN_FN, EVI_LOCATION};
use requests::{Pair, PhxBytes, METHODS};
use serde_json::Value;
use std::{
    cell::{Cell, RefCell},
    fmt,
    mem::{transmute, MaybeUninit},
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};

static READY: AtomicBool = AtomicBool::new(false);

/// A quest heartbeat's call: `mov ecx, 0x7e0; add rcx, [client]`, where a client has its `HttpClient`
pub(super) const CLIENT_HTTP: usize = 0x10bc_7520;
const NEW_EXECUTE_FN: usize = 0x0d4f_4818;
const DROP_RESPONSE_FN: usize = 0x0d52_5a0f;
const DROP_ERROR_FN: usize = 0x0d51_fa9f;
const DROP_JOIN_HANDLE_FN: usize = 0x0ec6_f5e3;
const HEADER_GET_FN: usize = 0x12da_5a2c;
/// `HeaderValue::to_str`. The finder compares this one and the join handle's whole, they're that small
const HEADER_TEXT_FN: usize = 0x1034_48ff;

/// `execute`'s future before its first poll: method, client, path, options, json (none), state 0.
/// Its size, as `NEW_EXECUTE_FN` copies it (0x2010 in 2.0.102203)
const EXECUTE_SIZE: (usize, i32) = (NEW_EXECUTE_FN + 0x1c, 0x1f10);
/// More than the options need: 0x2b8 bytes, 0x2d9 in 2.0.102203
const OPTIONS_WORDS: usize = 0x300 / 8;
/// Answers a captcha or a two-factor demand as it is, instead of asking you and trying again: where
/// it's read, and the option's place (0x2d3 in 2.0.102203)
const NO_CHALLENGES: (usize, i32) = (0x0d61_f2e8, 0x2b3);
/// Where the default options are filled in up to +0x26f: the same distance from each other
const DEFAULTS: &[usize] = &[
    0x0d66_91f3, 0x0d66_9205, 0x0d66_920c, 0x0d66_9219, 0x0d66_9220, 0x0d66_9227, 0x0d66_922e, 0x0d66_9235, 0x0d66_923c, 0x0d66_9243, 0x0d66_924a, 0x0d66_9251, 0x0d66_9258,
    0x0d66_925f, 0x0d66_9266, 0x0d66_9272, 0x0d66_9278, 0x0d66_927e, 0x0d66_9281, 0x0d66_9285,
];

/// What a plugin may know of an answer's headers
const HEADERS: [&str; 9] = [
    "content-type",
    "retry-after",
    "x-ratelimit-bucket",
    "x-ratelimit-global",
    "x-ratelimit-limit",
    "x-ratelimit-remaining",
    "x-ratelimit-reset",
    "x-ratelimit-reset-after",
    "x-ratelimit-scope",
];
const JSON: &str = "application/json";
const LONGEST_ANSWER: usize = 16 << 20;

const PENDING: isize = -2;
const FAILED: isize = -1;

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire) && history_ops::available() && requests::available()
}

/// Where a client has its `HttpClient`, once this Phoenix's code has shown it
pub(crate) fn client_http() -> Option<usize> {
    READY.load(Ordering::Acquire).then(|| value(CLIENT_HTTP, 0x7e0))
}

pub(super) fn group() -> Group {
    Group {
        name: "native_rest",
        active: &READY,
        layout: Layout {
            moves: &[&[EXECUTE_SIZE.0, NEW_EXECUTE_FN + 0x33, 0x0d62_624f], DEFAULTS, &[0x0d61_f2e1], &[NO_CHALLENGES.0]],
            values: &[CLIENT_HTTP],
            ..Default::default()
        },
        uses: &[NEW_EXECUTE_FN, DROP_RESPONSE_FN, DROP_ERROR_FN, DROP_JOIN_HANDLE_FN, HEADER_GET_FN, HEADER_TEXT_FN, CLIENT_SPAWN_FN, BOX_FUTURE_DROP_FN],
        sites: vec![],
        hook: None,
        data: &[],
        evidence: &[
            // Where a client has its `HttpClient`: `mov ecx, 0x7e0; add rcx, [rax]`, `mov r8, rbx`
            (CLIENT_HTTP, &[0xb9, 0xe0, 0x07, 0, 0, 0x48, 0x03, 0x08, 0x49, 0x89, 0xd8]),
            // Boxes a future of 0x1f10 bytes and returns it with `execute`'s vtable
            (NEW_EXECUTE_FN, &[0x55, 0x56, 0x57, 0x48, 0x83, 0xec, 0x30, 0x48, 0x8d, 0x6c, 0x24, 0x30, 0x48, 0xc7, 0x45, 0xf8, 0xfe, 0xff, 0xff, 0xff, 0x48, 0x89, 0xcf, 0xe8, 0xfc, 0xd3, 0xb0, 0xf2, 0xb9, 0x10, 0x1f, 0, 0, 0xba, 8, 0, 0, 0, 0xe8, 0x7d, 0xb9, 0x49, 0xf9, 0x48, 0x85, 0xc0, 0x74, 0x26, 0x48, 0x89, 0xc6, 0x41, 0xb8, 0x10, 0x1f, 0, 0, 0x48, 0x89, 0xc1, 0x48, 0x89, 0xfa, 0xe8, 0x94, 0x8c, 0x73, 6, 0x48, 0x8d, 0x15, 0xed, 0x4c, 0xb9, 0xa, 0x48, 0x89, 0xf0, 0x48, 0x83, 0xc4, 0x30, 0x5f, 0x5e, 0x5d, 0xc3]),
            // A route filling one in: client +0x18, method +0, path +0x20, json +0x38, options +0x30, state +0x1f08
            (0x0d62_621a, &[
                0x48, 0x8d, 0x4d, 0xa0, 0x48, 0x89, 0x79, 0x18, 0x44, 0x88, 0x31, 0x44, 0x8b, 0x8d, 0x30, 0x20, 0, 0, 0x44, 0x8b, 0x95, 0x33, 0x20, 0, 0, 0x44, 0x89, 0x49, 1, 0x44,
                0x89, 0x51, 4, 0x48, 0x89, 0x41, 8, 0x48, 0x89, 0x51, 0x10, 0xf, 0x11, 0x41, 0x20, 0x4c, 0x89, 0x41, 0x38, 0x4c, 0x89, 0x59, 0x30, 0xc6, 0x81, 8, 0x1f, 0, 0, 0,
                0xe8, 0xbd, 0xe5, 0xec, 0xff,
            ]),
            // A route's default options, field by field (rax is the options + 0x2d0); the rest is zeros
            (0x0d66_91f3, &[
                0x48, 0xc7, 0x80, 0x30, 0xfd, 0xff, 0xff, 2, 0, 0, 0, 0x48, 0xc7, 0xc2, 0xff, 0xff, 0xff, 0xff, 0x48, 0x89, 0x90, 0xe0, 0xfd, 0xff, 0xff,
                0x48, 0x89, 0x88, 0, 0xfe, 0xff, 0xff, 0x41, 0xb8, 8, 0, 0, 0, 0x4c, 0x89, 0x80, 8, 0xfe, 0xff, 0xff, 0xf, 0x11, 0x80, 0x10, 0xfe, 0xff, 0xff, 0x4c, 0x89, 0x80,
                0x20, 0xfe, 0xff, 0xff, 0x48, 0x89, 0x88, 0x28, 0xfe, 0xff, 0xff, 0x48, 0x89, 0x90, 0x30, 0xfe, 0xff, 0xff, 0x48, 0x89, 0x90, 0x78, 0xfe, 0xff, 0xff, 0x48, 0x89,
                0x90, 0x90, 0xfe, 0xff, 0xff, 0x48, 0x89, 0x90, 0xa8, 0xfe, 0xff, 0xff, 0x48, 0x89, 0x90, 0xe0, 0xfe, 0xff, 0xff, 0x48, 0x89, 0x90, 0x10, 0xff, 0xff, 0xff, 0x48,
                0x89, 0x90, 0x28, 0xff, 0xff, 0xff, 0x48, 0x89, 0x90, 0x40, 0xff, 0xff, 0xff, 0xba, 0xff, 0xff, 0xff, 0xff, 0x89, 0x90, 0x60, 0xff, 0xff, 0xff, 0x89, 0x90, 0x70,
                0xff, 0xff, 0xff, 0x89, 0x50, 0x80, 0xf, 0x11, 0x40, 0x98, 0xf, 0x11, 0x40, 0x88,
            ]),
            // `options.no_challenges` (+0x2b3): the first answer is the answer
            (0x0d61_f2e1, &[0x48, 0x8b, 0x80, 0xb0, 0, 0, 0, 0x80, 0xb8, 0xb3, 2, 0, 0, 0, 0xf, 0x85]),
            // Query pairs: ptr +0xd8, len +0xe0
            (0x0d62_7e4f, &[0xf, 0x10, 0x80, 0xd8, 0, 0, 0, 0xf, 0x11, 0x44, 0x24, 0x20]),
            (0x0d62_81a7, &[0x4c, 0x8b, 0xb0, 0xd8, 0, 0, 0, 0x48, 0x8b, 0x80, 0xe0, 0, 0, 0, 0x48, 0x8d, 4, 0x40, 0x48, 0xc1, 0xe0, 4, 0x4c, 1, 0xf0]),
            // A raw body: its content type +0x178, its bytes +0x190, cloned for each try
            (0x0d6b_d561, &[0x48, 0x83, 0xbf, 0x78, 1, 0, 0, 0xff, 0xf, 0x84, 0xea, 0, 0, 0, 0x48, 0x8b, 0x97, 0x80, 1, 0, 0, 0x4c, 0x8b, 0x87, 0x88, 1, 0, 0]),
            (0x0d6b_d8d7, &[0x48, 0x8b, 0x87, 0x90, 1, 0, 0, 0x4c, 0x8b, 0x87, 0x98, 1, 0, 0, 0x48, 0x8b, 0, 0x4c, 0x8b, 0x8f, 0xa0, 1, 0, 0]),
            // The audit log's reason: +0x148
            (0x0d6c_0324, &[0x48, 0x83, 0xbe, 0x48, 1, 0, 0, 0xff, 0x74, 0x55, 0x48, 0x8b, 0x96, 0x50, 1, 0, 0, 0x4c, 0x8b, 0x86, 0x58, 1, 0, 0]),
            // The transport's answer: -2 not yet, -1 none
            (0x0d62_ab47, &[0x83, 0xbd, 0xe0, 0x00, 0x00, 0x00, 0xfe, 0x0f, 0x84, 0x70, 0x08, 0x00, 0x00]),
            (0x0d62_acae, &[0x49, 0x83, 0x3e, 0xff, 0x0f, 0x84, 0xaa, 0x03, 0x00, 0x00]),
            // else (at +0x600 there) its status +0x78, body `Vec<u8>` +0x60
            (0x0d62_acdd, &[0xf, 0xb7, 0x82, 0x78, 6, 0, 0, 0x66, 0x89, 0x82, 0x38, 4, 0, 0]),
            (0x0d62_ad8a, &[0xf, 0x10, 0x81, 0x60, 6, 0, 0, 0xf, 0x29, 2, 0x48, 0x81, 0xc1, 0xe0, 5, 0, 0]),
            // `execute`'s answer: headers +0, body `Bytes` +0x68
            (DROP_RESPONSE_FN, &[0x55, 0x56, 0x48, 0x83, 0xec, 0x38, 0x48, 0x8d, 0x6c, 0x24, 0x30, 0x48, 0xc7, 0x45, 0, 0xfe, 0xff, 0xff, 0xff, 0x48, 0x89, 0x4d, 0xf8, 0xe8, 0x25, 0xef, 0xe4, 0xfc, 0x90, 0x48, 0x8b, 0x75, 0xf8, 0x48, 0x8d, 0x8e, 0x80, 0, 0, 0, 0xe8, 0xf4, 0xc3, 0xad, 0xf2, 0x48, 0x8b, 0x4e, 0x68, 0x48, 0x8b, 0x56, 0x70, 0x4c, 0x8b, 0x49, 0x20, 0x4c, 0x8b, 0x46, 0x78]),
            // -2 not yet, else its status +0x60 (rax is the answer + 0x10), -1 none
            (0x0d62_62ab, &[0x4c, 0x8b, 0x65, 0xa0, 0x49, 0x83, 0xfc, 0xfe, 0x75, 0x0e, 0x48, 0xc7, 0x03, 0xfe, 0xff, 0xff, 0xff, 0xb0, 0x03, 0xe9, 0x13, 0x02, 0x00, 0x00, 0x48, 0x8d, 0x45, 0xb0, 0x4c, 0x8b, 0x78, 0xf8, 0x48, 0x8d, 0xbd, 0x40, 0x1f, 0x00, 0x00, 0xb9, 0x0a, 0x00, 0x00, 0x00, 0x48, 0x89, 0xc6, 0xf3, 0x48, 0xa5, 0x66, 0x44, 0x8b, 0x70, 0x50]),
            (0x0d62_6309, &[0x41, 0x83, 0xfc, 0xff, 0x0f, 0x84, 0xf1, 0x00, 0x00, 0x00]),
            (DROP_ERROR_FN, &[
                0x55, 0x48, 0x83, 0xec, 0x30, 0x48, 0x8d, 0x6c, 0x24, 0x30, 0x48, 0xc7, 0x45, 0xf8, 0xfe, 0xff, 0xff, 0xff, 0x48, 0x89, 0xca, 0x48, 0x8b, 9, 0x48, 0x83, 0xe9, 2, 0xb8,
                1, 0, 0, 0, 0x48, 0xf, 0x43, 0xc1,
            ]),
            // `HeaderMap::get(&self, &str) -> Option<&HeaderValue>`
            (HEADER_GET_FN, &[
                0x48, 0x83, 0xec, 0x38, 0x48, 0x8d, 0x44, 0x24, 0x28, 0x48, 0x89, 0x10, 0x4c, 0x89, 0x40, 8, 0x48, 0x89, 0xc2, 0xe8, 6, 0, 0, 0, 0x90, 0x48, 0x83, 0xc4, 0x38, 0xc3,
            ]),
            // `Client::spawn(&self, _, Box<dyn Future>, _, &Location) -> JoinHandle`
            (quests::CLIENT_SPAWN_FN, &[
                0x55, 0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x38, 1, 0, 0, 0x48, 0x8d, 0xac, 0x24, 0x80, 0, 0, 0, 0x48, 0xc7, 0x85, 0xb0, 0, 0, 0, 0xfe, 0xff,
                0xff, 0xff, 0x4d, 0x89, 0xce, 0x4d, 0x89, 0xc7,
            ]),
            // Drops a `Box<dyn Future>`: its vtable's drop, then its memory unless its size is 0
            (quests::BOX_FUTURE_DROP_FN, &[0x55, 0x56, 0x48, 0x83, 0xec, 0x38, 0x48, 0x8d, 0x6c, 0x24, 0x30, 0x48, 0xc7, 0x45, 0, 0xfe, 0xff, 0xff, 0xff, 0x48, 0x89, 0xce, 0x48, 0x8b, 0x41, 8, 0x48, 0x89, 0x45, 0xf8, 0x48, 0x8b, 0, 0x48, 0x85, 0xc0, 0x74, 0x0e, 0x48, 0x8b, 0x0e, 0x48, 0x89, 0x4d, 0xf0, 0xff, 0x15, 0xdd, 0xc6, 0xeb, 0x1a, 0x90, 0x48, 0x8b, 0x45, 0xf8, 0x48, 0x8b, 0x50, 8, 0x48, 0x85, 0xd2, 0x74, 0x12]),
        ],
    }
}

/// A future's vtable, its functions called as Rust's are. A future of Evi's has size 0 in it, so
/// Phoenix drops it and leaves its memory to Evi's allocator.
#[repr(C)]
struct Vtable<Poll> {
    drop: Option<unsafe fn(*mut u8)>,
    size: usize,
    align: usize,
    poll: Poll,
}
/// `(out, future, context)`
type PollInto = unsafe fn(*mut u8, *mut u8, *mut u8) -> *mut u8;
/// 0 once it's done
type PollTask = unsafe fn(*mut u8, *mut u8) -> u8;

/// Evi's own work in a function Phoenix calls as Rust's, which nothing else keeps a panic in. Never
/// around Phoenix's futures: a panic of Phoenix's is another runtime's, and catching one aborts
pub(super) fn guarded<T>(what: &str, work: impl FnOnce() -> T) -> Option<T> {
    match catch_unwind(AssertUnwindSafe(work)) {
        Ok(done) => Some(done),
        Err(why) => {
            // (dropping what it panicked with could panic again)
            std::mem::forget(why);
            crate::log(&format!("rest: {what} panicked"));
            None
        }
    }
}

/// `T`'s own `drop` keeps Evi's panics in, and lets go of Phoenix's futures outside of that
unsafe fn drop_box<T>(it: *mut u8) {
    drop(Box::from_raw(it.cast::<T>()));
}

unsafe fn drop_future(mut future: Pair) {
    let drop: unsafe fn(*mut Pair) = transmute(at(BOX_FUTURE_DROP_FN));
    drop(&mut future);
}

/// The last answer the network gave to a request (Phoenix may try more than once)
type Answers = Arc<Mutex<Option<Result<Answer, String>>>>;

thread_local! {
    /// Set while a request of a plugin's is polled: what leaves meanwhile is that request
    static POLLING: Cell<*const Answers> = const { Cell::new(std::ptr::null()) };
}

pub(super) fn polling() -> Option<Answers> {
    let p = POLLING.with(Cell::get);
    // Set only for the length of the call below it on this thread's stack
    unsafe { p.as_ref() }.cloned()
}

struct Polling(*const Answers);
impl Polling {
    fn of(answers: &Answers) -> Self {
        Self(POLLING.with(|p| p.replace(answers)))
    }
}
impl Drop for Polling {
    fn drop(&mut self) {
        POLLING.with(|p| p.set(self.0));
    }
}

/// Phoenix's transport future with Evi reading over its shoulder
struct Listener {
    inner: Pair,
    answers: Answers,
}

impl Drop for Listener {
    fn drop(&mut self) {
        unsafe { drop_future(self.inner) };
    }
}

static LISTENER: Vtable<PollInto> = Vtable { drop: Some(drop_box::<Listener>), size: 0, align: 8, poll: poll_listener };

pub(super) fn listen(answers: Answers, inner: Pair) -> Pair {
    (Box::into_raw(Box::new(Listener { inner, answers })) as usize, &LISTENER as *const _ as usize)
}

unsafe fn poll_listener(out: *mut u8, me: *mut u8, context: *mut u8) -> *mut u8 {
    let me = &*me.cast::<Listener>();
    ((*(me.inner.1 as *const Vtable<PollInto>)).poll)(out, me.inner.0 as *mut u8, context);
    if !matches!(out.cast::<isize>().read(), PENDING | FAILED) {
        guarded("hearing an answer", || {
            let answer = read(out, out.add(0x78).cast::<u16>().read(), out.add(0x68).cast::<*const u8>().read(), out.add(0x70).cast::<usize>().read());
            *crate::lock(&me.answers) = Some(answer);
        });
    }
    out
}

unsafe fn read(headers: *const u8, status: u16, body: *const u8, len: usize) -> Result<Answer, String> {
    if len > LONGEST_ANSWER {
        return Err("the answer is over 16 MB".into());
    }
    let read = || {
        let get: unsafe fn(*const u8, *const u8, usize) -> *const u8 = transmute(at(HEADER_GET_FN));
        let text: unsafe fn(*const u8) -> Pair = transmute(at(HEADER_TEXT_FN));
        let known = HEADERS.iter().filter_map(|name| {
            let value = get(headers, name.as_ptr(), name.len());
            let (at, len) = if value.is_null() { (0, 0) } else { text(value) };
            let value = (at != 0).then(|| std::slice::from_raw_parts(at as *const u8, len))?;
            Some((name.to_string(), std::str::from_utf8(value).ok()?.to_owned()))
        });
        Answer { status, headers: known.collect(), body: if len == 0 { Vec::new() } else { std::slice::from_raw_parts(body, len).to_vec() } }
    };
    guarded("reading an answer", read).ok_or_else(|| "the answer couldn't be read".into())
}

struct Job {
    /// Borrows everything below it, so it goes first
    execute: Option<Pair>,
    /// `execute` borrows its `HttpClient`
    _client: KeptClient,
    /// Owns the body, at `BODY`: Phoenix's first clone of it rewrites its data there
    options: Box<[usize; OPTIONS_WORDS]>,
    _pairs: Vec<[PhxString; 2]>,
    _request: Request,
    has_body: bool,
    answers: Answers,
    done: Option<Done>,
}

static JOB: Vtable<PollTask> = Vtable { drop: Some(drop_box::<Job>), size: 0, align: 8, poll: poll_job };

fn borrowed(s: &str) -> PhxString {
    PhxString { cap: s.len(), ptr: s.as_ptr(), len: s.len() }
}

const BODY: usize = 0x190;

fn options(request: &Request, pairs: &[[PhxString; 2]], body: Option<&PhxBytes>) -> Box<[usize; OPTIONS_WORDS]> {
    let no_challenges = offset(NO_CHALLENGES.0, NO_CHALLENGES.1) as usize;
    let mut o = Box::new([0usize; OPTIONS_WORDS]);
    for none in [0xb0, 0x100, 0x148, 0x160, 0x178, 0x1b0, 0x1e0, 0x1f8, 0x210] {
        o[none / 8] = usize::MAX;
    }
    for none in [0x230, 0x240, 0x250] {
        o[none / 8] = u32::MAX as usize;
    }
    o[0] = 2;
    o[0xf0 / 8] = 8;
    o[no_challenges / 8] = 1 << (8 * (no_challenges % 8));
    o[0xd0 / 8] = pairs.len();
    o[0xd8 / 8] = pairs.as_ptr() as usize;
    o[0xe0 / 8] = pairs.len();
    let mut text = |at: usize, s: &str| o[at / 8..at / 8 + 3].copy_from_slice(&[s.len(), s.as_ptr() as usize, s.len()]);
    if let Some(reason) = &request.reason {
        text(0x148, reason);
    }
    if let Some(body) = body {
        text(0x178, JSON);
        unsafe { o.as_mut_ptr().add(BODY / 8).cast::<PhxBytes>().write(*body) };
    }
    o
}

impl Job {
    /// `http`: where a client has its `HttpClient`
    unsafe fn new(client: usize, http: usize, request: Request, body: Option<PhxBytes>) -> Self {
        let pairs: Vec<_> = request.query.iter().map(|(k, v)| [borrowed(k), borrowed(v)]).collect();
        let options = options(&request, &pairs, body.as_ref());
        let mut state = vec![0usize; offset(EXECUTE_SIZE.0, EXECUTE_SIZE.1) as usize / 8];
        state[0] = METHODS.iter().position(|m| *m == request.method).unwrap_or(1);
        state[3] = client + http;
        state[4] = request.path.as_ptr() as usize;
        state[5] = request.path.len();
        state[6] = options.as_ptr() as usize;
        let boxed: unsafe fn(*const usize) -> Pair = transmute(at(NEW_EXECUTE_FN));
        let execute = Some(boxed(state.as_ptr()));
        Self { execute, _client: KeptClient::new(client), options, _pairs: pairs, _request: request, has_body: body.is_some(), answers: Answers::default(), done: None }
    }

    fn finish(&mut self, otherwise: &str) {
        if let Some(execute) = self.execute.take() {
            unsafe { drop_future(execute) };
        }
        guarded("what hears an answer", || {
            let answer = crate::lock(&self.answers).take();
            if let Some(done) = self.done.take() {
                done(answer.unwrap_or_else(|| Err(otherwise.into())));
            }
        });
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.finish("Phoenix dropped the request");
        // Left set if Phoenix's own code panicked while it was polled
        POLLING.with(|p| if std::ptr::eq(p.get(), &self.answers) { p.set(std::ptr::null()) });
        if self.has_body {
            unsafe { (*self.options.as_ptr().add(BODY / 8).cast::<PhxBytes>()).release() };
        }
    }
}

unsafe fn poll_job(me: *mut u8, context: *mut u8) -> u8 {
    let job = &mut *me.cast::<Job>();
    let Some((future, vtable)) = job.execute else { return 0 };
    let mut out = MaybeUninit::<[usize; 0x88 / 8]>::uninit();
    let out = out.as_mut_ptr().cast::<u8>();
    {
        let _polling = Polling::of(&job.answers);
        ((*(vtable as *const Vtable<PollInto>)).poll)(out, future as *mut u8, context);
    }
    match out.cast::<isize>().read() {
        PENDING => return 1,
        FAILED => {
            let drop: unsafe fn(*mut u8) = transmute(at(DROP_ERROR_FN));
            drop(out.add(8));
        }
        _ => {
            // From Phoenix's HTTP cache, the network wasn't asked
            guarded("keeping an answer", || {
                crate::lock(&job.answers).get_or_insert_with(|| read(out, out.add(0x60).cast::<u16>().read(), out.add(0x70).cast::<*const u8>().read(), out.add(0x78).cast::<usize>().read()));
            });
            let drop: unsafe fn(*mut u8) = transmute(at(DROP_RESPONSE_FN));
            drop(out);
        }
    }
    job.finish("Discord couldn't be reached");
    0
}

type SpawnFn = unsafe extern "C" fn(*const *const u8, u64, *mut u8, *const Vtable<PollTask>, u64, *const PhxLocation) -> usize;

/// Makes the request as the confirmed account. `done` hears the answer once, on a thread of
/// Phoenix's; it comes back when the request can't be made.
pub(crate) fn start(request: Request, done: Done) -> Result<(), Done> {
    let http = match client_http() {
        Some(http) if !cfg!(test) && available() => http,
        _ => return Err(done),
    };
    let mut done = Some(done);
    history_ops::with_pinned_client(|client| unsafe { spawn(client, http, request, &mut done) });
    done.map_or(Ok(()), Err)
}

/// Gives the request to Phoenix's runtime, made by `client`, which is pinned right now. Takes `done`
/// only when it does.
unsafe fn spawn(client: *const *const u8, http: usize, request: Request, done: &mut Option<Done>) {
    let body = match &request.body {
        Some(json) => match requests::bytes(json) {
            Some(bytes) => Some(bytes),
            None => return,
        },
        None => None,
    };
    let mut job = Box::new(Job::new(client.read() as usize, http, request, body));
    job.done = done.take();
    let spawn: SpawnFn = transmute(at(CLIENT_SPAWN_FN));
    let handle = spawn(client, 0, Box::into_raw(job).cast(), &JOB, 0, &EVI_LOCATION);
    let detach: unsafe fn(*const usize) = transmute(at(DROP_JOIN_HANDLE_FN));
    detach(&handle);
}

/// How much of the time a request has may go by before a client is there to make it
const CLIENT_WAIT: Duration = Duration::from_secs(5);

/// Makes the request as `account` (or as the account that's shown) and waits for the answer, at most
/// `within`. Only for a worker thread. Any status but a 2xx is an error; no other account's client
/// ever makes it. After a timeout Discord may still have done it.
pub(crate) fn ask(account: Option<u64>, request: Request, within: Duration) -> Result<Answer, HttpError> {
    ask_raw(account, request, within).and_then(accepted)
}

/// `ask` for Discord's answer whatever its status: an error only when there was none
pub(crate) fn ask_raw(account: Option<u64>, request: Request, within: Duration) -> Result<Answer, HttpError> {
    let what = format!("{} {}", request.method, shape(&request.path));
    let answer = wait_for(account, request, within);
    let refused = |e: &HttpError| match e.status {
        // Without Discord's words
        Some(status) => format!("{status}, code {:?}, wait {:?}", e.code, e.retry_after_ms),
        None => e.message.clone(),
    };
    let said = match &answer {
        Ok(a) if fine(a) => format!("{}, {} bytes", a.status, a.body.len()),
        Ok(a) => refused(&HttpError::said(a)),
        Err(e) => refused(e),
    };
    crate::log(&format!("rest: {what}: {said}"));
    answer
}

/// `ask` for an answer that's JSON
pub(crate) fn ask_json(account: Option<u64>, request: Request, within: Duration) -> Result<Value, HttpError> {
    json(&ask(account, request, within)?)
}

pub(super) fn json(answer: &Answer) -> Result<Value, HttpError> {
    // Without the parser's words: they can quote the answer
    serde_json::from_slice(&answer.body).map_err(|_| HttpError::new("Discord's answer couldn't be read"))
}

/// Hears Discord's answer, also one that comes when nobody waits for it any more, and is kept until the
/// request is over
pub(crate) type Hears = Arc<dyn Fn(&Answer) + Send + Sync>;

thread_local!(static HEARS: RefCell<Option<Hears>> = const { RefCell::new(None) });

/// Runs `ask`: `hears` gets the answers to the requests it makes and waits for on this thread
pub(crate) fn heard_by<T>(hears: Hears, ask: impl FnOnce() -> T) -> T {
    struct Before(Option<Hears>);
    impl Drop for Before {
        fn drop(&mut self) {
            HEARS.set(self.0.take());
        }
    }
    let _before = Before(HEARS.replace(Some(hears)));
    ask()
}

/// What takes a request's answer, and where it's waited for
pub(crate) fn waited_for() -> (Done, mpsc::Receiver<Result<Answer, String>>) {
    let (tx, rx) = mpsc::sync_channel(1);
    let hears = HEARS.with_borrow(Clone::clone);
    let done = move |answer: Result<Answer, String>| {
        if let (Some(hears), Ok(answer)) = (&hears, &answer) {
            hears(answer);
        }
        // The request is over before anyone goes on
        drop(hears);
        let _ = tx.send(answer);
    };
    (Box::new(done), rx)
}

fn wait_for(account: Option<u64>, request: Request, within: Duration) -> Result<Answer, HttpError> {
    let http = match client_http() {
        Some(http) if !cfg!(test) && available() => http,
        _ => return Err(HttpError::new("Evi can't ask Discord in this Phoenix")),
    };
    let start = Instant::now();
    let (done, rx) = waited_for();
    let mut done = Some(done);
    let made = history_ops::with_client_within(account, within.min(CLIENT_WAIT), |client| unsafe { spawn(client, http, request, &mut done) });
    match made {
        Ok(Some(())) if done.is_none() => {}
        Ok(_) => return Err(HttpError::new("the request couldn't be made")),
        Err(why) => return Err(HttpError::not_sent(why)),
    }
    match rx.recv_timeout(within.saturating_sub(start.elapsed())) {
        Ok(answer) => answer.map_err(|why| HttpError::new(&why)),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(HttpError::new("Discord didn't answer in time")),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(HttpError::new("Phoenix dropped the request")),
    }
}

/// Why a request got nothing: Discord's answer (`status`), or what kept it from one
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HttpError {
    pub(crate) status: Option<u16>,
    /// Discord's own number for it
    pub(crate) code: Option<i64>,
    pub(crate) retry_after_ms: Option<u64>,
    pub(crate) message: String,
}

impl HttpError {
    pub(crate) fn new(message: &str) -> Self {
        Self { status: None, code: None, retry_after_ms: None, message: message.into() }
    }

    fn not_sent(why: history_ops::NoClient) -> Self {
        use history_ops::NoClient::*;
        match why {
            // The same request can be made again in a moment
            Busy | Unseen => Self { status: Some(503), code: None, retry_after_ms: Some(2_000), message: format!("Discord isn't ready, nothing was sent: {}", why.why()) },
            Off | Account => Self::new(&format!("nothing was sent: {}", why.why())),
        }
    }

    /// What Discord says in an answer that isn't a 2xx
    fn said(answer: &Answer) -> Self {
        let body: Value = serde_json::from_slice(&answer.body).unwrap_or_default();
        let message: String = body["message"].as_str().unwrap_or("").chars().filter(|c| !c.is_control()).take(256).collect();
        let message = match (message.trim(), answer.status) {
            ("", 429) => "rate limited".into(),
            ("", status) => format!("HTTP {status}"),
            (said, _) => said.into(),
        };
        Self { status: Some(answer.status), code: body["code"].as_i64().filter(|c| *c != 0), retry_after_ms: retry_after_ms(answer), message }
    }
}

/// As plugins are told: they look for `HTTP <status>`, `code=` and `retry_after_ms=` in it
impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        if let Some(status) = self.status.map(|s| format!("HTTP {s}")).filter(|s| !self.message.starts_with(s)) {
            write!(f, "{status}: ")?;
        }
        f.write_str(&self.message)?;
        if let Some(code) = self.code {
            write!(f, " (code={code})")?;
        }
        if let Some(ms) = self.retry_after_ms {
            write!(f, " (retry_after_ms={ms})")?;
        }
        Ok(())
    }
}

fn fine(answer: &Answer) -> bool {
    (200..300).contains(&answer.status)
}

/// Any status but a 2xx is an error
pub(crate) fn accepted(answer: Answer) -> Result<Answer, HttpError> {
    if fine(&answer) { Ok(answer) } else { Err(HttpError::said(&answer)) }
}

/// A wait in seconds as whole milliseconds, rounded up. `None` for what's no wait, or over a day.
pub(super) fn wait_ms(seconds: f64) -> Option<u64> {
    (seconds > 0.0 && seconds <= 86_400.0).then(|| (seconds * 1_000.0).ceil() as u64)
}

/// How long Discord asks to wait: in the body, which is exact, else in the header
pub(super) fn retry_after_ms(answer: &Answer) -> Option<u64> {
    let body = || serde_json::from_slice::<Value>(&answer.body).ok()?["retry_after"].as_f64();
    let header = || answer.headers.iter().find(|(name, _)| name.eq_ignore_ascii_case("retry-after"))?.1.trim().parse().ok();
    body().and_then(wait_ms).or_else(|| header().and_then(wait_ms))
}

/// A path as the log shows it: only the words Evi knows, as an id can be an account's name elsewhere
fn shape(path: &str) -> String {
    const WORDS: [&str; 12] = ["", "users", "@me", "channels", "guilds", "messages", "search", "settings-proto", "connections", "spotify", "access-token", "profile"];
    let path = path.split('?').next().unwrap_or("");
    path.split('/').map(|part| if WORDS.contains(&part) { part } else { "#" }).collect::<Vec<_>>().join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_match_phoenixs_defaults() {
        let plain = Request { method: "GET", path: "/users/1/profile".into(), query: Vec::new(), body: None, reason: None };
        let o = options(&plain, &[], None);
        let set: Vec<(usize, usize)> = o.iter().enumerate().filter(|(_, v)| **v != 0).map(|(i, v)| (i * 8, *v)).collect();
        const NONE: usize = usize::MAX;
        const NANOS: usize = u32::MAX as usize;
        assert_eq!(set, [
            (0, 2), (0xb0, NONE), (0xd8, 8), (0xf0, 8), (0x100, NONE), (0x148, NONE), (0x160, NONE), (0x178, NONE), (0x1b0, NONE), (0x1e0, NONE), (0x1f8, NONE), (0x210, NONE),
            (0x230, NANOS), (0x240, NANOS), (0x250, NANOS), (0x2b0, 1 << 24),
        ]);

        let asked = Request { reason: Some("spam".into()), ..plain };
        let pairs = [[borrowed("limit"), borrowed("50")]];
        let o = options(&asked, &pairs, None);
        assert_eq!((o[0xd8 / 8], o[0xe0 / 8]), (pairs.as_ptr() as usize, 1));
        assert_eq!((o[0x148 / 8], o[0x158 / 8]), (4, 4));
        assert_eq!(std::mem::size_of::<[PhxString; 2]>(), 0x30);
    }

    #[test]
    fn only_the_polled_request_is_a_plugins() {
        let answers = Answers::default();
        assert!(polling().is_none());
        {
            let _polling = Polling::of(&answers);
            assert!(polling().is_some_and(|a| Arc::ptr_eq(&a, &answers)));
        }
        assert!(polling().is_none());
        assert!(!available());
        assert_eq!((LISTENER.size, JOB.size), (0, 0), "Phoenix would free Evi's memory");
    }

    #[test]
    fn a_panic_of_evis_doesnt_reach_phoenix() {
        let strong = std::sync::atomic::AtomicUsize::new(1);
        let answers = Answers::default();
        assert!(guarded::<()>("a test", || panic!("on purpose")).is_none());
        guarded::<()>("a test", || {
            let _held = crate::lock(&answers);
            panic!("on purpose, holding the answer");
        });
        assert!(answers.is_poisoned());
        *crate::lock(&answers) = Some(Ok(answer(204, &[], "")));

        let heard = Arc::new(Mutex::new(Vec::new()));
        let job = |done: Done| {
            let request = Request { method: "GET", path: "/users/@me".into(), query: Vec::new(), body: None, reason: None };
            let options = options(&request, &[], None);
            let _client = unsafe { KeptClient::new(&strong as *const _ as usize) };
            Box::new(Job { execute: None, _client, options, _pairs: Vec::new(), _request: request, has_body: false, answers: answers.clone(), done: Some(done) })
        };
        // The answer that's there, then none
        for _ in 0..2 {
            let heard = heard.clone();
            let dropped = job(Box::new(move |answer: Result<Answer, String>| {
                crate::lock(&heard).push(answer.map(|a| a.status));
                panic!("on purpose, hearing the answer");
            }));
            unsafe { drop_box::<Job>(Box::into_raw(dropped).cast()) };
        }
        assert_eq!(*crate::lock(&heard), [Ok(204), Err("Phoenix dropped the request".to_string())]);
        assert_eq!(strong.load(Ordering::Relaxed), 1, "what the request kept is let go all the same");
    }

    fn answer(status: u16, headers: &[(&str, &str)], body: &str) -> Answer {
        Answer { status, headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), body: body.into() }
    }

    #[test]
    fn a_wait_is_whole_milliseconds() {
        assert_eq!([0.0001, 0.25, 1.0, 1.2345, 86_400.0].map(wait_ms), [Some(1), Some(250), Some(1_000), Some(1_235), Some(86_400_000)]);
        for none in [0.0, -0.0, -1.0, 86_400.1, 1e300, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(wait_ms(none), None, "{none}");
        }
    }

    #[test]
    fn the_wait_is_the_bodys_then_the_headers() {
        let wait = |headers: &[(&str, &str)], body: &str| retry_after_ms(&answer(429, headers, body));
        assert_eq!(wait(&[("retry-after", "2")], r#"{"retry_after": 1.2345}"#), Some(1_235));
        assert_eq!(wait(&[("Retry-After", " 2 ")], "<html>"), Some(2_000));
        assert_eq!(wait(&[("RETRY-AFTER", "0.5")], r#"{"message": "slow down"}"#), Some(500));
        assert_eq!(wait(&[("x-ratelimit-reset-after", "2")], "{}"), None);
        assert_eq!(wait(&[], ""), None);
        // What's no wait in the body leaves it to the header
        for body in [r#"{"retry_after": 0}"#, r#"{"retry_after": -1}"#, r#"{"retry_after": 90000}"#, r#"{"retry_after": "1"}"#, r#"{"retry_after": null}"#] {
            assert_eq!(wait(&[("retry-after", "3")], body), Some(3_000), "{body}");
        }
        for header in ["NaN", "inf", "-inf", "0", "-5", "90000", "Wed, 21 Oct 2026 07:28:00 GMT", ""] {
            assert_eq!(wait(&[("retry-after", header)], "{}"), None, "{header}");
        }
    }

    #[test]
    fn an_error_is_what_discord_says() {
        let e = accepted(answer(403, &[], r#"{"message": "Missing Access", "code": 50001}"#)).unwrap_err();
        assert_eq!((e.status, e.code, e.retry_after_ms, e.message.as_str()), (Some(403), Some(50_001), None, "Missing Access"));
        // 0 is Discord's code for "nothing more to say"
        let e = accepted(answer(404, &[], r#"{"message": "404: Not Found", "code": 0}"#)).unwrap_err();
        assert_eq!((e.code, e.to_string().as_str()), (None, "HTTP 404: 404: Not Found"));
        // An answer that isn't Discord's isn't quoted
        assert_eq!(accepted(answer(502, &[], "<html>secret</html>")).unwrap_err().to_string(), "HTTP 502");
        assert_eq!(accepted(answer(429, &[("retry-after", "1")], "")).unwrap_err().to_string(), "HTTP 429: rate limited (retry_after_ms=1000)");
        assert_eq!(accepted(answer(400, &[], r#"{"message": "a\nb"}"#)).unwrap_err().message, "ab");
        assert!(accepted(answer(302, &[], "")).is_err());
        for fine in [200, 202, 204] {
            assert!(accepted(answer(fine, &[], "")).is_ok());
        }
    }

    #[test]
    fn errors_read_as_plugins_expect() {
        let e = |status, code, retry_after_ms, message: &str| HttpError { status, code, retry_after_ms, message: message.into() }.to_string();
        assert_eq!(e(Some(403), Some(50_001), None, "Missing Access"), "HTTP 403: Missing Access (code=50001)");
        assert_eq!(e(Some(429), Some(20_028), Some(1_500), "rate limited"), "HTTP 429: rate limited (code=20028) (retry_after_ms=1500)");
        assert_eq!(e(Some(500), None, None, "HTTP 500"), "HTTP 500");
        assert_eq!(e(None, None, None, "Discord didn't answer in time"), "Discord didn't answer in time");
        use history_ops::NoClient::*;
        assert_eq!(HttpError::not_sent(Busy).to_string(), "HTTP 503: Discord isn't ready, nothing was sent: Phoenix's cache stayed busy (retry_after_ms=2000)");
        // Another account's request isn't one to try again
        assert_eq!(HttpError::not_sent(Account).to_string(), "nothing was sent: Phoenix shows another account");
    }

    #[test]
    fn the_log_names_no_ids() {
        assert_eq!(shape("/users/@me/connections/spotify/someone/access-token"), "/users/@me/connections/spotify/#/access-token");
        assert_eq!(shape("/channels/123/messages/456?around=7"), "/channels/#/messages/#");
        assert_eq!(shape("/something/else"), "/#/#");
    }

    #[test]
    fn nothing_is_asked_without_phoenix() {
        let request = Request { method: "GET", path: "/users/@me".into(), query: Vec::new(), body: None, reason: None };
        let e = ask(Some(1), request, Duration::from_secs(60)).unwrap_err();
        assert_eq!((e.status, e.retry_after_ms), (None, None));
        assert_eq!(client_http(), None);
        assert!(json(&answer(200, &[], "secret")).is_err_and(|e| !e.message.contains("secret")));
    }

    #[test]
    fn requests_need_no_quests() {
        let g = group();
        assert!(g.hook.is_none());
        assert_eq!(g.layout.values, [CLIENT_HTTP]);
    }
}
