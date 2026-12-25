//! Policy-gated, rate-limited, account-scoped `Action::DiscordOp` dispatcher.
//!
//! Supports `DiscordOp::MarkRead` (`native_ui::discord_ops`), `DiscordOp::DeleteMessage` and
//! `DiscordOp::EditMessage` (`native_ui::messages_http`), and all five native quest ops:
//! `RefreshQuests`, `EnrollQuest`, `ClaimQuestReward`, `QuestVideoProgress`, and `QuestHeartbeat`
//! (`native_ui::quests`). Quest and message-mutation ops run in the background without
//! foreground-focus gating (so owned plugin windows like Redactor+ can drive them cleanly) and use
//! dedicated rate-limit buckets honoring Discord's real 429 `retry_after_ms`.
//!
//! Custom statuses (`native_ui::custom_status`) and the connected Spotify account's player
//! (`native_ui::spotify`) work in the background too, one at a time each.
use super::*;
use crate::native_ui::{messages_http::HttpOpError, quests::QuestOpError};
use evi_plugin::extensions::discord::DiscordOp;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Mutex,
    time::{Duration, Instant},
};
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

const RATE_WINDOW: Duration = Duration::from_secs(10);
const CHAT_MAX_OPS_PER_WINDOW: usize = 5;
const CHAT_MIN_OP_SPACING: Duration = Duration::from_millis(250);
const MSG_MUTATE_MAX_OPS_PER_WINDOW: usize = 10;
const MSG_MUTATE_MIN_OP_SPACING: Duration = Duration::from_millis(200);
const QUEST_PROGRESS_MAX_OPS_PER_WINDOW: usize = 30;
const QUEST_ACTION_MAX_OPS_PER_WINDOW: usize = 15;
const STATUS_MAX_OPS_PER_WINDOW: usize = 8;
const STATUS_MIN_OP_SPACING: Duration = Duration::from_millis(1_000);
const LOOKUP_MAX_OPS_PER_WINDOW: usize = 5;
const LOOKUP_MIN_OP_SPACING: Duration = Duration::from_millis(1_000);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Bucket {
    Chat,
    MessageMutate,
    QuestProgress,
    QuestAction,
    Status,
    Lookup,
}

impl Bucket {
    fn for_op(op: &DiscordOp) -> Self {
        match op {
            DiscordOp::DeleteMessage { .. } | DiscordOp::EditMessage { .. } => Self::MessageMutate,
            DiscordOp::RefreshQuests
            | DiscordOp::QuestVideoProgress { .. }
            | DiscordOp::QuestHeartbeat { .. } => Self::QuestProgress,
            DiscordOp::EnrollQuest { .. } | DiscordOp::ClaimQuestReward { .. } => Self::QuestAction,
            DiscordOp::SetCustomStatus(_) | DiscordOp::ClearCustomStatus | DiscordOp::RestoreCustomStatus => Self::Status,
            DiscordOp::SpotifyPlayer => Self::Lookup,
            _ => Self::Chat,
        }
    }

    const fn requires_foreground(self) -> bool {
        matches!(self, Self::Chat)
    }

    const fn max_ops(self) -> usize {
        match self {
            Self::Chat => CHAT_MAX_OPS_PER_WINDOW,
            Self::MessageMutate => MSG_MUTATE_MAX_OPS_PER_WINDOW,
            Self::QuestProgress => QUEST_PROGRESS_MAX_OPS_PER_WINDOW,
            Self::QuestAction => QUEST_ACTION_MAX_OPS_PER_WINDOW,
            Self::Status => STATUS_MAX_OPS_PER_WINDOW,
            Self::Lookup => LOOKUP_MAX_OPS_PER_WINDOW,
        }
    }

    const fn min_spacing(self) -> Duration {
        match self {
            Self::Chat => CHAT_MIN_OP_SPACING,
            Self::MessageMutate => MSG_MUTATE_MIN_OP_SPACING,
            Self::QuestProgress | Self::QuestAction => Duration::ZERO,
            Self::Status => STATUS_MIN_OP_SPACING,
            Self::Lookup => LOOKUP_MIN_OP_SPACING,
        }
    }

    const fn single_inflight(self) -> bool {
        matches!(self, Self::Chat | Self::Status | Self::Lookup)
    }
}

#[derive(Default)]
struct RateState {
    recent: HashMap<(String, Bucket), VecDeque<Instant>>,
    inflight: HashSet<(String, Bucket)>,
}

static STATE: Mutex<Option<RateState>> = Mutex::new(None);

fn with_state<R>(f: impl FnOnce(&mut RateState) -> R) -> Option<R> {
    let mut guard = STATE.lock().ok()?;
    let state = guard.get_or_insert_with(RateState::default);
    Some(f(state))
}

struct InflightGuard(Option<(String, Bucket)>);
impl Drop for InflightGuard {
    fn drop(&mut self) {
        if let Some(key) = self.0.take() {
            let _ = with_state(|s| {
                s.inflight.remove(&key);
            });
        }
    }
}

/// Clears rate-limit history and in-flight tracking on account switch (`panel_changed`).
pub(crate) fn reset() {
    if let Ok(mut guard) = STATE.lock() {
        *guard = None;
    }
}

/// Whether this host build currently supports `op`.
pub(crate) fn supports(op: &DiscordOp) -> bool {
    match op {
        DiscordOp::MarkRead { .. } => crate::native_ui::discord_ops::available() || cfg!(test),
        DiscordOp::DeleteMessage { .. } | DiscordOp::EditMessage { .. } => {
            crate::native_ui::messages_http::available() || cfg!(test)
        }
        DiscordOp::SetCustomStatus(_)
        | DiscordOp::ClearCustomStatus
        | DiscordOp::RestoreCustomStatus
        | DiscordOp::SpotifyPlayer => crate::native_ui::messages_http::available() || cfg!(test),
        DiscordOp::RefreshQuests
        | DiscordOp::EnrollQuest { .. }
        | DiscordOp::ClaimQuestReward { .. }
        | DiscordOp::QuestVideoProgress { .. }
        | DiscordOp::QuestHeartbeat { .. } => crate::native_ui::quests::available() || cfg!(test),
        _ => false,
    }
}

fn acquire_slot(plugin_id: &str, bucket: Bucket, now: Instant) -> Result<InflightGuard, Error> {
    with_state(|s| {
        let key = (plugin_id.to_string(), bucket);
        if bucket.single_inflight() && s.inflight.contains(&key) {
            return Err(Error::Refused);
        }
        let history = s.recent.entry(key.clone()).or_default();
        while history.front().is_some_and(|t| now.saturating_duration_since(*t) >= RATE_WINDOW) {
            history.pop_front();
        }
        if history.len() >= bucket.max_ops() {
            return Err(Error::Refused);
        }
        let spacing = bucket.min_spacing();
        if !spacing.is_zero() && history.back().is_some_and(|t| now.saturating_duration_since(*t) < spacing) {
            return Err(Error::Refused);
        }
        history.push_back(now);
        if bucket.single_inflight() {
            s.inflight.insert(key.clone());
            Ok(InflightGuard(Some(key)))
        } else {
            Ok(InflightGuard(None))
        }
    })
    .unwrap_or(Err(Error::Refused))
}

fn phoenix_foreground_hwnd() -> Result<isize, Error> {
    let owner = crate::uia::MAIN.lock().map_err(|_| Error::Refused)?.ok_or(Error::Refused)?;
    if owner == 0 || unsafe { GetForegroundWindow() }.0 as isize != owner {
        return Err(Error::Refused);
    }
    Ok(owner)
}

fn format_quest_error(err: QuestOpError) -> Error {
    let mut msg = err.message;
    if let Some(status) = err.status {
        if !msg.contains(&status.to_string()) {
            msg = format!("HTTP {status}: {msg}");
        }
    }
    if let Some(ms) = err.retry_after_ms {
        msg = format!("{msg} (retry_after_ms={ms})");
    }
    Error::Failed(msg)
}

fn format_http_error(err: HttpOpError) -> Error {
    Error::Failed(err.format_for_plugin())
}

/// Executes a supported `Action::DiscordOp` on a worker thread after verifying account scoping,
/// foreground focus (for chat-read ops only), and per-bucket rate limits.
pub(crate) fn perform(ctx: &Arc<HostCtx>, tag: u32, op: DiscordOp) -> Result<(), Error> {
    if !supports(&op) {
        return Err(Error::Unsupported);
    }
    op.validate().map_err(Error::Invalid)?;
    if !matches!(
        op,
        DiscordOp::MarkRead { .. }
            | DiscordOp::DeleteMessage { .. }
            | DiscordOp::EditMessage { .. }
            | DiscordOp::RefreshQuests
            | DiscordOp::EnrollQuest { .. }
            | DiscordOp::ClaimQuestReward { .. }
            | DiscordOp::QuestVideoProgress { .. }
            | DiscordOp::QuestHeartbeat { .. }
            | DiscordOp::SetCustomStatus(_)
            | DiscordOp::ClearCustomStatus
            | DiscordOp::RestoreCustomStatus
            | DiscordOp::SpotifyPlayer
    ) {
        return Err(Error::Unsupported);
    }

    let bucket = Bucket::for_op(&op);
    let owner = if cfg!(test) || !bucket.requires_foreground() {
        None
    } else {
        Some(phoenix_foreground_hwnd()?)
    };
    let ticket = Ticket::capture(ctx)?;
    let account = crate::discord::confirmed().ok_or(Error::Refused)?;
    let guard = acquire_slot(&ctx.id, bucket, Instant::now())?;

    let worker_ctx = ctx.clone();
    std::thread::Builder::new()
        .name("evi-discord-op".into())
        .spawn(move || {
            let _guard = guard;
            let result = (|| -> Result<Value, Error> {
                let still_valid = ticket.valid(&worker_ctx)
                    && crate::discord::confirmed() == Some(account)
                    && worker_ctx.alive.read().is_ok_and(|alive| *alive);
                if !still_valid {
                    return Err(Error::Refused);
                }
                if let Some(hwnd) = owner {
                    if !cfg!(test) && unsafe { GetForegroundWindow() }.0 as isize != hwnd {
                        return Err(Error::Refused);
                    }
                }
                match op {
                    DiscordOp::MarkRead { channel, message } => {
                        let outcome = crate::native_ui::discord_ops::mark_read(
                            channel.get(),
                            message.map(|m| m.get()),
                        )
                        .map_err(|e| Error::Failed(e.into()))?;
                        Ok(json!({
                            "channel": channel.to_string(),
                            "acked": outcome.acked,
                            "message": outcome.message_id.map(|id| id.to_string()),
                        }))
                    }
                    DiscordOp::DeleteMessage { channel, message } => {
                        match crate::native_ui::messages_http::delete_message(
                            channel.get(),
                            message.get(),
                        ) {
                            Ok(()) => {
                                super::history::record_deleted(channel.get(), &[message.get()]);
                                Ok(json!({
                                    "channel": channel.to_string(),
                                    "message": message.to_string(),
                                    "deleted": true,
                                }))
                            }
                            Err(err) if err.status == Some(404) => {
                                super::history::record_deleted(channel.get(), &[message.get()]);
                                Ok(json!({
                                    "channel": channel.to_string(),
                                    "message": message.to_string(),
                                    "deleted": true,
                                    "status": 404,
                                }))
                            }
                            Err(err) => Err(format_http_error(err)),
                        }
                    }
                    DiscordOp::EditMessage { channel, message, content } => {
                        let edited = crate::native_ui::messages_http::edit_message(
                            channel.get(),
                            message.get(),
                            &content,
                        )
                        .map_err(format_http_error)?;
                        Ok(json!({
                            "channel": channel.to_string(),
                            "message": message.to_string(),
                            "edited": true,
                            "body": edited,
                        }))
                    }
                    DiscordOp::RefreshQuests => {
                        if crate::native_ui::quests::refresh_quests() {
                            Ok(json!({ "refreshed": true }))
                        } else {
                            Err(Error::Failed("native quest refresh unavailable".into()))
                        }
                    }
                    DiscordOp::EnrollQuest { quest_id, location } => {
                        crate::native_ui::quests::enroll_quest(quest_id.get(), location)
                            .map_err(format_quest_error)?;
                        Ok(json!({
                            "quest_id": quest_id.to_string(),
                            "enrolled": true,
                        }))
                    }
                    DiscordOp::ClaimQuestReward { quest_id, platform, location } => {
                        crate::native_ui::quests::claim_quest_reward(
                            quest_id.get(),
                            platform,
                            location,
                        )
                        .map_err(format_quest_error)?;
                        Ok(json!({
                            "quest_id": quest_id.to_string(),
                            "claimed": true,
                        }))
                    }
                    DiscordOp::QuestVideoProgress { quest_id, timestamp_secs } => {
                        crate::native_ui::quests::video_progress_quest(quest_id.get(), timestamp_secs)
                            .map_err(format_quest_error)?;
                        Ok(json!({
                            "quest_id": quest_id.to_string(),
                            "timestamp_secs": timestamp_secs,
                        }))
                    }
                    DiscordOp::QuestHeartbeat {
                        quest_id,
                        application_id,
                        stream_key,
                        terminal,
                        executable_path,
                    } => {
                        crate::native_ui::quests::heartbeat_quest(
                            quest_id.get(),
                            application_id.map(|id| id.get()),
                            stream_key.as_deref(),
                            terminal,
                            executable_path.as_deref(),
                        )
                        .map_err(format_quest_error)?;
                        Ok(json!({
                            "quest_id": quest_id.to_string(),
                            "terminal": terminal,
                        }))
                    }
                    DiscordOp::SetCustomStatus(status) => crate::native_ui::custom_status::set(
                        &worker_ctx.id,
                        account,
                        crate::native_ui::custom_status::Custom {
                            text: status.text.unwrap_or_default(),
                            emoji_id: status.emoji_id.map_or(0, |id| id.get()),
                            emoji_name: status.emoji_name.unwrap_or_default(),
                            expires_at_ms: status.expires_at_ms.unwrap_or(0),
                        },
                        || {
                            crate::discord::confirmed() == Some(account)
                                && worker_ctx.alive.read().is_ok_and(|alive| *alive)
                        },
                    )
                    .map_err(format_http_error),
                    DiscordOp::ClearCustomStatus => {
                        crate::native_ui::custom_status::clear(&worker_ctx.id, account).map_err(format_http_error)
                    }
                    DiscordOp::RestoreCustomStatus => {
                        crate::native_ui::custom_status::restore(&worker_ctx.id, account).map_err(format_http_error)
                    }
                    DiscordOp::SpotifyPlayer => {
                        crate::native_ui::spotify::player(account).map_err(format_http_error)
                    }
                    _ => Err(Error::Unsupported),
                }
            })();
            complete(&worker_ctx, ticket, tag, result);
        })
        .map_err(|_| Error::Failed("Couldn't start Discord operation worker".into()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use evi_plugin::extensions::discord::CustomStatusInput;
    use std::num::NonZeroU64;

    #[test]
    fn supports_verified_mark_read_and_all_quest_ops() {
        let nz = |v| NonZeroU64::new(v).unwrap();
        assert!(supports(&DiscordOp::MarkRead { channel: nz(10), message: None }));
        assert!(supports(&DiscordOp::MarkRead { channel: nz(10), message: Some(nz(20)) }));
        assert!(supports(&DiscordOp::RefreshQuests));
        assert!(supports(&DiscordOp::QuestVideoProgress { quest_id: nz(30), timestamp_secs: 12.5 }));
        assert!(supports(&DiscordOp::QuestHeartbeat {
            quest_id: nz(30),
            application_id: Some(nz(40)),
            stream_key: None,
            terminal: false,
            executable_path: None,
        }));
        assert!(supports(&DiscordOp::EnrollQuest { quest_id: nz(30), location: Some(11) }));
        assert!(supports(&DiscordOp::ClaimQuestReward {
            quest_id: nz(30),
            platform: Some(0),
            location: Some(11),
        }));
        assert!(supports(&DiscordOp::ClearCustomStatus));
        assert!(supports(&DiscordOp::RestoreCustomStatus));
        assert!(supports(&DiscordOp::SpotifyPlayer));
        assert!(supports(&DiscordOp::SetCustomStatus(CustomStatusInput {
            text: Some("hi".into()),
            ..Default::default()
        })));
        assert!(!supports(&DiscordOp::SendMessage {
            channel: nz(10),
            content: "hi".into(),
            reply_to: None,
            mention_replied_user: None,
        }));
        assert!(supports(&DiscordOp::DeleteMessage { channel: nz(10), message: nz(20) }));
        assert!(supports(&DiscordOp::EditMessage {
            channel: nz(10),
            message: nz(20),
            content: "[redacted]".into(),
        }));
    }

    #[test]
    fn rate_limit_buckets_allow_concurrent_quests() {
        let id = "rate-limit-test-plugin";
        reset();
        let t0 = Instant::now();

        // Chat bucket keeps single in-flight, 250ms spacing, and 5/10s cap.
        let g0 = acquire_slot(id, Bucket::Chat, t0).expect("first chat op allowed");
        assert!(matches!(acquire_slot(id, Bucket::Chat, t0 + Duration::from_secs(1)), Err(Error::Refused)));
        drop(g0);
        assert!(matches!(acquire_slot(id, Bucket::Chat, t0 + Duration::from_millis(100)), Err(Error::Refused)));
        for i in 1..CHAT_MAX_OPS_PER_WINDOW {
            let g = acquire_slot(id, Bucket::Chat, t0 + Duration::from_millis(300 * i as u64)).expect("within window");
            drop(g);
        }
        assert!(matches!(
            acquire_slot(id, Bucket::Chat, t0 + Duration::from_millis(300 * CHAT_MAX_OPS_PER_WINDOW as u64)),
            Err(Error::Refused)
        ));

        // Quest progress bucket is independent, allows concurrent in-flight, and permits 30 ops / 10s.
        let q1 = acquire_slot(id, Bucket::QuestProgress, t0).expect("quest 1 allowed");
        let q2 = acquire_slot(id, Bucket::QuestProgress, t0).expect("concurrent quest 2 allowed");
        drop((q1, q2));
        for _ in 2..QUEST_PROGRESS_MAX_OPS_PER_WINDOW {
            let _g = acquire_slot(id, Bucket::QuestProgress, t0).expect("within quest window");
        }
        assert!(matches!(acquire_slot(id, Bucket::QuestProgress, t0), Err(Error::Refused)));

        // Quest action bucket permits 15 ops / 10s concurrently.
        let a1 = acquire_slot(id, Bucket::QuestAction, t0).expect("action 1 allowed");
        let a2 = acquire_slot(id, Bucket::QuestAction, t0).expect("concurrent action 2 allowed");
        drop((a1, a2));

        // Message mutate bucket enforces 200ms spacing and 10 ops / 10s independently of chat/quest.
        let m0 = acquire_slot(id, Bucket::MessageMutate, t0).expect("first mutate allowed");
        drop(m0);
        assert!(matches!(
            acquire_slot(id, Bucket::MessageMutate, t0 + Duration::from_millis(50)),
            Err(Error::Refused)
        ));
        for i in 1..MSG_MUTATE_MAX_OPS_PER_WINDOW {
            let mg = acquire_slot(id, Bucket::MessageMutate, t0 + Duration::from_millis(250 * i as u64))
                .expect("within mutate window");
            drop(mg);
        }
        assert!(matches!(
            acquire_slot(
                id,
                Bucket::MessageMutate,
                t0 + Duration::from_millis(250 * MSG_MUTATE_MAX_OPS_PER_WINDOW as u64)
            ),
            Err(Error::Refused)
        ));

        // After window elapses, chat is allowed again.
        let g_after = acquire_slot(id, Bucket::Chat, t0 + RATE_WINDOW + Duration::from_millis(1)).expect("after window");
        drop(g_after);

        reset();
        let g_reset = acquire_slot(id, Bucket::Chat, t0).expect("allowed after reset");
        drop(g_reset);
        reset();
    }

    #[test]
    fn perform_refuses_unsupported_and_unconfirmed() {
        let nz = |v| NonZeroU64::new(v).unwrap();
        let ctx = HostCtx::new("discord-op-test");
        assert_eq!(perform(&ctx, 1, DiscordOp::ClearCustomStatus), Err(Error::Refused));
        assert!(matches!(perform(&ctx, 1, DiscordOp::SetCustomStatus(CustomStatusInput::default())), Err(Error::Invalid(_))));
        assert_eq!(perform(&ctx, 1, DiscordOp::SpotifyPlayer), Err(Error::Refused));
        assert_eq!(
            perform(&ctx, 1, DiscordOp::PinMessage { channel: nz(1), message: nz(2) }),
            Err(Error::Unsupported)
        );
        assert!(matches!(
            perform(&ctx, 1, DiscordOp::QuestVideoProgress { quest_id: nz(30), timestamp_secs: f64::NAN }),
            Err(Error::Invalid(_))
        ));
        assert_eq!(
            perform(&ctx, 2, DiscordOp::MarkRead { channel: nz(10), message: None }),
            Err(Error::Refused)
        );
        assert_eq!(perform(&ctx, 3, DiscordOp::RefreshQuests), Err(Error::Refused));
        assert_eq!(
            perform(&ctx, 7, DiscordOp::DeleteMessage { channel: nz(10), message: nz(20) }),
            Err(Error::Refused)
        );
        assert_eq!(
            perform(
                &ctx,
                8,
                DiscordOp::EditMessage {
                    channel: nz(10),
                    message: nz(20),
                    content: "edited".into(),
                }
            ),
            Err(Error::Refused)
        );
        assert_eq!(
            perform(&ctx, 4, DiscordOp::EnrollQuest { quest_id: nz(30), location: Some(11) }),
            Err(Error::Refused)
        );
        assert_eq!(
            perform(
                &ctx,
                5,
                DiscordOp::ClaimQuestReward { quest_id: nz(30), platform: Some(0), location: Some(11) }
            ),
            Err(Error::Refused)
        );
        assert_eq!(
            perform(
                &ctx,
                6,
                DiscordOp::QuestHeartbeat {
                    quest_id: nz(30),
                    application_id: None,
                    stream_key: None,
                    terminal: false,
                    executable_path: None,
                }
            ),
            Err(Error::Refused)
        );
    }
}
