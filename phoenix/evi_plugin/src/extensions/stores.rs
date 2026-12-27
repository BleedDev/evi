//! Account-scoped native store snapshots, entity lookups, and change subscriptions.
//!
//! All queries and subscriptions are scoped strictly to the currently confirmed account.
//! Missing entities serialize as JSON `null`; snapshots return bounded summaries rather
//! than raw host memory handles.
//!
//! The host only keeps live data while a running plugin uses it. Subscribe, or check
//! `Feature::Stores`, in `Plugin::new` to have it from sign-in. A plugin that first asks later gets
//! Phoenix's saved cache plus what changes from then on: voice states, sessions and presences may
//! be missing until Discord next signs in. Call the host in `new` for `Query::OnlineFriends` too.
use serde::{Deserialize, Serialize};
use std::num::NonZeroU64;

/// Maximum number of items allowed in a single batch lookup or filtered snapshot request.
pub const MAX_BATCH_IDS: usize = 256;
/// Maximum number of user IDs allowed in a filtered presence snapshot request.
pub const MAX_PRESENCE_IDS: usize = 512;

/// Entity kinds supported by [`EntityLookup`] and [`super::Query::Entity`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum EntityKind {
    User,
    /// [`GuildSummary`], and where Phoenix knows them Discord's `features`, `premium_tier`,
    /// `premium_subscription_count`, `verification_level`, `mfa_level`, `explicit_content_filter` and
    /// `nsfw_level`, `banner`, `description` and `vanity_url_code`, with `role_count` (@everyone is
    /// one), `emoji_count` and `sticker_count`. Asked for alone, not in a batch, also `roles`: each
    /// one's `id`, `name`, `color`, `position` and `permissions` (a number as text).
    Guild,
    /// [`ChannelSummary`], and in a server `permissions` where Phoenix knows them: what you may do there
    /// (a number as text), in a thread what its channel says.
    Channel,
    Member,
    ReadState,
    Relationship,
    Presence,
    VoiceState,
    UserGuildSetting,
    Draft,
}

/// A single account-scoped entity lookup.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EntityLookup {
    pub kind: EntityKind,
    pub id: NonZeroU64,
    /// Required for [`EntityKind::Member`]. For [`EntityKind::User`], a server they're in makes it faster.
    pub guild: Option<NonZeroU64>,
}

impl EntityLookup {
    pub const fn new(kind: EntityKind, id: NonZeroU64) -> Self {
        Self { kind, id, guild: None }
    }

    pub const fn member(guild: NonZeroU64, user: NonZeroU64) -> Self {
        Self { kind: EntityKind::Member, id: user, guild: Some(guild) }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.kind == EntityKind::Member && self.guild.is_none() {
            return Err("member lookup requires guild id".into());
        }
        Ok(())
    }
}

/// Batch lookup for multiple entities in a single host exchange (`1..=256` items).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchEntityLookup {
    pub items: Vec<EntityLookup>,
}

impl BatchEntityLookup {
    pub fn validate(&self) -> Result<(), String> {
        if self.items.is_empty() || self.items.len() > MAX_BATCH_IDS {
            return Err(format!("expected 1 to {MAX_BATCH_IDS} entity lookups"));
        }
        for item in &self.items {
            item.validate()?;
        }
        Ok(())
    }
}

/// Named Phoenix store domains for [`super::Resource::StoreSubscribe`] and [`super::Event::StoreChanged`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StoreDomain {
    Users,
    Guilds,
    Channels,
    Members,
    ReadStates,
    Relationships,
    Presences,
    UserSettings,
    UserGuildSettings,
    Activities,
    Quests,
    Sessions,
    VoiceStates,
    Drafts,
    /// How much is unread (`StoreKind::Unread`). Its changes name no ids, come about a second and a half
    /// after the last thing that happened, and only when a number is another.
    Unread,
}

/// Optional ID filter for store change subscriptions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreFilter {
    pub guild: Option<NonZeroU64>,
    pub channel: Option<NonZeroU64>,
    pub user: Option<NonZeroU64>,
}

impl StoreFilter {
    pub fn matches(&self, guild: Option<u64>, channel: Option<u64>, user: Option<u64>) -> bool {
        self.guild.is_none_or(|g| guild == Some(g.get()))
            && self.channel.is_none_or(|c| channel == Some(c.get()))
            && self.user.is_none_or(|u| user == Some(u.get()))
    }
}

/// Typed snapshot selector for [`super::Query::StoreSnapshot`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StoreKind {
    Guilds,
    Channels {
        guild: Option<NonZeroU64>,
        #[serde(default)]
        include_threads: bool,
    },
    Users {
        user_ids: Vec<NonZeroU64>,
    },
    Members {
        guild: NonZeroU64,
        #[serde(default)]
        user_ids: Vec<NonZeroU64>,
    },
    ReadStates,
    Relationships,
    Presences {
        #[serde(default)]
        user_ids: Vec<NonZeroU64>,
    },
    Sessions,
    Activities {
        user_id: Option<NonZeroU64>,
    },
    UserSettings,
    CustomStatus,
    UserGuildSettings {
        guild: Option<NonZeroU64>,
    },
    Quests,
    VoiceStates {
        guild: Option<NonZeroU64>,
    },
    Draft {
        channel: NonZeroU64,
    },
    /// [`UnreadCounts`], or `null` while they aren't known: just after signing in, or where Evi can't count
    /// them. Which channels they are isn't told.
    Unread,
}

impl StoreKind {
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Users { user_ids } if user_ids.is_empty() || user_ids.len() > MAX_BATCH_IDS => {
                Err(format!("expected 1 to {MAX_BATCH_IDS} user ids"))
            }
            Self::Members { user_ids, .. } if user_ids.len() > MAX_BATCH_IDS => {
                Err(format!("expected at most {MAX_BATCH_IDS} member user ids"))
            }
            Self::Presences { user_ids } if user_ids.len() > MAX_PRESENCE_IDS => {
                Err(format!("expected at most {MAX_PRESENCE_IDS} presence user ids"))
            }
            _ => Ok(()),
        }
    }
}

/// Compact user profile snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserSummary {
    pub id: u64,
    pub username: String,
    pub global_name: Option<String>,
    pub discriminator: Option<String>,
    pub avatar: Option<String>,
    pub bot: bool,
    pub system: bool,
    pub public_flags: u64,
}

impl UserSummary {
    pub fn display_name(&self) -> &str {
        self.global_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| (!self.username.is_empty()).then_some(self.username.as_str()))
            .unwrap_or("Unknown user")
    }
}

/// Compact guild snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GuildSummary {
    pub id: u64,
    pub name: String,
    pub icon: Option<String>,
    pub owner_id: Option<u64>,
    pub member_count: Option<u32>,
    pub joined_at: Option<String>,
    pub permissions: Option<String>,
}

/// Compact channel or thread snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelSummary {
    pub id: u64,
    pub kind: u16,
    pub guild_id: Option<u64>,
    pub parent_id: Option<u64>,
    pub name: Option<String>,
    pub topic: Option<String>,
    pub position: Option<i32>,
    pub last_message_id: Option<u64>,
    pub recipient_ids: Vec<u64>,
    pub nsfw: bool,
    pub archived: bool,
    pub locked: bool,
}

impl ChannelSummary {
    /// True for 1:1 DMs (`type == 1`) and group DMs (`type == 3`).
    pub const fn is_dm(&self) -> bool {
        matches!(self.kind, 1 | 3)
    }

    /// True for announcement/public/private threads (`type` 10, 11, 12).
    pub const fn is_thread(&self) -> bool {
        matches!(self.kind, 10..=12)
    }
}

/// Guild member snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MemberSummary {
    pub guild_id: u64,
    pub user_id: u64,
    pub nick: Option<String>,
    pub avatar: Option<String>,
    pub roles: Vec<u64>,
    pub joined_at: Option<String>,
    pub communication_disabled_until: Option<String>,
    pub permissions: Option<String>,
}

/// Per-channel read cursor and unread mention state.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReadState {
    pub channel_id: u64,
    pub last_message_id: Option<u64>,
    pub mention_count: u32,
    pub last_pin_timestamp: Option<String>,
    pub flags: u64,
}

/// Friend, blocked, or pending relationship entry.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Relationship {
    pub user_id: u64,
    /// Discord relationship type: 1 = friend, 2 = blocked, 3 = incoming, 4 = outgoing, 5 = implicit.
    pub kind: u8,
    pub nickname: Option<String>,
    pub since: Option<String>,
    pub user: Option<UserSummary>,
}

impl Relationship {
    pub const fn is_friend(&self) -> bool {
        self.kind == 1
    }

    pub const fn is_blocked(&self) -> bool {
        self.kind == 2
    }
}

/// Per-platform client status map (`online`, `idle`, `dnd`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientStatus {
    pub desktop: Option<String>,
    pub mobile: Option<String>,
    pub web: Option<String>,
    pub embedded: Option<String>,
}

impl ClientStatus {
    pub fn is_online(&self) -> bool {
        [&self.desktop, &self.mobile, &self.web, &self.embedded]
            .into_iter()
            .flatten()
            .any(|s| matches!(s.as_str(), "online" | "idle" | "dnd"))
    }
}

/// User presence or session activity summary.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Activity {
    pub name: String,
    pub kind: u8,
    pub application_id: Option<u64>,
    pub details: Option<String>,
    pub state: Option<String>,
    pub url: Option<String>,
    pub sync_id: Option<String>,
    pub start_ms: Option<u64>,
    pub end_ms: Option<u64>,
    pub large_text: Option<String>,
    pub small_text: Option<String>,
    pub emoji_name: Option<String>,
    pub emoji_id: Option<u64>,
}

/// User presence snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Presence {
    pub user_id: u64,
    pub status: String,
    pub client_status: ClientStatus,
    pub activities: Vec<Activity>,
}

/// Active gateway session for the signed-in account.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub session_id: String,
    pub status: String,
    pub client: String,
    pub os: Option<String>,
    pub active: bool,
    pub activities: Vec<Activity>,
}

/// User custom status snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomStatus {
    pub text: Option<String>,
    pub emoji_name: Option<String>,
    pub emoji_id: Option<u64>,
    pub expires_at_ms: Option<u64>,
}

impl CustomStatus {
    pub fn is_empty(&self) -> bool {
        self.text.as_deref().is_none_or(str::is_empty)
            && self.emoji_name.as_deref().is_none_or(str::is_empty)
            && self.emoji_id.is_none()
    }
}

/// Relevant fields from the active account's user settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserSettings {
    pub status: Option<String>,
    pub custom_status: Option<CustomStatus>,
    pub show_current_game: Option<bool>,
    pub inline_embed_media: Option<bool>,
    pub locale: Option<String>,
    pub render_reactions: Option<bool>,
    pub suppress_notifications: bool,
}

/// Per-channel notification override inside [`UserGuildSetting`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelOverride {
    pub channel_id: u64,
    pub muted: bool,
    pub message_notifications: u8,
    pub collapsed: bool,
    pub flags: u64,
}

/// Per-guild notification and suppression settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserGuildSetting {
    pub guild_id: Option<u64>,
    pub muted: bool,
    pub suppress_everyone: bool,
    pub suppress_roles: bool,
    pub message_notifications: u8,
    pub flags: u64,
    pub channel_overrides: Vec<ChannelOverride>,
}

/// Summary of a single task requirement and progress entry inside a [`QuestSummary`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QuestTaskSummary {
    pub event_name: String,
    pub target_seconds: u64,
    pub progress_seconds: u64,
    pub completed_at: Option<u64>,
}

/// Summary of a single reward granted by a [`QuestSummary`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QuestRewardSummary {
    pub kind: u8,
    pub orb_quantity: Option<u64>,
    pub name: String,
    pub name_with_article: Option<String>,
}

/// Discord Quest snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QuestSummary {
    pub id: String,
    pub name: String,
    pub application_id: Option<u64>,
    #[serde(default)]
    pub application_name: Option<String>,
    pub task_name: Option<String>,
    pub target_seconds: u64,
    pub progress_seconds: u64,
    #[serde(default)]
    pub starts_at: Option<u64>,
    pub enrolled_at: Option<String>,
    pub completed_at: Option<String>,
    pub claimed_at: Option<String>,
    pub expires_at: Option<String>,
    #[serde(default)]
    pub tasks: Vec<QuestTaskSummary>,
    #[serde(default)]
    pub rewards: Vec<QuestRewardSummary>,
    #[serde(default)]
    pub stream_progress_seconds: u64,
    #[serde(default)]
    pub excluded: bool,
    #[serde(default)]
    pub join_operator: Option<String>,
    #[serde(default)]
    pub cta_link: Option<String>,
}

impl QuestSummary {
    pub fn progress_percent(&self) -> u8 {
        if self.completed_at.is_some() {
            return 100;
        }
        self.progress_seconds
            .saturating_mul(100)
            .checked_div(self.target_seconds)
            .map_or(0, |p| p.min(99) as u8)
    }
}

/// Voice channel membership snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceState {
    pub user_id: u64,
    pub guild_id: Option<u64>,
    pub channel_id: Option<u64>,
    pub mute: bool,
    pub deaf: bool,
    pub self_mute: bool,
    pub self_deaf: bool,
    pub self_stream: bool,
    pub self_video: bool,
    pub suppress: bool,
}

/// Current composer draft and reply target for a channel.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DraftState {
    pub channel_id: u64,
    pub content: String,
    pub reply_message_id: Option<u64>,
    pub reply_mention_author: Option<bool>,
}

/// How much is unread for the signed-in account, muted channels and servers included, as marking all of
/// it read counts it. Forums and media channels count when they have posts you haven't seen, threads
/// when you're in them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UnreadCounts {
    /// Channels and threads in servers
    pub channels: u32,
    /// Servers they're in
    pub servers: u32,
    /// Conversations, with one person or a group
    pub dms: u32,
}
