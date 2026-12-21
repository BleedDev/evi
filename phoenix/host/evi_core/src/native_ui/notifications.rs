//! Intercepts Phoenix message notification sound submissions. Found via Phoenix's
//! "notification sound: playing" log string (scans.rs) and detoured directly.
use super::*;
use evi_plugin::extensions::MessageTone;
use retour::GenericDetour;
use std::{mem::MaybeUninit, ptr};

type SubmitFn = unsafe extern "C" fn(*const u8, *mut u8);
static HOOK: OnceLock<GenericDetour<SubmitFn>> = OnceLock::new();
static READY: AtomicBool = AtomicBool::new(false);

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire) || cfg!(test) && crate::host::has("fixture_notification")
}

/// Checks that the function body contains `cmp qword [rcx+0x18], -1` (the no-sound sentinel).
fn has_record_check(img: &Image, func: usize) -> bool {
    let Some((s, e)) = img.function_bounds(func) else { return false };
    let body = unsafe { std::slice::from_raw_parts(s as *const u8, e - s) };
    body.windows(5).any(|w| w == [0x48, 0x83, 0x79, 0x18, 0xff])
}

pub(crate) fn find(img: &Image) -> Result<usize, String> {
    let mut err = String::new();
    let found = img.memo_found(
        "notif:submit1",
        |f| img.function_start(f) == Some(f) && has_record_check(img, f),
        || match scan_submit(img) {
            Ok(f) => vec![f],
            Err(e) => {
                err = e;
                Vec::new()
            }
        },
    );
    match found[..] {
        [submit] => Ok(submit),
        _ => Err(if err.is_empty() { "notification submit not found".into() } else { err }),
    }
}

fn scan_submit(img: &Image) -> Result<usize, String> {
    if img.find_rdata(b"sounds/message1.mp3").is_none() {
        return Err("missing sounds/message1.mp3".into());
    }
    let cands: Vec<usize> = img
        .fns_referencing(b"notification sound: playing")
        .into_iter()
        .filter(|&f| has_record_check(img, f))
        .collect();
    match cands[..] {
        [submit] => Ok(submit),
        _ => Err(format!("notification submit ambiguous ({} candidates)", cands.len())),
    }
}

pub(crate) unsafe fn install(img: &Image) -> Result<(), String> {
    let target = find(img)?;
    let hook = GenericDetour::<SubmitFn>::new(std::mem::transmute::<usize, SubmitFn>(target), submit)
        .map_err(|e| format!("notification hook: {e}"))?;
    HOOK.set(hook).map_err(|_| "notification hook already installed")?;
    HOOK.get().unwrap().enable().map_err(|e| e.to_string())?;
    READY.store(true, Ordering::Release);
    Ok(())
}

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
        _ => return None,
    };
    dest.add(0x18).cast::<usize>().write(key.len());
    dest.add(0x20).cast::<*const u8>().write(key.as_ptr());
    dest.add(0x28).cast::<usize>().write(key.len());
    dest.add(0x38).cast::<f32>().write(amplitude * (f32::from(level) / 100.));
    Some(copy)
}

unsafe extern "C" fn submit(record: *const u8, app: *mut u8) {
    let orig = HOOK.get().unwrap();
    let changed = std::panic::catch_unwind(|| {
        READY.load(Ordering::Acquire)
            .then(crate::plugins::services::sounds::notification)
            .flatten()
            .and_then(|(tone, level)| adapt(record, tone, level))
    })
    .ok()
    .flatten();
    orig.call(changed.as_ref().map_or(record, |r| r.0.as_ptr().cast()), app);
}

#[test]
fn only_a_playable_standard_ping_can_be_changed() {
    let mut record = [0usize; 8];
    let adapt_record = |r: &[usize; 8], tone, level| unsafe { adapt(r.as_ptr().cast(), tone, level) };
    record[3] = usize::MAX;
    assert!(adapt_record(&record, MessageTone::Success, 50).is_none());
    (record[3], record[4], record[5], record[6], record[7]) = (8, b"message2".as_ptr() as usize, 8, 775, 0.4f32.to_bits() as usize);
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
