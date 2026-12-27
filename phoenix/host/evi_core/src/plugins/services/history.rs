//! Account-scoped message history & local full-text search service.
//!
//! Backs synchronous cache-only queries (`Query::History`, `Query::HistorySearch`) and
//! asynchronous cancellable jobs (`Action::HistoryFetch`, `Action::HistorySearch`,
//! `Action::HistoryCancel`) over Phoenix's read-only WAL `cache.sqlite` (`messages`,
//! `message_windows`, `messages_fts`, `channels`, `pins`) plus live `LOAD_MESSAGES_SUCCESS`
//! arrivals.
//!
//! Your yes to `chats::SAVED` is for what's on this PC. What a job asks Discord for (`backfill`,
//! `search_discord`) also takes the route in the plugin's `API` list and your yes to that, as if the
//! plugin asked itself (`rest::Permit`). Without them it stays with the cache, or is refused when
//! it's `FetchPolicy::NetworkOnly`.
use super::{rest::{self, Permit}, send, Ticket, LOADED};
use crate::host::HostCtx;
use crate::native_ui::{history_ops, messages, rest::HttpError};
use evi_plugin::{
    data::JsonExt,
    extensions::{history::*, Error, Event},
};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, LazyLock, Mutex,
    },
    time::{Duration, Instant},
};

/// Synchronous `Query::History` / `Query::HistorySearch` result cap (never stall UI threads).
const SYNC_MAX_LIMIT: u32 = 200;
/// Maximum concurrent async history/search jobs allowed per plugin instance.
const MAX_JOBS_PER_PLUGIN: usize = 2;
/// Maximum messages streamed per `Event::HistoryPage` chunk during async search.
const STREAM_CHUNK_SIZE: usize = 200;
/// Bounded timeout while awaiting a `LOAD_MESSAGES_SUCCESS` arrival after `trigger_fetch`.
const NETWORK_WAIT_TIMEOUT: Duration = Duration::from_millis(2_500);
/// Poll slice while waiting on the condvar so cancellation and account switches take effect fast.
const NETWORK_POLL_STEP: Duration = Duration::from_millis(50);
/// Maximum tombstoned message IDs tracked per channel in memory.
const MAX_TOMBSTONES_PER_CHANNEL: usize = 4_096;
/// Maximum recently loaded messages kept per channel from live `LOAD_MESSAGES_SUCCESS`.
const MAX_RECENT_LOADED_PER_CHANNEL: usize = 200;
/// Discord snowflake epoch (`2015-01-01T00:00:00.000Z`) in Unix milliseconds.
const DISCORD_EPOCH_MS: u64 = 1_420_070_400_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct JobKey {
    ctx_ptr: usize,
    tag: u32,
}

struct JobHandle {
    plugin_id: String,
    cancel: Arc<AtomicBool>,
}

static JOBS: LazyLock<Mutex<HashMap<JobKey, JobHandle>>> = LazyLock::new(Default::default);

#[derive(Default)]
struct LiveState {
    /// Active waiters listening for `LOAD_MESSAGES_SUCCESS` on a channel: `(id, channel, inbox)`.
    waiters: Vec<(u64, u64, Vec<Value>)>,
    next_waiter: u64,
    /// Bounded recent messages delivered via `history.rs` (bridges network fetch before SQLite flush).
    recent: HashMap<u64, VecDeque<Value>>,
    /// Channel-scoped deleted message tombstones so stale SQLite rows are not resurrected.
    deleted: HashMap<u64, (HashSet<u64>, VecDeque<u64>)>,
}

static LIVE: LazyLock<(Mutex<LiveState>, Condvar)> = LazyLock::new(|| (Mutex::new(LiveState::default()), Condvar::new()));

// ---- Public Service Entry Points ----------------------------------------------------------------

/// Synchronous cache-only history lookup backing `Query::History`.
pub(crate) fn query(req: &HistoryRequest) -> Result<HistoryPage, Error> {
    req.validate().map_err(Error::Invalid)?;
    if req.policy != FetchPolicy::CacheOnly {
        return Err(Error::Invalid("synchronous Query::History requires FetchPolicy::CacheOnly".into()));
    }
    let account = crate::discord::confirmed().ok_or(Error::Refused)?;
    query_for_account(account, req, Some(SYNC_MAX_LIMIT))
}

/// Synchronous cache-only / FTS5 local search backing `Query::HistorySearch`.
pub(crate) fn search(q: &SearchQuery) -> Result<HistoryPage, Error> {
    q.validate().map_err(Error::Invalid)?;
    if q.policy != FetchPolicy::CacheOnly {
        return Err(Error::Invalid("synchronous Query::HistorySearch requires FetchPolicy::CacheOnly".into()));
    }
    let account = crate::discord::confirmed().ok_or(Error::Refused)?;
    search_for_account(account, q, Some(SYNC_MAX_LIMIT))
}

/// Starts an async, cancellable channel history or pin fetch backing `Action::HistoryFetch`.
pub(crate) fn start_fetch(ctx: &Arc<HostCtx>, tag: u32, req: HistoryRequest) -> Result<(), Error> {
    req.validate().map_err(Error::Invalid)?;
    let ticket = Ticket::capture(ctx)?;
    let account = crate::discord::confirmed().ok_or(Error::Refused)?;
    let (key, cancel) = register_job(ctx, tag)?;
    let ctx_cloned = Arc::clone(ctx);

    let spawn = std::thread::Builder::new()
        .name(format!("evi-hist-{tag}"))
        .spawn(move || {
            let _guard = JobCleanup(key);
            run_fetch_job(&ctx_cloned, ticket, account, tag, req, &cancel);
        });
    if spawn.is_err() {
        unregister_job(key);
        return Err(Error::Failed("could not spawn history worker".into()));
    }
    Ok(())
}

/// Starts an async, cancellable message search job backing `Action::HistorySearch`.
pub(crate) fn start_search(ctx: &Arc<HostCtx>, tag: u32, query: SearchQuery) -> Result<(), Error> {
    query.validate().map_err(Error::Invalid)?;
    let ticket = Ticket::capture(ctx)?;
    let account = crate::discord::confirmed().ok_or(Error::Refused)?;
    let (key, cancel) = register_job(ctx, tag)?;
    let ctx_cloned = Arc::clone(ctx);

    let spawn = std::thread::Builder::new()
        .name(format!("evi-srch-{tag}"))
        .spawn(move || {
            let _guard = JobCleanup(key);
            run_search_job(&ctx_cloned, ticket, account, tag, query, &cancel);
        });
    if spawn.is_err() {
        unregister_job(key);
        return Err(Error::Failed("could not spawn search worker".into()));
    }
    Ok(())
}

/// Cancels an in-flight history or search job owned by `ctx` for `tag`.
pub(crate) fn cancel(ctx: &HostCtx, tag: u32) -> Result<(), Error> {
    let key = JobKey { ctx_ptr: ctx as *const HostCtx as usize, tag };
    if let Ok(jobs) = JOBS.lock() {
        if let Some(handle) = jobs.get(&key) {
            handle.cancel.store(true, Ordering::Release);
            LIVE.1.notify_all();
        }
    }
    Ok(())
}

/// Called from `crate::history` whenever Phoenix loads a channel message page (`LOAD_MESSAGES_SUCCESS`).
pub(crate) fn on_loaded_page(channel: u64, messages: &[Value]) {
    if channel == 0 || messages.is_empty() {
        return;
    }
    let Ok(mut state) = LIVE.0.lock() else { return };
    // Record into bounded per-channel recent ring (only when active waiters exist or ring already tracked).
    if !state.waiters.is_empty() || state.recent.contains_key(&channel) {
        let ring = state.recent.entry(channel).or_default();
        for msg in messages {
            if ring.len() >= MAX_RECENT_LOADED_PER_CHANNEL {
                ring.pop_front();
            }
            ring.push_back(msg.clone());
        }
    }
    let mut woke = false;
    for (_, ch, inbox) in &mut state.waiters {
        if *ch == channel {
            inbox.extend(messages.iter().cloned());
            woke = true;
        }
    }
    if woke {
        LIVE.1.notify_all();
    }
}

/// Records deleted message IDs for `channel` so stale `cache.sqlite` rows are never resurrected.
pub(crate) fn record_deleted(channel: u64, ids: &[u64]) {
    if channel == 0 || ids.is_empty() {
        return;
    }
    let Ok(mut state) = LIVE.0.lock() else { return };
    let state = &mut *state;
    let (set, order) = state.deleted.entry(channel).or_default();
    for &id in ids {
        if id == 0 {
            continue;
        }
        if set.insert(id) {
            order.push_back(id);
            while order.len() > MAX_TOMBSTONES_PER_CHANNEL {
                if let Some(old) = order.pop_front() {
                    set.remove(&old);
                }
            }
        }
    }
    if let Some(ring) = state.recent.get_mut(&channel) {
        ring.retain(|m| m["id"].snowflake().is_none_or(|id| !set.contains(&id)));
    }
}

/// Cancels all in-flight jobs belonging to a specific plugin (called on plugin unload).
pub(crate) fn cancel_plugin(plugin_id: &str) {
    if let Ok(jobs) = JOBS.lock() {
        for handle in jobs.values() {
            if handle.plugin_id == plugin_id {
                handle.cancel.store(true, Ordering::Release);
            }
        }
    }
    LIVE.1.notify_all();
}

/// Cancels all in-flight jobs and clears account-scoped state (called on account switch / `LOGOUT`).
pub(crate) fn cancel_all() {
    if let Ok(jobs) = JOBS.lock() {
        for handle in jobs.values() {
            handle.cancel.store(true, Ordering::Release);
        }
    }
    if let Ok(mut state) = LIVE.0.lock() {
        state.recent.clear();
        state.deleted.clear();
    }
    history_ops::reset();
    LIVE.1.notify_all();
}

// ---- Job Registry & Delivery Helpers ------------------------------------------------------------

fn register_job(ctx: &Arc<HostCtx>, tag: u32) -> Result<(JobKey, Arc<AtomicBool>), Error> {
    let key = JobKey { ctx_ptr: Arc::as_ptr(ctx) as usize, tag };
    let mut jobs = JOBS.lock().map_err(|_| Error::Refused)?;
    if jobs.contains_key(&key) {
        return Err(Error::Taken);
    }
    let active_for_plugin = jobs.keys().filter(|k| k.ctx_ptr == key.ctx_ptr).count();
    if active_for_plugin >= MAX_JOBS_PER_PLUGIN {
        return Err(Error::Refused);
    }
    let cancel = Arc::new(AtomicBool::new(false));
    jobs.insert(key, JobHandle { plugin_id: ctx.id.clone(), cancel: Arc::clone(&cancel) });
    Ok((key, cancel))
}

fn unregister_job(key: JobKey) {
    if let Ok(mut jobs) = JOBS.lock() {
        jobs.remove(&key);
    }
}

struct JobCleanup(JobKey);
impl Drop for JobCleanup {
    fn drop(&mut self) {
        unregister_job(self.0);
    }
}

fn emit(ctx: &HostCtx, ticket: Ticket, event: &Event) -> bool {
    let Ok(loaded) = LOADED.read() else { return false };
    let Some(plugin) = loaded.iter().find(|l| std::ptr::eq(ctx, &*l.ctx)) else { return false };
    if !ticket.valid(ctx) || !ctx.alive.try_read().is_ok_and(|alive| *alive) {
        return false;
    }
    unsafe { send(plugin.vt, event) };
    true
}

/// Ends a job that never started
pub(super) fn refuse(ctx: &HostCtx, ticket: Ticket, tag: u32, error: Error) {
    let _ = emit(ctx, ticket, &Event::HistoryDone { tag, result: Err(error) });
}

fn run_fetch_job(
    ctx: &Arc<HostCtx>,
    ticket: Ticket,
    account: u64,
    tag: u32,
    req: HistoryRequest,
    cancel: &AtomicBool,
) {
    let oldest_first = matches!(req.mode, HistoryMode::After { .. } | HistoryMode::Range { .. });
    let mut pages_fetched: u32 = 0;

    if cancel.load(Ordering::Acquire) {
        let mut page = HistoryPage {
            complete: false,
            partial_reason: Some(PartialReason::Cancelled),
            ..Default::default()
        };
        page.normalize(oldest_first);
        let _ = emit(ctx, ticket, &Event::HistoryDone {
            tag,
            result: Ok(HistoryResult { page, pages_fetched: 0, cancelled: true }),
        });
        return;
    }

    let mut page = if req.policy == FetchPolicy::NetworkOnly {
        HistoryPage { source: HistorySource::Network, ..Default::default() }
    } else {
        match query_for_account(account, &req, None) {
            Ok(p) => {
                pages_fetched = 1;
                p
            }
            Err(e) => {
                let _ = emit(ctx, ticket, &Event::HistoryDone { tag, result: Err(e) });
                return;
            }
        }
    };

    if !ticket.valid(ctx) {
        return;
    }

    if pages_fetched > 0 {
        let _ = emit(ctx, ticket, &Event::HistoryProgress {
            tag,
            progress: HistoryProgress {
                fetched: page.messages.len() as u32,
                total_estimate: mode_target_limit(&req.mode),
                source: page.source,
            },
        });
        if !page.messages.is_empty() {
            let _ = emit(ctx, ticket, &Event::HistoryPage { tag, page: page.clone() });
        }
    }

    if req.policy != FetchPolicy::CacheOnly && !page.complete && !cancel.load(Ordering::Acquire) {
        let channel = req.channel.get();
        let http = messages::available();
        // Phoenix's own loading of a chat's latest messages, where Evi can't ask Discord
        let native = !http && matches!(req.mode, HistoryMode::Latest { .. }) && history_ops::has_client();
        let load = |permit: &Permit, slice, asked| {
            if http {
                return messages::fetch(channel, slice, asked, |r| permit.ask(r, |r| messages::send(account, r))).map(Loaded::Whole);
            }
            fetch_via_native(ctx, ticket, channel, cancel)
                .map(Loaded::Some)
                .ok_or_else(|| HttpError::new("Phoenix loaded nothing"))
        };
        let added = match (http || native, req.policy) {
            (true, _) => backfill(ctx, &req, &mut page, cancel, load),
            (false, FetchPolicy::NetworkOnly) => Err(Error::Unsupported),
            (false, _) => Ok(None),
        };
        match added {
            Ok(None) => {}
            Ok(Some(net_page)) => {
                pages_fetched = pages_fetched.saturating_add(1);
                if !net_page.messages.is_empty() {
                    let _ = emit(ctx, ticket, &Event::HistoryPage { tag, page: net_page });
                }
                let _ = emit(ctx, ticket, &Event::HistoryProgress {
                    tag,
                    progress: HistoryProgress {
                        fetched: page.messages.len() as u32,
                        total_estimate: mode_target_limit(&req.mode),
                        source: page.source,
                    },
                });
            }
            // Cancelled: that's how it ends, below
            Err(_) if cancel.load(Ordering::Acquire) => {}
            Err(e) => {
                let _ = emit(ctx, ticket, &Event::HistoryDone { tag, result: Err(e) });
                return;
            }
        }

        // If still incomplete and no specific reason (e.g. GapDetected/Truncated) is set, report CacheOnly.
        if !page.complete && page.partial_reason.is_none() {
            page.partial_reason = Some(PartialReason::CacheOnly);
        }
    }

    if !ticket.valid(ctx) {
        return;
    }

    let cancelled = cancel.load(Ordering::Acquire);
    if cancelled {
        page.complete = false;
        page.partial_reason = Some(PartialReason::Cancelled);
    }

    let _ = emit(ctx, ticket, &Event::HistoryDone {
        tag,
        result: Ok(HistoryResult { page, pages_fetched, cancelled }),
    });
}

fn run_search_job(
    ctx: &Arc<HostCtx>,
    ticket: Ticket,
    account: u64,
    tag: u32,
    query: SearchQuery,
    cancel: &AtomicBool,
) {
    if cancel.load(Ordering::Acquire) {
        let page = HistoryPage {
            complete: false,
            partial_reason: Some(PartialReason::Cancelled),
            ..Default::default()
        };
        let _ = emit(ctx, ticket, &Event::HistoryDone {
            tag,
            result: Ok(HistoryResult { page, pages_fetched: 0, cancelled: true }),
        });
        return;
    }

    let mut page = if query.policy == FetchPolicy::NetworkOnly {
        HistoryPage { source: HistorySource::Network, ..Default::default() }
    } else {
        match search_for_account(account, &query, None) {
            Ok(p) => p,
            Err(e) => {
                let _ = emit(ctx, ticket, &Event::HistoryDone { tag, result: Err(e) });
                return;
            }
        }
    };

    if !ticket.valid(ctx) {
        return;
    }

    if query.policy != FetchPolicy::CacheOnly && !cancel.load(Ordering::Acquire) {
        let searched = match (messages::available(), query.policy) {
            (true, _) => search_discord(ctx, &query, server_of(query.scope), &mut page, cancel, |r| messages::send(account, r)),
            (false, FetchPolicy::NetworkOnly) => Err(Error::Unsupported),
            (false, _) => Ok(()),
        };
        match searched {
            Err(e) if !cancel.load(Ordering::Acquire) => {
                let _ = emit(ctx, ticket, &Event::HistoryDone { tag, result: Err(e) });
                return;
            }
            _ => {}
        }
        if !ticket.valid(ctx) {
            return;
        }
        if !page.complete && page.partial_reason.is_none() {
            page.partial_reason = Some(PartialReason::CacheOnly);
        }
    }

    let mut pages_fetched = 0u32;
    let total = page.messages.len() as u32;
    for chunk in page.messages.chunks(STREAM_CHUNK_SIZE) {
        if cancel.load(Ordering::Acquire) || !ticket.valid(ctx) {
            break;
        }
        pages_fetched = pages_fetched.saturating_add(1);
        let chunk_page = HistoryPage {
            messages: chunk.to_vec(),
            complete: false,
            partial_reason: page.partial_reason,
            retry_after_ms: page.retry_after_ms,
            oldest_id: chunk.iter().filter_map(|m| m["id"].snowflake()).min(),
            newest_id: chunk.iter().filter_map(|m| m["id"].snowflake()).max(),
            total_results: page.total_results,
            source: page.source,
            ..Default::default()
        };
        let _ = emit(ctx, ticket, &Event::HistoryPage { tag, page: chunk_page });
        let _ = emit(ctx, ticket, &Event::HistoryProgress {
            tag,
            progress: HistoryProgress {
                fetched: (pages_fetched as usize * STREAM_CHUNK_SIZE).min(total as usize) as u32,
                total_estimate: Some(total),
                source: page.source,
            },
        });
    }

    if !ticket.valid(ctx) {
        return;
    }

    let cancelled = cancel.load(Ordering::Acquire);
    if cancelled {
        page.complete = false;
        page.partial_reason = Some(PartialReason::Cancelled);
    }

    let _ = emit(ctx, ticket, &Event::HistoryDone {
        tag,
        result: Ok(HistoryResult { page, pages_fetched: pages_fetched.max(1), cancelled }),
    });
}

/// Messages a job got from Discord
enum Loaded {
    /// All that Discord has of what was asked for
    Whole(Vec<Value>),
    /// What Phoenix chose to load
    Some(Vec<Value>),
}

/// The messages Discord is asked for, and how many: at most 100 at once. A range goes on from its old
/// end, as a page over its limit keeps the oldest. `None`: there's no route for it here.
fn slice_of(mode: &HistoryMode) -> Option<(messages::Page, u16)> {
    let (slice, limit) = match *mode {
        HistoryMode::Latest { limit } => (messages::Page::Latest, limit),
        HistoryMode::Before { id, limit } => (messages::Page::Before(id.get()), limit),
        HistoryMode::After { id, limit } => (messages::Page::After(id.get()), limit),
        HistoryMode::Around { id, limit } => (messages::Page::Around(id.get()), limit),
        HistoryMode::Single { id } => (messages::Page::Around(id.get()), 1),
        HistoryMode::Range { from, to, max_messages } => (messages::Page::After((from.min(to).get() - 1).max(1)), max_messages),
        _ => return None,
    };
    Some((slice, limit.min(100) as u16))
}

/// Whether Discord's answer to `slice_of` is all that was wanted
fn covers(mode: &HistoryMode, found: &[Value], asked: u16) -> bool {
    let all = found.len() < usize::from(asked);
    let ids = || found.iter().filter_map(|m| m["id"].snowflake());
    match *mode {
        HistoryMode::Latest { limit } | HistoryMode::Before { limit, .. } | HistoryMode::After { limit, .. } => all || limit <= u32::from(asked),
        HistoryMode::Around { limit, .. } => limit <= u32::from(asked),
        HistoryMode::Single { id } => ids().any(|i| i == id.get()),
        HistoryMode::Range { from, to, .. } => all || ids().any(|i| i >= from.max(to).get()),
        _ => false,
    }
}

/// Why a page has only the cache's messages, when Discord's error says it
fn partial(e: &HttpError) -> Option<PartialReason> {
    match e.status {
        Some(403) => Some(PartialReason::PermissionDenied),
        Some(429) => Some(PartialReason::RateLimited),
        _ => None,
    }
}

/// `page` stays with the cache's messages because of `e`
fn left_with(page: &mut HistoryPage, e: &HttpError) {
    page.partial_reason = partial(e).or(page.partial_reason);
    page.retry_after_ms = e.retry_after_ms.filter(|_| e.status == Some(429));
}

/// Adds Discord's messages to `page`: what was added, `None` when it stays with the cache. `load` only
/// runs with a permit, which it's to ask Discord through.
fn backfill(
    ctx: &Arc<HostCtx>,
    req: &HistoryRequest,
    page: &mut HistoryPage,
    cancel: &AtomicBool,
    load: impl FnOnce(&Permit, messages::Page, u16) -> Result<Loaded, HttpError>,
) -> Result<Option<HistoryPage>, Error> {
    let only = req.policy == FetchPolicy::NetworkOnly;
    let channel = req.channel.get();
    let Some((slice, asked)) = slice_of(&req.mode) else { return if only { Err(Error::Unsupported) } else { Ok(None) } };
    let request = messages::page_request(channel, slice, asked).map_err(|e| Error::Invalid(e.to_string()))?;
    let loaded = match Permit::wait(ctx, &request, || cancel.load(Ordering::Acquire)) {
        Ok(permit) => load(&permit, slice, asked),
        Err(why) => return if only { Err(rest::refused(ctx, &request, why)) } else { Ok(None) },
    };
    let (found, whole) = match loaded {
        Ok(Loaded::Whole(found)) => (found, true),
        Ok(Loaded::Some(found)) => (found, false),
        // An empty page would read as "no messages"
        Err(e) if only => return Err(Error::Failed(e.to_string())),
        Err(e) => {
            left_with(page, &e);
            return Ok(None);
        }
    };
    let covered = whole && covers(&req.mode, &found, asked);
    let more = found.len() >= usize::from(asked);
    if covered {
        // Between Discord's messages and the cache's beyond them there may be some neither has. The
        // deleted ones count here: Discord's page reached that far. What it left out among its own is
        // gone, except an answer only you see, which it never gives.
        let has: HashSet<u64> = found.iter().filter_map(|m| m["id"].snowflake()).collect();
        let (oldest, newest) = (has.iter().min().copied(), has.iter().max().copied());
        // Up to now: what's newer came since Discord answered
        let up_to_now = match req.mode {
            HistoryMode::Latest { .. } => true,
            HistoryMode::After { .. } | HistoryMode::Range { .. } => !more,
            _ => false,
        };
        let there = |m: &Value, id| has.contains(&id) || (up_to_now && newest.is_some_and(|newest| newest < id)) || m["flags"].as_u64().unwrap_or(0) & 64 != 0;
        let from_oldest = |id| oldest.is_some_and(|oldest| oldest <= id);
        let to_newest = |id| newest.is_some_and(|newest| id <= newest);
        page.messages.retain(|m| {
            m["id"].snowflake().is_some_and(|id| there(m, id) && match req.mode {
                HistoryMode::Latest { .. } | HistoryMode::Before { .. } => !more || from_oldest(id),
                HistoryMode::After { .. } => !more || to_newest(id),
                HistoryMode::Around { .. } => from_oldest(id) && to_newest(id),
                _ => true,
            })
        });
    }
    let oldest_first = matches!(req.mode, HistoryMode::After { .. } | HistoryMode::Range { .. });
    let mut net = HistoryPage {
        messages: filter_messages_for_mode(found, req, &snapshot_deleted_for_channel(channel)),
        source: HistorySource::Network,
        ..Default::default()
    };
    net.normalize(oldest_first);
    if only {
        *page = net.clone();
    } else {
        page.merge(net.clone(), oldest_first);
    }
    // What the limit cuts off is more to load, also when Discord has none beyond its own
    let trimmed = mode_target_limit(&req.mode).is_some_and(|limit| page.messages.len() > limit as usize);
    trim_page_to_mode_limit(page, &req.mode, oldest_first);
    if whole {
        // Not all of it when one of Discord's had to make room for one of the cache's
        let kept: HashSet<u64> = page.messages.iter().filter_map(|m| m["id"].snowflake()).collect();
        let covered = covered && net.messages.iter().filter_map(|m| m["id"].snowflake()).all(|id| kept.contains(&id));
        match req.mode {
            HistoryMode::Latest { .. } | HistoryMode::Before { .. } => page.has_more_before = more || trimmed,
            HistoryMode::After { .. } => page.has_more_after = more || trimmed,
            HistoryMode::Range { .. } => page.has_more_after |= !covered || trimmed,
            _ => {}
        }
        page.complete = covered;
        page.partial_reason = if covered { None } else { page.partial_reason.or(Some(PartialReason::Truncated)) };
    }
    Ok(Some(net))
}

/// Puts found messages in the order asked for, each once. Discord's own order is its relevance.
fn arrange(page: &mut HistoryPage, sort: SearchSort) {
    if sort != SearchSort::Relevance {
        return page.normalize(sort == SearchSort::Oldest);
    }
    let mut seen = HashSet::new();
    page.messages.retain(|m| m["id"].snowflake().is_some_and(|id| seen.insert(id)));
    (page.oldest_id, page.newest_id) = (seen.iter().min().copied(), seen.iter().max().copied());
}

/// The server of the channel a search is in. `None`: a DM, or no channel.
fn server_of(scope: SearchScope) -> Option<u64> {
    let SearchScope::Channel(channel) = scope else { return None };
    crate::discord::guild_of(&channel.to_string())?.parse().ok().filter(|id| *id != 0)
}

/// Where Discord is to search. Its channel route is for DMs only: a server's channel (`server`) is
/// searched through its server.
fn search_place(scope: SearchScope, server: Option<u64>) -> Option<messages::SearchIn> {
    match (scope, server) {
        (SearchScope::Channel(_), Some(server)) => Some(messages::SearchIn::Guild(server)),
        (SearchScope::Channel(c), None) => Some(messages::SearchIn::Channel(c.get())),
        (SearchScope::Guild(g), _) => Some(messages::SearchIn::Guild(g.get())),
        _ => None,
    }
}

/// Adds what Discord finds to `page`, or leaves it with the cache's. `server`: `server_of` the
/// query's scope. `send` makes a request the permit let through.
fn search_discord(
    ctx: &Arc<HostCtx>,
    query: &SearchQuery,
    server: Option<u64>,
    page: &mut HistoryPage,
    cancel: &AtomicBool,
    mut send: impl FnMut(rest::Request) -> Result<rest::Answer, HttpError>,
) -> Result<(), Error> {
    let only = query.policy == FetchPolicy::NetworkOnly;
    let Some(place) = search_place(query.scope, server) else { return if only { Err(Error::Unsupported) } else { Ok(()) } };
    let pairs = build_http_search_query(query, place);
    let request = messages::search_request(place, &pairs).map_err(|e| Error::Invalid(e.to_string()))?;
    let cancelled = || cancel.load(Ordering::Acquire);
    let permit = match Permit::wait(ctx, &request, cancelled) {
        Ok(permit) => permit,
        Err(why) => return if only { Err(rest::refused(ctx, &request, why)) } else { Ok(()) },
    };
    // The channel searched isn't among those wanted, or its first id is after its last (an id and a
    // time can disagree): nothing can match, as in the cache's search
    let elsewhere = matches!(query.scope, SearchScope::Channel(c) if !query.channel_ids.is_empty() && !query.channel_ids.contains(&c));
    if elsewhere || matches!(id_bounds(query), (Some(from), Some(to)) if from > to) {
        *page = HistoryPage { complete: true, total_results: Some(0), source: page.source, ..Default::default() };
        return Ok(());
    }
    let ask = |r| if cancelled() { Err(HttpError::new("cancelled")) } else { permit.ask(r, &mut send) };
    let sleep = |time| {
        let until = Instant::now() + time;
        while !cancelled() && Instant::now() < until {
            std::thread::sleep(NETWORK_POLL_STEP.min(until.saturating_duration_since(Instant::now())));
        }
    };
    let found = match messages::search(place, &pairs, ask, sleep) {
        Ok(found) => found,
        // An empty page would read as "no matches"
        Err(e) if only => return Err(Error::Failed(e.to_string())),
        Err(e) => {
            left_with(page, &e);
            return Ok(());
        }
    };
    if found.indexing_retry_after_ms.is_some() {
        page.complete = false;
        page.partial_reason = Some(PartialReason::Indexing);
        return Ok(());
    }
    let deleted = snapshot_all_deleted();
    let count = found.messages.len() as u64;
    let hits = found.messages.into_iter().filter(|m| {
        let id = |key: &str| m[key].snowflake().unwrap_or(0);
        !deleted.contains(&(id("channel_id"), id("id")))
    });
    let cached = std::mem::take(&mut page.messages);
    // By relevance the first of two copies stays, else the last: Discord's either way
    if query.sort == SearchSort::Relevance {
        page.messages = hits.chain(cached).collect();
    } else {
        page.messages = cached;
        page.messages.extend(hits);
    }
    arrange(page, query.sort);
    page.source = if only { HistorySource::Network } else { HistorySource::Merged };
    page.total_results = found.total_results.or(page.total_results);
    let cap = query.limit as usize;
    let mut whole = found.total_results.is_some_and(|total| total <= count);
    if page.messages.len() > cap {
        page.messages.truncate(cap);
        arrange(page, query.sort);
        whole = false;
    }
    page.complete = whole;
    page.partial_reason = (!whole).then_some(PartialReason::Truncated);
    Ok(())
}

/// The first and the last id a search may find, both included, as `matches_search_filters` has it: the
/// narrower of its ids and its times
fn id_bounds(query: &SearchQuery) -> (Option<u64>, Option<u64>) {
    const LAST_MS: u64 = u64::MAX >> 22;
    let first = |ms: u64| ms.saturating_sub(DISCORD_EPOCH_MS).min(LAST_MS) << 22;
    let last = |ms: u64| match ms.checked_sub(DISCORD_EPOCH_MS) {
        Some(ms) => (ms.min(LAST_MS) << 22) | 0x3f_ffff,
        None => 0,
    };
    let from = query.min_id.map(|id| id.get()).max(query.after_ms.map(first));
    let to = [query.max_id.map(|id| id.get()), query.before_ms.map(last)].into_iter().flatten().min();
    (from, to)
}

/// A search as Discord takes it in `place`. The values are as they are: Phoenix encodes them.
fn build_http_search_query(query: &SearchQuery, place: messages::SearchIn) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    let mut add = |name: &str, value: String| pairs.push((name.to_string(), value));
    if let Some(author) = query.author_id {
        add("author_id", author.to_string());
    }
    if let Some(mentions) = query.mentions {
        add("mentions", mentions.to_string());
    }
    if let Some(text) = query.query.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        add("content", text.into());
    }
    // Several channels are "any of these", so a search in one channel names no other
    let channels = match (&query.scope, place) {
        (SearchScope::Channel(c), messages::SearchIn::Guild(_)) => std::slice::from_ref(c),
        (SearchScope::Channel(_), _) => &[],
        _ => &query.channel_ids[..],
    };
    for channel in channels {
        add("channel_id", channel.to_string());
    }
    for has in &query.has {
        let name = match has {
            SearchHas::Link => "link",
            SearchHas::Embed => "embed",
            SearchHas::File => "file",
            SearchHas::Image => "image",
            SearchHas::Video => "video",
            SearchHas::Sound => "sound",
            SearchHas::Sticker => "sticker",
            SearchHas::Poll => "poll",
            _ => continue,
        };
        add("has", name.into());
    }
    // Discord's are the ids just outside: "after this one" and "before this one"
    let (from, to) = id_bounds(query);
    if let Some(after) = from.map(|id| id.saturating_sub(1)).filter(|id| *id > 0) {
        add("min_id", after.to_string());
    }
    if let Some(before) = to.and_then(|id| id.checked_add(1)) {
        add("max_id", before.to_string());
    }
    if let Some(pinned) = query.pinned {
        add("pinned", pinned.to_string());
    }
    if query.include_nsfw {
        add("include_nsfw", "true".into());
    }
    let (by, order) = match query.sort {
        SearchSort::Oldest => ("timestamp", "asc"),
        SearchSort::Relevance => ("relevance", "desc"),
        _ => ("timestamp", "desc"),
    };
    add("sort_by", by.into());
    add("sort_order", order.into());
    pairs
}

fn fetch_via_native(
    ctx: &HostCtx,
    ticket: Ticket,
    channel: u64,
    cancel: &AtomicBool,
) -> Option<Vec<Value>> {
    if !history_ops::has_client() {
        return None;
    }
    let waiter_id = {
        let mut state = LIVE.0.lock().ok()?;
        state.next_waiter = state.next_waiter.wrapping_add(1).max(1);
        let id = state.next_waiter;
        state.waiters.push((id, channel, Vec::new()));
        id
    };
    struct WaiterGuard(u64);
    impl Drop for WaiterGuard {
        fn drop(&mut self) {
            if let Ok(mut state) = LIVE.0.lock() {
                state.waiters.retain(|(id, _, _)| *id != self.0);
            }
        }
    }
    let _guard = WaiterGuard(waiter_id);

    if !history_ops::trigger_fetch(channel) {
        return None;
    }

    let deadline = Instant::now() + NETWORK_WAIT_TIMEOUT;
    let mut state = LIVE.0.lock().ok()?;
    loop {
        if cancel.load(Ordering::Acquire) || !ticket.valid(ctx) {
            return None;
        }
        if let Some((_, _, inbox)) = state.waiters.iter_mut().find(|(id, _, _)| *id == waiter_id) {
            if !inbox.is_empty() {
                return Some(std::mem::take(inbox));
            }
        }
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        let wait = (deadline - now).min(NETWORK_POLL_STEP);
        let (next, _) = LIVE.1.wait_timeout(state, wait).ok()?;
        state = next;
    }
}

// ---- SQLite Cache Resolution & Opening ----------------------------------------------------------

fn account_db_path(account: u64) -> Option<PathBuf> {
    let db = crate::messages::data_dir()?.join("store").join(account.to_string()).join("cache.sqlite");
    db.is_file().then_some(db)
}

fn open_readonly(path: &Path) -> Result<Connection, Error> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| Error::Failed(format!("failed to open cache.sqlite: {e}")))?;
    let _ = conn.busy_timeout(Duration::from_millis(150));
    let _ = conn.execute_batch("PRAGMA query_only = ON;");
    Ok(conn)
}

fn snapshot_deleted_for_channel(channel: u64) -> HashSet<u64> {
    LIVE.0
        .lock()
        .ok()
        .and_then(|s| s.deleted.get(&channel).map(|(set, _)| set.clone()))
        .unwrap_or_default()
}

fn snapshot_all_deleted() -> HashSet<(u64, u64)> {
    let mut out = HashSet::new();
    if let Ok(state) = LIVE.0.lock() {
        for (&ch, (set, _)) in &state.deleted {
            for &id in set {
                out.insert((ch, id));
            }
        }
    }
    out
}

fn snapshot_recent_for_channel(channel: u64) -> Vec<Value> {
    LIVE.0
        .lock()
        .ok()
        .and_then(|s| s.recent.get(&channel).map(|r| r.iter().cloned().collect()))
        .unwrap_or_default()
}

fn query_for_account(account: u64, req: &HistoryRequest, sync_cap: Option<u32>) -> Result<HistoryPage, Error> {
    let deleted = snapshot_deleted_for_channel(req.channel.get());
    let Some(path) = account_db_path(account) else {
        let oldest_first = matches!(req.mode, HistoryMode::After { .. } | HistoryMode::Range { .. });
        let recent = filter_messages_for_mode(snapshot_recent_for_channel(req.channel.get()), req, &deleted);
        let mut page = HistoryPage {
            messages: recent,
            complete: false,
            partial_reason: Some(PartialReason::CacheOnly),
            source: HistorySource::LocalCache,
            ..Default::default()
        };
        page.normalize(oldest_first);
        return Ok(page);
    };
    let conn = open_readonly(&path)?;
    let mut page = query_db(&conn, req, &deleted, sync_cap)?;
    // Merge any recently loaded messages not yet flushed to SQLite.
    let recent = filter_messages_for_mode(snapshot_recent_for_channel(req.channel.get()), req, &deleted);
    if !recent.is_empty() {
        let oldest_first = matches!(req.mode, HistoryMode::After { .. } | HistoryMode::Range { .. });
        page.messages.extend(recent);
        page.normalize(oldest_first);
        trim_page_to_mode_limit(&mut page, &req.mode, oldest_first);
    }
    Ok(page)
}

fn search_for_account(account: u64, q: &SearchQuery, sync_cap: Option<u32>) -> Result<HistoryPage, Error> {
    let deleted = snapshot_all_deleted();
    let Some(path) = account_db_path(account) else {
        return Ok(HistoryPage {
            complete: false,
            partial_reason: Some(PartialReason::CacheOnly),
            source: HistorySource::LocalCache,
            ..Default::default()
        });
    };
    let conn = open_readonly(&path)?;
    search_db(&conn, q, &deleted, sync_cap)
}

// ---- Core SQLite Query Engine -------------------------------------------------------------------

fn table_exists(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type IN ('table', 'view') AND name = ?1",
        [name],
        |_| Ok(()),
    )
    .optional()
    .ok()
    .flatten()
    .is_some()
}

fn msg_key(channel: u64, id: u64) -> String {
    format!("{channel:020}:{id:020}")
}

fn channel_prefix_bounds(channel: u64) -> (String, String) {
    (format!("{channel:020}:"), format!("{channel:020};"))
}

fn parse_msg_blob(bytes: &[u8]) -> Option<Value> {
    let v: Value = serde_json::from_slice(bytes).ok()?;
    v.is_object().then_some(v)
}

fn accept_msg(msg: &Value, include_ephemeral: bool, deleted: &HashSet<u64>) -> bool {
    let Some(id) = msg["id"].snowflake() else { return false };
    if deleted.contains(&id) {
        return false;
    }
    if !include_ephemeral && (msg["flags"].as_u64().unwrap_or(0) & 64) != 0 {
        return false;
    }
    true
}

fn mode_target_limit(mode: &HistoryMode) -> Option<u32> {
    match *mode {
        HistoryMode::Latest { limit }
        | HistoryMode::Before { limit, .. }
        | HistoryMode::After { limit, .. }
        | HistoryMode::Around { limit, .. } => Some(limit),
        HistoryMode::Range { max_messages, .. } => Some(max_messages),
        HistoryMode::Single { .. } => Some(1),
        HistoryMode::Pins => None,
        _ => None,
    }
}

fn trim_page_to_mode_limit(page: &mut HistoryPage, mode: &HistoryMode, oldest_first: bool) {
    let Some(limit) = mode_target_limit(mode) else { return };
    let cap = limit as usize;
    if page.messages.len() > cap {
        if let HistoryMode::Around { id: middle, .. } = mode {
            page.messages.sort_by_key(|m| m["id"].snowflake().map_or(u64::MAX, |id| id.abs_diff(middle.get())));
        }
        page.messages.truncate(cap);
        page.normalize(oldest_first);
        page.complete = false;
        page.partial_reason = Some(PartialReason::Truncated);
    }
}

fn filter_messages_for_mode(messages: Vec<Value>, req: &HistoryRequest, deleted: &HashSet<u64>) -> Vec<Value> {
    let ch = req.channel.get();
    messages
        .into_iter()
        .filter(|m| {
            if !accept_msg(m, req.include_ephemeral, deleted) {
                return false;
            }
            if let Some(mch) = m["channel_id"].snowflake() {
                if mch != ch {
                    return false;
                }
            }
            let Some(id) = m["id"].snowflake() else { return false };
            match req.mode {
                HistoryMode::Latest { .. } | HistoryMode::Around { .. } => true,
                HistoryMode::Before { id: bound, .. } => id < bound.get(),
                HistoryMode::After { id: bound, .. } => id > bound.get(),
                HistoryMode::Range { from, to, .. } => {
                    let (lo, hi) = (from.get().min(to.get()), from.get().max(to.get()));
                    id >= lo && id <= hi
                }
                HistoryMode::Single { id: target } => id == target.get(),
                HistoryMode::Pins => m["pinned"].as_bool().unwrap_or(false),
                _ => false,
            }
        })
        .collect()
}

/// Coverage interval parsed from Phoenix's `message_windows` (or `meta` `window:*`) table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CoverageWindow {
    oldest: u64,
    newest: u64,
    reached_oldest: bool,
    reached_newest: bool,
}

fn extract_windows_from_json(v: &Value, out: &mut Vec<CoverageWindow>) {
    match v {
        Value::Array(arr) => {
            for item in arr {
                extract_windows_from_json(item, out);
            }
        }
        Value::Object(map) => {
            // Nested list of windows (`{ "windows": [...] }` or `{ "ranges": [...] }`)
            for nested_key in ["windows", "ranges", "segments"] {
                if let Some(nested) = map.get(nested_key) {
                    extract_windows_from_json(nested, out);
                }
            }
            let oldest = ["oldest_id", "min_id", "start_id", "from_id", "oldest", "start", "from", "min"]
                .iter()
                .find_map(|k| map.get(*k).and_then(JsonExt::snowflake));
            let newest = ["newest_id", "max_id", "end_id", "to_id", "newest", "end", "to", "max"]
                .iter()
                .find_map(|k| map.get(*k).and_then(JsonExt::snowflake));
            if let (Some(a), Some(b)) = (oldest, newest) {
                let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                let reached_oldest = map
                    .get("reached_oldest")
                    .and_then(Value::as_bool)
                    .or_else(|| map.get("has_more_before").and_then(Value::as_bool).map(|m| !m))
                    .unwrap_or(false);
                let reached_newest = map
                    .get("reached_newest")
                    .and_then(Value::as_bool)
                    .or_else(|| map.get("has_more_after").and_then(Value::as_bool).map(|m| !m))
                    .unwrap_or(false);
                // Ignore explicitly marked non-contiguous windows.
                if map.get("contiguous").and_then(Value::as_bool) != Some(false) {
                    out.push(CoverageWindow { oldest: lo, newest: hi, reached_oldest, reached_newest });
                }
            }
        }
        _ => {}
    }
}

fn merge_windows(mut windows: Vec<CoverageWindow>) -> Vec<CoverageWindow> {
    windows.sort_by_key(|w| (w.oldest, w.newest));
    let mut merged: Vec<CoverageWindow> = Vec::new();
    for w in windows {
        if let Some(last) = merged.last_mut() {
            // Only merge overlapping/touching intervals; disconnected intervals stay split!
            if w.oldest <= last.newest {
                if w.newest > last.newest {
                    last.newest = w.newest;
                    last.reached_newest = last.reached_newest || w.reached_newest;
                } else {
                    last.reached_newest |= w.reached_newest;
                }
                last.reached_oldest |= w.reached_oldest;
                continue;
            }
        }
        merged.push(w);
    }
    merged
}

fn load_channel_windows(conn: &Connection, channel: u64) -> Vec<CoverageWindow> {
    let mut raw = Vec::new();
    let padded = format!("{channel:020}");
    let plain = channel.to_string();
    let (lo, hi) = channel_prefix_bounds(channel);

    if table_exists(conn, "message_windows") {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT v FROM message_windows WHERE k = ?1 OR k = ?2 OR (k >= ?3 AND k < ?4)",
        ) {
            if let Ok(rows) = stmt.query_map(params![padded, plain, lo, hi], |r| r.get::<_, Vec<u8>>(0)) {
                for blob in rows.flatten() {
                    if let Ok(v) = serde_json::from_slice::<Value>(&blob) {
                        extract_windows_from_json(&v, &mut raw);
                    }
                }
            }
        }
    }
    if raw.is_empty() && table_exists(conn, "meta") {
        let k1 = format!("window:{channel}");
        let k2 = format!("window:{channel:020}");
        if let Ok(mut stmt) = conn.prepare("SELECT v FROM meta WHERE k = ?1 OR k = ?2") {
            if let Ok(rows) = stmt.query_map(params![k1, k2], |r| r.get::<_, Vec<u8>>(0)) {
                for blob in rows.flatten() {
                    if let Ok(v) = serde_json::from_slice::<Value>(&blob) {
                        extract_windows_from_json(&v, &mut raw);
                    }
                }
            }
        }
    }
    merge_windows(raw)
}

fn range_is_contiguous(windows: &[CoverageWindow], lo: u64, hi: u64) -> bool {
    windows.iter().any(|w| w.oldest <= lo && w.newest >= hi)
}

fn query_db(
    conn: &Connection,
    req: &HistoryRequest,
    deleted: &HashSet<u64>,
    sync_cap: Option<u32>,
) -> Result<HistoryPage, Error> {
    if !table_exists(conn, "messages") {
        return Ok(HistoryPage {
            complete: false,
            partial_reason: Some(PartialReason::CacheOnly),
            source: HistorySource::LocalCache,
            ..Default::default()
        });
    }

    let ch = req.channel.get();
    let (ch_lo, ch_hi) = channel_prefix_bounds(ch);
    let windows = load_channel_windows(conn, ch);
    let cap_limit = |n: u32| sync_cap.map_or(n, |c| n.min(c));

    let mut page = HistoryPage {
        source: HistorySource::LocalCache,
        ..Default::default()
    };

    match req.mode {
        HistoryMode::Single { id } => {
            let key = msg_key(ch, id.get());
            let blob: Option<Vec<u8>> = conn
                .query_row("SELECT v FROM messages WHERE k = ?1", [key], |r| r.get(0))
                .optional()
                .map_err(|e| Error::Failed(e.to_string()))?;
            if let Some(msg) = blob.and_then(|b| parse_msg_blob(&b)).filter(|m| accept_msg(m, req.include_ephemeral, deleted)) {
                page.messages.push(msg);
                page.complete = true;
                page.partial_reason = None;
            } else {
                page.complete = false;
                page.partial_reason = Some(PartialReason::CacheOnly);
            }
            page.normalize(false);
        }

        HistoryMode::Latest { limit } => {
            let eff = cap_limit(limit) as usize;
            let sql_lim = (eff.saturating_add(deleted.len()).saturating_add(32)) as i64;
            let mut stmt = conn
                .prepare("SELECT v FROM messages WHERE k >= ?1 AND k < ?2 ORDER BY k DESC LIMIT ?3")
                .map_err(|e| Error::Failed(e.to_string()))?;
            let rows = stmt
                .query_map(params![ch_lo, ch_hi, sql_lim], |r| r.get::<_, Vec<u8>>(0))
                .map_err(|e| Error::Failed(e.to_string()))?;
            let mut has_extra = false;
            for blob in rows.flatten() {
                let Some(msg) = parse_msg_blob(&blob) else { continue };
                if !accept_msg(&msg, req.include_ephemeral, deleted) {
                    continue;
                }
                if page.messages.len() < eff {
                    page.messages.push(msg);
                } else {
                    has_extra = true;
                    break;
                }
            }
            page.normalize(false);
            let reached_oldest = windows.first().is_some_and(|w| w.reached_oldest);
            page.has_more_before = has_extra || !reached_oldest;
            page.has_more_after = !windows.last().is_some_and(|w| w.reached_newest);
            page.complete = false;
            page.partial_reason = Some(if sync_cap.is_some_and(|c| limit > c) && has_extra {
                PartialReason::Truncated
            } else {
                PartialReason::CacheOnly
            });
        }

        HistoryMode::Before { id, limit } => {
            let eff = cap_limit(limit) as usize;
            let bound = msg_key(ch, id.get());
            let sql_lim = (eff.saturating_add(deleted.len()).saturating_add(32)) as i64;
            let mut stmt = conn
                .prepare("SELECT v FROM messages WHERE k >= ?1 AND k < ?2 ORDER BY k DESC LIMIT ?3")
                .map_err(|e| Error::Failed(e.to_string()))?;
            let rows = stmt
                .query_map(params![ch_lo, bound, sql_lim], |r| r.get::<_, Vec<u8>>(0))
                .map_err(|e| Error::Failed(e.to_string()))?;
            let mut has_extra = false;
            for blob in rows.flatten() {
                let Some(msg) = parse_msg_blob(&blob) else { continue };
                if !accept_msg(&msg, req.include_ephemeral, deleted) {
                    continue;
                }
                if page.messages.len() < eff {
                    page.messages.push(msg);
                } else {
                    has_extra = true;
                    break;
                }
            }
            page.normalize(false);
            let reached_oldest = windows.first().is_some_and(|w| w.reached_oldest && page.oldest_id.is_none_or(|o| o <= w.oldest));
            page.has_more_before = has_extra || !reached_oldest;
            page.has_more_after = true;
            page.complete = false;
            page.partial_reason = Some(if sync_cap.is_some_and(|c| limit > c) && has_extra {
                PartialReason::Truncated
            } else {
                PartialReason::CacheOnly
            });
        }

        HistoryMode::After { id, limit } => {
            let eff = cap_limit(limit) as usize;
            let bound = msg_key(ch, id.get());
            let sql_lim = (eff.saturating_add(deleted.len()).saturating_add(32)) as i64;
            let mut stmt = conn
                .prepare("SELECT v FROM messages WHERE k > ?1 AND k < ?2 ORDER BY k ASC LIMIT ?3")
                .map_err(|e| Error::Failed(e.to_string()))?;
            let rows = stmt
                .query_map(params![bound, ch_hi, sql_lim], |r| r.get::<_, Vec<u8>>(0))
                .map_err(|e| Error::Failed(e.to_string()))?;
            let mut has_extra = false;
            for blob in rows.flatten() {
                let Some(msg) = parse_msg_blob(&blob) else { continue };
                if !accept_msg(&msg, req.include_ephemeral, deleted) {
                    continue;
                }
                if page.messages.len() < eff {
                    page.messages.push(msg);
                } else {
                    has_extra = true;
                    break;
                }
            }
            page.normalize(true);
            let reached_newest = windows.last().is_some_and(|w| w.reached_newest && page.newest_id.is_none_or(|n| n >= w.newest));
            page.has_more_before = true;
            page.has_more_after = has_extra || !reached_newest;
            page.complete = false;
            page.partial_reason = Some(if sync_cap.is_some_and(|c| limit > c) && has_extra {
                PartialReason::Truncated
            } else {
                PartialReason::CacheOnly
            });
        }

        HistoryMode::Around { id, limit } => {
            let eff = cap_limit(limit) as usize;
            let center_key = msg_key(ch, id.get());
            let half_before = eff / 2;
            let half_after = eff.saturating_sub(half_before);

            let collect_side = |sql: &str, p1: &str, p2: &str, want: usize| -> Result<(Vec<Value>, bool), Error> {
                let sql_lim = (want.saturating_add(deleted.len()).saturating_add(32)) as i64;
                let mut stmt = conn.prepare(sql).map_err(|e| Error::Failed(e.to_string()))?;
                let rows = stmt
                    .query_map(params![p1, p2, sql_lim], |r| r.get::<_, Vec<u8>>(0))
                    .map_err(|e| Error::Failed(e.to_string()))?;
                let mut out = Vec::new();
                let mut more = false;
                for blob in rows.flatten() {
                    let Some(msg) = parse_msg_blob(&blob) else { continue };
                    if !accept_msg(&msg, req.include_ephemeral, deleted) {
                        continue;
                    }
                    if out.len() < want {
                        out.push(msg);
                    } else {
                        more = true;
                        break;
                    }
                }
                Ok((out, more))
            };

            let (mut before_msgs, more_before) = collect_side(
                "SELECT v FROM messages WHERE k >= ?1 AND k < ?2 ORDER BY k DESC LIMIT ?3",
                &ch_lo,
                &center_key,
                eff,
            )?;
            let center_msg: Option<Value> = conn
                .query_row("SELECT v FROM messages WHERE k = ?1", [&center_key], |r| r.get::<_, Vec<u8>>(0))
                .optional()
                .map_err(|e| Error::Failed(e.to_string()))?
                .and_then(|b| parse_msg_blob(&b))
                .filter(|m| accept_msg(m, req.include_ephemeral, deleted));
            let (mut after_msgs, more_after) = collect_side(
                "SELECT v FROM messages WHERE k > ?1 AND k < ?2 ORDER BY k ASC LIMIT ?3",
                &center_key,
                &ch_hi,
                eff,
            )?;

            let center_count = usize::from(center_msg.is_some());
            let target_after = half_after.saturating_sub(center_count);
            let take_before = before_msgs.len().min(half_before + target_after.saturating_sub(after_msgs.len()));
            let take_after = after_msgs.len().min(eff.saturating_sub(take_before + center_count));
            before_msgs.truncate(take_before);
            after_msgs.truncate(take_after);

            page.messages.extend(before_msgs);
            if let Some(c) = center_msg {
                page.messages.push(c);
            }
            page.messages.extend(after_msgs);
            page.normalize(false);
            page.has_more_before = more_before || take_before < eff;
            page.has_more_after = more_after || take_after < eff;
            page.complete = false;
            page.partial_reason = Some(PartialReason::CacheOnly);
        }

        HistoryMode::Range { from, to, max_messages } => {
            // Normalize inverted bounds (`from > to`) cleanly per SDK review #49.
            let (lo_id, hi_id) = (from.get().min(to.get()), from.get().max(to.get()));
            let eff = cap_limit(max_messages) as usize;
            let k_lo = msg_key(ch, lo_id);
            let k_hi = msg_key(ch, hi_id);
            let mut stmt = conn
                .prepare("SELECT v FROM messages WHERE k >= ?1 AND k <= ?2 ORDER BY k ASC")
                .map_err(|e| Error::Failed(e.to_string()))?;
            let rows = stmt
                .query_map(params![k_lo, k_hi], |r| r.get::<_, Vec<u8>>(0))
                .map_err(|e| Error::Failed(e.to_string()))?;
            let mut truncated = false;
            for blob in rows.flatten() {
                let Some(msg) = parse_msg_blob(&blob) else { continue };
                if !accept_msg(&msg, req.include_ephemeral, deleted) {
                    continue;
                }
                if page.messages.len() < eff {
                    page.messages.push(msg);
                } else {
                    truncated = true;
                    break;
                }
            }
            page.normalize(true);

            let contiguous = range_is_contiguous(&windows, lo_id, hi_id);
            if !contiguous {
                page.complete = false;
                page.partial_reason = Some(PartialReason::GapDetected);
            } else if truncated {
                page.complete = false;
                page.partial_reason = Some(PartialReason::Truncated);
                page.has_more_after = true;
            } else {
                page.complete = true;
                page.partial_reason = None;
            }
        }

        HistoryMode::Pins => {
            // 1. Check dedicated `pins` table if Phoenix populated it.
            if table_exists(conn, "pins") {
                let padded = format!("{ch:020}");
                let plain = ch.to_string();
                if let Ok(mut stmt) = conn.prepare(
                    "SELECT v FROM pins WHERE k = ?1 OR k = ?2 OR (k >= ?3 AND k < ?4)",
                ) {
                    if let Ok(rows) = stmt.query_map(params![padded, plain, ch_lo, ch_hi], |r| r.get::<_, Vec<u8>>(0)) {
                        for blob in rows.flatten() {
                            if let Ok(v) = serde_json::from_slice::<Value>(&blob) {
                                collect_pin_value(conn, ch, &v, req.include_ephemeral, deleted, &mut page.messages);
                            }
                        }
                    }
                }
            }
            // 2. Also include any messages in `messages` for this channel with `pinned == true`.
            let mut stmt = conn
                .prepare("SELECT v FROM messages WHERE k >= ?1 AND k < ?2 ORDER BY k DESC")
                .map_err(|e| Error::Failed(e.to_string()))?;
            let rows = stmt
                .query_map(params![ch_lo, ch_hi], |r| r.get::<_, Vec<u8>>(0))
                .map_err(|e| Error::Failed(e.to_string()))?;
            for blob in rows.flatten() {
                let Some(msg) = parse_msg_blob(&blob) else { continue };
                if msg["pinned"].as_bool() == Some(true) && accept_msg(&msg, req.include_ephemeral, deleted) {
                    page.messages.push(msg);
                }
            }
            page.normalize(false);
            if let Some(cap) = sync_cap {
                if page.messages.len() > cap as usize {
                    page.messages.truncate(cap as usize);
                    page.normalize(false);
                    page.partial_reason = Some(PartialReason::Truncated);
                }
            }
            page.complete = false;
            if page.partial_reason.is_none() {
                page.partial_reason = Some(PartialReason::CacheOnly);
            }
        }

        _ => return Err(Error::Unsupported),
    }

    Ok(page)
}

fn collect_pin_value(
    conn: &Connection,
    channel: u64,
    v: &Value,
    include_ephemeral: bool,
    deleted: &HashSet<u64>,
    out: &mut Vec<Value>,
) {
    match v {
        Value::Array(items) => {
            for item in items {
                collect_pin_value(conn, channel, item, include_ephemeral, deleted, out);
            }
        }
        Value::Object(obj) => {
            if obj.contains_key("id") && obj.contains_key("channel_id") {
                if accept_msg(v, include_ephemeral, deleted) {
                    out.push(v.clone());
                }
            } else {
                for key in ["messages", "items", "pins", "message_ids", "ids"] {
                    if let Some(sub) = obj.get(key) {
                        collect_pin_value(conn, channel, sub, include_ephemeral, deleted, out);
                    }
                }
            }
        }
        other => {
            if let Some(id) = other.snowflake() {
                let key = msg_key(channel, id);
                if let Ok(Some(blob)) = conn
                    .query_row("SELECT v FROM messages WHERE k = ?1", [key], |r| r.get::<_, Vec<u8>>(0))
                    .optional()
                {
                    if let Some(msg) = parse_msg_blob(&blob) {
                        if accept_msg(&msg, include_ephemeral, deleted) {
                            out.push(msg);
                        }
                    }
                }
            }
        }
    }
}

// ---- Core SQLite + FTS5 Search Engine -----------------------------------------------------------

/// Safely escapes arbitrary user input into a valid SQLite FTS5 `MATCH` expression.
///
/// Supports balanced double-quoted phrases while preventing syntax injection from FTS5 operators
/// (`AND`, `OR`, `NOT`, `NEAR`), column specifiers (`:`), wildcards (`*`), negations (`-`),
/// parentheses, unbalanced quotes, or control characters.
pub(crate) fn escape_fts5_query(raw: &str) -> Option<String> {
    let mut tokens = Vec::new();
    let mut chars = raw.chars().peekable();

    while let Some(&c) = chars.peek() {
        if c.is_whitespace() || c.is_control() {
            chars.next();
            continue;
        }
        if c == '"' {
            chars.next();
            let mut phrase = String::new();
            while let Some(ch) = chars.next() {
                if ch == '"' {
                    break;
                }
                if !ch.is_control() {
                    phrase.push(ch);
                }
            }
            let trimmed = phrase.trim();
            if !trimmed.is_empty() {
                tokens.push(format!("\"{}\"", trimmed.replace('"', "\"\"")));
            }
        } else {
            let mut word = String::new();
            while let Some(&ch) = chars.peek() {
                if ch.is_whitespace() || ch.is_control() || ch == '"' {
                    break;
                }
                word.push(ch);
                chars.next();
            }
            let trimmed = word.trim();
            if !trimmed.is_empty() {
                tokens.push(format!("\"{}\"", trimmed.replace('"', "\"\"")));
            }
        }
    }

    if tokens.is_empty() { None } else { Some(tokens.join(" ")) }
}

/// Metadata extracted from `channels` / `channel_stubs` in `cache.sqlite` for scope & NSFW filtering.
#[derive(Default)]
struct ChannelMeta {
    guild_of: HashMap<u64, u64>,
    dm_channels: HashSet<u64>,
    nsfw_channels: HashSet<u64>,
}

fn load_channel_meta(conn: &Connection) -> ChannelMeta {
    let mut meta = ChannelMeta::default();
    for table in ["channels", "channel_stubs"] {
        if !table_exists(conn, table) {
            continue;
        }
        let sql = format!("SELECT v FROM {table}");
        let Ok(mut stmt) = conn.prepare(&sql) else { continue };
        let Ok(rows) = stmt.query_map([], |r| r.get::<_, Vec<u8>>(0)) else { continue };
        for blob in rows.flatten() {
            let Ok(v) = serde_json::from_slice::<Value>(&blob) else { continue };
            let Some(cid) = v["id"].snowflake() else { continue };
            if v["nsfw"].as_bool() == Some(true) {
                meta.nsfw_channels.insert(cid);
            }
            if let Some(gid) = v["guild_id"].snowflake() {
                meta.guild_of.insert(cid, gid);
            } else if matches!(v["type"].as_u64(), Some(1 | 3)) || v.get("recipients").is_some() || v.get("recipient_ids").is_some() {
                meta.dm_channels.insert(cid);
            }
        }
    }
    meta
}

fn channel_matches_scope(
    channel_id: u64,
    msg_guild: Option<u64>,
    scope: SearchScope,
    channel_filter: &HashSet<u64>,
    meta: &ChannelMeta,
) -> bool {
    if !channel_filter.is_empty() && !channel_filter.contains(&channel_id) {
        return false;
    }
    match scope {
        SearchScope::Channel(target) => channel_id == target.get(),
        SearchScope::Guild(gid) => {
            let target = gid.get();
            msg_guild == Some(target)
                || meta.guild_of.get(&channel_id) == Some(&target)
                || crate::discord::known_guild(channel_id) == Some(target)
        }
        SearchScope::Dms => {
            if msg_guild.is_some() || meta.guild_of.contains_key(&channel_id) || crate::discord::known_guild(channel_id).is_some() {
                return false;
            }
            meta.dm_channels.contains(&channel_id)
                || crate::discord::private_channel(channel_id, None)
                || meta.dm_channels.is_empty()
        }
        SearchScope::AllLocal => true,
        _ => false,
    }
}

fn snowflake_ms(id: u64) -> u64 {
    (id >> 22).saturating_add(DISCORD_EPOCH_MS)
}

/// Parses an ISO-8601 / RFC-3339 UTC timestamp prefix (`YYYY-MM-DDTHH:MM:SS[.fff]`) into Unix ms.
fn parse_rfc3339_ms(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: u64 = s.get(11..13)?.parse().ok()?;
    let min: u64 = s.get(14..16)?.parse().ok()?;
    let sec: u64 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    // Fractional seconds (first 3 digits -> ms).
    let mut ms: u64 = 0;
    if b.get(19) == Some(&b'.') {
        let mut mul = 100u64;
        for &ch in &b[20..] {
            if !ch.is_ascii_digit() {
                break;
            }
            if mul > 0 {
                ms += u64::from(ch - b'0') * mul;
                mul /= 10;
            }
        }
    }
    // Howard Hinnant's days-from-civil algorithm (days since 1970-01-01).
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + u64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe as i64 - 719_468;
    if days < 0 {
        return None;
    }
    let secs = (days as u64).checked_mul(86_400)?.checked_add(hour * 3_600 + min * 60 + sec)?;
    secs.checked_mul(1_000)?.checked_add(ms)
}

fn message_timestamp_ms(msg: &Value, id: u64) -> u64 {
    msg["timestamp"]
        .as_str()
        .and_then(parse_rfc3339_ms)
        .unwrap_or_else(|| snowflake_ms(id))
}

fn has_ext(name: &str, exts: &[&str]) -> bool {
    let lower = name.to_ascii_lowercase();
    exts.iter().any(|ext| lower.ends_with(ext))
}

fn matches_has(msg: &Value, attr: SearchHas) -> bool {
    let attachments = msg["attachments"].as_array();
    let embeds = msg["embeds"].as_array();
    match attr {
        SearchHas::Link => {
            let content = msg["content"].as_str().unwrap_or("");
            content.contains("http://") || content.contains("https://")
        }
        SearchHas::Embed => embeds.is_some_and(|e| !e.is_empty()),
        SearchHas::File => attachments.is_some_and(|a| !a.is_empty()),
        SearchHas::Image => {
            attachments.is_some_and(|list| {
                list.iter().any(|a| {
                    a["content_type"].as_str().is_some_and(|t| t.starts_with("image/"))
                        || a["filename"].as_str().is_some_and(|f| has_ext(f, &[".png", ".jpg", ".jpeg", ".gif", ".webp", ".avif", ".bmp"]))
                })
            }) || embeds.is_some_and(|list| {
                list.iter().any(|e| {
                    e["type"].as_str() == Some("image")
                        || e.get("image").is_some_and(|v| !v.is_null())
                        || e.get("thumbnail").is_some_and(|v| !v.is_null())
                })
            })
        }
        SearchHas::Video => {
            attachments.is_some_and(|list| {
                list.iter().any(|a| {
                    a["content_type"].as_str().is_some_and(|t| t.starts_with("video/"))
                        || a["filename"].as_str().is_some_and(|f| has_ext(f, &[".mp4", ".mov", ".webm", ".mkv", ".avi"]))
                })
            }) || embeds.is_some_and(|list| {
                list.iter().any(|e| e["type"].as_str() == Some("video") || e.get("video").is_some_and(|v| !v.is_null()))
            })
        }
        SearchHas::Sound => {
            (msg["flags"].as_u64().unwrap_or(0) & 8192) != 0
                || attachments.is_some_and(|list| {
                    list.iter().any(|a| {
                        a["content_type"].as_str().is_some_and(|t| t.starts_with("audio/"))
                            || a["filename"].as_str().is_some_and(|f| has_ext(f, &[".mp3", ".wav", ".ogg", ".flac", ".m4a", ".opus"]))
                    })
                })
        }
        SearchHas::Sticker => {
            msg["sticker_items"].as_array().is_some_and(|s| !s.is_empty())
                || msg["stickers"].as_array().is_some_and(|s| !s.is_empty())
        }
        SearchHas::Poll => msg.get("poll").is_some_and(|p| !p.is_null()),
        _ => false,
    }
}

fn matches_text_fallback(msg: &Value, terms: &[String]) -> bool {
    if terms.is_empty() {
        return true;
    }
    let mut hay = String::new();
    if let Some(c) = msg["content"].as_str() {
        hay.push_str(c);
        hay.push(' ');
    }
    if let Some(embeds) = msg["embeds"].as_array() {
        for e in embeds {
            for field in ["title", "description"] {
                if let Some(s) = e[field].as_str() {
                    hay.push_str(s);
                    hay.push(' ');
                }
            }
        }
    }
    if let Some(atts) = msg["attachments"].as_array() {
        for a in atts {
            if let Some(s) = a["filename"].as_str() {
                hay.push_str(s);
                hay.push(' ');
            }
        }
    }
    let lower = hay.to_lowercase();
    terms.iter().all(|t| lower.contains(t))
}

fn fallback_terms(raw: &str) -> Vec<String> {
    raw.split_whitespace()
        .map(|t| t.trim_matches('"').to_lowercase())
        .filter(|t| !t.is_empty())
        .collect()
}

fn matches_search_filters(
    msg: &Value,
    q: &SearchQuery,
    channel_filter: &HashSet<u64>,
    meta: &ChannelMeta,
    deleted: &HashSet<(u64, u64)>,
    text_terms: Option<&[String]>,
) -> bool {
    let Some(id) = msg["id"].snowflake() else { return false };
    let Some(channel_id) = msg["channel_id"].snowflake() else { return false };
    if deleted.contains(&(channel_id, id)) {
        return false;
    }
    if (msg["flags"].as_u64().unwrap_or(0) & 64) != 0 {
        return false;
    }
    if !q.include_nsfw && meta.nsfw_channels.contains(&channel_id) {
        return false;
    }
    if !channel_matches_scope(channel_id, msg["guild_id"].snowflake(), q.scope, channel_filter, meta) {
        return false;
    }
    if let Some(min_id) = q.min_id {
        if id < min_id.get() {
            return false;
        }
    }
    if let Some(max_id) = q.max_id {
        if id > max_id.get() {
            return false;
        }
    }
    if q.after_ms.is_some() || q.before_ms.is_some() {
        let ts = message_timestamp_ms(msg, id);
        if q.after_ms.is_some_and(|lo| ts < lo) || q.before_ms.is_some_and(|hi| ts > hi) {
            return false;
        }
    }
    if let Some(author) = q.author_id {
        if msg["author"]["id"].snowflake() != Some(author.get()) {
            return false;
        }
    }
    if let Some(mention) = q.mentions {
        let mentioned = msg["mentions"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|u| u["id"].snowflake() == Some(mention.get())));
        if !mentioned {
            return false;
        }
    }
    if let Some(want_pinned) = q.pinned {
        if msg["pinned"].as_bool().unwrap_or(false) != want_pinned {
            return false;
        }
    }
    for &attr in &q.has {
        if !matches_has(msg, attr) {
            return false;
        }
    }
    if let Some(terms) = text_terms {
        if !matches_text_fallback(msg, terms) {
            return false;
        }
    }
    true
}

/// Candidate rows yielded from either `messages_fts` or a filtered `messages` scan.
struct SearchCandidates {
    rows: Vec<Value>,
    used_fts: bool,
}

fn fetch_fts_candidates(conn: &Connection, fts_expr: &str, single_channel: Option<u64>) -> Option<Vec<Value>> {
    if !table_exists(conn, "messages_fts") {
        return None;
    }
    // Path 1: Phoenix's native schema where `messages.rowid == messages_fts.rowid`.
    let sql = if single_channel.is_some() {
        "SELECT m.v FROM messages_fts \
         JOIN messages m ON m.rowid = messages_fts.rowid \
         WHERE messages_fts MATCH ?1 AND (messages_fts.channel = ?2 OR messages_fts.channel = ?3) \
         ORDER BY bm25(messages_fts)"
    } else {
        "SELECT m.v FROM messages_fts \
         JOIN messages m ON m.rowid = messages_fts.rowid \
         WHERE messages_fts MATCH ?1 \
         ORDER BY bm25(messages_fts)"
    };
    let mut out = Vec::new();
    if let Ok(mut stmt) = conn.prepare(sql) {
        let map_blob = |r: &rusqlite::Row<'_>| r.get::<_, Vec<u8>>(0);
        let mapped = if let Some(ch) = single_channel {
            stmt.query_map(params![fts_expr, ch.to_string(), format!("{ch:020}")], map_blob)
        } else {
            stmt.query_map(params![fts_expr], map_blob)
        };
        if let Ok(rows) = mapped {
            for blob in rows.flatten() {
                if let Some(msg) = parse_msg_blob(&blob) {
                    out.push(msg);
                }
            }
        } else {
            return None;
        }
    } else {
        return None;
    }

    if !out.is_empty() {
        return Some(out);
    }

    // Path 2: Fallback if a fixture keyed `messages_fts.rowid` directly by Discord snowflake ID.
    let fts_sql = if single_channel.is_some() {
        "SELECT rowid, channel FROM messages_fts \
         WHERE messages_fts MATCH ?1 AND (channel = ?2 OR channel = ?3) \
         ORDER BY bm25(messages_fts)"
    } else {
        "SELECT rowid, channel FROM messages_fts WHERE messages_fts MATCH ?1 ORDER BY bm25(messages_fts)"
    };
    if let Ok(mut stmt) = conn.prepare(fts_sql) {
        let pairs: Vec<(i64, String)> = if let Some(ch) = single_channel {
            stmt.query_map(params![fts_expr, ch.to_string(), format!("{ch:020}")], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1).unwrap_or_default()))
            })
            .ok()
            .map(|it| it.flatten().collect())
            .unwrap_or_default()
        } else {
            stmt.query_map(params![fts_expr], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1).unwrap_or_default()))
            })
            .ok()
            .map(|it| it.flatten().collect())
            .unwrap_or_default()
        };
        for (rowid, ch_str) in pairs {
            let Ok(id) = u64::try_from(rowid) else { continue };
            let Ok(ch) = ch_str.trim().parse::<u64>() else { continue };
            if let Ok(Some(blob)) = conn
                .query_row("SELECT v FROM messages WHERE k = ?1", [msg_key(ch, id)], |r| r.get::<_, Vec<u8>>(0))
                .optional()
            {
                if let Some(msg) = parse_msg_blob(&blob) {
                    out.push(msg);
                }
            }
        }
    }
    Some(out)
}

fn fetch_scan_candidates(
    conn: &Connection,
    single_channel: Option<u64>,
    min_id: Option<u64>,
    max_id: Option<u64>,
    oldest_first: bool,
) -> Result<Vec<Value>, Error> {
    let order = if oldest_first { "ASC" } else { "DESC" };
    let mut out = Vec::new();
    if let Some(ch) = single_channel {
        let lo = min_id.map_or_else(|| format!("{ch:020}:"), |id| msg_key(ch, id));
        let hi = max_id.map_or_else(|| format!("{ch:020}:99999999999999999999"), |id| msg_key(ch, id));
        let sql = format!("SELECT v FROM messages WHERE k >= ?1 AND k <= ?2 ORDER BY k {order}");
        let mut stmt = conn.prepare(&sql).map_err(|e| Error::Failed(e.to_string()))?;
        let rows = stmt
            .query_map(params![lo, hi], |r| r.get::<_, Vec<u8>>(0))
            .map_err(|e| Error::Failed(e.to_string()))?;
        for blob in rows.flatten() {
            if let Some(msg) = parse_msg_blob(&blob) {
                out.push(msg);
            }
        }
    } else {
        let sql = format!("SELECT v FROM messages ORDER BY k {order}");
        let mut stmt = conn.prepare(&sql).map_err(|e| Error::Failed(e.to_string()))?;
        let rows = stmt
            .query_map([], |r| r.get::<_, Vec<u8>>(0))
            .map_err(|e| Error::Failed(e.to_string()))?;
        for blob in rows.flatten() {
            if let Some(msg) = parse_msg_blob(&blob) {
                out.push(msg);
            }
        }
    }
    Ok(out)
}

fn search_db(
    conn: &Connection,
    q: &SearchQuery,
    deleted: &HashSet<(u64, u64)>,
    sync_cap: Option<u32>,
) -> Result<HistoryPage, Error> {
    if !table_exists(conn, "messages") {
        return Ok(HistoryPage {
            complete: false,
            partial_reason: Some(PartialReason::CacheOnly),
            source: HistorySource::LocalCache,
            ..Default::default()
        });
    }

    let meta = load_channel_meta(conn);
    let channel_filter: HashSet<u64> = q.channel_ids.iter().map(|id| id.get()).collect();
    let single_channel = match q.scope {
        SearchScope::Channel(ch) => Some(ch.get()),
        _ if channel_filter.len() == 1 => channel_filter.iter().next().copied(),
        _ => None,
    };

    let fts_expr = q.query.as_deref().and_then(escape_fts5_query);
    let candidates = if let Some(ref expr) = fts_expr {
        match fetch_fts_candidates(conn, expr, single_channel) {
            Some(rows) => SearchCandidates { rows, used_fts: true },
            None => SearchCandidates {
                rows: fetch_scan_candidates(
                    conn,
                    single_channel,
                    q.min_id.map(|id| id.get()),
                    q.max_id.map(|id| id.get()),
                    q.sort == SearchSort::Oldest,
                )?,
                used_fts: false,
            },
        }
    } else {
        SearchCandidates {
            rows: fetch_scan_candidates(
                conn,
                single_channel,
                q.min_id.map(|id| id.get()),
                q.max_id.map(|id| id.get()),
                q.sort == SearchSort::Oldest,
            )?,
            used_fts: false,
        }
    };

    let fallback = (!candidates.used_fts)
        .then(|| q.query.as_deref().map(fallback_terms))
        .flatten();

    let mut matched = Vec::new();
    let mut seen_ids = HashSet::new();
    for msg in candidates.rows {
        let Some(id) = msg["id"].snowflake() else { continue };
        if !seen_ids.insert(id) {
            continue;
        }
        if matches_search_filters(&msg, q, &channel_filter, &meta, deleted, fallback.as_deref()) {
            matched.push(msg);
        }
    }

    let total_results = matched.len() as u64;
    let eff_limit = sync_cap.map_or(q.limit, |c| q.limit.min(c)) as usize;
    let mut page = HistoryPage {
        messages: matched,
        total_results: Some(total_results),
        source: HistorySource::LocalCache,
        ..Default::default()
    };

    match q.sort {
        SearchSort::Oldest => {
            page.normalize(true);
            if page.messages.len() > eff_limit {
                page.messages.truncate(eff_limit);
                page.normalize(true);
                page.has_more_after = true;
            }
        }
        SearchSort::Relevance if candidates.used_fts => {
            // Preserve BM25 rank order from FTS5, already deduplicated by `seen_ids`.
            if page.messages.len() > eff_limit {
                page.messages.truncate(eff_limit);
                page.has_more_before = true;
            }
            page.oldest_id = page.messages.iter().filter_map(|m| m["id"].snowflake()).min();
            page.newest_id = page.messages.iter().filter_map(|m| m["id"].snowflake()).max();
        }
        _ => {
            page.normalize(false);
            if page.messages.len() > eff_limit {
                page.messages.truncate(eff_limit);
                page.normalize(false);
                page.has_more_before = true;
            }
        }
    }

    let truncated = total_results > eff_limit as u64;
    if matches!(q.scope, SearchScope::AllLocal) && !truncated {
        page.complete = true;
        page.partial_reason = None;
    } else if truncated {
        page.complete = false;
        page.partial_reason = Some(PartialReason::Truncated);
    } else {
        page.complete = false;
        page.partial_reason = Some(PartialReason::CacheOnly);
    }
    Ok(page)
}

// ---- Unit Tests ---------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::services::consent;
    use serde_json::json;
    use std::num::NonZeroU64;

    fn nz(v: u64) -> NonZeroU64 {
        NonZeroU64::new(v).unwrap()
    }

    fn temp_db(label: &str) -> (PathBuf, Connection) {
        let dir = std::env::temp_dir().join(format!(
            "evi-history-test-{}-{}-{}",
            label,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cache.sqlite");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE messages (k TEXT PRIMARY KEY NOT NULL, v BLOB NOT NULL);
             CREATE VIRTUAL TABLE messages_fts USING fts5(text, channel UNINDEXED, tokenize = 'unicode61 remove_diacritics 2');
             CREATE TABLE message_windows (k TEXT PRIMARY KEY NOT NULL, v BLOB NOT NULL) WITHOUT ROWID;
             CREATE TABLE channels (k TEXT PRIMARY KEY NOT NULL, v BLOB NOT NULL) WITHOUT ROWID;
             CREATE TABLE pins (k TEXT PRIMARY KEY NOT NULL, v BLOB NOT NULL) WITHOUT ROWID;",
        )
        .unwrap();
        (dir, conn)
    }

    fn insert_msg(conn: &Connection, channel: u64, id: u64, msg: &Value) {
        let key = msg_key(channel, id);
        let bytes = serde_json::to_vec(msg).unwrap();
        conn.execute("INSERT OR REPLACE INTO messages (k, v) VALUES (?1, ?2)", params![key, bytes])
            .unwrap();
        let rowid: i64 = conn
            .query_row("SELECT rowid FROM messages WHERE k = ?1", [&key], |r| r.get(0))
            .unwrap();
        let text = msg["content"].as_str().unwrap_or("");
        conn.execute(
            "INSERT OR REPLACE INTO messages_fts (rowid, text, channel) VALUES (?1, ?2, ?3)",
            params![rowid, text, channel.to_string()],
        )
        .unwrap();
    }

    fn sample_msg(channel: u64, id: u64, author: u64, content: &str) -> Value {
        json!({
            "id": id.to_string(),
            "channel_id": channel.to_string(),
            "author": { "id": author.to_string(), "username": format!("u{author}") },
            "content": content,
            "timestamp": format!("2025-06-01T12:00:{:02}.000000+00:00", id % 60),
            "embeds": [],
            "attachments": [],
            "mentions": [],
            "pinned": false,
            "flags": 0
        })
    }

    #[test]
    fn covers_all_history_modes_and_preserves_rich_json() {
        let (dir, conn) = temp_db("modes");
        for id in [100u64, 110, 120, 130, 140, 150] {
            let mut m = sample_msg(50, id, 7, &format!("msg {id}"));
            if id == 120 {
                m["pinned"] = json!(true);
                m["embeds"] = json!([{"title": "Rich", "description": "Kept"}]);
                m["attachments"] = json!([{"id": "1", "filename": "pic.png", "content_type": "image/png"}]);
                m["message_snapshots"] = json!([{"message": {"content": "forwarded"}}]);
                m["sticker_items"] = json!([{"id": "9", "name": "wave"}]);
                m["poll"] = json!({"question": {"text": "cats?"}});
                m["message_reference"] = json!({"message_id": "110"});
            }
            if id == 140 {
                m["flags"] = json!(64); // ephemeral
            }
            insert_msg(&conn, 50, id, &m);
        }
        // Contiguous window covering 100..=150
        let win = json!({"oldest_id": "100", "newest_id": "150", "reached_oldest": true, "reached_newest": false});
        conn.execute(
            "INSERT INTO message_windows (k, v) VALUES (?1, ?2)",
            params![format!("{:020}", 50), serde_json::to_vec(&win).unwrap()],
        )
        .unwrap();

        let empty_del = HashSet::new();

        // Latest (skips ephemeral 140 by default)
        let latest = query_db(&conn, &HistoryRequest::latest(nz(50), 3).policy(FetchPolicy::CacheOnly), &empty_del, None).unwrap();
        let ids: Vec<u64> = latest.messages.iter().filter_map(|m| m["id"].snowflake()).collect();
        assert_eq!(ids, vec![150, 130, 120]);
        assert_eq!(latest.oldest_id, Some(120));
        assert_eq!(latest.newest_id, Some(150));

        // Latest with include_ephemeral = true
        let latest_eph = query_db(
            &conn,
            &HistoryRequest::latest(nz(50), 3).policy(FetchPolicy::CacheOnly).include_ephemeral(true),
            &empty_del,
            None,
        )
        .unwrap();
        let eph_ids: Vec<u64> = latest_eph.messages.iter().filter_map(|m| m["id"].snowflake()).collect();
        assert_eq!(eph_ids, vec![150, 140, 130]);

        // Before
        let before = query_db(&conn, &HistoryRequest::before(nz(50), nz(130), 2).policy(FetchPolicy::CacheOnly), &empty_del, None).unwrap();
        assert_eq!(before.messages.iter().filter_map(|m| m["id"].snowflake()).collect::<Vec<_>>(), vec![120, 110]);

        // After (oldest_first)
        let after = query_db(&conn, &HistoryRequest::after(nz(50), nz(110), 2).policy(FetchPolicy::CacheOnly), &empty_del, None).unwrap();
        assert_eq!(after.messages.iter().filter_map(|m| m["id"].snowflake()).collect::<Vec<_>>(), vec![120, 130]);

        // Around
        let around = query_db(&conn, &HistoryRequest::around(nz(50), nz(120), 3).policy(FetchPolicy::CacheOnly), &empty_del, None).unwrap();
        let around_ids: Vec<u64> = around.messages.iter().filter_map(|m| m["id"].snowflake()).collect();
        assert!(around_ids.contains(&120));
        assert_eq!(around_ids.len(), 3);

        // Single preserves all rich Discord JSON fields verbatim
        let single = query_db(&conn, &HistoryRequest::single(nz(50), nz(120)).policy(FetchPolicy::CacheOnly), &empty_del, None).unwrap();
        assert!(single.complete);
        assert_eq!(single.partial_reason, None);
        let m120 = &single.messages[0];
        assert_eq!(m120["embeds"][0]["title"], "Rich");
        assert_eq!(m120["attachments"][0]["filename"], "pic.png");
        assert_eq!(m120["message_snapshots"][0]["message"]["content"], "forwarded");
        assert_eq!(m120["sticker_items"][0]["name"], "wave");
        assert_eq!(m120["poll"]["question"]["text"], "cats?");
        assert_eq!(m120["message_reference"]["message_id"], "110");

        // Pins
        let pins = query_db(&conn, &HistoryRequest::pins(nz(50)).policy(FetchPolicy::CacheOnly), &empty_del, None).unwrap();
        assert_eq!(pins.messages.iter().filter_map(|m| m["id"].snowflake()).collect::<Vec<_>>(), vec![120]);
        assert!(!pins.complete);
        assert_eq!(pins.partial_reason, Some(PartialReason::CacheOnly));

        // Range (contiguous, including inverted bounds normalized cleanly)
        let range_ok = query_db(&conn, &HistoryRequest::range(nz(50), nz(130), nz(110), 100).policy(FetchPolicy::CacheOnly), &empty_del, None).unwrap();
        assert!(range_ok.complete);
        assert_eq!(range_ok.partial_reason, None);
        assert_eq!(range_ok.messages.iter().filter_map(|m| m["id"].snowflake()).collect::<Vec<_>>(), vec![110, 120, 130]);

        // Tombstones suppress deleted messages
        let del = HashSet::from([120u64]);
        let range_del = query_db(&conn, &HistoryRequest::range(nz(50), nz(110), nz(130), 100).policy(FetchPolicy::CacheOnly), &del, None).unwrap();
        assert_eq!(range_del.messages.iter().filter_map(|m| m["id"].snowflake()).collect::<Vec<_>>(), vec![110, 130]);

        drop(conn);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn range_detects_disconnected_cache_gaps() {
        let (dir, conn) = temp_db("gaps");
        for id in [100u64, 110, 500, 510] {
            insert_msg(&conn, 77, id, &sample_msg(77, id, 1, "hi"));
        }
        // Two disconnected windows: [100, 110] and [500, 510] — gap between 110 and 500!
        let wins = json!({
            "windows": [
                {"oldest_id": "100", "newest_id": "110"},
                {"oldest_id": "500", "newest_id": "510"}
            ]
        });
        conn.execute(
            "INSERT INTO message_windows (k, v) VALUES (?1, ?2)",
            params![format!("{:020}", 77), serde_json::to_vec(&wins).unwrap()],
        )
        .unwrap();

        let empty = HashSet::new();
        // Inside first window: contiguous -> complete = true
        let inside = query_db(&conn, &HistoryRequest::range(nz(77), nz(100), nz(110), 50).policy(FetchPolicy::CacheOnly), &empty, None).unwrap();
        assert!(inside.complete);
        assert_eq!(inside.partial_reason, None);

        // Spanning across the gap [100, 510]: MUST report complete = false + GapDetected!
        let gapped = query_db(&conn, &HistoryRequest::range(nz(77), nz(100), nz(510), 50).policy(FetchPolicy::CacheOnly), &empty, None).unwrap();
        assert!(!gapped.complete);
        assert_eq!(gapped.partial_reason, Some(PartialReason::GapDetected));
        assert_eq!(gapped.messages.len(), 4);

        // Missing window table for another channel: fail-closed -> GapDetected!
        insert_msg(&conn, 88, 200, &sample_msg(88, 200, 1, "no window"));
        let unknown = query_db(&conn, &HistoryRequest::range(nz(88), nz(200), nz(200), 50).policy(FetchPolicy::CacheOnly), &empty, None).unwrap();
        assert!(!unknown.complete);
        assert_eq!(unknown.partial_reason, Some(PartialReason::GapDetected));

        drop(conn);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn fts5_escaping_and_search_filters() {
        // Dangerous FTS5 syntax must be safely quoted without error
        assert_eq!(escape_fts5_query("hello world").as_deref(), Some("\"hello\" \"world\""));
        assert_eq!(escape_fts5_query("\"exact phrase\" NOT foo-bar*").as_deref(), Some("\"exact phrase\" \"NOT\" \"foo-bar*\""));
        assert_eq!(escape_fts5_query("   \t\n  "), None);
        assert_eq!(escape_fts5_query("col:val (a OR b)").as_deref(), Some("\"col:val\" \"(a\" \"OR\" \"b)\""));

        let (dir, conn) = temp_db("search");
        // Channels: ch 10 in guild 1, ch 11 in guild 1 (NSFW), ch 20 DM
        for (cid, obj) in [
            (10u64, json!({"id": "10", "guild_id": "1", "type": 0, "nsfw": false})),
            (11u64, json!({"id": "11", "guild_id": "1", "type": 0, "nsfw": true})),
            (20u64, json!({"id": "20", "type": 1, "recipient_ids": ["99"]})),
        ] {
            conn.execute(
                "INSERT INTO channels (k, v) VALUES (?1, ?2)",
                params![format!("{cid:020}"), serde_json::to_vec(&obj).unwrap()],
            )
            .unwrap();
        }

        let mut m1 = sample_msg(10, 1000, 42, "Deploy rocket https://example.com");
        m1["guild_id"] = json!("1");
        m1["mentions"] = json!([{"id": "99"}]);
        m1["attachments"] = json!([{"id": "1", "filename": "launch.png", "content_type": "image/png"}]);
        m1["embeds"] = json!([{"title": "Rocket"}]);
        m1["pinned"] = json!(true);
        m1["timestamp"] = json!("2025-06-01T12:00:10.000000+00:00");
        insert_msg(&conn, 10, 1000, &m1);

        let mut m2 = sample_msg(11, 1005, 42, "Deploy rocket in nsfw channel");
        m2["guild_id"] = json!("1");
        m2["timestamp"] = json!("2025-06-01T12:00:20.000000+00:00");
        insert_msg(&conn, 11, 1005, &m2);

        let mut m3 = sample_msg(20, 1010, 99, "Direct message rocket poll");
        m3["poll"] = json!({"question": {"text": "go?"}});
        m3["timestamp"] = json!("2025-06-01T12:00:30.000000+00:00");
        insert_msg(&conn, 20, 1010, &m3);

        let del = HashSet::new();

        // Guild search with FTS5 + author + mention + has(Link, Image, Embed) + pinned + NSFW excluded
        let mut q = SearchQuery::new(SearchScope::Guild(nz(1)), 50);
        q.policy = FetchPolicy::CacheOnly;
        q.query = Some("Deploy rocket".into());
        q.author_id = Some(nz(42));
        q.mentions = Some(nz(99));
        q.has = vec![SearchHas::Link, SearchHas::Image, SearchHas::Embed];
        q.pinned = Some(true);
        let res = search_db(&conn, &q, &del, None).unwrap();
        assert_eq!(res.messages.iter().filter_map(|m| m["id"].snowflake()).collect::<Vec<_>>(), vec![1000]);

        // NSFW excluded by default, included when include_nsfw = true
        let mut q_guild = SearchQuery::new(SearchScope::Guild(nz(1)), 50);
        q_guild.policy = FetchPolicy::CacheOnly;
        q_guild.query = Some("rocket".into());
        assert_eq!(search_db(&conn, &q_guild, &del, None).unwrap().messages.len(), 1);
        q_guild.include_nsfw = true;
        assert_eq!(search_db(&conn, &q_guild, &del, None).unwrap().messages.len(), 2);

        // DMs scope + SearchHas::Poll
        let mut q_dm = SearchQuery::new(SearchScope::Dms, 50);
        q_dm.policy = FetchPolicy::CacheOnly;
        q_dm.has = vec![SearchHas::Poll];
        let res_dm = search_db(&conn, &q_dm, &del, None).unwrap();
        assert_eq!(res_dm.messages.iter().filter_map(|m| m["id"].snowflake()).collect::<Vec<_>>(), vec![1010]);

        // AllLocal + after_ms/before_ms + sort Oldest
        let mut q_all = SearchQuery::new(SearchScope::AllLocal, 50);
        q_all.query = Some("rocket".into());
        q_all.include_nsfw = true;
        q_all.sort = SearchSort::Oldest;
        q_all.after_ms = parse_rfc3339_ms("2025-06-01T12:00:15.000000+00:00");
        q_all.before_ms = parse_rfc3339_ms("2025-06-01T12:00:35.000000+00:00");
        let res_all = search_db(&conn, &q_all, &del, None).unwrap();
        assert_eq!(res_all.messages.iter().filter_map(|m| m["id"].snowflake()).collect::<Vec<_>>(), vec![1005, 1010]);
        assert!(res_all.complete);

        // Dangerous FTS5 characters never error
        let mut q_esc = SearchQuery::new(SearchScope::AllLocal, 10);
        q_esc.query = Some("foo\"bar:baz* -NOT (a OR b)".into());
        assert!(search_db(&conn, &q_esc, &del, None).is_ok());

        // Channel scope + min_id/max_id + SearchHas::File
        let mut q_ch = SearchQuery::new(SearchScope::Channel(nz(10)), 10);
        q_ch.policy = FetchPolicy::CacheOnly;
        q_ch.min_id = Some(nz(999));
        q_ch.max_id = Some(nz(1000));
        q_ch.has = vec![SearchHas::File];
        let res_ch = search_db(&conn, &q_ch, &del, None).unwrap();
        assert_eq!(res_ch.messages.iter().filter_map(|m| m["id"].snowflake()).collect::<Vec<_>>(), vec![1000]);

        drop(conn);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn fallback_search_without_fts5_and_dedup_on_loaded_page() {
        let dir = std::env::temp_dir().join(format!(
            "evi-history-fallback-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let conn = Connection::open(dir.join("cache.sqlite")).unwrap();
        conn.execute_batch("CREATE TABLE messages (k TEXT PRIMARY KEY NOT NULL, v BLOB NOT NULL);").unwrap();

        let mut m1 = sample_msg(30, 501, 2, "Alpha beta");
        m1["attachments"] = json!([{"id": "1", "filename": "clip.mp4", "content_type": "video/mp4"}]);
        let mut m2 = sample_msg(30, 502, 2, "Gamma delta");
        m2["sticker_items"] = json!([{"id": "8", "name": "hi"}]);
        m2["flags"] = json!(8192); // voice message (SearchHas::Sound)
        for (id, m) in [(501u64, &m1), (502, &m2)] {
            conn.execute(
                "INSERT INTO messages (k, v) VALUES (?1, ?2)",
                params![msg_key(30, id), serde_json::to_vec(m).unwrap()],
            )
            .unwrap();
        }

        let del = HashSet::new();
        let mut q = SearchQuery::new(SearchScope::Channel(nz(30)), 10);
        q.policy = FetchPolicy::CacheOnly;
        q.query = Some("alpha".into());
        q.has = vec![SearchHas::Video];
        let res = search_db(&conn, &q, &del, None).unwrap();
        assert_eq!(res.messages.iter().filter_map(|m| m["id"].snowflake()).collect::<Vec<_>>(), vec![501]);

        let mut q2 = SearchQuery::new(SearchScope::Channel(nz(30)), 10);
        q2.policy = FetchPolicy::CacheOnly;
        q2.has = vec![SearchHas::Sound, SearchHas::Sticker];
        let res2 = search_db(&conn, &q2, &del, None).unwrap();
        assert_eq!(res2.messages.iter().filter_map(|m| m["id"].snowflake()).collect::<Vec<_>>(), vec![502]);

        // Deduplication when merging duplicate snowflake IDs
        let mut page = HistoryPage {
            messages: vec![sample_msg(30, 501, 2, "older"), sample_msg(30, 501, 2, "newer"), sample_msg(30, 502, 2, "second")],
            ..Default::default()
        };
        page.normalize(true);
        assert_eq!(page.messages.len(), 2);
        assert_eq!(page.messages[0]["content"], "newer");
        assert_eq!(page.oldest_id, Some(501));
        assert_eq!(page.newest_id, Some(502));

        drop(conn);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cancellation_and_job_limits() {
        let _alone = crate::discord::fixture_alone();
        let ctx = HostCtx::new("test-hist-cancel");
        let (k1, c1) = register_job(&ctx, 1).unwrap();
        let (k2, c2) = register_job(&ctx, 2).unwrap();
        // Duplicate tag -> Taken; 3rd concurrent job -> Refused
        assert_eq!(register_job(&ctx, 1).unwrap_err(), Error::Taken);
        assert_eq!(register_job(&ctx, 3).unwrap_err(), Error::Refused);

        assert!(!c1.load(Ordering::Acquire));
        cancel(&ctx, 1).unwrap();
        assert!(c1.load(Ordering::Acquire));
        assert!(!c2.load(Ordering::Acquire));

        cancel_plugin("test-hist-cancel");
        assert!(c2.load(Ordering::Acquire));

        unregister_job(k1);
        unregister_job(k2);
    }

    fn kept_apart(name: &str, test: impl FnOnce()) {
        let _guard = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let old = std::env::var_os("APPDATA");
        let root = std::env::temp_dir().join(format!("evi-{name}-{}", std::process::id()));
        std::fs::create_dir_all(root.join("Evi")).unwrap();
        std::env::set_var("APPDATA", &root);
        test();
        match old { Some(v) => std::env::set_var("APPDATA", v), None => std::env::remove_var("APPDATA") }
        let _ = std::fs::remove_dir_all(root);
    }

    /// A plugin with this `API` list, and your answer to it
    fn plugin(api: &str, yes: bool) -> Arc<HostCtx> {
        let ctx = HostCtx::new("history-net-test");
        ctx.rest.declare(&ctx.id, api);
        rest::REQUESTS.set(&ctx, yes);
        ctx
    }

    fn ids(page: &HistoryPage) -> Vec<u64> {
        page.messages.iter().filter_map(|m| m["id"].snowflake()).collect()
    }

    fn cached(ids: &[u64]) -> HistoryPage {
        let mut page = HistoryPage { messages: ids.iter().map(|&id| sample_msg(90, id, 1, "cached")).collect(), partial_reason: Some(PartialReason::CacheOnly), ..Default::default() };
        page.normalize(false);
        page
    }

    fn answer(status: u16, body: Value) -> Result<rest::Answer, HttpError> {
        Ok(rest::Answer { status, headers: Vec::new(), body: body.to_string().into_bytes() })
    }

    const MESSAGES: &str = "GET /channels/*/messages";
    const SEARCHES: &str = "GET /channels/*/messages/search,GET /guilds/*/messages/search";

    #[test]
    fn only_what_you_allowed_goes_to_discord() {
        kept_apart("history-gate", || {
            let go = AtomicBool::new(false);
            // Not on its list (nor by the other's route), or you said no
            for (api, yes) in [("", true), ("DELETE /channels/*/messages/*", true), (MESSAGES, false), (SEARCHES, false)] {
                let ctx = plugin(api, yes);
                let mut page = cached(&[10, 9]);
                let before = page.clone();
                let req = HistoryRequest::latest(nz(90), 50);
                assert_eq!(backfill(&ctx, &req, &mut page, &go, |_, _, _| panic!("asked")), Ok(None));
                let q = SearchQuery::new(SearchScope::Channel(nz(90)), 25);
                assert_eq!(search_discord(&ctx, &q, None, &mut page, &go, |_| panic!("asked")), Ok(()));
                assert_eq!(page, before, "the cache's answer as it was");

                assert_eq!(backfill(&ctx, &req.policy(FetchPolicy::NetworkOnly), &mut page, &go, |_, _, _| panic!("asked")), Err(Error::Refused));
                for scope in [SearchScope::Channel(nz(90)), SearchScope::Guild(nz(91))] {
                    let q = SearchQuery { policy: FetchPolicy::NetworkOnly, ..SearchQuery::new(scope, 25) };
                    assert_eq!(search_discord(&ctx, &q, None, &mut page, &go, |_| panic!("asked")), Err(Error::Refused));
                }
            }
            // One route isn't the other
            let ctx = plugin(MESSAGES, true);
            let q = SearchQuery { policy: FetchPolicy::NetworkOnly, ..SearchQuery::new(SearchScope::Channel(nz(90)), 25) };
            assert_eq!(search_discord(&ctx, &q, None, &mut cached(&[]), &go, |_| panic!("asked")), Err(Error::Refused));
            // Another request of the plugin's is out
            let req = HistoryRequest::latest(nz(90), 50);
            let request = messages::page_request(90, messages::Page::Latest, 50).unwrap();
            let out = Permit::take(&ctx, &request).unwrap();
            // Cancelled while it waits for that one
            let stop = AtomicBool::new(true);
            assert_eq!(backfill(&ctx, &req, &mut cached(&[]), &stop, |_, _, _| panic!("asked")), Ok(None));
            assert_eq!(backfill(&ctx, &req.clone().policy(FetchPolicy::NetworkOnly), &mut cached(&[]), &stop, |_, _, _| panic!("asked")), Err(Error::Refused));
            drop(out);
            for no in [false, true] {
                let over = AtomicBool::new(false);
                let out = Permit::take(&ctx, &request).unwrap();
                let went = std::thread::scope(|s| {
                    let job = s.spawn(|| {
                        backfill(&ctx, &req.clone().policy(FetchPolicy::NetworkOnly), &mut cached(&[]), &go, |_, _, _| {
                            assert!(over.load(Ordering::Acquire), "one at a time");
                            Ok(Loaded::Whole(Vec::new()))
                        })
                    });
                    std::thread::sleep(Duration::from_millis(120));
                    assert!(!job.is_finished());
                    over.store(true, Ordering::Release);
                    // You may change your mind meanwhile
                    rest::REQUESTS.set(&ctx, !no);
                    drop(out);
                    job.join().unwrap()
                });
                assert_eq!(went.map(|net| net.is_some()), if no { Err(Error::Refused) } else { Ok(true) });
            }
            rest::REQUESTS.set(&ctx, true);
            assert!(backfill(&ctx, &req, &mut cached(&[]), &go, |_, _, _| Ok(Loaded::Whole(Vec::new()))).unwrap().is_some());
            assert!(Permit::take(&ctx, &request).is_ok(), "given back");
            // There's no route for these
            let pins = HistoryRequest::pins(nz(90));
            assert_eq!(backfill(&ctx, &pins, &mut cached(&[]), &go, |_, _, _| panic!("asked")), Ok(None));
            assert_eq!(backfill(&ctx, &pins.policy(FetchPolicy::NetworkOnly), &mut cached(&[]), &go, |_, _, _| panic!("asked")), Err(Error::Unsupported));
            consent::forget(&ctx.id);
        });
    }

    #[test]
    fn a_job_waits_for_your_yes_to_the_routes() {
        kept_apart("history-ask", || {
            for yes in [true, false] {
                let ctx = HostCtx::new("history-ask-test");
                ctx.rest.declare(&ctx.id, MESSAGES);
                let worker = {
                    let ctx = ctx.clone();
                    std::thread::spawn(move || {
                        let req = HistoryRequest::latest(nz(90), 50).policy(FetchPolicy::NetworkOnly);
                        backfill(&ctx, &req, &mut cached(&[]), &AtomicBool::new(false), |_, _, _| Ok(Loaded::Whole(Vec::new()))).map(|net| net.is_some())
                    })
                };
                let token = loop {
                    if let Some(r) = &ctx.people.lock().unwrap().review {
                        assert_eq!(r.title, "Let history-ask-test use Discord as you?");
                        break r.token;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                };
                crate::plugins::services::review::reply(token, yes);
                assert_eq!(worker.join().unwrap(), if yes { Ok(true) } else { Err(Error::Refused) });
                while consent::ASKING.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                consent::forget(&ctx.id);
            }
        });
    }

    #[test]
    fn discords_messages_join_the_caches() {
        kept_apart("history-merge", || {
            let ctx = plugin(MESSAGES, true);
            let go = AtomicBool::new(false);
            record_deleted(90, &[12]);
            let fresh = |list: &[u64]| Value::Array(list.iter().map(|&id| sample_msg(90, id, 1, "fresh")).collect());
            let run = |req: &HistoryRequest, page: &mut HistoryPage, status, body: Value, wanted: &str| {
                backfill(&ctx, req, page, &go, |permit, slice, asked| {
                    messages::fetch(90, slice, asked, |r| permit.ask(r, |r| {
                        assert_eq!(r.path, "/channels/90/messages");
                        assert_eq!(r.query.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&"), wanted);
                        answer(status, body)
                    })).map(Loaded::Whole)
                })
            };
            let mut page = cached(&[10, 9]);
            let latest = HistoryRequest::latest(nz(90), 3);
            let net = run(&latest, &mut page, 200, fresh(&[12, 11, 10]), "limit=3").unwrap().unwrap();
            assert_eq!((ids(&net), net.source), (vec![11, 10], HistorySource::Network), "a deleted one stays away");
            assert_eq!((ids(&page), page.source, page.complete, page.partial_reason), (vec![11, 10], HistorySource::Merged, true, None));
            assert_eq!((page.messages[1]["content"].as_str(), page.has_more_before), (Some("fresh"), true));

            // A deleted one leaves room, but not for one of the cache's from beyond a gap (9 to 4)
            let mut page = cached(&[10, 3]);
            run(&latest, &mut page, 200, fresh(&[12, 11, 10]), "limit=3").unwrap();
            assert_eq!((ids(&page), page.complete, page.has_more_before), (vec![11, 10], true, true));
            let mut page = cached(&[10, 3]);
            run(&HistoryRequest::before(nz(90), nz(13), 3), &mut page, 200, fresh(&[12, 11, 10]), "limit=3&before=13").unwrap();
            assert_eq!((ids(&page), page.complete, page.has_more_before), (vec![11, 10], true, true));
            // One that just came is no gap, and there's none where Discord has no more
            let mut page = cached(&[13, 3]);
            run(&latest, &mut page, 200, fresh(&[12, 11, 10]), "limit=3").unwrap();
            assert_eq!((ids(&page), page.complete), (vec![13, 11, 10], true));
            // Deleted while Phoenix was off: Discord has no 11 and no 3, whether or not it has more
            let mut page = cached(&[12, 11, 10]);
            run(&HistoryRequest::latest(nz(90), 4), &mut page, 200, fresh(&[13, 10, 9, 8]), "limit=4").unwrap();
            assert_eq!((ids(&page), page.complete, page.has_more_before), (vec![13, 10, 9, 8], true, true));
            let mut page = cached(&[3]);
            run(&latest, &mut page, 200, fresh(&[13, 11]), "limit=3").unwrap();
            assert_eq!((ids(&page), page.complete, page.has_more_before), (vec![13, 11], true, false));
            let mut page = cached(&[3]);
            run(&latest, &mut page, 200, fresh(&[]), "limit=3").unwrap();
            assert_eq!((ids(&page), page.complete), (vec![], true));
            // Only you see that one, so Discord never gives it
            let mut page = cached(&[10, 9]);
            page.messages[0]["flags"] = json!(64);
            let mine = HistoryRequest { include_ephemeral: true, ..HistoryRequest::latest(nz(90), 3) };
            run(&mine, &mut page, 200, fresh(&[11, 8]), "limit=3").unwrap();
            assert_eq!((ids(&page), page.complete), (vec![11, 10, 8], true));

            let mut page = cached(&[]);
            let only = |req: HistoryRequest| req.policy(FetchPolicy::NetworkOnly);
            run(&only(HistoryRequest::before(nz(90), nz(9), 500)), &mut page, 200, fresh(&[8, 7]), "limit=100&before=9").unwrap();
            assert_eq!((ids(&page), page.source, page.complete, page.has_more_before), (vec![8, 7], HistorySource::Network, true, false));
            run(&only(HistoryRequest::single(nz(90), nz(8))), &mut page, 200, fresh(&[8]), "limit=1&around=8").unwrap();
            assert_eq!((ids(&page), page.complete), (vec![8], true));
            run(&only(HistoryRequest::single(nz(90), nz(8))), &mut page, 200, fresh(&[7]), "limit=1&around=8").unwrap();
            assert_eq!((ids(&page), page.complete), (vec![], false));
            run(&only(HistoryRequest::after(nz(90), nz(5), 2)), &mut page, 200, fresh(&[7, 6]), "limit=2&after=5").unwrap();
            assert_eq!((ids(&page), page.has_more_after), (vec![6, 7], true));
            // Either way round, from the old end; the end wasn't reached
            run(&only(HistoryRequest::range(nz(90), nz(9), nz(5), 2)), &mut page, 200, fresh(&[6, 5]), "limit=2&after=4").unwrap();
            assert_eq!((ids(&page), page.complete, page.partial_reason), (vec![5, 6], false, Some(PartialReason::Truncated)));
            assert!(page.has_more_after, "7 to 9 weren't loaded");
            run(&only(HistoryRequest::range(nz(90), nz(5), nz(6), 3)), &mut page, 200, fresh(&[7, 6, 5]), "limit=3&after=4").unwrap();
            assert_eq!((ids(&page), page.complete, page.has_more_after), (vec![5, 6], true, false));

            // Discord has no more, but the limit cut some of its own off: there's more to load
            let mut page = cached(&[4, 3]);
            run(&latest, &mut page, 200, fresh(&[2, 1]), "limit=3").unwrap();
            assert_eq!((ids(&page), page.complete, page.partial_reason, page.has_more_before), (vec![4, 3, 2], false, Some(PartialReason::Truncated), true));
            let mut page = cached(&[4, 3]);
            run(&HistoryRequest::before(nz(90), nz(5), 3), &mut page, 200, fresh(&[2, 1]), "limit=3&before=5").unwrap();
            assert_eq!((ids(&page), page.complete, page.partial_reason, page.has_more_before), (vec![2, 1], true, None, false), "nothing just came before 5");
            // 51 and 52 are gone, 55 and 56 just came
            let mut page = cached(&[56, 55, 52, 51]);
            run(&HistoryRequest::after(nz(90), nz(50), 3), &mut page, 200, fresh(&[54, 53]), "limit=3&after=50").unwrap();
            assert_eq!((ids(&page), page.complete, page.partial_reason, page.has_more_after), (vec![53, 54, 55], true, None, true));
            let mut page = cached(&[55, 52, 51]);
            run(&HistoryRequest::range(nz(90), nz(51), nz(55), 3), &mut page, 200, fresh(&[54, 53]), "limit=3&after=50").unwrap();
            assert_eq!((ids(&page), page.complete, page.partial_reason, page.has_more_after), (vec![53, 54, 55], true, None, false));

            // Around: those nearest stay
            let mut page = cached(&[30, 29, 20]);
            run(&HistoryRequest::around(nz(90), nz(20), 3), &mut page, 200, fresh(&[21, 20, 19]), "limit=3&around=20").unwrap();
            assert_eq!((ids(&page), page.complete), (vec![21, 20, 19], true));
            // 17 is nearer than 100, but 18 may be between it and 19: the cache's only count among Discord's
            let mut page = cached(&[17]);
            run(&HistoryRequest::around(nz(90), nz(20), 3), &mut page, 200, fresh(&[100, 20, 19]), "limit=3&around=20").unwrap();
            assert_eq!((ids(&page), page.complete, page.partial_reason), (vec![100, 20, 19], true, None));
            // 50 would be among Discord's if it were still there
            let mut page = cached(&[50, 17]);
            run(&HistoryRequest::around(nz(90), nz(20), 3), &mut page, 200, fresh(&[100, 20, 19]), "limit=3&around=20").unwrap();
            assert_eq!((ids(&page), page.complete, page.partial_reason), (vec![100, 20, 19], true, None));

            // After: nothing of the cache's from beyond a gap (9 to 19) either
            record_deleted(90, &[7]);
            let mut page = cached(&[20, 6]);
            run(&HistoryRequest::after(nz(90), nz(5), 3), &mut page, 200, fresh(&[8, 7, 6]), "limit=3&after=5").unwrap();
            assert_eq!((ids(&page), page.complete, page.has_more_after), (vec![6, 8], true, true));

            // An error leaves the cache's page, and is the answer when there's nothing else
            for (status, why) in [(403, PartialReason::PermissionDenied), (429, PartialReason::RateLimited), (500, PartialReason::CacheOnly)] {
                let mut page = cached(&[10]);
                let body = json!({ "message": "No" });
                assert_eq!(run(&latest, &mut page, status, body.clone(), "limit=3"), Ok(None));
                assert_eq!((ids(&page), page.partial_reason), (vec![10], Some(why)));
                assert_eq!(run(&only(latest.clone()), &mut page, status, body, "limit=3"), Err(Error::Failed(format!("HTTP {status}: No"))));
                assert_eq!(page.retry_after_ms, None);
            }
            let mut page = cached(&[10]);
            assert_eq!(run(&latest, &mut page, 429, json!({ "retry_after": 2.5 }), "limit=3"), Ok(None));
            assert_eq!((page.partial_reason, page.retry_after_ms), (Some(PartialReason::RateLimited), Some(2_500)));
            consent::forget(&ctx.id);
        });
    }

    #[test]
    fn a_search_asks_discord_and_says_what_went_wrong() {
        kept_apart("history-search", || {
            let ctx = plugin(SEARCHES, true);
            let go = AtomicBool::new(false);
            record_deleted(90, &[42]);
            let groups = |list: &[u64], total: u64| json!({ "total_results": total, "messages": list.iter().map(|&id| json!([sample_msg(90, id, 1, "fresh")])).collect::<Vec<_>>() });
            let q = SearchQuery::new(SearchScope::Channel(nz(90)), 3);
            let only = SearchQuery { policy: FetchPolicy::NetworkOnly, ..q.clone() };

            let mut page = cached(&[41, 40]);
            search_discord(&ctx, &q, None, &mut page, &go, |r| {
                assert_eq!((r.method, r.path.as_str()), ("GET", "/channels/90/messages/search"));
                answer(200, groups(&[43, 42, 41], 3))
            }).unwrap();
            assert_eq!((ids(&page), page.source, page.complete, page.total_results), (vec![43, 41, 40], HistorySource::Merged, true, Some(3)));
            assert_eq!(page.messages[1]["content"], "fresh");

            // Discord's order by relevance is kept, and more hits than came aren't all of them
            let best = SearchQuery { sort: SearchSort::Relevance, scope: SearchScope::Guild(nz(91)), ..only.clone() };
            let mut page = cached(&[]);
            search_discord(&ctx, &best, None, &mut page, &go, |r| {
                assert_eq!(r.path, "/guilds/91/messages/search");
                answer(200, groups(&[50, 70, 60], 80))
            }).unwrap();
            assert_eq!((ids(&page), page.oldest_id, page.newest_id), (vec![50, 70, 60], Some(50), Some(70)));
            assert_eq!((page.complete, page.partial_reason, page.total_results), (false, Some(PartialReason::Truncated), Some(80)));

            for (status, why) in [(403, PartialReason::PermissionDenied), (429, PartialReason::RateLimited), (500, PartialReason::CacheOnly)] {
                let mut page = cached(&[10]);
                let no = |_| answer(status, json!({ "message": "No" }));
                assert_eq!(search_discord(&ctx, &q, None, &mut page, &go, no), Ok(()));
                assert_eq!((ids(&page), page.partial_reason), (vec![10], Some(why)));
                assert_eq!(search_discord(&ctx, &only, None, &mut page, &go, no), Err(Error::Failed(format!("HTTP {status}: No"))));
            }
            // Cancelled while Discord is indexing: it isn't asked again
            let mut asked = 0;
            let r = search_discord(&ctx, &only, None, &mut cached(&[]), &go, |_| {
                asked += 1;
                go.store(true, Ordering::Release);
                answer(202, json!({ "retry_after": 5 }))
            });
            assert!(r.is_err() && asked == 1);
            consent::forget(&ctx.id);
        });
    }

    #[test]
    fn a_servers_channel_is_searched_through_its_server() {
        kept_apart("history-place", || {
            let go = AtomicBool::new(false);
            const IN_DMS: &str = "GET /channels/*/messages/search";
            const IN_SERVERS: &str = "GET /guilds/*/messages/search";
            let q = SearchQuery { policy: FetchPolicy::NetworkOnly, ..SearchQuery::new(SearchScope::Channel(nz(90)), 3) };
            let sorted = "sort_by=timestamp&sort_order=desc";
            for (server, needs, other, path, wanted) in [
                (Some(7), IN_SERVERS, IN_DMS, "/guilds/7/messages/search", format!("channel_id=90&{sorted}")),
                (None, IN_DMS, IN_SERVERS, "/channels/90/messages/search", sorted.to_string()),
            ] {
                let ctx = plugin(other, true);
                assert_eq!(search_discord(&ctx, &q, server, &mut cached(&[]), &go, |_| panic!("asked")), Err(Error::Refused), "{path}");
                let ctx = plugin(needs, true);
                // Its own channel among those wanted changes nothing, and the others aren't searched
                for wants in [vec![], vec![nz(90), nz(91)]] {
                    let q = SearchQuery { channel_ids: wants, ..q.clone() };
                    let mut page = cached(&[]);
                    search_discord(&ctx, &q, server, &mut page, &go, |r| {
                        assert_eq!((r.method, r.path.as_str()), ("GET", path));
                        assert_eq!(r.query.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&"), wanted);
                        answer(200, json!({ "total_results": 1, "messages": [[sample_msg(90, 5, 1, "fresh")]] }))
                    }).unwrap();
                    assert_eq!((ids(&page), page.complete), (vec![5], true));
                }
                let q = SearchQuery { channel_ids: vec![nz(91)], ..q.clone() };
                let mut page = cached(&[]);
                assert_eq!(search_discord(&ctx, &q, server, &mut page, &go, |_| panic!("asked")), Ok(()));
                assert_eq!((ids(&page), page.complete, page.total_results), (vec![], true, Some(0)));
                consent::forget(&ctx.id);
            }
            // A server's own search stays there
            assert_eq!(search_place(SearchScope::Guild(nz(8)), None), Some(messages::SearchIn::Guild(8)));
            assert_eq!(search_place(SearchScope::Dms, None), None);
        });
    }

    #[test]
    fn a_search_whose_ends_cross_finds_nothing() {
        kept_apart("history-crossed", || {
            let go = AtomicBool::new(false);
            // Each is fine by itself: the id is of the third millisecond, the time is the second's
            let q = SearchQuery {
                min_id: Some(nz(2 << 22)),
                before_ms: Some(DISCORD_EPOCH_MS + 1),
                policy: FetchPolicy::NetworkOnly,
                ..SearchQuery::new(SearchScope::Channel(nz(90)), 3)
            };
            assert_eq!(q.validate(), Ok(()));
            // Your yes comes first
            for (api, yes) in [("", true), (SEARCHES, false)] {
                let ctx = plugin(api, yes);
                assert_eq!(search_discord(&ctx, &q, None, &mut cached(&[]), &go, |_| panic!("asked")), Err(Error::Refused));
            }
            let ctx = plugin(SEARCHES, true);
            for policy in [FetchPolicy::NetworkOnly, FetchPolicy::CacheThenNetwork] {
                let mut page = cached(&[]);
                assert_eq!(search_discord(&ctx, &SearchQuery { policy, ..q.clone() }, None, &mut page, &go, |_| panic!("asked")), Ok(()));
                assert_eq!((ids(&page), page.complete, page.partial_reason, page.total_results), (vec![], true, None, Some(0)));
            }
            // Ends that meet are asked for
            let q = SearchQuery { max_id: Some(nz(2 << 22)), before_ms: Some(DISCORD_EPOCH_MS + 2), ..q };
            let mut asked = 0;
            search_discord(&ctx, &q, None, &mut cached(&[]), &go, |_| {
                asked += 1;
                answer(200, json!({ "total_results": 0, "messages": [] }))
            }).unwrap();
            assert_eq!(asked, 1);
            consent::forget(&ctx.id);
        });
    }

    #[test]
    fn a_searchs_ends_are_included() {
        let bounds = |min: Option<u64>, max: Option<u64>, after_ms, before_ms| {
            let q = SearchQuery { min_id: min.map(nz), max_id: max.map(nz), after_ms, before_ms, ..SearchQuery::new(SearchScope::Guild(nz(1)), 25) };
            let pairs = build_http_search_query(&q, messages::SearchIn::Guild(1));
            let of = |name: &str| pairs.iter().find(|(k, _)| k == name).map(|(_, v)| v.parse::<u64>().unwrap());
            // What Discord finds between them is what the cache's search does
            for id in [1, 2, 4_999, 5_000, 5_001, (1 << 22) - 1, 1 << 22, (2 << 22) - 1, 2 << 22, (3 << 22) - 1, 3 << 22] {
                let discord = of("min_id").is_none_or(|min| id > min) && of("max_id").is_none_or(|max| id < max);
                let msg = json!({ "id": id.to_string(), "channel_id": "2", "guild_id": "1" });
                let here = matches_search_filters(&msg, &q, &HashSet::new(), &ChannelMeta::default(), &HashSet::new(), None);
                assert_eq!(discord, here, "{id} in {q:?}");
            }
            (of("min_id"), of("max_id"))
        };
        assert_eq!(bounds(Some(5_000), Some(5_000), None, None), (Some(4_999), Some(5_001)), "just that message");
        assert_eq!(bounds(Some(1), None, None, None), (None, None), "after 0 is no bound");
        assert_eq!(bounds(Some(2), Some(u64::MAX), None, None), (Some(1), None));
        // One whole millisecond, both its ends
        let ms = |n| Some(DISCORD_EPOCH_MS + n);
        assert_eq!(bounds(None, None, ms(1), ms(1)), (Some((1 << 22) - 1), Some(2 << 22)));
        assert_eq!(bounds(None, None, ms(0), ms(0)), (None, Some(1 << 22)));
        // The narrower of an id and a time, at either end
        assert_eq!(bounds(Some(5), Some(3 << 22), ms(1), ms(1)), (Some((1 << 22) - 1), Some(2 << 22)));
        assert_eq!(bounds(Some((1 << 22) + 1), Some(2 << 22), ms(1), ms(2)), (Some(1 << 22), Some((2 << 22) + 1)));
        // Before Discord there was nothing; and no time is too late
        assert_eq!(bounds(None, None, Some(0), Some(DISCORD_EPOCH_MS - 1)), (None, Some(1)));
        assert_eq!(bounds(None, None, None, Some(u64::MAX)), (None, None));
    }

    #[test]
    fn a_search_has_every_filter_as_it_is() {
        let text = |q: &SearchQuery| build_http_search_query(q, messages::SearchIn::Guild(1)).into_iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>();
        let mut q = SearchQuery::new(SearchScope::Guild(nz(1)), 25);
        assert_eq!(text(&q), ["sort_by=timestamp", "sort_order=desc"]);
        q.query = Some(" a&b=c d%20#\u{e9} ".into());
        q.author_id = Some(nz(2));
        q.mentions = Some(nz(3));
        q.channel_ids = vec![nz(4), nz(5)];
        q.has = vec![SearchHas::Link, SearchHas::Embed, SearchHas::File, SearchHas::Image, SearchHas::Video, SearchHas::Sound, SearchHas::Sticker, SearchHas::Poll];
        (q.min_id, q.max_id) = (Some(nz(6)), Some(nz(7)));
        q.pinned = Some(false);
        q.include_nsfw = true;
        q.sort = SearchSort::Oldest;
        assert_eq!(text(&q), [
            "author_id=2", "mentions=3", "content=a&b=c d%20#\u{e9}", "channel_id=4", "channel_id=5",
            "has=link", "has=embed", "has=file", "has=image", "has=video", "has=sound", "has=sticker", "has=poll",
            "min_id=5", "max_id=8", "pinned=false", "include_nsfw=true", "sort_by=timestamp", "sort_order=asc",
        ]);
        // Times are ids too: the whole of the last millisecond, and the narrower of two bounds
        let mut q = SearchQuery::new(SearchScope::Guild(nz(1)), 25);
        q.sort = SearchSort::Relevance;
        (q.after_ms, q.before_ms) = (Some(DISCORD_EPOCH_MS + 1), Some(DISCORD_EPOCH_MS + 1));
        q.min_id = Some(nz(5));
        assert_eq!(text(&q), ["min_id=4194303", "max_id=8388608", "sort_by=relevance", "sort_order=desc"]);
        (q.after_ms, q.before_ms, q.min_id) = (Some(0), Some(u64::MAX), None);
        assert_eq!(text(&q).len(), 2, "before Discord is no bound, nor is after the last id");
    }

    struct Quiet;
    impl evi_plugin::Plugin for Quiet {
        fn new(_: evi_plugin::Evi) -> Self {
            Quiet
        }
    }

    #[test]
    fn turning_off_requests_ends_a_job() {
        kept_apart("history-off", || {
            let id = "history-off-test";
            let ctx = HostCtx::new(id);
            let table = crate::host::table(&ctx);
            let vt = unsafe { evi_plugin::__export::<Quiet>(&*table) };
            LOADED.write().unwrap().push(crate::plugins::Loaded {
                id: id.into(), dll: Default::default(), module: Default::default(), vt, events: Vec::new(), settings: Mutex::default(), _host: table, ctx: ctx.clone(),
            });
            rest::REQUESTS.set(&ctx, false);
            let (key, cancel) = register_job(&ctx, 1).unwrap();
            assert!(consent::pressed(id, rest::REQUESTS.row));
            assert_eq!((rest::REQUESTS.answer(&ctx), cancel.load(Ordering::Acquire)), (Some(true), false));
            assert!(consent::pressed(id, rest::REQUESTS.row));
            assert_eq!((rest::REQUESTS.answer(&ctx), cancel.load(Ordering::Acquire)), (Some(false), true));

            unregister_job(key);
            LOADED.write().unwrap().retain(|l| l.id != id);
            unsafe { ((*vt).stop)((*vt).state) };
            consent::forget(id);
        });
    }
}
