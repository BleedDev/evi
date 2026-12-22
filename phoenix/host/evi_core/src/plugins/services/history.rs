//! Account-scoped message history & local full-text search service.
//!
//! Backs synchronous cache-only queries (`Query::History`, `Query::HistorySearch`) and
//! asynchronous cancellable jobs (`Action::HistoryFetch`, `Action::HistorySearch`,
//! `Action::HistoryCancel`) over Phoenix's read-only WAL `cache.sqlite` (`messages`,
//! `message_windows`, `messages_fts`, `channels`, `pins`) plus live `LOAD_MESSAGES_SUCCESS`
//! arrivals and optional exact-build `native_ui::history_ops::trigger_fetch` backfill.
use super::{send, Ticket, LOADED};
use crate::host::HostCtx;
use crate::native_ui::history_ops::{self, FetchTrigger};
use crate::native_ui::messages_http;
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
#[allow(dead_code)]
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
    ctx: &HostCtx,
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

    // Attempt native HTTP fetch first (supports before/after/around/latest), then fall back to
    // `history_ops::trigger_fetch` (`preload_channel`) when requested and local cache is incomplete.
    if req.policy != FetchPolicy::CacheOnly && !page.complete && !cancel.load(Ordering::Acquire) {
        let mut fetched_http = false;
        if messages_http::available() {
            let (before, after, around, limit) = match req.mode {
                HistoryMode::Latest { limit } => (None, None, None, limit.min(100) as u16),
                HistoryMode::Before { id, limit } => (Some(id.get()), None, None, limit.min(100) as u16),
                HistoryMode::After { id, limit } => (None, Some(id.get()), None, limit.min(100) as u16),
                HistoryMode::Around { id, limit } => (None, None, Some(id.get()), limit.min(100) as u16),
                HistoryMode::Single { id } => (None, None, Some(id.get()), 1),
                HistoryMode::Range { to, max_messages, .. } => (Some(to.get().saturating_add(1)), None, None, max_messages.min(100) as u16),
                HistoryMode::Pins => (None, None, None, 0),
                _ => (None, None, None, 0),
            };
            if limit > 0 {
                match messages_http::fetch_messages(req.channel.get(), before, after, around, limit) {
                    Ok(network_msgs) => {
                        on_loaded_page(req.channel.get(), &network_msgs);
                        let deleted = snapshot_deleted_for_channel(req.channel.get());
                        let filtered = filter_messages_for_mode(network_msgs, &req, &deleted);
                        let mut net_page = HistoryPage {
                            messages: filtered,
                            complete: false,
                            partial_reason: None,
                            source: HistorySource::Network,
                            ..Default::default()
                        };
                        net_page.normalize(oldest_first);
                        pages_fetched = pages_fetched.saturating_add(1);
                        if !net_page.messages.is_empty() {
                            let _ = emit(ctx, ticket, &Event::HistoryPage { tag, page: net_page.clone() });
                        }
                        if req.policy == FetchPolicy::NetworkOnly {
                            page = net_page;
                        } else {
                            page.merge(net_page, oldest_first);
                        }
                        trim_page_to_mode_limit(&mut page, &req.mode, oldest_first);
                        let _ = emit(ctx, ticket, &Event::HistoryProgress {
                            tag,
                            progress: HistoryProgress {
                                fetched: page.messages.len() as u32,
                                total_estimate: mode_target_limit(&req.mode),
                                source: page.source,
                            },
                        });
                        fetched_http = true;
                    }
                    Err(err) => {
                        page.partial_reason = Some(match err.status {
                            Some(403) => PartialReason::PermissionDenied,
                            Some(429) => PartialReason::RateLimited,
                            _ => PartialReason::CacheOnly,
                        });
                    }
                }
            }
        }

        let trigger = if fetched_http {
            None
        } else {
            match req.mode {
                HistoryMode::Latest { .. } => Some(FetchTrigger::Latest),
                HistoryMode::Before { id, .. }
                | HistoryMode::After { id, .. }
                | HistoryMode::Around { id, .. }
                | HistoryMode::Single { id } => Some(FetchTrigger::Around(id.get())),
                HistoryMode::Range { from, to, .. } => Some(FetchTrigger::Around(from.get().max(to.get()))),
                HistoryMode::Pins => None,
                _ => None,
            }
        };

        if let Some(trig) = trigger {
            if let Some(network_msgs) = fetch_via_native(ctx, ticket, req.channel.get(), trig, cancel) {
                let deleted = snapshot_deleted_for_channel(req.channel.get());
                let filtered = filter_messages_for_mode(network_msgs, &req, &deleted);
                let mut net_page = HistoryPage {
                    messages: filtered,
                    complete: false,
                    partial_reason: None,
                    source: HistorySource::Network,
                    ..Default::default()
                };
                net_page.normalize(oldest_first);
                pages_fetched = pages_fetched.saturating_add(1);

                if !net_page.messages.is_empty() {
                    let _ = emit(ctx, ticket, &Event::HistoryPage { tag, page: net_page.clone() });
                }
                if req.policy == FetchPolicy::NetworkOnly {
                    page = net_page;
                } else {
                    page.merge(net_page, oldest_first);
                }
                trim_page_to_mode_limit(&mut page, &req.mode, oldest_first);
                let _ = emit(ctx, ticket, &Event::HistoryProgress {
                    tag,
                    progress: HistoryProgress {
                        fetched: page.messages.len() as u32,
                        total_estimate: mode_target_limit(&req.mode),
                        source: page.source,
                    },
                });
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
    ctx: &HostCtx,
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
        let (guild_opt, chan_opt) = match query.scope {
            SearchScope::Guild(g) => (Some(g.get()), None),
            SearchScope::Channel(c) => (None, Some(c.get())),
            _ => (None, None),
        };
        if (guild_opt.is_some() || chan_opt.is_some()) && messages_http::available() {
            let qs = build_http_search_query(&query);
            let oldest_first = query.sort == SearchSort::Oldest;
            match messages_http::search_messages(guild_opt, chan_opt, &qs) {
                Ok(sr) => {
                    let deleted = snapshot_all_deleted();
                    let net_msgs: Vec<Value> = sr
                        .messages
                        .into_iter()
                        .filter(|m| {
                            let ch = m["channel_id"].snowflake().unwrap_or(0);
                            let mid = m["id"].snowflake().unwrap_or(0);
                            mid != 0 && !deleted.contains(&(ch, mid))
                        })
                        .collect();
                    let mut net_page = HistoryPage {
                        messages: net_msgs,
                        complete: sr.indexing_retry_after_ms.is_none(),
                        partial_reason: sr.indexing_retry_after_ms.map(|_| PartialReason::Indexing),
                        total_results: sr.total_results,
                        source: HistorySource::Network,
                        ..Default::default()
                    };
                    net_page.normalize(oldest_first);
                    if query.policy == FetchPolicy::NetworkOnly {
                        page = net_page;
                    } else {
                        page.merge(net_page, oldest_first);
                    }
                    let cap = query.limit as usize;
                    if page.messages.len() > cap {
                        page.messages.truncate(cap);
                        page.normalize(oldest_first);
                        page.complete = false;
                        page.partial_reason = Some(PartialReason::Truncated);
                    }
                }
                // Nothing else to answer with, so an empty page would read as "no messages".
                Err(err) if query.policy == FetchPolicy::NetworkOnly => {
                    let result = Err(Error::Failed(err.format_for_plugin()));
                    let _ = emit(ctx, ticket, &Event::HistoryDone { tag, result });
                    return;
                }
                Err(err) => {
                    page.partial_reason = Some(match err.status {
                        Some(403) => PartialReason::PermissionDenied,
                        Some(429) => PartialReason::RateLimited,
                        _ => PartialReason::CacheOnly,
                    });
                }
            }
        } else if !page.complete && page.partial_reason.is_none() {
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

fn build_http_search_query(query: &SearchQuery) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(author) = query.author_id {
        parts.push(format!("author_id={author}"));
    }
    if let Some(mentions) = query.mentions {
        parts.push(format!("mentions={mentions}"));
    }
    if let Some(text) = query.query.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(format!("content={}", messages_http::encode_query_value(text)));
    }
    for ch in &query.channel_ids {
        parts.push(format!("channel_id={ch}"));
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
        parts.push(format!("has={name}"));
    }
    let ms_to_snowflake = |ms: u64| ms.saturating_sub(DISCORD_EPOCH_MS) << 22;
    let min_id = query.min_id.map(std::num::NonZeroU64::get).or_else(|| query.after_ms.map(ms_to_snowflake));
    let max_id = query.max_id.map(std::num::NonZeroU64::get).or_else(|| query.before_ms.map(ms_to_snowflake));
    if let Some(lo) = min_id.filter(|&v| v > 0) {
        parts.push(format!("min_id={lo}"));
    }
    if let Some(hi) = max_id.filter(|&v| v > 0) {
        parts.push(format!("max_id={hi}"));
    }
    if let Some(pinned) = query.pinned {
        parts.push(format!("pinned={pinned}"));
    }
    if query.include_nsfw {
        parts.push("include_nsfw=true".into());
    }
    match query.sort {
        SearchSort::Oldest => {
            parts.push("sort_by=timestamp".into());
            parts.push("sort_order=asc".into());
        }
        SearchSort::Relevance => {
            parts.push("sort_by=relevance".into());
            parts.push("sort_order=desc".into());
        }
        _ => {
            parts.push("sort_by=timestamp".into());
            parts.push("sort_order=desc".into());
        }
    }
    parts.join("&")
}

fn fetch_via_native(
    ctx: &HostCtx,
    ticket: Ticket,
    channel: u64,
    trigger: FetchTrigger,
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

    if !history_ops::trigger_fetch(channel, trigger) {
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
}
