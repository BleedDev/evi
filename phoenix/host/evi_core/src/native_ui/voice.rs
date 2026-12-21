//! rtc_panel.rs in 2.0.101989. The stream action is a four-way enum.
//! Only the first case opens the picker. The compact caption ("Screen")
//! and the automation ID alone do not distinguish start from stop.
use super::*;
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

const LABEL: usize = 0x0967_1475;
static READY: AtomicBool = AtomicBool::new(false);
static STREAM: Mutex<Option<Rendered>> = Mutex::new(None);
#[derive(Clone, Copy)]
struct Rendered {
    user: u64,
    state: u8,
    at: Instant,
}

pub(super) fn group() -> Group {
    Group {
        name: "native_share_picker",
        active: &READY,
        sites: vec![Site {
            at: 0x095c_8a13,
            target: LABEL,
            adapter: stream_label as *const (),
        }],
        evidence: &[
            (0x095c86f4, &[0x8a, 0x42, 0x1b, 0x88, 0x85, 0x8f, 1, 0, 0, 0x8a, 0x42, 0x1a]),
            (
                0x095c89ff,
                &[
                    0x8a, 0x95, 0x8f, 1, 0, 0, 0x66, 0x89, 0x85, 0x18, 1, 0, 0, 0x48, 0x8d, 0x8d, 0, 1, 0, 0,
                ],
            ),
            (
                LABEL,
                &[
                    0x56, 0x48, 0x83, 0xec, 0x50, 0x48, 0x89, 0xce, 0xf, 0xb6, 0xc2, 0x48, 0x8d, 0xd, 0x45, 0x30, 0xc8, 0xd, 0x48, 0x63, 4,
                    0x81, 0x48, 1, 0xc8, 0xff, 0xe0,
                ],
            ),
            (0x09671490, &[0x48, 0x8d, 5, 0x79, 0xb9, 0xc7, 0xd]),
            (0x0967151d, &[0x48, 0x8d, 5, 0x3f, 0xb9, 0xc7, 0xd]),
            (0x095ca26b, &[0xe8, 0xa4, 0xa9, 0xa7, 0xf6]),
            (0x095ca281, &[0xe8, 0x3a, 0x9f, 0xa7, 0xf6]),
            (0x095cc3d1, &[0xe8, 0x3e, 0x88, 0xa7, 0xf6]),
            (0x095cc3df, &[0xe8, 0xdc, 0x7d, 0xa7, 0xf6]),
        ],
        data: &[
            (
                0x172f44cc,
                &[
                    0xc4, 0xcf, 0x37, 0xf2, 0x9e, 0xd0, 0x37, 0xf2, 0xc, 0xd0, 0x37, 0xf2, 0x51, 0xd0, 0x37, 0xf2,
                ],
            ),
            (0x172d7199, b"rtc-stream"),
            (0x172ece10, b"Share Your Screen"),
            (0x172ece63, b"Stop Streaming"),
        ],
    }
}

unsafe extern "C" fn stream_label(out: *mut u8, state: u8) -> *mut u8 {
    let original: unsafe extern "C" fn(*mut u8, u8) -> *mut u8 = std::mem::transmute(base() + LABEL);
    if READY.load(Ordering::Acquire) {
        if let Ok(mut s) = STREAM.lock() {
            *s = crate::discord::confirmed().map(|user| Rendered {
                user,
                state,
                at: Instant::now(),
            });
        }
    }
    original(out, state)
}

pub(crate) fn reset() {
    if let Ok(mut s) = STREAM.lock() {
        *s = None;
    }
}
fn eligible(label: &str, native: bool, rendered: Option<Rendered>, account: Option<u64>) -> bool {
    // Older builds can only positively identify the expanded accessibility name.
    if !native {
        return label == "Share Your Screen";
    }
    !matches!(label, "Stop Streaming" | "Screen Sharing Unavailable")
        && rendered.is_some_and(|r| r.state == 0 && account == Some(r.user) && r.at.elapsed() <= Duration::from_secs(30))
}
pub(crate) fn can_open(label: &str) -> bool {
    let last = STREAM.lock().ok().and_then(|r| *r);
    eligible(label, READY.load(Ordering::Acquire), last, crate::discord::confirmed())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_current_inactive_button_opens_the_picker() {
        let mut last = Rendered {
            user: 12,
            state: 0,
            at: Instant::now(),
        };
        for state in [0, 1, 2, 3, 255] {
            last.state = state;
            assert_eq!(eligible("Screen", true, Some(last), Some(12)), state == 0);
        }
        last.state = 0;
        assert!(!eligible("Stop Streaming", true, Some(last), Some(12)));
        assert!(!eligible("Screen", true, Some(last), Some(24)));
        last.at -= Duration::from_secs(31);
        assert!(!eligible("Screen", true, Some(last), Some(12)));
        assert!(!eligible("Screen", false, None, None));
        assert!(eligible("Share Your Screen", false, None, None));
    }
}
