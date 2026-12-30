//! Discord's own sounds, by name and at a volume (`Notice::Play`). Phoenix carries them inside its
//! exe (rust-embed): a table of `[name ptr, len][data ptr, len]`, the names "sounds/<name>.mp3".
//! Windows' media player plays them, on a thread of their own.

use std::sync::mpsc;
use std::time::Duration;

use windows::core::HSTRING;
use windows::Foundation::TypedEventHandler;
use windows::Media::Core::MediaSource;
use windows::Media::Playback::{MediaPlayer, MediaPlayerAudioCategory};
use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};

use crate::own_sounds::{is_mp3, may_play};
use crate::scan::Image;

const SIZES: std::ops::RangeInclusive<usize> = 512..=2 << 20;
/// Longer than any of these is
const LONGEST: Duration = Duration::from_secs(20);

/// Phoenix has no "mention1"; "mention2" is the nearest
fn known_as(name: &str) -> &str {
    if name == "mention1" { "mention2" } else { name }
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

/// True once it played to its end, false when it failed or was cut off; `Err` when Windows can't
pub(crate) fn play_through(sound: &[u8], kind: &str, volume: u8, longest: Duration) -> windows::core::Result<bool> {
    crate::notices::system::keep_apartment();
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&stream)?;
    writer.WriteBytes(sound)?;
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
    player.SetSource(&MediaSource::CreateFromStream(&stream, &HSTRING::from(kind))?)?;
    player.Play()?;
    let played = ends.recv_timeout(longest).unwrap_or(false);
    player.Close()?;
    Ok(played)
}

/// False within a second of the last. A name this Phoenix doesn't have plays nothing.
pub(crate) fn play(id: &str, name: &str, volume: &str) -> bool {
    let Ok(volume) = volume.parse::<u8>() else { return false };
    if name.is_empty() || !may_play() {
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
            let why = match found.map(|mp3| play_through(mp3, "audio/mpeg", volume, LONGEST)) {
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

    /// EVI_PHOENIX_EXE=<a kept Discord.exe>: each sound found in it, and played through without volume
    #[test]
    #[ignore]
    fn phoenixs_sounds_play() {
        use windows::Win32::System::LibraryLoader::{LoadLibraryExW, DONT_RESOLVE_DLL_REFERENCES};
        let exe = std::env::var("EVI_PHOENIX_EXE").unwrap();
        let img = unsafe { Image::at(LoadLibraryExW(&HSTRING::from(exe), None, DONT_RESOLVE_DLL_REFERENCES).unwrap().0 as usize) }.unwrap();
        for name in ["message1", "message2", "message3", "mention1", "user_join", "stream_started", "success"] {
            let mp3 = find(&img, name).unwrap();
            let start = std::time::Instant::now();
            assert!(play_through(mp3, "audio/mpeg", 0, LONGEST).unwrap(), "{name}");
            println!("{name}: {} bytes, {:?}", mp3.len(), start.elapsed());
        }
        assert!(find(&img, "no_such_sound").is_none() && find(&img, "../x").is_none());
    }
}
