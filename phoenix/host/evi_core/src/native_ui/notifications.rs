//! Intercepts Phoenix message notification sound submissions. Found via Phoenix's
//! "notification sound: playing" log string (scans.rs) and hooked directly. What it plays is laid out
//! the same on Linux.
use crate::scan::Image;
use evi_plugin::extensions::MessageTone;
#[cfg(windows)]
use retour::GenericDetour;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    OnceLock,
};
use std::{mem::MaybeUninit, ptr};

#[cfg(target_os = "linux")]
pub(crate) use crate::phoenix::views::message_sound as find;

type SubmitFn = unsafe extern "C" fn(*const u8, *mut u8);
#[cfg(windows)]
static HOOK: OnceLock<GenericDetour<SubmitFn>> = OnceLock::new();
#[cfg(target_os = "linux")]
static HOOK: OnceLock<SubmitFn> = OnceLock::new();
static READY: AtomicBool = AtomicBool::new(false);

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire) || cfg!(test) && crate::host::has("fixture_notification")
}

/// Checks that the function body contains `cmp qword [rcx+0x18], -1` (the no-sound sentinel).
#[cfg(windows)]
fn has_record_check(img: &Image, func: usize) -> bool {
    let Some((s, e)) = img.function_bounds(func) else { return false };
    let body = unsafe { std::slice::from_raw_parts(s as *const u8, e - s) };
    body.windows(5).any(|w| w == [0x48, 0x83, 0x79, 0x18, 0xff])
}

#[cfg(windows)]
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

#[cfg(windows)]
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
    put_in(img, find(img)?)
}

#[cfg_attr(windows, allow(unused_variables))]
unsafe fn put_in(img: &Image, target: usize) -> Result<(), String> {
    #[cfg(windows)]
    crate::hook::install(&HOOK, std::mem::transmute::<usize, SubmitFn>(target), submit as SubmitFn).map_err(|e| format!("notification {e}"))?;
    #[cfg(target_os = "linux")]
    crate::hook::install(&HOOK, img, target, submit as SubmitFn).map_err(|e| format!("notification {e}"))?;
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
    let Some(orig) = HOOK.get() else { return };
    let changed = std::panic::catch_unwind(|| {
        READY.load(Ordering::Acquire)
            .then(crate::plugins::services::sounds::notification)
            .flatten()
            .and_then(|(tone, level)| adapt(record, tone, level))
    })
    .ok()
    .flatten();
    let record = changed.as_ref().map_or(record, |r| r.0.as_ptr().cast());
    #[cfg(windows)]
    orig.call(record, app);
    #[cfg(target_os = "linux")]
    orig(record, app);
}

/// From a plugin to what Phoenix plays, its function called through a pointer
#[cfg(target_os = "linux")]
#[test]
fn a_plugins_tone_is_what_phoenix_plays() {
    use crate::plugins::{services::exchange, tests::{sees_the_account, with_plugin}};
    use evi_plugin::extensions::{Answer, Call, Resource, SoundMode};

    /// What it was asked to play: nothing, or a name and how loud
    static PLAYED: std::sync::Mutex<Vec<Option<(String, f32)>>> = std::sync::Mutex::new(Vec::new());
    #[inline(never)]
    unsafe extern "C" fn phoenix(record: *const u8, app: *mut u8) {
        assert_eq!(app as usize, 0x77);
        let r = &*record.cast::<[usize; 8]>();
        PLAYED.lock().unwrap().push((r[3] != usize::MAX).then(|| (String::from_utf8(std::slice::from_raw_parts(r[4] as *const u8, r[5]).to_vec()).unwrap(), f32::from_bits(r[7] as u32))));
    }
    static THROUGH: [SubmitFn; 1] = [phoenix];
    struct Quiet;
    impl evi_plugin::Plugin for Quiet {
        fn new(_: evi_plugin::Evi) -> Self { Self }
    }
    let play = |name: &str| {
        let record = [0usize, 0, 0, name.len().max(8), name.as_ptr() as usize, name.len(), 775, 0.4f32.to_bits() as usize];
        unsafe { std::ptr::read_volatile(&THROUGH[0])(record.as_ptr().cast(), 0x77 as *mut u8) };
        PLAYED.lock().unwrap().pop().unwrap()
    };

    let _env = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
    let root = std::env::temp_dir().join(format!("evi-sound-test-{}", std::process::id()));
    std::env::set_var(crate::sys::EVI_LOCAL_VAR, &root);
    unsafe { put_in(&Image::current().unwrap(), std::ptr::read_volatile(&THROUGH[0]) as usize) }.unwrap();
    crate::discord::fixture_accounts();
    crate::pages::fixture_panel(Some("first"), None);
    assert_eq!(play("message1"), Some(("message1".into(), 0.4)), "no plugin");
    unsafe {
        with_plugin::<Quiet>("sound-test", "", |ctx| {
            sees_the_account(ctx);
            let set = |mode| {
                let call = Call::Register { tag: 1, resource: Resource::Sound { name: "message1".into(), mode } };
                let said = exchange(ctx, &serde_json::to_string(&call).unwrap());
                let Answer::Registered(id) = serde_json::from_str(&said).unwrap() else { panic!("{said}") };
                id
            };
            let id = set(SoundMode::Notification { tone: MessageTone::Success, volume: 25 });
            assert_eq!(play("message1"), Some(("success".into(), 0.1)));
            assert_eq!(play("mention1"), Some(("mention1".into(), 0.4)), "another sound");
            exchange(ctx, &serde_json::to_string(&Call::Release(id)).unwrap());
            set(SoundMode::Mute);
            assert_eq!(play("message1"), None);
        });
    }
    assert_eq!(play("message1"), Some(("message1".into(), 0.4)), "stopped");
    READY.store(false, Ordering::Release);
    crate::discord::fixture_nobody();
    let _ = std::fs::remove_dir_all(&root);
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
