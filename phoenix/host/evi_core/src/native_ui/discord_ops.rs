//! Native Phoenix 2.0.101989 safe Discord operations (`DiscordOp::MarkRead`).
//!
//! Dispatches `ops::read_ack` (`0x0c92_5c80` cancel debounce timer + `0x0c92_4ce0` apply local
//! `ReadStates` update and spawn `POST /channels/{id}/messages/{msg_id}/ack` on Phoenix's Tokio
//! runtime) using the confirmed account's pinned `Client` from `native_ui::history_ops`.
//! Pure `.text` verification group (0 patched sites). On Linux: `phoenix::client::mark_read`.
#[cfg(windows)]
use super::*;
use std::mem::transmute;
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(target_os = "linux")]
use crate::phoenix::client;

static READY: AtomicBool = AtomicBool::new(false);

// Verified against Phoenix 2.0.101989 (BUILD = 0x12b9_0a00_ca39_6af2).
#[cfg(windows)]
const CANCEL_ACK_TIMER_FN: usize = 0x0c92_5c80;
#[cfg(windows)]
const APPLY_AND_DISPATCH_ACK_FN: usize = 0x0c92_4ce0;
#[cfg(windows)]
const MARK_READ_WRAPPER_FN: usize = 0x0c92_5e20;
#[cfg(windows)]
const CACHE_ACK_CHECK_FN: usize = 0x0feb_bfa0;

/// Verified 24-byte Copy POD out-param of `APPLY_AND_DISPATCH_ACK_FN` (`0x0c92_4ce0`):
/// - `tag == 2`: channel not ackable or nothing changed
/// - `tag == 0`: acked with no specific message ID
/// - `tag == 1`: acked up to `message_id`
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct AckResult {
    tag: u64,
    message_id: u64,
    flags: u8,
    _pad: [u8; 7],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MarkReadOutcome {
    pub(crate) acked: bool,
    pub(crate) message_id: Option<u64>,
}

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire) && super::history_ops::available()
}

#[cfg(target_os = "linux")]
static FOUND: std::sync::OnceLock<client::MarkRead> = std::sync::OnceLock::new();

/// Nothing of Phoenix's is changed: only where what marks a channel read is
#[cfg(target_os = "linux")]
pub(crate) unsafe fn install(img: &crate::scan::Image) -> Result<(), String> {
    let found = client::mark_read(img)?;
    FOUND.set(found).map_err(|_| "already known")?;
    READY.store(true, Ordering::Release);
    Ok(())
}

/// Phoenix's (stop the timer, mark and tell Discord)
fn functions() -> Option<(usize, usize)> {
    #[cfg(windows)]
    return Some((at(CANCEL_ACK_TIMER_FN), at(APPLY_AND_DISPATCH_ACK_FN)));
    #[cfg(target_os = "linux")]
    FOUND.get().map(|f| (f.stop_timer, f.apply))
}

#[cfg(windows)]
pub(super) fn group() -> Group {
    Group {
        name: "native_discord_ops",
        active: &READY,
        layout: Default::default(),
        uses: &[CANCEL_ACK_TIMER_FN, APPLY_AND_DISPATCH_ACK_FN],
        sites: vec![],
        hook: None,
        data: &[],
        evidence: &[
            // `ops::read_ack` cancel pending debounce timer (`(&Client, channel_id: u64) -> u64`)
            (CANCEL_ACK_TIMER_FN, &[0x55, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0xf8, 0x00, 0x00, 0x00, 0x48, 0x8d, 0xac, 0x24, 0x80, 0x00, 0x00, 0x00, 0x48]),
            // `ops::read_ack::apply_and_dispatch_ack` (`(*mut AckResult, &Client, channel_id, msg_tag, msg_id)`)
            (APPLY_AND_DISPATCH_ACK_FN, &[0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x98, 0x00, 0x00, 0x00, 0x48]),
            // `ops::read_ack` 2-step wrapper locking exact register order, 5th stack arg, and 24-byte out-param
            (MARK_READ_WRAPPER_FN, &[
                0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x48,
                0x4c, 0x89, 0xcb, 0x4d, 0x89, 0xc6, 0x49, 0x89, 0xd7, 0x49, 0x89, 0xcc,
                0xe8, 0x42, 0xfe, 0xff, 0xff,
                0x48, 0x89, 0xc7, 0x48, 0x89, 0xd6, 0x48, 0x89, 0x5c, 0x24, 0x20,
                0x48, 0x8d, 0x4c, 0x24, 0x30, 0x4c, 0x89, 0xe2, 0x4d, 0x89, 0xf8, 0x4d, 0x89, 0xf1,
                0xe8, 0x84, 0xee, 0xff, 0xff, 0x48, 0x8b, 0x44, 0x24,
            ]),
            // `Cache` ack candidate validator (`msg_tag: 0 = None, 1 = Some(msg_id)` checked via `cmp r12, 1`)
            (CACHE_ACK_CHECK_FN, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xec, 0xd8, 0x00, 0x00, 0x00, 0x66]),
            (0x0feb_c05b, &[0x49, 0x83, 0xfc, 0x01, 0x0f, 0x85, 0x75, 0x01, 0x00, 0x00, 0x4c, 0x3b]),
        ],
    }
}

/// Marks `channel_id` read (up to `message_id`, or latest cached message when `None`) via Phoenix's
/// native `ops::read_ack` pipeline on the confirmed account's pinned `Client`.
pub(crate) fn mark_read(channel_id: u64, message_id: Option<u64>) -> Result<MarkReadOutcome, &'static str> {
    if cfg!(test) || !available() {
        return Err("native Discord ops unavailable");
    }
    if channel_id == 0 {
        return Err("invalid channel id");
    }
    let (msg_tag, msg_id) = match message_id {
        Some(id) if id != 0 => (1u64, id),
        Some(_) => return Err("invalid message id"),
        None => (0u64, 0u64),
    };
    let (stop_timer, apply) = functions().ok_or("native Discord ops unavailable")?;
    let out = super::history_ops::with_pinned_client(|client| unsafe {
        let cancel_timer: unsafe extern "C" fn(*const *const u8, u64) -> u64 =
            transmute(stop_timer);
        let apply_ack: unsafe extern "C" fn(*mut AckResult, *const *const u8, u64, u64, u64) =
            transmute(apply);
        let _ = cancel_timer(client, channel_id);
        let mut result = AckResult { tag: 2, ..Default::default() };
        apply_ack(&mut result, client, channel_id, msg_tag, msg_id);
        result
    })
    .ok_or("no active Phoenix client observed for confirmed account")?;

    match out.tag {
        2 => Ok(MarkReadOutcome { acked: false, message_id: None }),
        0 => Ok(MarkReadOutcome { acked: true, message_id: None }),
        1 => Ok(MarkReadOutcome { acked: true, message_id: (out.message_id != 0).then_some(out.message_id) }),
        _ => Err("unexpected ack result"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn group_structure() {
        let g = group();
        assert_eq!(g.name, "native_discord_ops");
        assert!(g.sites.is_empty());
        assert!(g.hook.is_none());
        assert_eq!(g.evidence.len(), 5);
    }

    #[test]
    fn nothing_is_marked_before_its_found() {
        assert!(!available());
        assert!(mark_read(42, None).is_err());
        assert!(mark_read(42, Some(100)).is_err());
        assert_eq!(std::mem::size_of::<AckResult>(), 24);
    }
}
