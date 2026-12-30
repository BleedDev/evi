//! Plugins' own sounds, from the files they keep (`Notice::PlayFile`): MP3, or WAV with 16-bit PCM

use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Discord plays its message sounds at most once a second
const APART: Duration = Duration::from_secs(1);
const MOST: u64 = 1 << 20;
const LONGEST: Duration = Duration::from_secs(5);

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug, PartialEq)]
struct Pcm<'a> {
    channels: u8,
    rate: u32,
    samples: &'a [u8],
}

#[derive(Debug, PartialEq)]
enum Sound<'a> {
    Mp3,
    Wav(Pcm<'a>),
}

/// What a file is by its bytes, whatever its name says
fn sound(b: &[u8]) -> Option<Sound<'_>> {
    if b.len() as u64 > MOST {
        return None;
    }
    if is_mp3(b) { Some(Sound::Mp3) } else { pcm(b).map(Sound::Wav) }
}

pub(crate) fn is_mp3(b: &[u8]) -> bool {
    b.len() >= 512 && (b.starts_with(b"ID3") || (b[0] == 0xff && b[1] & 0xe0 == 0xe0 && b[1] & 0x06 == 0x02))
}

fn pcm(b: &[u8]) -> Option<Pcm<'_>> {
    if !b.starts_with(b"RIFF") || b.get(8..12)? != b"WAVE" {
        return None;
    }
    let word = |b: &[u8], i: usize| Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?));
    let dword = |b: &[u8], i: usize| Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?));
    let mut format = None;
    let mut rest = &b[12..];
    loop {
        let (id, size) = (rest.get(..4)?, dword(rest, 4)? as usize);
        let body = &rest[8..];
        if id == b"data" {
            let (channels, rate) = format?;
            // (a program that wrote it as it went leaves a size past the end)
            let samples = &body[..size.min(body.len()) / (2 * channels as usize) * (2 * channels as usize)];
            return (!samples.is_empty()).then_some(Pcm { channels, rate, samples });
        }
        if id == b"fmt " {
            let (kind, channels, rate, bits) = (word(body, 0)?, word(body, 2)?, dword(body, 4)?, word(body, 14)?);
            if kind != 1 || bits != 16 || !(1..=2).contains(&channels) || !(8_000..=48_000).contains(&rate) {
                return None;
            }
            format = Some((channels as u8, rate));
        }
        rest = body.get(size + size % 2..)?;
    }
}

#[cfg(windows)]
fn play(_file: &Path, bytes: &[u8], sound: Sound, volume: u8) -> Result<(), String> {
    let kind = if sound == Sound::Mp3 { "audio/mpeg" } else { "audio/wav" };
    match crate::sounds::play_through(bytes, kind, volume, LONGEST) {
        Ok(true) => Ok(()),
        Ok(false) => Err(format!("it didn't play to its end within {} seconds", LONGEST.as_secs())),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(target_os = "macos")]
fn play(file: &Path, _bytes: &[u8], _sound: Sound, volume: u8) -> Result<(), String> {
    crate::sys::play_file(file, volume, LONGEST)
}

#[cfg(target_os = "linux")]
fn play(_file: &Path, bytes: &[u8], sound: Sound, volume: u8) -> Result<(), String> {
    let (samples, channels, rate) = heard(bytes, sound, volume)?;
    crate::sys::play_samples(&samples, channels, rate)
}

/// The samples as they're played: at its volume, and no longer than a sound may be. Players on Linux
/// only read MP3 since libsndfile 1.1, so Evi decodes it.
#[cfg(target_os = "linux")]
fn heard(bytes: &[u8], sound: Sound, volume: u8) -> Result<(Vec<i16>, u8, u32), String> {
    let most = |channels: u8, rate: u32| LONGEST.as_secs() as usize * rate as usize * channels as usize;
    let (mut samples, channels, rate) = match sound {
        Sound::Wav(p) => (p.samples.chunks_exact(2).take(most(p.channels, p.rate)).map(|s| i16::from_le_bytes([s[0], s[1]])).collect(), p.channels, p.rate),
        Sound::Mp3 => {
            let mut reader = nanomp3::SliceReader::<i16>::new(bytes);
            let channels = match reader.channels().ok_or("it has no sound in it")? {
                nanomp3::Channels::Mono => 1,
                _ => 2,
            };
            let rate = reader.sample_rate();
            let mut samples = vec![0; most(channels, rate)];
            let n = reader.read(&mut samples).map_err(|e| format!("{e:?}"))?;
            samples.truncate(n);
            (samples, channels, rate)
        }
    };
    if samples.is_empty() {
        return Err("it has no sound in it".into());
    }
    for s in &mut samples {
        *s = (i32::from(*s) * i32::from(volume.min(100)) / 100) as i16;
    }
    Ok((samples, channels, rate))
}

fn due(last: &mut Option<Instant>, now: Instant) -> bool {
    let due = last.is_none_or(|at| now.duration_since(at) >= APART);
    if due {
        *last = Some(now);
    }
    due
}

/// Shared by every plugin's sounds, Discord's and their own
pub(crate) fn may_play() -> bool {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    !cfg!(test) && due(&mut LAST.lock().unwrap_or_else(|e| e.into_inner()), Instant::now())
}

/// False when the plugin doesn't keep it or it's too big, and within a second of the last
pub(crate) fn play_file(id: &str, name: &str, volume: &str) -> bool {
    let Ok(volume) = volume.parse::<u8>() else { return false };
    let Some(path) = crate::media::path(id, name).filter(|p| p.metadata().is_ok_and(|m| m.len() <= MOST)) else { return false };
    if !may_play() {
        return false;
    }
    if volume == 0 {
        return true;
    }
    let (id, name) = (id.to_string(), name.to_string());
    std::thread::Builder::new()
        .name("Evi sound".into())
        .spawn(move || {
            let played = std::fs::read(&path).map_err(|e| e.to_string()).and_then(|bytes| {
                let sound = sound(&bytes).ok_or("it isn't an MP3 or a WAV with 16-bit PCM")?;
                play(&path, &bytes, sound, volume)
            });
            if let Err(why) = played {
                crate::log(&format!("{id}: its sound {name:?}: {why}"));
            }
        })
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 8 kHz mono, every sample the same
    fn wav(ms: u32, sample: i16) -> Vec<u8> {
        let size = ms * 16;
        let mut b = b"RIFF".to_vec();
        b.extend((36 + size).to_le_bytes());
        b.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data");
        b.extend(size.to_le_bytes());
        b.extend(sample.to_le_bytes().repeat(ms as usize * 8));
        b
    }

    /// Silence: whole frames of 128 kbit/s, 44.1 kHz, mono
    fn mp3(frames: usize) -> Vec<u8> {
        let mut frame = vec![0; 417];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0xc4]);
        frame.repeat(frames)
    }

    #[test]
    fn told_by_its_bytes() {
        assert_eq!(sound(&mp3(3)), Some(Sound::Mp3));
        assert_eq!(sound(&[&b"ID3\x03"[..], &[0; 600]].concat()), Some(Sound::Mp3));
        assert!(matches!(sound(&wav(100, 0)), Some(Sound::Wav(Pcm { channels: 1, rate: 8_000, samples })) if samples.len() == 1_600));
        assert_eq!(sound(&wav(70_000, 0)), None, "past 1 MB");
        for not in [&b""[..], b"RIFF", b"RIFF\0\0\0\0WAVE", b"RIFF\0\0\0\0WAVEdata\x02\0\0\0\0\0", b"<html>", &[0; 600]] {
            assert_eq!(sound(not), None, "{not:?}");
        }
        let whole = wav(1, 0);
        (0..=44).for_each(|n| assert_eq!(sound(&whole[..n]), None, "cut at {n}"));
        for (at, value, what) in [(20, 3, "floats"), (22, 6, "six channels"), (34, 24, "24 bit")] {
            let mut other = whole.clone();
            other[at] = value;
            assert_eq!(sound(&other), None, "{what}");
        }
    }

    #[test]
    fn a_wav_with_more_in_it() {
        let plain = wav(10, 7);
        let noted = [&plain[..36], b"LIST\x03\0\0\0abc\0", &plain[36..]].concat();
        assert_eq!(sound(&noted), sound(&plain));
        let mut streamed = plain.clone();
        streamed[40..44].fill(0xff);
        assert_eq!(sound(&streamed), sound(&plain));
        let huge = [&plain[..36], b"LIST\xff\xff\xff\xff"].concat();
        assert_eq!(sound(&huge), None);
    }

    #[test]
    fn one_a_second() {
        let (mut last, now) = (None, Instant::now());
        assert!(due(&mut last, now) && !due(&mut last, now + Duration::from_millis(999)) && due(&mut last, now + APART));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn as_loud_and_as_long_as_it_may_be() {
        let of = |b: &[u8], volume| heard(b, sound(b).unwrap(), volume).unwrap();
        assert_eq!(of(&wav(1, -1_000), 50), (vec![-500; 8], 1, 8_000));
        assert_eq!(of(&wav(1, i16::MIN), 100).0, [i16::MIN; 8]);
        assert_eq!(of(&wav(9_000, 1), 100).0.len(), 5 * 8_000);
        let (samples, channels, rate) = of(&mp3(20), 100);
        assert!((channels, rate) == (1, 44_100) && (10_000..=20 * 1_152).contains(&samples.len()) && samples.iter().all(|s| *s == 0), "{}", samples.len());
        assert_eq!(of(&mp3(400), 100).0.len(), 5 * 44_100);
        let not = [&b"ID3\x03"[..], &[0; 600]].concat();
        assert!(heard(&not, Sound::Mp3, 100).is_err());
    }

    /// Needs something to play on. EVI_SOUND: a sound of your own to play as well, at EVI_VOLUME
    #[test]
    #[ignore]
    fn plays() {
        let dir = std::env::temp_dir();
        let own = std::env::var("EVI_SOUND").ok().map(|p| std::fs::read(p).unwrap());
        let volume = std::env::var("EVI_VOLUME").map_or(1, |v| v.parse().unwrap());
        for (n, bytes) in [wav(300, 0), mp3(20)].into_iter().chain(own).enumerate() {
            let file = dir.join(format!("evi-sound-test-{}-{n}", std::process::id()));
            std::fs::write(&file, &bytes).unwrap();
            let start = Instant::now();
            let played = play(&file, &bytes, sound(&bytes).unwrap(), volume);
            let _ = std::fs::remove_file(&file);
            println!("{n}: {} bytes, {:?}", bytes.len(), start.elapsed());
            played.unwrap();
        }
    }
}
