//! Windows (see mod.rs).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use evi_plugin::extensions::Error;

use super::Usage;

/// Whether Evi can draw in Phoenix's window and hear its keys. Where it can't,
/// plugins are told so when they ask (plugins/services.rs, host.rs)
pub(crate) const IN_WINDOW: bool = true;

/// The variable `evi_dir` is under
#[cfg(test)]
pub(crate) const EVI_DIR_VAR: &str = "APPDATA";
/// The variable `evi_local` is under
#[cfg(test)]
pub(crate) const EVI_LOCAL_VAR: &str = "LOCALAPPDATA";

/// Evi's data folder: settings, plugins, themes
pub(crate) fn evi_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("Evi")
}

/// Where Evi for Phoenix is installed, and what it keeps about this PC
pub(crate) fn evi_local() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"Evi\phoenix"))
}

/// Where Evi's log goes
pub(crate) fn log_dir() -> PathBuf {
    std::env::temp_dir()
}

/// The user's folder
pub(crate) fn home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").map(PathBuf::from)
}

/// A plugin's DLL, loaded
pub(crate) type Library = windows::Win32::Foundation::HMODULE;
/// What plugins' files end in
pub(crate) const LIBRARY: &str = "dll";
/// This system, as evi.rest names it and as people do
pub(crate) const STORE_TARGET: &str = "windows-x64";
pub(crate) const NAME: &str = "Windows";
/// The store's name for a plugin's file here
pub(crate) const STORE_FILE: &str = "phoenix.dll";

pub(crate) unsafe fn load_library(path: &Path) -> Result<Library, String> {
    use windows::{core::HSTRING, Win32::System::LibraryLoader::LoadLibraryW};
    LoadLibraryW(&HSTRING::from(path.as_os_str())).map_err(|e| e.to_string())
}

/// What the library exports as `name`
pub(crate) unsafe fn symbol(library: Library, name: &std::ffi::CStr) -> Option<*const std::ffi::c_void> {
    use windows::{core::PCSTR, Win32::System::LibraryLoader::GetProcAddress};
    GetProcAddress(library, PCSTR(name.as_ptr().cast())).map(|f| f as *const std::ffi::c_void)
}

pub(crate) unsafe fn free_library(library: Library) {
    let _ = windows::Win32::Foundation::FreeLibrary(library);
}

/// Evi's own file (the DLL Phoenix loaded)
pub(crate) unsafe fn own_path() -> Option<std::path::PathBuf> {
    use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT};
    let mut h = windows::Win32::Foundation::HMODULE::default();
    GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, windows::core::PCWSTR(own_path as *const u16), &mut h).ok()?;
    let mut buf = vec![0u16; 1024];
    let n = GetModuleFileNameW(h, &mut buf) as usize;
    (n > 0).then(|| std::path::PathBuf::from(String::from_utf16_lossy(&buf[..n])))
}

/// The end of a log file that others read and write too, but can't rename away meanwhile
pub(crate) fn open_shared(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    // FILE_SHARE_READ | FILE_SHARE_WRITE: others read it and write to it, but don't rename it away
    std::fs::OpenOptions::new().create(true).append(true).share_mode(3).open(path)
}

/// Opens a file, a folder or a link as if it was double-clicked
pub(crate) fn open(p: &Path) -> bool {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    unsafe {
        ShellExecuteW(None, &HSTRING::from("open"), &HSTRING::from(p.as_os_str()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL).0 as isize > 32
    }
}

#[repr(C)]
struct Blob {
    len: u32,
    data: *mut u8,
}

#[link(name = "crypt32")]
extern "system" {
    fn CryptProtectData(input: *const Blob, desc: *const u16, entropy: *const Blob, reserved: *const u8, prompt: *const u8, flags: u32, out: *mut Blob) -> i32;
    fn CryptUnprotectData(input: *const Blob, desc: *mut *mut u16, entropy: *const Blob, reserved: *const u8, prompt: *const u8, flags: u32, out: *mut Blob) -> i32;
}
#[link(name = "kernel32")]
extern "system" {
    fn LocalFree(mem: *mut u8) -> *mut u8;
}

/// No UI, ever (a prompt would block whichever thread asked)
const UI_FORBIDDEN: u32 = 0x1;
/// Mixed in, so a blob some other program protected for this user doesn't decrypt as Evi's
const ENTROPY: &[u8] = b"Evi for Phoenix plugin setting";

fn run(f: unsafe extern "system" fn(*const Blob, *const Blob, *mut Blob) -> i32, data: &[u8]) -> Option<Vec<u8>> {
    let input = Blob { len: data.len() as u32, data: data.as_ptr() as *mut u8 };
    let entropy = Blob { len: ENTROPY.len() as u32, data: ENTROPY.as_ptr() as *mut u8 };
    let mut out = Blob { len: 0, data: std::ptr::null_mut() };
    unsafe {
        if f(&input, &entropy, &mut out) == 0 || out.data.is_null() {
            return None;
        }
        let v = std::slice::from_raw_parts(out.data, out.len as usize).to_vec();
        // Wiped before it's freed: it may be the secret itself
        std::ptr::write_bytes(out.data, 0, out.len as usize);
        LocalFree(out.data);
        Some(v)
    }
}

unsafe extern "system" fn protect_raw(i: *const Blob, e: *const Blob, o: *mut Blob) -> i32 {
    CryptProtectData(i, std::ptr::null(), e, std::ptr::null(), std::ptr::null(), UI_FORBIDDEN, o)
}
unsafe extern "system" fn unprotect_raw(i: *const Blob, e: *const Blob, o: *mut Blob) -> i32 {
    CryptUnprotectData(i, std::ptr::null_mut(), e, std::ptr::null(), std::ptr::null(), UI_FORBIDDEN, o)
}

/// Encrypts `plain` for the signed-in Windows user
pub(crate) fn protect(plain: &[u8]) -> Option<Vec<u8>> {
    run(protect_raw, plain)
}

pub(crate) fn unprotect(sealed: &[u8]) -> Option<Vec<u8>> {
    run(unprotect_raw, sealed)
}

/// The longest between a double click's two presses
pub(crate) fn double_click_time() -> std::time::Duration {
    std::time::Duration::from_millis(unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() }.into())
}

pub(crate) fn thread_id() -> u32 {
    unsafe { windows::Win32::System::Threading::GetCurrentThreadId() }
}

pub(crate) fn usage() -> Option<Usage> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentThread, GetSystemTimes, GetThreadTimes};
    let n = |f: FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
    let [mut idle, mut kernel, mut user, mut made, mut gone, mut own_kernel, mut own_user] = [FILETIME::default(); 7];
    unsafe {
        GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).ok()?;
        GetThreadTimes(GetCurrentThread(), &mut made, &mut gone, &mut own_kernel, &mut own_user).ok()?;
    }
    // Windows counts idle time as kernel time too
    Some(Usage { idle: n(idle), all: n(kernel) + n(user), thread: n(own_kernel) + n(own_user) })
}

fn minutes(t: windows::Win32::Foundation::SYSTEMTIME) -> i32 {
    t.wHour as i32 * 60 + t.wMinute as i32
}

/// The time of day here, in minutes
pub(crate) fn local_minutes() -> i32 {
    minutes(unsafe { windows::Win32::System::SystemInformation::GetLocalTime() })
}

/// How many minutes the time here is ahead of UTC
pub(crate) fn utc_offset() -> i32 {
    use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
    let d = unsafe { minutes(GetLocalTime()) - minutes(GetSystemTime()) };
    // Within a day either way (only clock times are shown, so ±24 h is the same)
    if d > 14 * 60 {
        d - 1440
    } else if d < -14 * 60 {
        d + 1440
    } else {
        d
    }
}

/// The same at `ms` (since 1970), which can be on the other side of a clock change
pub(crate) fn offset_at(ms: u64) -> Option<i64> {
    use windows::Win32::{Foundation::{FILETIME, SYSTEMTIME}, System::Time::*};
    let ticks = ms.checked_add(11_644_473_600_000)?.checked_mul(10_000)?;
    let mut file = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        FileTimeToSystemTime(&file, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTimeEx(None, &utc, &mut local).ok()?;
        SystemTimeToFileTime(&local, &mut file).ok()?;
    }
    let here = ((file.dwHighDateTime as i64) << 32) | file.dwLowDateTime as i64;
    Some(here.checked_sub(i64::try_from(ticks).ok()?)? / 600_000_000)
}

/// Where the data of the Phoenix that's running can be. For `%LOCALAPPDATA%\Discord\phoenix-<version>`
/// it's either `%LOCALAPPDATA%\Discord\phoenix` or `%LOCALAPPDATA%\Discord-PhoenixData`: Phoenix has
/// used both, and moves it on its own.
pub(crate) fn phoenix_data() -> Option<[PathBuf; 2]> {
    let exe = std::env::current_exe().ok()?;
    data_dirs(exe.parent()?.parent()?)
}

/// Where the data of the Phoenix in `install` can be
pub(crate) fn data_dirs(install: &Path) -> Option<[PathBuf; 2]> {
    let name = install.file_name()?.to_str()?;
    Some([install.join("phoenix"), install.with_file_name(format!("{name}-PhoenixData"))])
}

/// More places Phoenix's settings can be in: older builds kept them in `Discord\phoenix`
pub(crate) fn settings_folders() -> Vec<PathBuf> {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default());
    vec![local.join("Discord-PhoenixData"), local.join(r"Discord\phoenix")]
}

/// Phoenix's crash reporter's note of who's signed in (discord.rs)
pub(crate) fn crash_reporter_note() -> Option<PathBuf> {
    let dir = std::env::var_os("LOCALAPPDATA")?;
    Some(Path::new(&dir).join("Discord").join("phoenix").join("crashes").join("sentry-user"))
}

/// Windows' save dialog, over the window `owner`
pub(crate) fn pick_save_path(owner: isize, plugin_id: &str, suggested: &str, ext: &str) -> Result<PathBuf, Error> {
    use windows::core::{HSTRING, Interface, PCWSTR};
    use windows::Win32::Foundation::{ERROR_CANCELLED, HANDLE, HWND};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FileSaveDialog, IFileDialog, IFileSaveDialog, IShellItem, SHGetKnownFolderItem,
        FOLDERID_Documents, FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST,
        KF_FLAG_DEFAULT, SIGDN_FILESYSPATH,
    };

    struct Apartment(bool);
    impl Drop for Apartment {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let _apartment = Apartment(init.is_ok());
        let dialog: IFileDialog = CoCreateInstance::<_, IFileSaveDialog>(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)
            .map_err(|_| Error::Failed("Couldn't open Windows save dialog".into()))?
            .cast()
            .map_err(|_| Error::Failed("Couldn't initialize Windows save dialog".into()))?;

        let title = if plugin_id.is_empty() {
            "Save file".to_string()
        } else {
            format!("Save file ({plugin_id})")
        };
        let filter_name = HSTRING::from(format!("{} files (*.{ext})", ext.to_ascii_uppercase()));
        let filter_spec = HSTRING::from(format!("*.{ext}"));
        let spec = [COMDLG_FILTERSPEC {
            pszName: PCWSTR(filter_name.as_ptr()),
            pszSpec: PCWSTR(filter_spec.as_ptr()),
        }];

        let _ = dialog.SetTitle(&HSTRING::from(title));
        dialog.SetFileTypes(&spec).map_err(|_| Error::Refused)?;
        let _ = dialog.SetFileTypeIndex(1);
        dialog.SetDefaultExtension(&HSTRING::from(ext)).map_err(|_| Error::Refused)?;
        dialog.SetFileName(&HSTRING::from(suggested)).map_err(|_| Error::Refused)?;
        if let Ok(docs) = SHGetKnownFolderItem::<_, IShellItem>(&FOLDERID_Documents, KF_FLAG_DEFAULT, HANDLE::default()) {
            let _ = dialog.SetFolder(&docs);
        }
        let options = dialog.GetOptions().map_err(|_| Error::Refused)?;
        dialog
            .SetOptions(options | FOS_FORCEFILESYSTEM | FOS_OVERWRITEPROMPT | FOS_PATHMUSTEXIST)
            .map_err(|_| Error::Refused)?;

        if let Err(err) = dialog.Show(HWND(owner as _)) {
            if err.code() == ERROR_CANCELLED.to_hresult() {
                return Err(Error::Refused);
            }
            return Err(Error::Failed(err.message().to_string()));
        }
        let item = dialog.GetResult().map_err(|_| Error::Refused)?;
        let raw = item.GetDisplayName(SIGDN_FILESYSPATH).map_err(|_| Error::Refused)?;
        let path = raw.to_string();
        CoTaskMemFree(Some(raw.0.cast()));
        path.map(PathBuf::from).map_err(|_| Error::Refused)
    }
}

/// Shows a file in Explorer
pub(crate) fn reveal(path: &Path) {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let raw = path.to_string_lossy();
    if !path.is_absolute() || raw.starts_with("\\\\") || raw.contains('"') || raw.contains('\0') {
        return;
    }
    let arg = format!("/select,\"{raw}\"");
    unsafe {
        let _ = ShellExecuteW(
            None,
            &HSTRING::from("open"),
            &HSTRING::from("explorer.exe"),
            &HSTRING::from(arg),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Windows' open dialog for a sound, over the window `owner`
pub(crate) fn pick_wav(owner: isize) -> Result<String, Error> {
    use windows::core::w;
    use windows::Win32::{Foundation::HWND, System::Com::*, UI::Shell::{Common::COMDLG_FILTERSPEC, FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, SIGDN_FILESYSPATH}};
    struct Apartment;
    impl Drop for Apartment { fn drop(&mut self) { unsafe { CoUninitialize() } } }
    let failed = |_: windows::core::Error| Error::Refused;
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().map_err(failed)?;
        let _apartment = Apartment;
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).map_err(failed)?;
        dialog.SetTitle(w!("Choose a short alert sound for this session")).map_err(failed)?;
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: w!("16-bit PCM WAV"), pszSpec: w!("*.wav") }]).map_err(failed)?;
        dialog.SetOptions(dialog.GetOptions().map_err(failed)? | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM).map_err(failed)?;
        dialog.Show(HWND(owner as _)).map_err(failed)?;
        let name = dialog.GetResult().map_err(failed)?.GetDisplayName(SIGDN_FILESYSPATH).map_err(failed)?;
        let path = name.to_string();
        CoTaskMemFree(Some(name.0.cast()));
        path.map_err(|_| Error::Refused)
    }
}

/// Plays a PCM WAV and waits for its end
pub(crate) fn play_wav(wav: &[u8]) {
    use windows::{core::PCWSTR, Win32::Media::Audio::*};
    unsafe {
        let _ = PlaySoundW(PCWSTR(wav.as_ptr().cast()), None, SND_MEMORY | SND_NODEFAULT | SND_NOSTOP | SND_SYNC);
    }
}

/// Windows' own notification sound
pub(crate) fn play_notification() -> bool {
    use windows::{core::w, Win32::Media::Audio::*};
    unsafe { PlaySoundW(w!("SystemNotification"), None, SND_ALIAS | SND_NODEFAULT | SND_ASYNC | SND_NOSTOP).as_bool() }
}

/// The window in front
pub(crate) fn foreground() -> isize {
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() }.0 as isize
}

/// The font families installed, in no order
pub(crate) fn font_families() -> Option<Vec<String>> {
    use windows::Win32::Graphics::DirectWrite::*;
    let mut names = Vec::new();
    unsafe {
        let factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
        let mut collection = None;
        factory.GetSystemFontCollection(&mut collection, false).ok()?;
        let collection = collection?;
        for i in 0..collection.GetFontFamilyCount() {
            let Ok(family) = collection.GetFontFamily(i).and_then(|f| f.GetFamilyNames()) else { continue };
            let mut buf = [0u16; 256];
            if family.GetString(0, &mut buf).is_ok() {
                if let Some(len) = buf.iter().position(|&c| c == 0).filter(|&n| n > 0) {
                    names.push(String::from_utf16_lossy(&buf[..len]));
                }
            }
        }
    }
    Some(names)
}

/// Puts `text` on the clipboard, for the window `owner` (0 for none).
// Allocate and fill the clipboard buffer before emptying the clipboard, freeing on any error.
pub(crate) fn write_clipboard(text: &str, owner: isize) -> bool {
    use windows::Win32::{
        Foundation::{GlobalFree, HANDLE, HWND},
        System::{
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE},
        },
    };
    let utf16: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, utf16.len() * 2) else { return false };
        let p = GlobalLock(h).cast::<u16>();
        let mut ok = false;
        if !p.is_null() {
            std::ptr::copy_nonoverlapping(utf16.as_ptr(), p, utf16.len());
            let _ = GlobalUnlock(h);
            if OpenClipboard(HWND(owner as _)).is_ok() {
                ok = EmptyClipboard().is_ok() && SetClipboardData(13, HANDLE(h.0)).is_ok();
                let _ = CloseClipboard();
            }
        }
        if !ok { let _ = GlobalFree(h); }
        ok
    }
}

/// The clipboard's text, all of it
pub(crate) fn read_clipboard() -> String {
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    unsafe {
        if OpenClipboard(None).is_err() {
            return String::new();
        }
        let mut out = String::new();
        if let Ok(h) = GetClipboardData(13) {
            let g = HGLOBAL(h.0);
            let p = GlobalLock(g) as *const u16;
            if !p.is_null() {
                let max = GlobalSize(g) / 2;
                let mut n = 0;
                while n < max && *p.add(n) != 0 {
                    n += 1;
                }
                out = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
                let _ = GlobalUnlock(g);
            }
        }
        let _ = CloseClipboard();
        out
    }
}

/// `text` with the line ends other programs here expect on the clipboard
pub(crate) fn native_lines(text: &str) -> String {
    text.replace('\n', "\r\n")
}

/// Asks for a file with the Windows file dialog, on the thread that calls it: `kind` ("Images") is what
/// `patterns` ("*.png;*.jpg") are called. None when canceled
pub(crate) fn pick_open(owner: isize, title: &str, kind: &str, patterns: &str) -> Result<Option<PathBuf>, String> {
    use windows::core::{HSTRING, PCWSTR, PWSTR};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, SIGDN_FILESYSPATH};
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let e = |e: windows::core::Error| e.message();
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).map_err(e)?;
        let _ = dialog.SetTitle(&HSTRING::from(title));
        let (kind, patterns) = (HSTRING::from(kind), HSTRING::from(patterns));
        let spec = [COMDLG_FILTERSPEC { pszName: PCWSTR(kind.as_ptr()), pszSpec: PCWSTR(patterns.as_ptr()) }];
        let _ = dialog.SetFileTypes(&spec);
        let opts = dialog.GetOptions().unwrap_or_default();
        let _ = dialog.SetOptions(opts | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM);
        if let Err(err) = dialog.Show(HWND(owner as *mut _)) {
            // ERROR_CANCELLED
            if err.code().0 as u32 == 0x8007_04C7 {
                return Ok(None);
            }
            return Err(err.message());
        }
        let item = dialog.GetResult().map_err(e)?;
        let name: PWSTR = item.GetDisplayName(SIGDN_FILESYSPATH).map_err(e)?;
        let path = name.to_string().map_err(|e| e.to_string())?;
        CoTaskMemFree(Some(name.0 as *const _));
        Ok(Some(std::path::PathBuf::from(path)))
    }
}

/// Windows' own Save or Open dialog for a backup file. Runs on a worker thread, with COM of its own
pub(crate) fn pick_backup(save: bool, name: &str, owner: isize) -> Result<Option<PathBuf>, String> {
    use windows::core::{w, Interface, HSTRING};
    use windows::Win32::Foundation::{ERROR_CANCELLED, HANDLE, HWND};
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::*;
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let result = (|| -> windows::core::Result<Option<PathBuf>> {
            let dialog: IFileDialog = if save {
                CoCreateInstance::<_, IFileSaveDialog>(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?.cast()?
            } else {
                CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?.cast()?
            };
            let backup = COMDLG_FILTERSPEC { pszName: w!("Evi backup"), pszSpec: w!("*.json") };
            let all = COMDLG_FILTERSPEC { pszName: w!("All files"), pszSpec: w!("*.*") };
            if save {
                dialog.SetTitle(w!("Save Evi backup"))?;
                dialog.SetFileTypes(&[backup])?;
                dialog.SetFileName(&HSTRING::from(name))?;
                if let Ok(docs) = SHGetKnownFolderItem::<_, IShellItem>(&FOLDERID_Documents, KF_FLAG_DEFAULT, HANDLE::default()) {
                    let _ = dialog.SetFolder(&docs);
                }
            } else {
                dialog.SetTitle(w!("Restore Evi backup"))?;
                dialog.SetFileTypes(&[backup, all])?;
            }
            dialog.SetFileTypeIndex(1)?;
            dialog.SetDefaultExtension(w!("json"))?;
            let options = dialog.GetOptions()?;
            let extra = if save { FOS_OVERWRITEPROMPT } else { FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST };
            dialog.SetOptions(options | FOS_FORCEFILESYSTEM | extra)?;
            if let Err(e) = dialog.Show(HWND(owner as _)) {
                if e.code() == ERROR_CANCELLED.to_hresult() {
                    return Ok(None);
                }
                return Err(e);
            }
            let item = dialog.GetResult()?;
            let p = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as _));
            Ok(Some(PathBuf::from(path)))
        })();
        if init.is_ok() {
            CoUninitialize();
        }
        result.map_err(|e| e.message().to_string())
    }
}

/// Puts `text` on the clipboard (Copy buttons)
pub(crate) fn set_clipboard(text: &str) -> bool {
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    let utf16: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let mut ok = false;
        if let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, utf16.len() * 2) {
            let p = GlobalLock(g) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(utf16.as_ptr(), p, utf16.len());
                let _ = GlobalUnlock(g);
                ok = SetClipboardData(13, windows::Win32::Foundation::HANDLE(g.0)).is_ok();
            }
        }
        let _ = CloseClipboard();
        ok
    }
}

/// An image (PNG, JPEG, GIF: its first frame, WebP) as premultiplied BGRA, at most `edge` px on
/// either side: (width, height, pixels). None when it has over `max_pixels`
pub(crate) fn decode_image(bytes: &[u8], max_pixels: u64, edge: u32) -> Option<(u32, u32, Vec<u8>)> {
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::*;
    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }
    unsafe {
        let _com = ComGuard(CoInitializeEx(None, COINIT_MULTITHREADED).is_ok());
        let f: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let stream = f.CreateStream().ok()?;
        stream.InitializeFromMemory(bytes).ok()?;
        let dec = f.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand).ok()?;
        let frame = dec.GetFrame(0).ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 || u64::from(w) * u64::from(h) > max_pixels {
            return None;
        }
        let source: IWICBitmapSource = if w.max(h) > edge {
            let scaler = f.CreateBitmapScaler().ok()?;
            let scale = edge as f64 / w.max(h) as f64;
            w = (w as f64 * scale).round().max(1.) as u32;
            h = (h as f64 * scale).round().max(1.) as u32;
            scaler.Initialize(&frame, w, h, WICBitmapInterpolationModeFant).ok()?;
            windows::core::Interface::cast(&scaler).ok()?
        } else {
            windows::core::Interface::cast(&frame).ok()?
        };
        let conv = f.CreateFormatConverter().ok()?;
        conv.Initialize(&source, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeMedianCut).ok()?;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        conv.CopyPixels(std::ptr::null(), w * 4, &mut buf).ok()?;
        Some((w, h, buf))
    }
}

/// The day here at `ms` (since 1970): (year, month, day)
pub(crate) fn local_day(ms: f64) -> (i32, u32, u32) {
    use windows::Win32::Foundation::SYSTEMTIME;
    use windows::Win32::System::Time::SystemTimeToTzSpecificLocalTime;
    let days = (ms / 86_400_000.0).floor() as i64;
    let secs = (ms / 1000.0).floor() as i64 - days * 86400;
    // civil from days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u16;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u16;
    let y = (yoe + era * 400 + (m <= 2) as i64) as u16;
    let utc = SYSTEMTIME { wYear: y, wMonth: m, wDayOfWeek: 0, wDay: d, wHour: (secs / 3600) as u16, wMinute: ((secs % 3600) / 60) as u16, wSecond: (secs % 60) as u16, wMilliseconds: 0 };
    let mut local = SYSTEMTIME::default();
    unsafe {
        if SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_ok() {
            return (local.wYear as i32, local.wMonth as u32, local.wDay as u32);
        }
    }
    (y as i32, m as u32, d as u32)
}

/// What Windows has for a language: LOCALE_... in `GetLocaleInfoEx`
fn locale(language: &str, what: u32) -> Option<String> {
    let mut text = [0u16; 80];
    let n = unsafe { windows::Win32::Globalization::GetLocaleInfoEx(&windows::core::HSTRING::from(language), what, Some(&mut text)) };
    (n > 1).then(|| String::from_utf16_lossy(&text[..n as usize - 1]))
}

/// January is 0
pub(crate) fn month_name(language: &str, month: u32) -> Option<String> {
    locale(language, windows::Win32::Globalization::LOCALE_SMONTHNAME1 + month)
}

/// Its shortest name; Sunday is 0
pub(crate) fn day_name(language: &str, day: u32) -> Option<String> {
    // Windows counts its days from Monday
    locale(language, windows::Win32::Globalization::LOCALE_SSHORTESTDAYNAME1 + (day + 6) % 7)
}

/// The day weeks begin with; Sunday is 0
pub(crate) fn first_day(language: &str) -> u32 {
    locale(language, windows::Win32::Globalization::LOCALE_IFIRSTDAYOFWEEK).and_then(|d| d.parse::<u32>().ok()).map_or(0, |d| (d + 1) % 7)
}

/// Whether the person asked for less motion
pub(crate) fn reduced_motion() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};
    let mut moves = windows::Win32::Foundation::BOOL(1);
    let asked = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some((&raw mut moves).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) };
    asked.is_ok() && !moves.as_bool()
}

/// Whether Ctrl, Alt and Shift are held now
pub(crate) fn held_modifiers() -> (bool, bool, bool) {
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    let held = |key: VIRTUAL_KEY| unsafe { GetAsyncKeyState(key.0 as i32) < 0 };
    (held(VK_CONTROL), held(VK_MENU), held(VK_SHIFT))
}

/// Ctrl+Shift+`vk`, asked of Windows on a thread of its own: Windows sends only that chord
pub(crate) struct Hotkey {
    thread: u32,
    stop: Arc<AtomicBool>,
    pump: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Hotkey {
    fn drop(&mut self) {
        use windows::Win32::{Foundation::{LPARAM, WPARAM}, UI::WindowsAndMessaging::*};
        self.stop.store(true, Ordering::Release);
        unsafe {
            let mut posted = false;
            for _ in 0..4 {
                if PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)).is_ok() {
                    posted = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            if posted {
                if let Some(worker) = self.pump.take() { let _ = worker.join(); }
            }
        }
    }
}

impl Hotkey {
    pub(crate) fn register(vk: u16, pressed: impl Fn() + Send + 'static) -> Result<Hotkey, Error> {
        use windows::Win32::{System::Threading::GetCurrentThreadId, UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*}};
        let (ready, rx) = mpsc::sync_channel(0);
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let pump = std::thread::Builder::new().name("Evi shortcut".into()).spawn(move || unsafe {
            let mut msg = MSG::default();
            let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
            if RegisterHotKey(None, 1, MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT, vk.into()).is_err() {
                let _ = ready.send(Err(Error::Taken));
                return;
            }
            if ready.send(Ok(GetCurrentThreadId())).is_ok() {
                while !worker_stop.load(Ordering::Acquire) && GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                    if msg.message == WM_HOTKEY && msg.wParam.0 == 1 { pressed(); }
                }
            }
            let _ = UnregisterHotKey(None, 1);
        }).map_err(|_| Error::Refused)?;
        let thread = rx.recv_timeout(Duration::from_secs(2)).map_err(|_| Error::Refused)??;
        Ok(Hotkey { thread, stop, pump: Some(pump) })
    }
}

/// 128 random bits
pub(crate) fn random_id() -> Option<u128> {
    unsafe { windows::Win32::System::Com::CoCreateGuid() }.ok().map(|g| g.to_u128())
}

/// The language and country dates are written in, as "de-DE"
pub(crate) fn region() -> Option<String> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetUserDefaultLocaleName(name: *mut u16, len: i32) -> i32;
    }
    let mut name = [0u16; 85];
    let len = unsafe { GetUserDefaultLocaleName(name.as_mut_ptr(), name.len() as i32) };
    (len > 1).then(|| String::from_utf16_lossy(&name[..len as usize - 1]))
}
