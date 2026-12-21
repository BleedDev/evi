//! Policy-gated, rate-limited, account-scoped `Action::DiscordOp` dispatcher.
//!
//! Currently supports `DiscordOp::MarkRead` (`native_ui::discord_ops`) and native quest ops
//! `RefreshQuests`, `QuestVideoProgress`, and `QuestHeartbeat` (`native_ui::quests`).
//! All other `DiscordOp` variants (including `EnrollQuest` and `ClaimQuestReward`) remain
//! `Error::Unsupported` until their Phoenix ABIs are 100%-byte-verified.
use super::*;
use evi_plugin::extensions::discord::DiscordOp;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Mutex,
    time::{Duration, Instant},
};
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

const RATE_WINDOW: Duration = Duration::from_secs(10);
const MAX_OPS_PER_WINDOW: usize = 5;
const MIN_OP_SPACING: Duration = Duration::from_millis(250);

#[derive(Default)]
struct RateState {
    recent: HashMap<String, VecDeque<Instant>>,
    inflight: HashSet<String>,
}

static STATE: Mutex<Option<RateState>> = Mutex::new(None);

fn with_state<R>(f: impl FnOnce(&mut RateState) -> R) -> Option<R> {
    let mut guard = STATE.lock().ok()?;
    let state = guard.get_or_insert_with(RateState::default);
    Some(f(state))
}

struct InflightGuard(String);
impl Drop for InflightGuard {
    fn drop(&mut self) {
        let _ = with_state(|s| {
            s.inflight.remove(&self.0);
        });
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
        DiscordOp::RefreshQuests
        | DiscordOp::QuestVideoProgress { .. }
        | DiscordOp::QuestHeartbeat { .. } => crate::native_ui::quests::available() || cfg!(test),
        _ => false,
    }
}

fn acquire_slot(plugin_id: &str, now: Instant) -> Result<InflightGuard, Error> {
    with_state(|s| {
        if s.inflight.contains(plugin_id) {
            return Err(Error::Refused);
        }
        let history = s.recent.entry(plugin_id.to_string()).or_default();
        while history.front().is_some_and(|t| now.saturating_duration_since(*t) >= RATE_WINDOW) {
            history.pop_front();
        }
        if history.len() >= MAX_OPS_PER_WINDOW {
            return Err(Error::Refused);
        }
        if history.back().is_some_and(|t| now.saturating_duration_since(*t) < MIN_OP_SPACING) {
            return Err(Error::Refused);
        }
        history.push_back(now);
        s.inflight.insert(plugin_id.to_string());
        Ok(InflightGuard(plugin_id.to_string()))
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

/// Executes a supported `Action::DiscordOp` on a short worker thread after verifying confirmation,
/// foreground Phoenix focus, and per-plugin rate limits.
pub(crate) fn perform(ctx: &Arc<HostCtx>, tag: u32, op: DiscordOp) -> Result<(), Error> {
    if !supports(&op) {
        return Err(Error::Unsupported);
    }
    op.validate().map_err(Error::Invalid)?;
    if !matches!(
        op,
        DiscordOp::MarkRead { .. }
            | DiscordOp::RefreshQuests
            | DiscordOp::QuestVideoProgress { .. }
            | DiscordOp::QuestHeartbeat { .. }
    ) {
        return Err(Error::Unsupported);
    }

    let owner = if cfg!(test) { 0 } else { phoenix_foreground_hwnd()? };
    let ticket = Ticket::capture(ctx)?;
    let account = crate::discord::confirmed().ok_or(Error::Refused)?;
    let guard = acquire_slot(&ctx.id, Instant::now())?;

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
                if !cfg!(test) && unsafe { GetForegroundWindow() }.0 as isize != owner {
                    return Err(Error::Refused);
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
                    DiscordOp::RefreshQuests => {
                        if crate::native_ui::quests::refresh_quests() {
                            Ok(json!({ "refreshed": true }))
                        } else {
                            Err(Error::Failed("native quest refresh unavailable".into()))
                        }
                    }
                    DiscordOp::QuestVideoProgress { quest_id, timestamp_secs } => {
                        if crate::native_ui::quests::video_progress(quest_id.get(), timestamp_secs) {
                            Ok(json!({
                                "quest_id": quest_id.to_string(),
                                "timestamp_secs": timestamp_secs,
                            }))
                        } else {
                            Err(Error::Failed("native quest video progress unavailable".into()))
                        }
                    }
                    DiscordOp::QuestHeartbeat { quest_id } => {
                        if crate::native_ui::quests::heartbeat(quest_id.get()) {
                            Ok(json!({ "quest_id": quest_id.to_string() }))
                        } else {
                            Err(Error::Failed("native quest heartbeat unavailable".into()))
                        }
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
    fn supports_verified_mark_read_and_quest_ops() {
        let nz = |v| NonZeroU64::new(v).unwrap();
        assert!(supports(&DiscordOp::MarkRead { channel: nz(10), message: None }));
        assert!(supports(&DiscordOp::MarkRead { channel: nz(10), message: Some(nz(20)) }));
        assert!(supports(&DiscordOp::RefreshQuests));
        assert!(supports(&DiscordOp::QuestVideoProgress { quest_id: nz(30), timestamp_secs: 12.5 }));
        assert!(supports(&DiscordOp::QuestHeartbeat { quest_id: nz(30) }));
        assert!(!supports(&DiscordOp::EnrollQuest { quest_id: nz(30), location: 11 }));
        assert!(!supports(&DiscordOp::ClaimQuestReward { quest_id: nz(30) }));
        assert!(!supports(&DiscordOp::ClearCustomStatus));
        assert!(!supports(&DiscordOp::RestoreCustomStatus));
        assert!(!supports(&DiscordOp::SetCustomStatus(CustomStatusInput {
            text: Some("hi".into()),
            ..Default::default()
        })));
        assert!(!supports(&DiscordOp::SendMessage {
            channel: nz(10),
            content: "hi".into(),
            reply_to: None,
            mention_replied_user: None,
        }));
        assert!(!supports(&DiscordOp::DeleteMessage { channel: nz(10), message: nz(20) }));
    }

    #[test]
    fn rate_limit_spacing_window_inflight_and_reset() {
        let id = "rate-limit-test-plugin";
        reset();
        let t0 = Instant::now();

        // Single in-flight guard blocks concurrent ops for the same plugin.
        let g0 = acquire_slot(id, t0).expect("first op allowed");
        assert!(matches!(acquire_slot(id, t0 + Duration::from_secs(1)), Err(Error::Refused)));
        drop(g0);

        // Minimum spacing (250ms) blocks immediate burst.
        assert!(matches!(acquire_slot(id, t0 + Duration::from_millis(100)), Err(Error::Refused)));

        // Up to MAX_OPS_PER_WINDOW (5 total) allowed within 10s when spaced >= 250ms.
        for i in 1..MAX_OPS_PER_WINDOW {
            let g = acquire_slot(id, t0 + Duration::from_millis(300 * i as u64)).expect("within window");
            drop(g);
        }
        // 6th op within 10s window is refused.
        assert!(matches!(
            acquire_slot(id, t0 + Duration::from_millis(300 * MAX_OPS_PER_WINDOW as u64)),
            Err(Error::Refused)
        ));

        // After window elapses, allowed again.
        let g_after = acquire_slot(id, t0 + RATE_WINDOW + Duration::from_millis(1)).expect("after window");
        drop(g_after);

        // Reset clears history cleanly.
        reset();
        let g_reset = acquire_slot(id, t0).expect("allowed after reset");
        drop(g_reset);
        reset();
    }

    #[test]
    fn perform_refuses_unsupported_and_unconfirmed() {
        let nz = |v| NonZeroU64::new(v).unwrap();
        let ctx = HostCtx::new("discord-op-test");
        assert_eq!(
            perform(&ctx, 1, DiscordOp::ClearCustomStatus),
            Err(Error::Unsupported)
        );
        assert_eq!(
            perform(&ctx, 1, DiscordOp::EnrollQuest { quest_id: nz(30), location: 11 }),
            Err(Error::Unsupported)
        );
        assert_eq!(
            perform(&ctx, 1, DiscordOp::ClaimQuestReward { quest_id: nz(30) }),
            Err(Error::Unsupported)
        );
        assert!(matches!(
            perform(&ctx, 1, DiscordOp::QuestVideoProgress { quest_id: nz(30), timestamp_secs: f64::NAN }),
            Err(Error::Invalid(_))
        ));
        // Without a confirmed account/current scope, MarkRead and supported quest ops are refused cleanly.
        assert_eq!(
            perform(&ctx, 2, DiscordOp::MarkRead { channel: nz(10), message: None }),
            Err(Error::Refused)
        );
        assert_eq!(perform(&ctx, 3, DiscordOp::RefreshQuests), Err(Error::Refused));
        assert_eq!(
            perform(&ctx, 4, DiscordOp::QuestHeartbeat { quest_id: nz(30) }),
            Err(Error::Refused)
        );
    }
}
