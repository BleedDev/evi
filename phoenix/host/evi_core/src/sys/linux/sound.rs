//! Sounds, through PulseAudio's simple library (PipeWire has it too), else a program that plays files.

use std::ffi::{c_char, c_int, c_void, CStr};
use std::fs::File;
use std::io::{Seek, Write};
use std::os::fd::FromRawFd;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

/// Whether one of these is playing: they don't sound over each other
static PLAYING: AtomicBool = AtomicBool::new(false);

struct Turn;

impl Turn {
    fn take() -> Option<Turn> {
        (!PLAYING.swap(true, Ordering::AcqRel)).then_some(Turn)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        PLAYING.store(false, Ordering::Release);
    }
}

/// Plays a PCM WAV and waits for its end (plugins/services/sounds.rs checked it's 16 bit, with the samples
/// from byte 44 on)
pub(crate) fn play_wav(wav: &[u8]) {
    let Some(_turn) = Turn::take() else { return };
    let (Some(channels), Some(rate), Some(samples)) = (wav.get(22), wav.get(24..28).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes), wav.get(44..)) else { return };
    if let Err(e) = simple(samples, *channels, rate).or_else(|e| player(wav).ok_or(e)) {
        crate::log(&format!("sounds: not played: {e}"));
    }
}

/// Plays 16-bit samples and waits for their end
pub(crate) fn play_samples(samples: &[i16], channels: u8, rate: u32) -> Result<(), String> {
    let samples: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    simple(&samples, channels, rate).or_else(|e| player(&with_header(&samples, channels, rate)).ok_or(e))
}

fn with_header(samples: &[u8], channels: u8, rate: u32) -> Vec<u8> {
    let (size, each) = (samples.len() as u32, u16::from(channels) * 2);
    let mut wav = Vec::with_capacity(44 + samples.len());
    wav.extend(b"RIFF");
    wav.extend((36 + size).to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0\x01\0");
    wav.extend(u16::from(channels).to_le_bytes());
    wav.extend(rate.to_le_bytes());
    wav.extend((rate * u32::from(each)).to_le_bytes());
    wav.extend(each.to_le_bytes());
    wav.extend(b"\x10\0data");
    wav.extend(size.to_le_bytes());
    wav.extend(samples);
    wav
}

/// `pa_sample_spec`
#[repr(C)]
struct Spec {
    /// 3: 16 bit, the low byte first
    format: c_int,
    rate: u32,
    channels: u8,
}

/// With libpulse-simple, when the PC has it
fn simple(samples: &[u8], channels: u8, rate: u32) -> Result<(), String> {
    type New = unsafe extern "C" fn(*const c_char, *const c_char, c_int, *const c_char, *const c_char, *const Spec, *const c_void, *const c_void, *mut c_int) -> *mut c_void;
    type Send = unsafe extern "C" fn(*mut c_void, *const c_void, usize, *mut c_int) -> c_int;
    type Drain = unsafe extern "C" fn(*mut c_void, *mut c_int) -> c_int;
    type Free = unsafe extern "C" fn(*mut c_void);
    unsafe {
        let lib = super::Lib::open(c"libpulse-simple.so.0").ok_or("no libpulse-simple")?;
        let (Some(new), Some(send), Some(drain), Some(free)) = (lib.get::<New>(c"pa_simple_new"), lib.get::<Send>(c"pa_simple_write"), lib.get::<Drain>(c"pa_simple_drain"), lib.get::<Free>(c"pa_simple_free")) else { return Err("another libpulse-simple".into()) };
        let spec = Spec { format: 3, rate, channels };
        let mut e = 0;
        let null = std::ptr::null();
        const PLAYBACK: c_int = 1;
        let s = new(null, c"Evi".as_ptr(), PLAYBACK, null, c"Plugin alert".as_ptr(), &spec, null.cast(), null.cast(), &mut e);
        if s.is_null() {
            return Err(format!("PulseAudio's error {e}"));
        }
        let sent = send(s, samples.as_ptr().cast(), samples.len(), &mut e) == 0 && drain(s, &mut e) == 0;
        free(s);
        if sent { Ok(()) } else { Err(format!("PulseAudio's error {e}")) }
    }
}

/// With a player's program. The sound stays in memory: no file to clean up
fn player(wav: &[u8]) -> Option<()> {
    let mut file = unsafe {
        let fd = libc::memfd_create(c"evi-alert".as_ptr(), libc::MFD_CLOEXEC);
        if fd < 0 {
            return None;
        }
        File::from_raw_fd(fd)
    };
    file.write_all(wav).ok()?;
    ["pw-play", "paplay", "aplay"].into_iter().find_map(|name| {
        file.rewind().ok()?;
        let mut c = super::program(name);
        c.arg("/dev/stdin").stdin(Stdio::from(file.try_clone().ok()?));
        super::run_tool(c, Duration::from_secs(10)).filter(|(code, _)| *code == 0).map(|_| ())
    })
}

/// The desktop's own sound for a message. False when it has none that can be played
pub(crate) fn play_notification() -> bool {
    static CANBERRA: OnceLock<Option<super::Lib>> = OnceLock::new();
    let canberra = CANBERRA.get_or_init(|| unsafe { super::Lib::open(c"libcanberra.so.0") }).as_ref();
    let file = themed();
    if canberra.is_none() && file.is_none() {
        return false;
    }
    std::thread::Builder::new().name("evi chime".into()).spawn(move || {
        let Some(_turn) = Turn::take() else { return };
        if canberra.is_some_and(|lib| unsafe { event(lib) }) {
            return;
        }
        if let Some(file) = file {
            for name in ["pw-play", "paplay"] {
                let mut c = super::program(name);
                c.arg(&file);
                if super::run_tool(c, Duration::from_secs(10)).is_some_and(|(code, _)| code == 0) {
                    return;
                }
            }
        }
    }).is_ok()
}

const EVENT: &CStr = c"message-new-instant";

/// libcanberra plays the sound the user's theme has for it, and none when event sounds are off
unsafe fn event(lib: &super::Lib) -> bool {
    type Create = unsafe extern "C" fn(*mut *mut c_void) -> c_int;
    type Play = unsafe extern "C" fn(*mut c_void, u32, ...) -> c_int;
    type Destroy = unsafe extern "C" fn(*mut c_void) -> c_int;
    let (Some(create), Some(play), Some(destroy)) = (lib.get::<Create>(c"ca_context_create"), lib.get::<Play>(c"ca_context_play"), lib.get::<Destroy>(c"ca_context_destroy")) else { return false };
    let mut context = std::ptr::null_mut();
    if create(&mut context) != 0 || context.is_null() {
        return false;
    }
    let end = std::ptr::null::<c_char>();
    let code = play(context, 1, c"event.id".as_ptr(), EVENT.as_ptr(), c"event.description".as_ptr(), c"Plugin alert".as_ptr(), end);
    // It plays on its own, for as long as the context is there
    if code == 0 {
        std::thread::sleep(Duration::from_secs(3));
    }
    destroy(context);
    // (-16: the user turned these sounds off)
    code == 0 || code == -16
}

/// The sound theme every desktop has
fn themed() -> Option<PathBuf> {
    ["/usr/share/sounds/freedesktop/stereo/message-new-instant.oga", "/usr/share/sounds/freedesktop/stereo/message.oga"].into_iter().map(PathBuf::from).find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    /// Plays through the PulseAudio at PULSE_SERVER: a private one with nothing connected to it
    #[test]
    #[ignore = "set PULSE_SERVER to a PulseAudio made for this, and EVI_WAV to a sound"]
    fn plays_through_pulse() {
        let wav = std::fs::read(std::env::var("EVI_WAV").unwrap()).unwrap();
        super::simple(&wav[44..], wav[22], u32::from_le_bytes(wav[24..28].try_into().unwrap())).unwrap();
    }
}
