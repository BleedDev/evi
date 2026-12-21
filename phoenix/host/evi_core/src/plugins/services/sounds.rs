//! Host-selected PCM for a plugin's own alert is separate from the native
//! message ping. Phoenix only receives built-in tone choices and attenuation.
//! Never accept a file path, alias or audio bytes from a DLL.
use super::*;
use evi_plugin::extensions::{MessageTone, SoundMode};
use std::{
    io::Read,
    sync::atomic::{AtomicBool, Ordering},
};
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

pub(super) const ALERT: &str = "plugin-alert";
pub(super) fn supported(name: &str) -> bool {
    name == ALERT
} // file imports only
const MESSAGE: &str = "message1";
pub(super) fn names() -> Vec<&'static str> {
    let mut names = vec![ALERT];
    if crate::native_ui::notifications::available() {
        names.push(MESSAGE);
    }
    names
}
pub(super) fn accepts(name: &str, mode: &SoundMode) -> bool {
    match name {
        ALERT => matches!(mode, SoundMode::Mute | SoundMode::Imported),
        MESSAGE => crate::native_ui::notifications::available() && matches!(mode, SoundMode::Mute | SoundMode::Notification { .. }),
        _ => false,
    }
}

/// No calls into plugins or audio playback here. If multiple plugins have
/// preferences, use the quietest level and the last explicit tone.
pub(crate) fn notification() -> Option<(MessageTone, u8)> {
    let account = crate::discord::confirmed()?;
    let revision = crate::discord::revision();
    let loaded = LOADED.try_read().ok()?;
    let (mut choice, mut level) = (MessageTone::Current, 100);
    for l in loaded.iter() {
        let s = l.ctx.people.try_lock().ok()?;
        if !s.current() || s.current_user != Some(account) {
            continue;
        }
        for (_, _, r) in s.registry.entries() {
            let Resource::Sound { name, mode } = r else {
                continue;
            };
            if name != MESSAGE {
                continue;
            }
            match mode {
                SoundMode::Mute => level = 0,
                SoundMode::Notification { tone, volume } => {
                    level = level.min(*volume);
                    if *tone != MessageTone::Current {
                        choice = *tone;
                    }
                }
                SoundMode::Imported => {}
            }
        }
    }
    (revision == crate::discord::revision() && (choice != MessageTone::Current || level < 100)).then_some((choice, level))
}
const MAX_BYTES: usize = 44 + 2 * 48_000 * 4;
static PICKING: AtomicBool = AtomicBool::new(false);
struct Permit;
impl Drop for Permit {
    fn drop(&mut self) {
        PICKING.store(false, Ordering::Release);
    }
}

/// Canonical RIFF PCM only, mono/stereo, 16 bits, no extra chunks. Check every
/// length before passing memory to PlaySound, whose API has no size argument.
fn pcm(wav: &[u8]) -> bool {
    if !(46..=MAX_BYTES).contains(&wav.len()) || &wav[..4] != b"RIFF" || &wav[8..16] != b"WAVEfmt " || &wav[36..40] != b"data" {
        return false;
    }
    let word = |i: usize| u16::from_le_bytes(wav[i..i + 2].try_into().unwrap()) as usize;
    let dword = |i: usize| u32::from_le_bytes(wav[i..i + 4].try_into().unwrap()) as usize;
    let (channels, rate, size) = (word(22), dword(24), wav.len() - 44);
    dword(4) == wav.len() - 8
        && dword(16) == 16
        && word(20) == 1
        && (1..=2).contains(&channels)
        && (8000..=48000).contains(&rate)
        && dword(28) == rate * channels * 2
        && word(32) == channels * 2
        && word(34) == 16
        && dword(40) == size
        && size.is_multiple_of(2 * channels)
        && size <= rate * channels * 4
}

fn choose(owner: isize) -> Result<Vec<u8>, Error> {
    use windows::core::w;
    use windows::Win32::{
        Foundation::HWND,
        System::Com::*,
        UI::Shell::{
            Common::COMDLG_FILTERSPEC, FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, SIGDN_FILESYSPATH,
        },
    };
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() }
        }
    }
    let failed = |_: windows::core::Error| Error::Refused;
    let path = unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().map_err(failed)?;
        let _apartment = Apartment;
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).map_err(failed)?;
        dialog.SetTitle(w!("Choose a short alert sound for this session")).map_err(failed)?;
        dialog
            .SetFileTypes(&[COMDLG_FILTERSPEC {
                pszName: w!("16-bit PCM WAV"),
                pszSpec: w!("*.wav"),
            }])
            .map_err(failed)?;
        dialog
            .SetOptions(dialog.GetOptions().map_err(failed)? | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM)
            .map_err(failed)?;
        let _held = crate::uia::Dialog::open();
        dialog.Show(HWND(owner as _)).map_err(failed)?;
        let name = dialog
            .GetResult()
            .map_err(failed)?
            .GetDisplayName(SIGDN_FILESYSPATH)
            .map_err(failed)?;
        let path = name.to_string();
        CoTaskMemFree(Some(name.0.cast()));
        path.map_err(|_| Error::Refused)?
    };
    let path = Path::new(&path);
    if !path.is_absolute()
        || path.as_os_str().to_string_lossy().starts_with("\\\\")
        || !path.extension().is_some_and(|s| s.eq_ignore_ascii_case("wav"))
    {
        return Err(Error::Refused);
    }
    let mut bytes = vec![];
    std::fs::File::open(path)
        .map_err(|_| Error::Refused)?
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Refused)?;
    if !pcm(&bytes) {
        return Err(Error::Invalid("Choose a standard 16-bit PCM WAV up to two seconds.".into()));
    }
    Ok(bytes)
}

pub(super) fn import(ctx: &Arc<HostCtx>, tag: u32, token: u64, ticket: Ticket) -> Result<(), Error> {
    let owner = crate::uia::MAIN.lock().map_err(|_| Error::Refused)?.ok_or(Error::Refused)?;
    if owner == 0 || unsafe { GetForegroundWindow() }.0 as isize != owner || PICKING.swap(true, Ordering::AcqRel) {
        return Err(Error::Refused);
    }
    let permit = Permit;
    let ctx = ctx.clone();
    {
        let mut state = ctx.people.lock().map_err(|_| Error::Refused)?;
        if !state.current() || ticket.0 != state.scope {
            return Err(Error::Refused);
        }
        state.sound_picker = Some(token);
    }
    let worker_owner = ctx.clone();
    std::thread::Builder::new()
        .name("Evi alert sound".into())
        .spawn(move || {
            let _permit = permit;
            let result = choose(owner);
            {
                let Ok(mut state) = ctx.people.lock() else {
                    return;
                };
                if state.sound_picker != Some(token) || !state.current() || ticket.0 != state.scope {
                    return;
                }
                state.sound_picker = None;
                if let Ok(bytes) = &result {
                    state.sound = Some(Arc::new(bytes.clone()));
                }
            }
            complete(&ctx, ticket, tag, result.map(|_| Value::Null));
        })
        .map_err(|_| {
            if let Ok(mut s) = worker_owner.people.lock() {
                s.sound_picker.take_if(|id| *id == token);
            }
            Error::Refused
        })?;
    Ok(())
}

pub(crate) fn play(id: &str) -> bool {
    use windows::{
        core::{w, PCWSTR},
        Win32::Media::Audio::*,
    };
    let samples = {
        let Ok(plugins) = LOADED.try_read() else {
            return false;
        };
        let Some(plugin) = plugins.iter().find(|p| p.id == id) else {
            return false;
        };
        let Ok(state) = plugin.ctx.people.try_lock() else {
            return false;
        };
        if !state.current() {
            return false;
        }
        let mut audio = None;
        for (_, _, resource) in state.registry.entries() {
            if let Resource::Sound { name, mode } = resource {
                if name != ALERT {
                    continue;
                }
                if *mode == SoundMode::Mute {
                    return false;
                }
                audio = state.sound.clone();
            }
        }
        audio
    };
    if let Some(wav) = samples {
        // Synchronous on a worker so the validated allocation outlives playback.
        std::thread::Builder::new()
            .name("Evi chime".into())
            .spawn(move || unsafe {
                let _ = PlaySoundW(
                    PCWSTR(wav.as_ptr().cast()),
                    None,
                    SND_MEMORY | SND_NODEFAULT | SND_NOSTOP | SND_SYNC,
                );
            })
            .is_ok()
    } else {
        unsafe { PlaySoundW(w!("SystemNotification"), None, SND_ALIAS | SND_NODEFAULT | SND_ASYNC | SND_NOSTOP).as_bool() }
    }
}

#[test]
fn strictly_bounded_audio_without_playback() {
    let mut bytes = b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\0\0".to_vec();
    assert!(pcm(&bytes));
    for i in [0, 4, 8, 12, 16, 20, 22, 24, 28, 32, 34, 36, 40] {
        bytes[i] ^= 0xff;
        assert!(!pcm(&bytes));
        bytes[i] ^= 0xff;
    }
    assert!(!pcm(&bytes[..43]));
    bytes.resize(44 + 32002, 0);
    bytes[4..8].copy_from_slice(&32038u32.to_le_bytes());
    bytes[40..44].copy_from_slice(&32002u32.to_le_bytes());
    assert!(!pcm(&bytes));
}
