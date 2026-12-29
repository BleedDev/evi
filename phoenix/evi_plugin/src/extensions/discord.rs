//! Narrow, typed Discord operations routed through the host's confirmation and rate-limit layer.
//!
//! Plugins never receive credentials or arbitrary REST access through this module; the host
//! validates parameters, enforces account scoping and ownership invariants, prompts the user
//! where required, and dispatches through Phoenix's native client.
use serde::{Deserialize, Serialize};
use std::num::NonZeroU64;

/// Maximum message content length accepted by [`DiscordOp::SendMessage`] and [`DiscordOp::EditMessage`].
pub const MAX_MESSAGE_CHARS: usize = 4_000;
/// Maximum custom status text length.
pub const MAX_STATUS_CHARS: usize = 128;
/// Maximum reaction emoji identifier length in UTF-8 bytes.
pub const MAX_EMOJI_BYTES: usize = 128;

/// Payload for [`DiscordOp::SetCustomStatus`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomStatusInput {
    pub text: Option<String>,
    pub emoji_name: Option<String>,
    pub emoji_id: Option<NonZeroU64>,
    /// Optional expiry timestamp in Unix milliseconds (`None` = does not auto-expire).
    pub expires_at_ms: Option<u64>,
}

impl CustomStatusInput {
    pub fn validate(&self) -> Result<(), String> {
        let has_text = self.text.as_deref().is_some_and(|s| !s.is_empty());
        let has_emoji = self.emoji_name.as_deref().is_some_and(|s| !s.is_empty()) || self.emoji_id.is_some();
        if !has_text && !has_emoji {
            return Err("custom status requires text or an emoji (use ClearCustomStatus to clear)".into());
        }
        if let Some(text) = &self.text {
            if text.chars().count() > MAX_STATUS_CHARS || text.chars().any(char::is_control) {
                return Err(format!("custom status text must be at most {MAX_STATUS_CHARS} chars without control characters"));
            }
        }
        if let Some(name) = &self.emoji_name {
            if name.len() > 64 || name.chars().any(char::is_control) {
                return Err("invalid custom status emoji name".into());
            }
        }
        Ok(())
    }
}

/// The status beside your name, as in Discord's own status menu: what you can set. What Discord
/// reports of a person is `stores::Presence::status`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Status {
    Online,
    Idle,
    Dnd,
    Invisible,
}

/// Typed, policy-gated Discord actions executed as the confirmed account.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DiscordOp {
    /// Sends a message as the person, under the rules of [`crate::Evi::discord`]: [`crate::Plugin::API`] must list
    /// `POST /channels/*/messages`, and the person must have said yes to that list (Evi asks once).
    /// The outcome has the new message's id as `message` and Discord's JSON of it as `body`.
    SendMessage {
        channel: NonZeroU64,
        content: String,
        #[serde(default)]
        reply_to: Option<NonZeroU64>,
        #[serde(default)]
        mention_replied_user: Option<bool>,
    },
    /// Replace the text of one of your messages. The host holds it to the same rules as a request
    /// made with [`crate::Evi::discord`]: the plugin's [`crate::Plugin::API`] must list
    /// `PATCH /channels/*/messages/*`, and the person must have said yes to that list (Evi asks once).
    /// A message over an hour old also needs a recent press of something of the plugin's, as
    /// `Evi::discord` describes for what can't be undone; a newer one doesn't.
    EditMessage {
        channel: NonZeroU64,
        message: NonZeroU64,
        content: String,
    },
    /// Delete a message: yours, or another's where you may. The host holds it to the same rules as a
    /// request made with [`crate::Evi::discord`]: the plugin's [`crate::Plugin::API`] must list
    /// `DELETE /channels/*/messages/*`, the person must have said yes to that list (Evi asks once), and
    /// it always needs a recent press of something of the plugin's, however new the message is.
    DeleteMessage {
        channel: NonZeroU64,
        message: NonZeroU64,
    },
    AddReaction {
        channel: NonZeroU64,
        message: NonZeroU64,
        /// Unicode emoji (e.g. `"👍"`) or custom emoji (`"name:id"`).
        emoji: String,
    },
    RemoveReaction {
        channel: NonZeroU64,
        message: NonZeroU64,
        emoji: String,
    },
    PinMessage {
        channel: NonZeroU64,
        message: NonZeroU64,
    },
    UnpinMessage {
        channel: NonZeroU64,
        message: NonZeroU64,
    },
    MarkRead {
        channel: NonZeroU64,
        #[serde(default)]
        message: Option<NonZeroU64>,
    },
    /// Evi asks the person first, once for each plugin, together with [`DiscordOp::SetStatus`].
    SetCustomStatus(CustomStatusInput),
    /// Asks as [`DiscordOp::SetCustomStatus`] does.
    ClearCustomStatus,
    /// Set your status. With `expires_at_ms` (Unix milliseconds) the end is kept in your account's
    /// settings, so it ends on every device, and you're `Online` again. Evi asks the person first, once
    /// for each plugin.
    SetStatus {
        status: Status,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expires_at_ms: Option<u64>,
    },
    /// Restore the custom status snapshot the host captured before this plugin changed it. The host
    /// keeps the snapshot across restarts, leaves a status the user set meanwhile alone, and also
    /// restores by itself when the plugin is turned off.
    RestoreCustomStatus,
    /// Trigger Phoenix's native quest list refresh (`GET /quests/@me`).
    RefreshQuests,
    /// Report video playback progress in seconds (`0.0..=86_400.0`) for an enrolled quest.
    QuestVideoProgress {
        quest_id: NonZeroU64,
        timestamp_secs: f64,
    },
    /// Send a native quest progress heartbeat for an enrolled quest.
    QuestHeartbeat {
        quest_id: NonZeroU64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        application_id: Option<NonZeroU64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stream_key: Option<String>,
        #[serde(default)]
        terminal: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        executable_path: Option<String>,
    },
    /// Enroll in a quest (`location` is Discord's `QuestTargetedContent` discriminant; defaults to `11`).
    EnrollQuest {
        quest_id: NonZeroU64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        location: Option<u16>,
    },
    /// Mark every channel of every server read, and with `dms` your conversations too. Answers with
    /// [`super::stores::UnreadCounts`]: what was unread just before (`dms` 0 unless they were asked for).
    MarkAllRead {
        #[serde(default)]
        dms: bool,
    },
    /// Claim a completed quest's reward (`platform` defaults to `0`, `location` defaults to `11`).
    ClaimQuestReward {
        quest_id: NonZeroU64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        platform: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        location: Option<u16>,
    },
    /// Read what the user's Spotify is playing now, on any device, through the Spotify account
    /// connected to Discord. Evi asks the person for access to their Spotify first, once for each
    /// plugin; without a yes it's refused. The plugin never gets a Spotify or Discord token.
    ///
    /// The result is an object that always has these fields:
    /// - `connected` (bool): whether a Spotify account is connected to Discord
    /// - `is_playing` (bool): false while paused, with nothing on, or when not connected
    /// - `progress_ms` (integer): how far into it Spotify was when it measured, 0 with nothing on
    /// - `age_ms` (integer): about how long before the result that was, so while `is_playing` the
    ///   position is `progress_ms + age_ms`. 0 with nothing on or when not connected
    /// - `track` (object or null): null when not connected, with nothing on, or for what isn't a track
    ///   (a podcast episode, an ad)
    ///
    /// A `track` always has `id` (string, or null for a local file), `name` (string), `artists` (array
    /// of strings), `album` (string, may be empty), `duration_ms` (integer) and `explicit` (bool).
    SpotifyPlayer,
}

fn valid_message_content(content: &str) -> bool {
    !content.trim().is_empty() && content.chars().count() <= MAX_MESSAGE_CHARS && !content.contains('\0')
}

fn valid_emoji(emoji: &str) -> bool {
    !emoji.is_empty()
        && emoji.len() <= MAX_EMOJI_BYTES
        && !emoji.chars().any(|c| c.is_control() || c.is_whitespace() || matches!(c, '/' | '\\' | '?' | '#'))
}

impl DiscordOp {
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::SendMessage { content, .. } | Self::EditMessage { content, .. } => {
                if !valid_message_content(content) {
                    return Err(format!("message content must be non-empty and at most {MAX_MESSAGE_CHARS} characters"));
                }
            }
            Self::AddReaction { emoji, .. } | Self::RemoveReaction { emoji, .. } => {
                if !valid_emoji(emoji) {
                    return Err("invalid reaction emoji".into());
                }
            }
            Self::SetCustomStatus(status) => status.validate()?,
            Self::QuestVideoProgress { timestamp_secs, .. } => {
                if !timestamp_secs.is_finite() || !(0.0..=86_400.0).contains(timestamp_secs) {
                    return Err("quest video progress timestamp must be finite and within 0..=86400 seconds".into());
                }
            }
            Self::QuestHeartbeat { stream_key, executable_path, .. } => {
                if let Some(key) = stream_key {
                    if key.is_empty() || key.len() > 256 || key.chars().any(char::is_control) {
                        return Err("invalid quest heartbeat stream key".into());
                    }
                }
                if let Some(path) = executable_path {
                    if path.is_empty() || path.len() > 512 || path.chars().any(char::is_control) {
                        return Err("invalid quest heartbeat executable path".into());
                    }
                }
            }
            Self::DeleteMessage { .. }
            | Self::PinMessage { .. }
            | Self::UnpinMessage { .. }
            | Self::MarkRead { .. }
            | Self::MarkAllRead { .. }
            | Self::ClearCustomStatus
            | Self::SetStatus { .. }
            | Self::RestoreCustomStatus
            | Self::RefreshQuests
            | Self::EnrollQuest { .. }
            | Self::ClaimQuestReward { .. }
            | Self::SpotifyPlayer => {}
        }
        Ok(())
    }

    /// Whether the person has to have agreed to this kind of operation. For messages that's one yes to
    /// `Plugin::API`, not a question for each.
    pub const fn requires_confirmation(&self) -> bool {
        matches!(
            self,
            Self::SendMessage { .. }
                | Self::EditMessage { .. }
                | Self::DeleteMessage { .. }
                | Self::PinMessage { .. }
                | Self::UnpinMessage { .. }
        )
    }
}
