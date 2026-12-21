//! Phoenix 2.0.101989, sounds.rs:2030. Intercept only the three message
//! notification submissions. The caller owns both strings. The callee borrows
//! the record synchronously, cloning the key if playback has a delay. The
//! original app, suppression decisions, delay and audio routing are unchanged.
use super::*;
use evi_plugin::extensions::MessageTone;
use std::{mem::MaybeUninit, ptr};
static READY: AtomicBool = AtomicBool::new(false);
const SUBMIT: usize = 0x09b7_d8b6;
pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire) || cfg!(test) && crate::host::has("fixture_notification")
}
pub(super) fn group() -> Group {
    Group {
        name: "native_message_sound",
        active: &READY,
        sites: vec![
            Site {
                at: 0x020a_4bd5,
                target: SUBMIT,
                adapter: submit as *const (),
            },
            Site {
                at: 0x020a_640c,
                target: SUBMIT,
                adapter: submit as *const (),
            },
            Site {
                at: 0x09b4_1dc4,
                target: SUBMIT,
                adapter: submit as *const (),
            },
        ],
        data: &[
            (0x1734_8208, b"notification sound: playing"),
            (0x1988_1bbb, b"message1"),
            (0x19fa_befb, b"sounds/message1.mp3"),
            (0x19fb_0510, b"sounds/message2.mp3"),
            (0x19fb_780b, b"sounds/message3.mp3"),
            (0x19fa_2693, b"sounds/mention2.mp3"),
            (0x19fa_647e, b"sounds/mention3.mp3"),
            (0x1a25_30fe, b"sounds/success.mp3"),
        ],
        evidence: &[
            (
                0x020a4bc5,
                &[0xe8, 0xd6, 4, 0xf3, 0xe, 0x90, 0x48, 0x8d, 0x8d, 0x28, 1, 0, 0, 0x48, 0x89, 0xf2],
            ),
            (0x020a4bdb, &[0x48, 0x8d, 0x8d, 0x28, 1, 0, 0, 0xe8, 0x99, 0x94, 0x14, 0xfe]),
            (
                0x020a63fc,
                &[0xe8, 0x9f, 0xec, 0xf2, 0xe, 0x90, 0x48, 0x8d, 0x8d, 0x28, 1, 0, 0, 0x48, 0x89, 0xf2],
            ),
            (0x020a6412, &[0x48, 0x8d, 0x8d, 0x28, 1, 0, 0, 0xe8, 0x62, 0x7c, 0x14, 0xfe]),
            (0x09b41dbe, &[0x48, 0x89, 0xd9, 0x48, 0x89, 0xfa]),
            (
                0x10fd50a5,
                &[
                    0x80, 0x7a, 0x1c, 0, 0x74, 0x1f, 0x48, 0xc7, 1, 0xff, 0xff, 0xff, 0xff, 0x48, 0xc7, 0x41, 0x18, 0xff, 0xff, 0xff, 0xff,
                ],
            ),
            (
                0x10fd511d,
                &[
                    0x48, 0x8d, 5, 0x97, 0xca, 0x8a, 8, 0x48, 0x89, 0x44, 0x24, 0x28, 0x48, 0xc7, 0x44, 0x24, 0x30, 8, 0, 0, 0,
                ],
            ),
            (
                0x10fd5391,
                &[
                    0xf, 0x57, 0xc0, 0xf3, 0xf, 0x5f, 0xf0, 0xf3, 0xf, 0x5e, 0x35, 0x40, 0xaa, 0x13, 3, 0xf3, 0xf, 0x59, 0x35, 0x40, 0x83,
                    0x13, 3, 0xf3, 0xf, 0x5d, 0x35, 0xf4, 0x82, 0x13, 3,
                ],
            ),
            (
                0x10fd53e1,
                &[
                    0x4c, 0x8b, 0x4d, 8, 0x4c, 0x89, 0x4e, 0x30, 0x44, 0x8b, 0x4d, 0x10, 0x44, 0x89, 0x4e, 0x38,
                ],
            ),
            (
                0x10fd540d,
                &[
                    0x48, 0x89, 0x56, 0x20, 0x4c, 0x89, 0x46, 0x28, 0x48, 0x89, 0x46, 0x10, 0x48, 0x89, 0x4e, 0x18, 0xf, 0x11, 6,
                ],
            ),
            (
                0x09b7d8e3,
                &[
                    0x48, 0x83, 0x79, 0x18, 0xff, 0xf, 0x84, 0x5e, 4, 0, 0, 0x48, 0x89, 0xd3, 0x48, 0x89, 0xcf, 0x48, 0x8b, 0x51, 0x20,
                    0x4c, 0x8b, 0x41, 0x28,
                ],
            ),
            (
                0x09b7d914,
                &[0xe8, 0x30, 0xd2, 0xff, 0xff, 0x48, 0x83, 0x3e, 0xfe, 0xf, 0x85, 0xc7, 0, 0, 0],
            ),
            (
                0x09b7db00,
                &[
                    0xf3, 0xf, 0x10, 0x77, 0x38, 0x4c, 0x8b, 0x67, 0x30, 0x4d, 0x85, 0xe4, 0xf, 0x84, 0xd1, 1, 0, 0,
                ],
            ),
            (
                0x09b7db94,
                &[0x4c, 0x89, 0xe1, 0x4c, 0x89, 0xf2, 0x49, 0x89, 0xf0, 0xe8, 0x4e, 0xf9, 0xa, 0xa],
            ),
            (0x09b7dbe1, &[0xf3, 0xf, 0x11, 0xb5, 0xa8, 2, 0, 0]),
            (
                0x09b7dd3c,
                &[0x4c, 0x8d, 0x85, 0x40, 1, 0, 0, 0xf, 0x28, 0xde, 0xe8, 0xc9, 0xe4, 0xff, 0xff],
            ),
            (
                0x09b7c255,
                &[0x84, 0xc0, 0xf, 0x84, 0x82, 0, 0, 0, 0xf, 0x28, 0xf3, 0x4c, 0x89, 0x45],
            ),
            (0x09b7c2b6, &[0xf3, 0xf, 0x11, 0x71, 0x48]),
        ],
    }
}

// Never interpret the uninitialized payload of a None. The original record
// can contain padding, so even the shadow copy uses MaybeUninit bytes.
#[repr(C, align(8))]
struct Record([MaybeUninit<u8>; 0x40]);
unsafe fn adapt(source: *const u8, choice: MessageTone, level: u8) -> Option<Record> {
    if source.is_null() || level > 100 || (choice == MessageTone::Current && level == 100) {
        return None;
    }
    let capacity = source.add(0x18).cast::<usize>().read_unaligned();
    if !(8..=isize::MAX as usize).contains(&capacity) || source.add(0x28).cast::<usize>().read_unaligned() != 8 {
        return None;
    }
    let name = source.add(0x20).cast::<*const u8>().read_unaligned();
    if name.is_null() || name.cast::<[u8; 8]>().read_unaligned() != *b"message1" {
        return None;
    }
    let amplitude = source.add(0x38).cast::<f32>().read_unaligned();
    if !amplitude.is_finite() || amplitude <= 0. || amplitude > 1. {
        return None;
    }
    let mut copy = Record([MaybeUninit::uninit(); 0x40]);
    ptr::copy_nonoverlapping(source.cast(), copy.0.as_mut_ptr(), 0x40);
    let dest = copy.0.as_mut_ptr().cast::<u8>();
    if level == 0 {
        // The client's normal no-sound branch, before asset resolution.
        dest.add(0x18).cast::<usize>().write(usize::MAX);
        return Some(copy);
    }
    let key: &'static [u8] = match choice {
        MessageTone::Current => b"message1",
        MessageTone::Message2 => b"message2",
        MessageTone::Message3 => b"message3",
        MessageTone::Mention2 => b"mention2",
        MessageTone::Mention3 => b"mention3",
        MessageTone::Success => b"success",
    };
    dest.add(0x18).cast::<usize>().write(key.len());
    dest.add(0x20).cast::<*const u8>().write(key.as_ptr());
    dest.add(0x28).cast::<usize>().write(key.len());
    dest.add(0x38).cast::<f32>().write(amplitude * (f32::from(level) / 100.));
    Some(copy)
}
unsafe extern "C" fn submit(record: *const u8, app: *mut u8) {
    let original: unsafe extern "C" fn(*const u8, *mut u8) = std::mem::transmute(base() + SUBMIT);
    let changed = READY
        .load(Ordering::Acquire)
        .then(crate::plugins::services::sounds::notification)
        .flatten()
        .and_then(|(tone, level)| adapt(record, tone, level));
    original(changed.as_ref().map_or(record, |r| r.0.as_ptr().cast()), app);
}

#[test]
fn only_a_playable_standard_ping_can_be_changed() {
    let mut record = [0usize; 8];
    let adapt_record = |r: &[usize; 8], tone, level| unsafe { adapt(r.as_ptr().cast(), tone, level) };
    record[3] = usize::MAX; // no valid key pointer, just like a disabled sound
    assert!(adapt_record(&record, MessageTone::Success, 50).is_none());
    record[3] = 8;
    record[4] = b"message2".as_ptr() as usize;
    record[5] = 8;
    record[6] = 775;
    record[7] = 0.4f32.to_bits() as usize;
    assert!(adapt_record(&record, MessageTone::Success, 50).is_none());
    record[4] = b"message1".as_ptr() as usize;
    assert!(adapt_record(&record, MessageTone::Success, 101).is_none());
    for n in [0., f32::NAN, f32::INFINITY, -1., 1.1] {
        let mut bad = record;
        bad[7] = n.to_bits() as usize;
        assert!(adapt_record(&bad, MessageTone::Success, 50).is_none());
    }
    let old = record;
    let copy = adapt_record(&record, MessageTone::Success, 25).unwrap();
    let muted = adapt_record(&record, MessageTone::Current, 0).unwrap();
    unsafe {
        let c = copy.0.as_ptr().cast::<usize>();
        assert_eq!(*c.add(5), 7);
        assert_eq!(std::slice::from_raw_parts(*c.add(4) as *const u8, 7), b"success");
        assert_eq!(*c.add(6), 775);
        assert_eq!(*c.add(7).cast::<f32>(), 0.1);
        assert_eq!(*muted.0.as_ptr().cast::<usize>().add(3), usize::MAX);
    }
    assert_eq!(old, record);
}
