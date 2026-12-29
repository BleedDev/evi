//! Policy-gated, rate-limited, account-scoped `Action::DiscordOp` dispatcher.
//!
//! Supports `DiscordOp::MarkRead` (`native_ui::discord_ops`), `DiscordOp::MarkAllRead`
//! (`native_ui::read_all`) and all five native quest ops:
//! `RefreshQuests`, `EnrollQuest`, `ClaimQuestReward`, `QuestVideoProgress`, and `QuestHeartbeat`
//! (`native_ui::quests`). Quest ops run in the background without foreground-focus gating and use
//! dedicated rate-limit buckets allowing concurrent in-flight requests.
//!
//! `SetStatus` (`native_ui::client_ops`) and custom statuses (`native_ui::custom_status`) work in the
//! background too, one at a time each: a schedule may set yours while you're away. They need your yes,
//! once for each plugin; `RestoreCustomStatus` only gives back what was yours.
//!
//! `SendMessage`, `EditMessage` and `DeleteMessage` (`native_ui::messages`) are requests a plugin could make with
//! `Evi::discord` too, and are held to the same: its `API` list, your yes to that, your press for what
//! lasts, one at a time, and none after Discord wants you (`rest::Permit`). `SpotifyPlayer`
//! (`native_ui::spotify`) needs a yes of its own.
use super::{consent::Consent, *};
use crate::native_ui::{client_ops, custom_status, messages, quests::QuestOpError, rest::HttpError, spotify};
use evi_plugin::extensions::discord::{DiscordOp, Status};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Mutex,
    time::{Duration, Instant},
};
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

const RATE_WINDOW: Duration = Duration::from_secs(10);
const CHAT_MAX_OPS_PER_WINDOW: usize = 5;
const CHAT_MIN_OP_SPACING: Duration = Duration::from_millis(250);
const MESSAGE_MUTATE_MAX_OPS_PER_WINDOW: usize = 10;
const MESSAGE_MUTATE_MIN_OP_SPACING: Duration = Duration::from_millis(200);
const LOOKUP_MAX_OPS_PER_WINDOW: usize = 5;
const LOOKUP_MIN_OP_SPACING: Duration = Duration::from_millis(1_000);
const QUEST_PROGRESS_MAX_OPS_PER_WINDOW: usize = 30;
const QUEST_ACTION_MAX_OPS_PER_WINDOW: usize = 15;
const STATUS_MAX_OPS_PER_WINDOW: usize = 4;
const CUSTOM_STATUS_MAX_OPS_PER_WINDOW: usize = 8;
const CUSTOM_STATUS_MIN_OP_SPACING: Duration = Duration::from_millis(1_000);

pub(super) static STATUS: Consent = Consent {
    file: "status-access.json",
    row: "evi.status-access",
    title: "Changing your status",
    asks: "change your status?",
    allowed: |_| "It can set online, idle, do not disturb or invisible, and your custom status, also while you're away. Others see it.".into(),
    refused: "It can't change your status.",
    // A yes to "" didn't cover custom statuses
    scope: |_| "custom",
    bit: 32,
    answers: Mutex::new(None),
};

pub(super) static SPOTIFY: Consent = Consent {
    file: "spotify-access.json",
    row: "evi.spotify-access",
    title: "Seeing what your Spotify plays",
    asks: "see what your Spotify is playing?",
    allowed: |_| "It can check what's playing on the Spotify account connected to your Discord, on any of your devices, also while you're away. It never gets access to the account itself.".into(),
    refused: "It can't see what your Spotify is playing.",
    scope: |_| "",
    bit: 64,
    answers: Mutex::new(None),
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Bucket {
    Chat,
    MessageMutate,
    Lookup,
    QuestProgress,
    QuestAction,
    Status,
    CustomStatus,
}

impl Bucket {
    fn for_op(op: &DiscordOp) -> Self {
        match op {
            DiscordOp::SendMessage { .. } | DiscordOp::EditMessage { .. } | DiscordOp::DeleteMessage { .. } => Self::MessageMutate,
            DiscordOp::SpotifyPlayer => Self::Lookup,
            DiscordOp::RefreshQuests
            | DiscordOp::QuestVideoProgress { .. }
            | DiscordOp::QuestHeartbeat { .. } => Self::QuestProgress,
            DiscordOp::EnrollQuest { .. } | DiscordOp::ClaimQuestReward { .. } => Self::QuestAction,
            DiscordOp::SetStatus { .. } => Self::Status,
            DiscordOp::SetCustomStatus(_) | DiscordOp::ClearCustomStatus | DiscordOp::RestoreCustomStatus => Self::CustomStatus,
            _ => Self::Chat,
        }
    }

    const fn requires_foreground(self) -> bool {
        matches!(self, Self::Chat)
    }

    const fn max_ops(self) -> usize {
        match self {
            Self::Chat => CHAT_MAX_OPS_PER_WINDOW,
            Self::MessageMutate => MESSAGE_MUTATE_MAX_OPS_PER_WINDOW,
            Self::Lookup => LOOKUP_MAX_OPS_PER_WINDOW,
            Self::QuestProgress => QUEST_PROGRESS_MAX_OPS_PER_WINDOW,
            Self::QuestAction => QUEST_ACTION_MAX_OPS_PER_WINDOW,
            Self::Status => STATUS_MAX_OPS_PER_WINDOW,
            Self::CustomStatus => CUSTOM_STATUS_MAX_OPS_PER_WINDOW,
        }
    }

    const fn min_spacing(self) -> Duration {
        match self {
            Self::Chat => CHAT_MIN_OP_SPACING,
            Self::MessageMutate => MESSAGE_MUTATE_MIN_OP_SPACING,
            Self::Lookup => LOOKUP_MIN_OP_SPACING,
            Self::QuestProgress | Self::QuestAction | Self::Status => Duration::ZERO,
            Self::CustomStatus => CUSTOM_STATUS_MIN_OP_SPACING,
        }
    }

    const fn single_inflight(self) -> bool {
        matches!(self, Self::Chat | Self::Lookup | Self::Status | Self::CustomStatus)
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
        DiscordOp::MarkAllRead { .. } => crate::native_ui::read_all::available() || cfg!(test),
        DiscordOp::SendMessage { .. } | DiscordOp::EditMessage { .. } | DiscordOp::DeleteMessage { .. } => messages::available() || cfg!(test),
        DiscordOp::SpotifyPlayer => spotify::available() || cfg!(test),
        DiscordOp::RefreshQuests
        | DiscordOp::EnrollQuest { .. }
        | DiscordOp::ClaimQuestReward { .. }
        | DiscordOp::QuestVideoProgress { .. }
        | DiscordOp::QuestHeartbeat { .. } => crate::native_ui::quests::available() || cfg!(test),
        DiscordOp::SetStatus { .. } => client_ops::can_status() || cfg!(test),
        DiscordOp::SetCustomStatus(_) | DiscordOp::ClearCustomStatus | DiscordOp::RestoreCustomStatus => crate::native_ui::rest::available() || cfg!(test),
        _ => false,
    }
}

/// Whether it takes your yes to `STATUS`
fn changes_status(op: &DiscordOp) -> bool {
    matches!(op, DiscordOp::SetStatus { .. } | DiscordOp::SetCustomStatus(_) | DiscordOp::ClearCustomStatus)
}

/// The question of its own that an operation takes your yes to
fn question(op: &DiscordOp) -> Option<&'static Consent> {
    match op {
        DiscordOp::SpotifyPlayer => Some(&SPOTIFY),
        _ => changes_status(op).then_some(&STATUS),
    }
}

/// The request an operation on a message comes to
fn message_request(op: &DiscordOp) -> Option<Result<rest::Request, HttpError>> {
    match op {
        DiscordOp::SendMessage { channel, content, reply_to, mention_replied_user } => Some(messages::send_request(channel.get(), content, reply_to.map(|m| m.get()), *mention_replied_user)),
        DiscordOp::EditMessage { channel, message, content } => Some(messages::edit_request(channel.get(), message.get(), content)),
        DiscordOp::DeleteMessage { channel, message } => Some(messages::delete_request(channel.get(), message.get())),
        _ => None,
    }
}

/// A plugin checked for this operation, so its settings let you answer before it asks
pub(super) fn probed(ctx: &HostCtx, op: &DiscordOp) {
    if let Some(question) = question(op) {
        question.may_ask(ctx);
    }
    if let Some(Ok(request)) = message_request(op) {
        rest::probed(ctx, &request);
    }
}

/// What a question does with your answer: the operation starts, or ends with `Error::Refused`
fn once_answered(tag: u32, op: DiscordOp) -> impl FnOnce(&Arc<HostCtx>, Ticket, bool) + Send + 'static {
    move |ctx, ticket, yes| {
        let started = if yes { perform(ctx, tag, op) } else { Err(Error::Refused) };
        if let Err(e) = started {
            complete(ctx, ticket, tag, Err(e));
        }
    }
}

/// `ask` is its permit's
fn change_message(op: DiscordOp, ask: impl FnOnce(rest::Request) -> Result<rest::Answer, HttpError>) -> Result<Value, Error> {
    let failed = |e: HttpError| Error::Failed(e.to_string());
    match op {
        DiscordOp::SendMessage { channel, content, reply_to, mention_replied_user } => {
            let sent = messages::post(channel.get(), &content, reply_to.map(|m| m.get()), mention_replied_user, ask).map_err(failed)?;
            Ok(json!({ "channel": channel.to_string(), "message": sent["id"], "sent": true, "body": sent }))
        }
        DiscordOp::EditMessage { channel, message, content } => {
            let edited = messages::edit(channel.get(), message.get(), &content, ask).map_err(failed)?;
            Ok(json!({ "channel": channel.to_string(), "message": message.to_string(), "edited": true, "body": edited }))
        }
        DiscordOp::DeleteMessage { channel, message } => {
            messages::delete(channel.get(), message.get(), ask).map_err(failed)?;
            history::record_deleted(channel.get(), &[message.get()]);
            Ok(json!({ "channel": channel.to_string(), "message": message.to_string(), "deleted": true }))
        }
        _ => Err(Error::Unsupported),
    }
}

fn unix_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn still_ahead(at_ms: u64, now_ms: u64) -> Result<u64, Error> {
    at_ms.checked_sub(now_ms).filter(|&left| left > 0).ok_or_else(|| Error::Invalid("the end time has passed".into()))
}

/// Phoenix's number for a status, in its own menu's order
fn status_code(status: Status) -> Result<u8, Error> {
    Ok(match status {
        Status::Online => 0,
        Status::Idle => 1,
        Status::Dnd => 2,
        Status::Invisible => 3,
        _ => return Err(Error::Unsupported),
    })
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
    let owner = crate::pages::MAIN.lock().map_err(|_| Error::Refused)?.ok_or(Error::Refused)?;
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

/// Executes a supported `Action::DiscordOp` on a worker thread after verifying account scoping,
/// your yes, foreground focus (for the `Chat` bucket only), and per-bucket rate limits.
pub(crate) fn perform(ctx: &Arc<HostCtx>, tag: u32, op: DiscordOp) -> Result<(), Error> {
    if !supports(&op) {
        return Err(Error::Unsupported);
    }
    op.validate().map_err(Error::Invalid)?;
    if !matches!(
        op,
        DiscordOp::MarkRead { .. }
            | DiscordOp::MarkAllRead { .. }
            | DiscordOp::SendMessage { .. }
            | DiscordOp::EditMessage { .. }
            | DiscordOp::DeleteMessage { .. }
            | DiscordOp::SpotifyPlayer
            | DiscordOp::RefreshQuests
            | DiscordOp::EnrollQuest { .. }
            | DiscordOp::ClaimQuestReward { .. }
            | DiscordOp::QuestVideoProgress { .. }
            | DiscordOp::QuestHeartbeat { .. }
            | DiscordOp::SetStatus { .. }
            | DiscordOp::SetCustomStatus(_)
            | DiscordOp::ClearCustomStatus
            | DiscordOp::RestoreCustomStatus
    ) {
        return Err(Error::Unsupported);
    }
    if let DiscordOp::SetStatus { expires_at_ms: Some(at), .. } = op {
        still_ahead(at, unix_ms())?;
    }

    if let Some(question) = question(&op) {
        match question.answer(ctx) {
            Some(true) => {}
            Some(false) => return Err(Error::Refused),
            None => return question.ask(ctx, once_answered(tag, op)),
        }
    }
    let request = message_request(&op).transpose().map_err(|e| Error::Invalid(e.to_string()))?;
    if let Some(request) = &request {
        match rest::may_make(ctx, request) {
            Ok(true) => {}
            Ok(false) => return rest::REQUESTS.ask(ctx, once_answered(tag, op)),
            Err(why) => return Err(rest::refused(ctx, request, why)),
        }
    }

    let bucket = Bucket::for_op(&op);
    let owner = if cfg!(test) || !bucket.requires_foreground() {
        None
    } else {
        Some(phoenix_foreground_hwnd()?)
    };
    let ticket = Ticket::capture(ctx)?;
    let account = crate::discord::confirmed().ok_or(Error::Refused)?;
    let permit = request.map(|r| rest::Permit::take(ctx, &r).map_err(|why| rest::refused(ctx, &r, why))).transpose()?;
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
                    op @ (DiscordOp::SendMessage { .. } | DiscordOp::EditMessage { .. } | DiscordOp::DeleteMessage { .. }) => {
                        let permit = permit.as_ref().ok_or(Error::Refused)?;
                        change_message(op, |request| permit.ask(request, |r| messages::send(account, r)))
                    }
                    DiscordOp::SpotifyPlayer => rest::on_behalf(&worker_ctx, ticket, || spotify::player(account)).map_err(|e| Error::Failed(e.to_string())),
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
                    DiscordOp::MarkAllRead { dms } => {
                        let dms = if dms { crate::discord::dms() } else { Vec::new() };
                        let was = crate::native_ui::read_all::mark(&crate::discord::servers(), &dms).map_err(|e| Error::Failed(e.into()))?;
                        crate::native_ui::unread::poke();
                        Ok(json!(was))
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
                    DiscordOp::SetStatus { status, expires_at_ms } => {
                        let ends_in = expires_at_ms.map(|at| still_ahead(at, unix_ms())).transpose()?;
                        let code = status_code(status)?;
                        custom_status::beside(|| client_ops::set_status(code, ends_in)).map_err(Error::Failed)?;
                        Ok(json!({ "status": status, "expires_at_ms": expires_at_ms }))
                    }
                    DiscordOp::SetCustomStatus(status) => custom_status::set(
                        &worker_ctx.id,
                        account,
                        custom_status::Custom {
                            text: status.text.unwrap_or_default(),
                            emoji_id: status.emoji_id.map_or(0, |id| id.get()),
                            emoji_name: status.emoji_name.unwrap_or_default(),
                            expires_at_ms: status.expires_at_ms.unwrap_or(0),
                        },
                        || crate::discord::confirmed() == Some(account) && worker_ctx.alive.read().is_ok_and(|alive| *alive),
                    )
                    .map_err(Error::Failed),
                    DiscordOp::ClearCustomStatus => custom_status::clear(&worker_ctx.id, account).map_err(Error::Failed),
                    DiscordOp::RestoreCustomStatus => custom_status::restore(&worker_ctx.id, account).map_err(Error::Failed),
                    _ => Err(Error::Unsupported),
                }
            })();
            // Before the answer: plugins make their next request from it
            drop(permit);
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

    fn edit(channel: u64, message: u64) -> DiscordOp {
        DiscordOp::EditMessage { channel: NonZeroU64::new(channel).unwrap(), message: NonZeroU64::new(message).unwrap(), content: "new".into() }
    }

    fn delete(channel: u64, message: u64) -> DiscordOp {
        DiscordOp::DeleteMessage { channel: NonZeroU64::new(channel).unwrap(), message: NonZeroU64::new(message).unwrap() }
    }

    fn answer(status: u16, body: &str) -> rest::Answer {
        rest::Answer { status, headers: Vec::new(), body: body.into() }
    }

    #[test]
    fn messages_and_lookups_have_limits_of_their_own() {
        // Whoever shows another account, or tests limits too, clears them
        let _alone = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let id = "message-limits-test";
        let t0 = Instant::now();
        let at = |bucket, ms| acquire_slot(id, bucket, t0 + Duration::from_millis(ms)).map(drop);
        assert_eq!([Bucket::for_op(&edit(1, 2)), Bucket::for_op(&delete(1, 2)), Bucket::for_op(&DiscordOp::SpotifyPlayer)], [Bucket::MessageMutate, Bucket::MessageMutate, Bucket::Lookup]);
        assert!(!Bucket::MessageMutate.requires_foreground() && !Bucket::Lookup.requires_foreground());
        for (bucket, spacing, most) in [(Bucket::MessageMutate, 200, 10), (Bucket::Lookup, 1_000, 5)] {
            assert_eq!(at(bucket, 0), Ok(()));
            assert_eq!(at(bucket, spacing - 1), Err(Error::Refused), "{bucket:?}");
            for i in 1..most {
                assert_eq!(at(bucket, spacing * i), Ok(()), "{bucket:?} {i}");
            }
            assert_eq!(at(bucket, spacing * most), Err(Error::Refused), "{bucket:?}");
            assert_eq!(at(bucket, 10_000), Ok(()), "{bucket:?}");
        }
    }

    #[test]
    fn a_message_changes_as_discord_says() {
        let edited = change_message(edit(70, 71), |r| {
            assert_eq!((r.method, r.path.as_str(), r.body.as_deref()), ("PATCH", "/channels/70/messages/71", Some(&br#"{"content":"new"}"#[..])));
            Ok(answer(200, r#"{"id":"71"}"#))
        });
        assert_eq!(edited, Ok(json!({ "channel": "70", "message": "71", "edited": true, "body": { "id": "71" } })));
        for status in [204, 404] {
            let gone = change_message(delete(70, 71), |r| {
                assert_eq!((r.method, r.path.as_str(), r.body), ("DELETE", "/channels/70/messages/71", None));
                crate::native_ui::rest::accepted(answer(status, ""))
            });
            assert_eq!(gone, Ok(json!({ "channel": "70", "message": "71", "deleted": true })), "{status}");
        }
        let said = |op| change_message(op, |_| crate::native_ui::rest::accepted(answer(403, r#"{"message":"Missing Access","code":50001}"#)));
        for op in [edit(70, 71), delete(70, 71)] {
            assert_eq!(said(op), Err(Error::Failed("HTTP 403: Missing Access (code=50001)".into())));
        }
    }

    #[test]
    fn spotify_and_messages_need_their_yes() {
        let _alone = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let old = std::env::var_os("APPDATA");
        let root = std::env::temp_dir().join(format!("evi-op-access-{}", std::process::id()));
        std::fs::create_dir_all(root.join("Evi")).unwrap();
        std::env::set_var("APPDATA", &root);
        let used = |id: &str| with_state(|s| s.recent.keys().any(|(p, _)| p == id)).unwrap();
        let shows = |ctx: &HostCtx, c: &Consent| consent::rows(ctx).any(|i| matches!(i, crate::plugins::UiItem::Row { id, .. } if id == c.row));

        let ctx = HostCtx::new("op-access-test");
        ctx.rest.declare(&ctx.id, "PATCH /channels/*/messages/*");
        probed(&ctx, &DiscordOp::SpotifyPlayer);
        assert!(shows(&ctx, &SPOTIFY) && !shows(&ctx, &rest::REQUESTS));
        probed(&ctx, &delete(1, 2));
        assert!(!shows(&ctx, &rest::REQUESTS), "not on its list");
        probed(&ctx, &edit(1, 2));
        assert!(shows(&ctx, &rest::REQUESTS));

        SPOTIFY.set(&ctx, false);
        rest::REQUESTS.set(&ctx, false);
        for op in [DiscordOp::SpotifyPlayer, edit(1, 2), delete(1, 2)] {
            assert_eq!(perform(&ctx, 1, op), Err(Error::Refused));
        }
        assert!(ctx.people.lock().unwrap().review.is_none(), "a no isn't asked about again");
        // Undeclared: nothing to ask you about either
        rest::REQUESTS.set(&ctx, true);
        rest::pressed(&ctx);
        assert_eq!(perform(&ctx, 2, delete(1, 2)), Err(Error::Refused));
        assert!(ctx.people.lock().unwrap().review.is_none());
        assert!(!used(&ctx.id), "a refusal doesn't count against its limits");
        let long = DiscordOp::EditMessage { channel: NonZeroU64::MIN, message: NonZeroU64::MIN, content: " ".into() };
        assert!(matches!(perform(&ctx, 3, long), Err(Error::Invalid(_))));

        // Unanswered: it's asked, and the caller doesn't wait
        for (id, op, title) in [
            ("op-asks-spotify", DiscordOp::SpotifyPlayer, "Let op-asks-spotify see what your Spotify is playing?"),
            ("op-asks-delete", delete(1, 2), "Let op-asks-delete use Discord as you?"),
        ] {
            let ctx = HostCtx::new(id);
            ctx.rest.declare(id, "DELETE /channels/*/messages/*");
            rest::pressed(&ctx);
            assert_eq!(perform(&ctx, 1, op), Ok(()));
            let token = loop {
                if let Some(r) = &ctx.people.lock().unwrap().review {
                    assert_eq!(r.title, title);
                    break r.token;
                }
                std::thread::sleep(Duration::from_millis(5));
            };
            assert!(!used(id));
            review::reply(token, false);
            while consent::ASKING.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(5));
            }
            consent::forget(id);
        }

        consent::forget(&ctx.id);
        match old { Some(v) => std::env::set_var("APPDATA", v), None => std::env::remove_var("APPDATA") }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn supports_verified_mark_read_and_all_quest_ops() {
        let nz = |v| NonZeroU64::new(v).unwrap();
        assert!(supports(&DiscordOp::MarkRead { channel: nz(10), message: None }));
        assert!(supports(&DiscordOp::MarkRead { channel: nz(10), message: Some(nz(20)) }));
        assert!(supports(&DiscordOp::MarkAllRead { dms: true }));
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
        assert!(supports(&DiscordOp::SetStatus { status: Status::Dnd, expires_at_ms: None }));
        assert!(supports(&DiscordOp::ClearCustomStatus));
        assert!(supports(&DiscordOp::RestoreCustomStatus));
        assert!(supports(&DiscordOp::SetCustomStatus(CustomStatusInput {
            text: Some("hi".into()),
            ..Default::default()
        })));
        assert!(supports(&DiscordOp::SendMessage {
            channel: nz(10),
            content: "hi".into(),
            reply_to: None,
            mention_replied_user: None,
        }));
        assert!(supports(&DiscordOp::DeleteMessage { channel: nz(10), message: nz(20) }));
        assert!(supports(&edit(10, 20)));
        assert!(supports(&DiscordOp::SpotifyPlayer));
    }

    #[test]
    fn rate_limit_buckets_allow_concurrent_quests() {
        // Whoever shows another account, or tests limits too, clears them
        let _alone = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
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

        // After window elapses, chat is allowed again.
        let g_after = acquire_slot(id, Bucket::Chat, t0 + RATE_WINDOW + Duration::from_millis(1)).expect("after window");
        drop(g_after);

        reset();
        let g_reset = acquire_slot(id, Bucket::Chat, t0).expect("allowed after reset");
        drop(g_reset);
        reset();
    }

    #[test]
    fn a_status_needs_your_yes_and_an_end_ahead_of_now() {
        let _alone = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let old = std::env::var_os("APPDATA");
        let root = std::env::temp_dir().join(format!("evi-status-access-{}", std::process::id()));
        std::fs::create_dir_all(root.join("Evi")).unwrap();
        std::env::set_var("APPDATA", &root);
        let ctx = HostCtx::new("status-access-test");
        let idle = |expires_at_ms| DiscordOp::SetStatus { status: Status::Idle, expires_at_ms };

        assert!(matches!(perform(&ctx, 1, idle(Some(1))), Err(Error::Invalid(_))));
        assert_eq!(still_ahead(5_000, 2_000), Ok(3_000));
        assert!(still_ahead(5_000, 5_000).is_err() && still_ahead(5_000, 6_000).is_err());

        let shows_row = || consent::rows(&ctx).any(|i| matches!(i, crate::plugins::UiItem::Row { id, .. } if id == STATUS.row));
        probed(&ctx, &DiscordOp::RefreshQuests);
        assert!(!shows_row());
        probed(&ctx, &idle(None));
        assert!(shows_row(), "you can answer before it asks");
        STATUS.set(&ctx, false);
        assert_eq!(perform(&ctx, 2, idle(None)), Err(Error::Refused));
        assert!(ctx.people.lock().unwrap().review.is_none(), "it isn't asked twice");

        consent::forget(&ctx.id);
        match old { Some(v) => std::env::set_var("APPDATA", v), None => std::env::remove_var("APPDATA") }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn statuses_are_numbered_as_in_phoenix() {
        assert_eq!([Status::Online, Status::Idle, Status::Dnd, Status::Invisible].map(|s| status_code(s).unwrap()), [0, 1, 2, 3]);
    }

    #[test]
    fn perform_refuses_unsupported_and_unconfirmed() {
        let nz = |v| NonZeroU64::new(v).unwrap();
        let ctx = HostCtx::new("discord-op-test");
        assert_eq!(perform(&ctx, 1, DiscordOp::RestoreCustomStatus), Err(Error::Refused));
        assert!(matches!(perform(&ctx, 1, DiscordOp::SetCustomStatus(CustomStatusInput::default())), Err(Error::Invalid(_))));
        assert_eq!(perform(&ctx, 1, DiscordOp::PinMessage { channel: nz(1), message: nz(2) }), Err(Error::Unsupported));
        assert!(matches!(
            perform(&ctx, 1, DiscordOp::QuestVideoProgress { quest_id: nz(30), timestamp_secs: f64::NAN }),
            Err(Error::Invalid(_))
        ));
        assert_eq!(
            perform(&ctx, 2, DiscordOp::MarkRead { channel: nz(10), message: None }),
            Err(Error::Refused)
        );
        assert_eq!(perform(&ctx, 3, DiscordOp::MarkAllRead { dms: false }), Err(Error::Refused));
        assert_eq!(perform(&ctx, 3, DiscordOp::RefreshQuests), Err(Error::Refused));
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

    #[test]
    fn a_custom_status_needs_your_yes() {
        let _guard = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let old = std::env::var_os("APPDATA");
        let root = std::env::temp_dir().join(format!("evi-status-access-{}", std::process::id()));
        std::fs::create_dir_all(root.join("Evi")).unwrap();
        std::env::set_var("APPDATA", &root);
        let ctx = HostCtx::new("status-access-test");
        let row = || consent::rows(&ctx).next().is_some();
        let set = DiscordOp::SetCustomStatus(CustomStatusInput { text: Some("Out".into()), ..Default::default() });

        probed(&ctx, &DiscordOp::RestoreCustomStatus);
        assert!(!row(), "giving yours back asks nothing");
        probed(&ctx, &set);
        assert!(row(), "you can answer before it asks");
        STATUS.set(&ctx, false);
        for op in [set, DiscordOp::ClearCustomStatus] {
            assert_eq!(perform(&ctx, 1, op), Err(Error::Refused));
        }
        assert!(ctx.people.lock().unwrap().review.is_none(), "it isn't asked twice");

        consent::forget(&ctx.id);
        match old { Some(v) => std::env::set_var("APPDATA", v), None => std::env::remove_var("APPDATA") }
        let _ = std::fs::remove_dir_all(root);
    }
}
