//! Permission-aware, account-scoped history and search types.
//!
//! Full Discord message JSON objects are preserved so plugins can inspect attachments,
//! embeds, replies, reactions, and timestamps without lossy re-encoding. Every response
//! explicitly distinguishes complete ranges from partial/cached/gapped results via
//! [`HistoryPage::complete`] and [`HistoryPage::partial_reason`].
//!
//! Evi asks the person before a plugin's first read of saved chats (this module, and drafts in
//! [`super::stores`]) and keeps the answer. Until then a query is `Error::Refused`; a fetch or search
//! waits for the answer, and ends in `HistoryDone` with `Error::Refused` when it's no. They can
//! change the answer in the plugin's settings, so be ready for `Refused` at any time.
use crate::data::JsonExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, num::NonZeroU64};

/// Maximum messages requested in a single page fetch (`Latest`, `Before`, `After`, `Around`).
pub const MAX_PAGE_LIMIT: u32 = 1_000;
/// Maximum messages requested in a multi-page range fetch or search.
pub const MAX_RANGE_LIMIT: u32 = 10_000;
/// Maximum channel filters in a [`SearchQuery`].
pub const MAX_SEARCH_CHANNELS: usize = 64;
/// Maximum search query string length in UTF-8 bytes.
pub const MAX_QUERY_BYTES: usize = 512;

/// Where the host may satisfy a history or search request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum FetchPolicy {
    /// Local account cache (`cache.sqlite` / FTS5 / live memory) only; zero network traffic.
    CacheOnly,
    /// Use local cache first, then backfill missing ranges via Phoenix's native client.
    #[default]
    CacheThenNetwork,
    /// Fetch fresh results via Phoenix's native client (still respecting rate limits and permissions).
    NetworkOnly,
}

/// Which slice of a channel's history to fetch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum HistoryMode {
    Latest { limit: u32 },
    Before { id: NonZeroU64, limit: u32 },
    After { id: NonZeroU64, limit: u32 },
    Around { id: NonZeroU64, limit: u32 },
    /// Inclusive snowflake range `[from, to]`. Inverted bounds (`from > to`) are normalized by the host.
    Range { from: NonZeroU64, to: NonZeroU64, max_messages: u32 },
    Single { id: NonZeroU64 },
    Pins,
}

impl HistoryMode {
    pub fn validate(&self) -> Result<(), String> {
        match *self {
            Self::Latest { limit }
            | Self::Before { limit, .. }
            | Self::After { limit, .. }
            | Self::Around { limit, .. } => {
                if !(1..=MAX_PAGE_LIMIT).contains(&limit) {
                    return Err(format!("page limit must be between 1 and {MAX_PAGE_LIMIT}"));
                }
            }
            Self::Range { max_messages, .. } => {
                if !(1..=MAX_RANGE_LIMIT).contains(&max_messages) {
                    return Err(format!("range max_messages must be between 1 and {MAX_RANGE_LIMIT}"));
                }
            }
            Self::Single { .. } | Self::Pins => {}
        }
        Ok(())
    }
}

/// Request for channel message history, a single message, or channel pins.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryRequest {
    pub channel: NonZeroU64,
    pub mode: HistoryMode,
    #[serde(default)]
    pub policy: FetchPolicy,
    #[serde(default)]
    pub include_ephemeral: bool,
}

impl HistoryRequest {
    pub const fn new(channel: NonZeroU64, mode: HistoryMode) -> Self {
        Self { channel, mode, policy: FetchPolicy::CacheThenNetwork, include_ephemeral: false }
    }
    pub const fn latest(channel: NonZeroU64, limit: u32) -> Self {
        Self::new(channel, HistoryMode::Latest { limit })
    }
    pub const fn before(channel: NonZeroU64, id: NonZeroU64, limit: u32) -> Self {
        Self::new(channel, HistoryMode::Before { id, limit })
    }
    pub const fn after(channel: NonZeroU64, id: NonZeroU64, limit: u32) -> Self {
        Self::new(channel, HistoryMode::After { id, limit })
    }
    pub const fn around(channel: NonZeroU64, id: NonZeroU64, limit: u32) -> Self {
        Self::new(channel, HistoryMode::Around { id, limit })
    }
    pub const fn range(channel: NonZeroU64, from: NonZeroU64, to: NonZeroU64, max_messages: u32) -> Self {
        Self::new(channel, HistoryMode::Range { from, to, max_messages })
    }
    pub const fn single(channel: NonZeroU64, id: NonZeroU64) -> Self {
        Self::new(channel, HistoryMode::Single { id })
    }
    pub const fn pins(channel: NonZeroU64) -> Self {
        Self::new(channel, HistoryMode::Pins)
    }
    pub const fn policy(mut self, policy: FetchPolicy) -> Self {
        self.policy = policy;
        self
    }
    pub const fn include_ephemeral(mut self, include: bool) -> Self {
        self.include_ephemeral = include;
        self
    }
    pub fn validate(&self) -> Result<(), String> {
        self.mode.validate()
    }
}

/// Scope for [`SearchQuery`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SearchScope {
    Channel(NonZeroU64),
    Guild(NonZeroU64),
    Dms,
    /// Local FTS5 cache across all channels for the confirmed account (`FetchPolicy::CacheOnly` only).
    AllLocal,
}

/// Content attribute filters supported by Discord and local search.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SearchHas {
    Link,
    Embed,
    File,
    Image,
    Video,
    Sound,
    Sticker,
    Poll,
}

/// Ordering for search results.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SearchSort {
    #[default]
    Newest,
    Oldest,
    Relevance,
}

/// Structured message search query across channels, guilds, DMs, or local cache.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchQuery {
    pub scope: SearchScope,
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub author_id: Option<NonZeroU64>,
    #[serde(default)]
    pub mentions: Option<NonZeroU64>,
    #[serde(default)]
    pub channel_ids: Vec<NonZeroU64>,
    #[serde(default)]
    pub has: Vec<SearchHas>,
    #[serde(default)]
    pub min_id: Option<NonZeroU64>,
    #[serde(default)]
    pub max_id: Option<NonZeroU64>,
    /// Inclusive lower bound in Unix milliseconds.
    #[serde(default)]
    pub after_ms: Option<u64>,
    /// Inclusive upper bound in Unix milliseconds.
    #[serde(default)]
    pub before_ms: Option<u64>,
    #[serde(default)]
    pub pinned: Option<bool>,
    #[serde(default)]
    pub include_nsfw: bool,
    #[serde(default)]
    pub sort: SearchSort,
    pub limit: u32,
    #[serde(default)]
    pub policy: FetchPolicy,
}

impl SearchQuery {
    pub fn new(scope: SearchScope, limit: u32) -> Self {
        Self {
            scope,
            query: None,
            author_id: None,
            mentions: None,
            channel_ids: Vec::new(),
            has: Vec::new(),
            min_id: None,
            max_id: None,
            after_ms: None,
            before_ms: None,
            pinned: None,
            include_nsfw: false,
            sort: SearchSort::Newest,
            limit,
            policy: if matches!(scope, SearchScope::AllLocal) {
                FetchPolicy::CacheOnly
            } else {
                FetchPolicy::CacheThenNetwork
            },
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if !(1..=MAX_RANGE_LIMIT).contains(&self.limit) {
            return Err(format!("search limit must be between 1 and {MAX_RANGE_LIMIT}"));
        }
        if self.channel_ids.len() > MAX_SEARCH_CHANNELS {
            return Err(format!("at most {MAX_SEARCH_CHANNELS} channel_ids allowed"));
        }
        if let Some(q) = &self.query {
            if q.len() > MAX_QUERY_BYTES || q.contains('\0') {
                return Err(format!("query must be at most {MAX_QUERY_BYTES} bytes without NUL"));
            }
        }
        if matches!((self.min_id, self.max_id), (Some(a), Some(b)) if a > b) {
            return Err("min_id must not exceed max_id".into());
        }
        if matches!((self.after_ms, self.before_ms), (Some(a), Some(b)) if a > b) {
            return Err("after_ms must not exceed before_ms".into());
        }
        if matches!(self.scope, SearchScope::AllLocal) && self.policy != FetchPolicy::CacheOnly {
            return Err("all_local search requires FetchPolicy::CacheOnly".into());
        }
        Ok(())
    }
}

/// Origin of the messages returned in a [`HistoryPage`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum HistorySource {
    #[default]
    LocalCache,
    Network,
    Merged,
}

/// Explains why [`HistoryPage::complete`] is `false`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PartialReason {
    /// Only local cache was consulted; older/middle history may exist on Discord.
    CacheOnly,
    /// Disconnected cache windows were detected across the requested range.
    GapDetected,
    /// The active account lacks permission to read this channel or range.
    PermissionDenied,
    /// Stopped early due to Discord or host rate limiting.
    RateLimited,
    /// Cancelled by [`super::Action::HistoryCancel`], account switch, or unload.
    Cancelled,
    /// Stopped at the requested or host-enforced message cap.
    Truncated,
    /// Discord's search index is still warming up for this scope.
    Indexing,
}

/// Incremental progress update for an async history or search job.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryProgress {
    pub fetched: u32,
    pub total_estimate: Option<u32>,
    pub source: HistorySource,
}

/// A single page or consolidated slice of Discord message JSON objects.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryPage {
    pub messages: Vec<Value>,
    /// True only when the host verified there are no missing gaps in the requested range.
    pub complete: bool,
    pub partial_reason: Option<PartialReason>,
    pub oldest_id: Option<u64>,
    pub newest_id: Option<u64>,
    pub has_more_before: bool,
    pub has_more_after: bool,
    pub total_results: Option<u64>,
    pub source: HistorySource,
}

impl HistoryPage {
    /// Deduplicate messages by snowflake ID, order deterministically, and refresh `oldest_id`/`newest_id`.
    pub fn normalize(&mut self, oldest_first: bool) {
        self.messages = dedup_messages(std::mem::take(&mut self.messages), oldest_first);
        let (first, last) = (
            self.messages.first().and_then(|m| m["id"].snowflake()),
            self.messages.last().and_then(|m| m["id"].snowflake()),
        );
        (self.oldest_id, self.newest_id) = if oldest_first { (first, last) } else { (last, first) };
    }

    /// Merge another page into `self`, deduplicating by snowflake ID and combining completeness metadata.
    pub fn merge(&mut self, other: HistoryPage, oldest_first: bool) {
        self.messages.extend(other.messages);
        self.normalize(oldest_first);
        self.complete = self.complete && other.complete;
        if self.partial_reason.is_none() {
            self.partial_reason = other.partial_reason;
        }
        self.has_more_before |= other.has_more_before;
        self.has_more_after |= other.has_more_after;
        if other.total_results.is_some() {
            self.total_results = other.total_results;
        }
        if self.source != other.source {
            self.source = HistorySource::Merged;
        }
    }
}

/// Terminal result delivered on completion of an async history or search job.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryResult {
    pub page: HistoryPage,
    pub pages_fetched: u32,
    pub cancelled: bool,
}

/// Deduplicate Discord message JSON objects by numeric snowflake `id`, keeping the latest
/// copy for each ID and returning them in deterministic chronological (`oldest_first = true`)
/// or reverse-chronological (`oldest_first = false`) order. Entries without a valid snowflake
/// `id` are dropped.
pub fn dedup_messages(messages: Vec<Value>, oldest_first: bool) -> Vec<Value> {
    let mut by_id = BTreeMap::new();
    for msg in messages {
        if let Some(id) = msg["id"].snowflake() {
            by_id.insert(id, msg);
        }
    }
    if oldest_first {
        by_id.into_values().collect()
    } else {
        by_id.into_values().rev().collect()
    }
}
