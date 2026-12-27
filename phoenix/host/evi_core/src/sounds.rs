//! Discord's own sounds, by name and at a volume (`Notice::Play`). Phoenix carries them inside its
//! exe (rust-embed): a table of `[name ptr, len][data ptr, len]`, the names "sounds/<name>.mp3".
//! Windows' media player plays them, on a thread of their own.

use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

use windows::core::HSTRING;
use windows::Foundation::TypedEventHandler;
use windows::Media::Core::MediaSource;
use windows::Media::Playback::{MediaPlayer, MediaPlayerAudioCategory};
use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};

use crate::scan::Image;

const SIZES: std::ops::RangeInclusive<usize> = 512..=2 << 20;
/// Discord plays its message sounds at most once a second
const APART: Duration = Duration::from_secs(1);
/// Longer than any of these is
const LONGEST: Duration = Duration::from_secs(20);

/// Phoenix has no "mention1"; "mention2" is the nearest
fn known_as(name: &str) -> &str {
    if name == "mention1" { "mention2" } else { name }
}

fn is_mp3(b: &[u8]) -> bool {
    SIZES.contains(&b.len()) && (b.starts_with(b"ID3") || (b[0] == 0xff && b[1] & 0xe0 == 0xe0 && b[1] & 0x06 == 0x02))
}

pub(crate) fn find(img: &Image, name: &str) -> Option<&'static [u8]> {
    let shaped = (1..=40).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    let path = format!("sounds/{}.mp3", known_as(name));
    let at = img.find_rdata(path.as_bytes()).filter(|_| shaped)?;
    img.find_qwords(at as u64).into_iter().find_map(|entry| {
        if img.rdata_left(entry) < 32 {
            return None;
        }
        let [_, len, data, size] = unsafe { std::ptr::read_unaligned(entry as *const [usize; 4]) };
        if len != path.len() || !SIZES.contains(&size) || img.rdata_left(data) < size {
            return None;
        }
        Some(unsafe { std::slice::from_raw_parts(data as *const u8, size) }).filter(|b| is_mp3(b))
    })
}

/// For the build check: the ones the Friend Online Alerts plugin offers
pub(crate) fn check(img: &Image) -> Result<(), String> {
    let missing: Vec<&str> = ["message1", "message2", "message3", "mention1", "user_join", "stream_started", "success"].into_iter().filter(|n| find(img, n).is_none()).collect();
    if missing.is_empty() { Ok(()) } else { Err(format!("Phoenix's sounds {} weren't found", missing.join(", "))) }
}

/// Plays to the end; `Err` when Windows can't
fn play_through(mp3: &[u8], volume: u8) -> windows::core::Result<bool> {
    crate::notices::system::keep_apartment();
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&stream)?;
    writer.WriteBytes(mp3)?;
    writer.StoreAsync()?.get()?;
    writer.DetachStream()?;
    stream.Seek(0)?;
    let player = MediaPlayer::new()?;
    // No entry in Windows' media controls, and the media keys stay with your music
    player.CommandManager()?.SetIsEnabled(false)?;
    player.SetAudioCategory(MediaPlayerAudioCategory::SoundEffects)?;
    player.SetVolume(f64::from(volume.min(100)) / 100.0)?;
    let (over, ends) = mpsc::channel();
    let failed = over.clone();
    player.MediaEnded(&TypedEventHandler::new(move |_, _| {
        let _ = over.send(true);
        Ok(())
    }))?;
    player.MediaFailed(&TypedEventHandler::new(move |_, _| {
        let _ = failed.send(false);
        Ok(())
    }))?;
    player.SetSource(&MediaSource::CreateFromStream(&stream, &HSTRING::from("audio/mpeg"))?)?;
    player.Play()?;
    let played = ends.recv_timeout(LONGEST).unwrap_or(false);
    player.Close()?;
    Ok(played)
}

fn due(last: &mut Option<Instant>, now: Instant) -> bool {
    let due = last.is_none_or(|at| now.duration_since(at) >= APART);
    if due {
        *last = Some(now);
    }
    due
}

/// False within a second of the last. A name this Phoenix doesn't have plays nothing.
pub(crate) fn play(id: &str, name: &str, volume: &str) -> bool {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let Ok(volume) = volume.parse::<u8>() else { return false };
    if cfg!(test) || name.is_empty() || !due(&mut LAST.lock().unwrap_or_else(|e| e.into_inner()), Instant::now()) {
        return false;
    }
    if volume == 0 {
        return true;
    }
    let (id, name) = (id.to_string(), name.to_string());
    std::thread::Builder::new()
        .name("Evi sound".into())
        .spawn(move || {
            let found = unsafe { Image::current() }.ok().and_then(|img| find(&img, &name));
            let why = match found.map(|mp3| play_through(mp3, volume)) {
                Some(Ok(true)) => return,
                Some(Ok(false)) => "it didn't play to its end".into(),
                Some(Err(e)) => e.to_string(),
                None => "this Phoenix doesn't have it".into(),
            };
            crate::log(&format!("{id}: no sound {name:?}: {why}"));
        })
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_mp3_of_a_sane_size() {
        let of = |head: &[u8], n: usize| [head, &vec![0; n]].concat();
        assert!(is_mp3(&of(b"ID3\x03", 600)) && is_mp3(&of(&[0xff, 0xfb], 600)));
        assert!(!is_mp3(&of(b"ID3", 20)) && !is_mp3(&of(b"RIFF", 600)) && !is_mp3(&of(b"ID3", 3 << 20)));
    }

    #[test]
    fn one_a_second() {
        let (mut last, now) = (None, Instant::now());
        assert!(due(&mut last, now) && !due(&mut last, now + Duration::from_millis(999)) && due(&mut last, now + APART));
    }

    /// EVI_PHOENIX_EXE=<a kept Discord.exe>: each sound found in it, and played through without volume
    #[test]
    #[ignore]
    fn phoenixs_sounds_play() {
        use windows::Win32::System::LibraryLoader::{LoadLibraryExW, DONT_RESOLVE_DLL_REFERENCES};
        let exe = std::env::var("EVI_PHOENIX_EXE").unwrap();
        let img = unsafe { Image::at(LoadLibraryExW(&HSTRING::from(exe), None, DONT_RESOLVE_DLL_REFERENCES).unwrap().0 as usize) }.unwrap();
        for name in ["message1", "message2", "message3", "mention1", "user_join", "stream_started", "success"] {
            let mp3 = find(&img, name).unwrap();
            let start = Instant::now();
            assert!(play_through(mp3, 0).unwrap(), "{name}");
            println!("{name}: {} bytes, {:?}", mp3.len(), start.elapsed());
        }
        assert!(find(&img, "no_such_sound").is_none() && find(&img, "../x").is_none());
    }
}
