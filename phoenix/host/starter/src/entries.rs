//! Discord's entry points: the ways Windows starts Discord. Each one that runs Discord's launcher is
//! pointed at the starter (`"<starter>" --run <what it ran>`), which runs the same thing with Evi. They're
//! read back from that alone, so putting them back needs nothing saved:
//! - shortcuts (.lnk) to `<Discord>\Discord.exe` or `Update.exe`: the Start menu (all of it), the
//!   desktop, and taskbar pins. Their icon, working folder and taskbar identity (AppUserModelID)
//!   stay as they are;
//! - the autostart entry (HKCU Run "Discord": `Update.exe --processStart Discord.exe ...`);
//! - `discord://` links (HKCU\Software\Classes\discord\shell\open\command).

use std::path::{Path, PathBuf};

use windows::core::{Interface, HSTRING, PCWSTR};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ, STGM_READWRITE};
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};

use crate::log;

pub struct Change {
    pub what: String,
    pub done: bool,
}

/// `%LOCALAPPDATA%\Discord`
pub fn discord_root() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("Discord")
}

/// The command `"<starter>" --run ` that goes before what an entry ran
fn prefix(starter: &Path) -> String {
    format!("\"{}\" --run ", starter.display())
}

/// An entry's command (an exe, quoted or not, and its arguments) starts Discord's launcher
fn runs_launcher(cmd: &str) -> bool {
    let exe = first_token(cmd);
    let p = Path::new(&exe);
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
    (name == "discord.exe" || name == "update.exe") && p.parent().is_some_and(|d| crate::inject::same_dir(d, &discord_root()))
}

/// The first token of a command line: the program
pub fn first_token(cmd: &str) -> String {
    let cmd = cmd.trim_start();
    if let Some(rest) = cmd.strip_prefix('"') {
        rest.split('"').next().unwrap_or("").to_string()
    } else {
        cmd.split_whitespace().next().unwrap_or("").to_string()
    }
}

fn is_ours(cmd: &str, starter: &Path) -> bool {
    let exe = first_token(cmd);
    Path::new(&exe).file_name().is_some_and(|n| n.eq_ignore_ascii_case("evi_starter.exe")) || cmd.trim_start().to_ascii_lowercase().starts_with(&prefix(starter).to_ascii_lowercase())
}

/// What an entry of ours ran before: what follows `--run `
fn unwrap(cmd: &str) -> Option<String> {
    let i = cmd.find(" --run ")?;
    Some(cmd[i + " --run ".len()..].to_string())
}

// ---- Registry -------------------------------------------------------------------------------------

pub unsafe fn reg_get(key: &str, value: Option<&str>) -> Option<String> {
    let mut h = HKEY::default();
    if RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(key), 0, KEY_READ, &mut h).is_err() {
        return None;
    }
    let name = value.map(HSTRING::from);
    let pname = name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr()));
    let mut len = 0u32;
    let mut out = None;
    if RegQueryValueExW(h, pname, None, None, None, Some(&mut len)).is_ok() && len > 0 {
        let mut buf = vec![0u16; (len as usize).div_ceil(2)];
        if RegQueryValueExW(h, pname, None, None, Some(buf.as_mut_ptr() as *mut u8), Some(&mut len)).is_ok() {
            let s = String::from_utf16_lossy(&buf[..(len as usize / 2)]);
            out = Some(s.trim_end_matches('\0').to_string());
        }
    }
    let _ = RegCloseKey(h);
    out
}

pub unsafe fn reg_set(key: &str, value: Option<&str>, data: &str) -> bool {
    let mut h = HKEY::default();
    if RegCreateKeyExW(HKEY_CURRENT_USER, &HSTRING::from(key), 0, None, REG_OPTION_NON_VOLATILE, KEY_WRITE, None, &mut h, None).is_err() {
        return false;
    }
    let name = value.map(HSTRING::from);
    let pname = name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr()));
    let w: Vec<u16> = data.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = std::slice::from_raw_parts(w.as_ptr() as *const u8, w.len() * 2);
    let ok = RegSetValueExW(h, pname, 0, REG_SZ, Some(bytes)).is_ok();
    let _ = RegCloseKey(h);
    ok
}

pub unsafe fn reg_set_dword(key: &str, value: &str, data: u32) -> bool {
    let mut h = HKEY::default();
    if RegCreateKeyExW(HKEY_CURRENT_USER, &HSTRING::from(key), 0, None, REG_OPTION_NON_VOLATILE, KEY_WRITE, None, &mut h, None).is_err() {
        return false;
    }
    let ok = RegSetValueExW(h, &HSTRING::from(value), 0, REG_DWORD, Some(&data.to_le_bytes())).is_ok();
    let _ = RegCloseKey(h);
    ok
}

pub unsafe fn reg_delete_value(key: &str, value: &str) {
    let mut h = HKEY::default();
    if RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(key), 0, KEY_WRITE, &mut h).is_ok() {
        let _ = RegDeleteValueW(h, &HSTRING::from(value));
        let _ = RegCloseKey(h);
    }
}

pub unsafe fn reg_delete_tree(key: &str) {
    let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key));
}

const RUN: (&str, Option<&str>) = (r"Software\Microsoft\Windows\CurrentVersion\Run", Some("Discord"));
const PROTOCOL: (&str, Option<&str>) = (r"Software\Classes\discord\shell\open\command", None);

unsafe fn registry(starter: &Path, on: bool, dry: bool, out: &mut Vec<Change>) {
    for (label, (key, value)) in [("autostart", RUN), ("discord:// links", PROTOCOL)] {
        let Some(cmd) = reg_get(key, value) else { continue };
        let new = if on {
            if is_ours(&cmd, starter) || !runs_launcher(&cmd) {
                continue;
            }
            format!("{}{}", prefix(starter), cmd.trim_start())
        } else {
            if !is_ours(&cmd, starter) {
                continue;
            }
            match unwrap(&cmd) {
                Some(c) => c,
                None => continue,
            }
        };
        let done = dry || reg_set(key, value, &new);
        out.push(Change { what: format!("{label}: {new}"), done });
    }
}

// ---- Shortcuts ------------------------------------------------------------------------------------

fn known(env: &str, rel: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(env).unwrap_or_default()).join(rel)
}

fn desktop() -> Option<PathBuf> {
    use windows::Win32::UI::Shell::{FOLDERID_Desktop, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

fn shortcut_files() -> Vec<PathBuf> {
    fn walk(dir: &Path, deep: bool, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                if deep {
                    walk(&p, deep, out);
                }
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    walk(&known("APPDATA", r"Microsoft\Windows\Start Menu\Programs"), true, &mut out);
    walk(&known("APPDATA", r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar"), false, &mut out);
    walk(&known("APPDATA", r"Microsoft\Internet Explorer\Quick Launch"), false, &mut out);
    if let Some(d) = desktop() {
        walk(&d, false, &mut out);
    }
    out
}

#[cfg(test)]
/// The program and arguments a shortcut runs
pub unsafe fn shortcut_command(file: &Path) -> Result<(String, String), String> {
    let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(|e| e.to_string())?;
    let pf: IPersistFile = link.cast().map_err(|e| e.to_string())?;
    pf.Load(&HSTRING::from(file.as_os_str()), STGM_READ).map_err(|e| e.to_string())?;
    let mut buf = vec![0u16; 1024];
    link.GetPath(&mut buf, std::ptr::null_mut(), 0x4).map_err(|e| e.to_string())?;
    let mut abuf = vec![0u16; 4096];
    let _ = link.GetArguments(&mut abuf);
    let z = |b: &[u16]| String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(0)]);
    Ok((z(&buf), z(&abuf)))
}

unsafe fn shortcut(file: &Path, starter: &Path, on: bool, dry: bool) -> Result<bool, String> {
    let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(|e| e.to_string())?;
    let pf: IPersistFile = link.cast().map_err(|e| e.to_string())?;
    pf.Load(&HSTRING::from(file.as_os_str()), if dry { STGM_READ } else { STGM_READWRITE }).map_err(|e| e.to_string())?;
    let mut buf = vec![0u16; 1024];
    // SLGP_RAWPATH: the path as stored, not resolved through a link to elsewhere
    link.GetPath(&mut buf, std::ptr::null_mut(), 0x4).map_err(|e| e.to_string())?;
    let target = String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(0)]);
    let mut abuf = vec![0u16; 4096];
    let _ = link.GetArguments(&mut abuf);
    let args = String::from_utf16_lossy(&abuf[..abuf.iter().position(|&c| c == 0).unwrap_or(0)]);
    let cmd = format!("\"{target}\" {args}");
    if on {
        if is_ours(&cmd, starter) || !runs_launcher(&cmd) {
            return Ok(false);
        }
        if dry {
            return Ok(true);
        }
        // Its icon stays Discord's (with none set, Windows would take the starter's)
        let mut ibuf = vec![0u16; 1024];
        let mut idx = 0;
        let _ = link.GetIconLocation(&mut ibuf, &mut idx);
        if ibuf[0] == 0 {
            link.SetIconLocation(&HSTRING::from(target.as_str()), 0).map_err(|e| e.to_string())?;
        }
        link.SetPath(&HSTRING::from(starter.as_os_str())).map_err(|e| e.to_string())?;
        link.SetArguments(&HSTRING::from(format!("--run \"{target}\" {args}").trim_end())).map_err(|e| e.to_string())?;
    } else {
        if !is_ours(&cmd, starter) {
            return Ok(false);
        }
        let Some(orig) = unwrap(&cmd) else { return Ok(false) };
        if dry {
            return Ok(true);
        }
        let exe = first_token(&orig);
        let rest = orig.trim_start();
        let rest = if rest.starts_with('"') { &rest[exe.len() + 2..] } else { &rest[exe.len()..] };
        link.SetPath(&HSTRING::from(exe.as_str())).map_err(|e| e.to_string())?;
        link.SetArguments(&HSTRING::from(rest.trim())).map_err(|e| e.to_string())?;
    }
    pf.Save(PCWSTR::null(), true).map_err(|e| e.to_string())?;
    Ok(true)
}

/// Points every entry at the starter (`on`), or puts them back. Changes nothing that's already so.
/// With `dry`, only says what it would change.
pub fn set(starter: &Path, on: bool, dry: bool) -> Vec<Change> {
    let mut out = Vec::new();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        for f in shortcut_files() {
            match shortcut(&f, starter, on, dry) {
                Ok(true) => out.push(Change { what: format!("shortcut {}", f.display()), done: true }),
                Ok(false) => {}
                Err(e) => {
                    log(&format!("starter: shortcut {}: {e}", f.display()));
                    out.push(Change { what: format!("shortcut {}", f.display()), done: false });
                }
            }
        }
        registry(starter, on, dry, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shortcut like Discord's Start menu one, pointed at the starter and back, comes back as it was
    #[test]
    fn shortcut_round_trip() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let dir = std::env::temp_dir().join(format!("evi-starter-test-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("Discord.lnk");
            let target = discord_root().join("Update.exe");
            let args = "--processStart Discord.exe";
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
            link.SetPath(&HSTRING::from(target.as_os_str())).unwrap();
            link.SetArguments(&HSTRING::from(args)).unwrap();
            link.SetIconLocation(&HSTRING::from(discord_root().join("app.ico").as_os_str()), 0).unwrap();
            link.cast::<IPersistFile>().unwrap().Save(&HSTRING::from(file.as_os_str()), true).unwrap();

            let starter = Path::new(r"C:\Users\Someone\AppData\Local\Evi\phoenix\evi_starter.exe");
            assert!(shortcut(&file, starter, true, false).unwrap());
            let (t, a) = shortcut_command(&file).unwrap();
            assert_eq!(t, starter.display().to_string());
            assert_eq!(a, format!("--run \"{}\" {args}", target.display()));
            // Twice changes nothing
            assert!(!shortcut(&file, starter, true, false).unwrap());
            assert!(shortcut(&file, starter, false, false).unwrap());
            let (t, a) = shortcut_command(&file).unwrap();
            assert_eq!((t.as_str(), a.as_str()), (target.display().to_string().as_str(), args));
            assert!(!shortcut(&file, starter, false, false).unwrap());
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn commands_round_trip() {
        let starter = Path::new(r"C:\Users\Someone\AppData\Local\Evi\phoenix\evi_starter.exe");
        let root = discord_root();
        let run = format!("\"{}\" --processStart Discord.exe --process-start-args --start-minimized", root.join("Update.exe").display());
        let url = format!("\"{}\" --url -- \"%1\"", root.join("Discord.exe").display());
        for cmd in [run, url] {
            assert!(runs_launcher(&cmd) && !is_ours(&cmd, starter));
            let ours = format!("{}{}", prefix(starter), cmd);
            assert!(is_ours(&ours, starter));
            assert_eq!(unwrap(&ours).unwrap(), cmd);
        }
        // The Electron app's own exe (app-*), or anything else, isn't wrapped
        assert!(!runs_launcher(&format!("\"{}\" --url -- \"%1\"", root.join(r"app-1.0.9274\Discord.exe").display())));
        assert!(!runs_launcher(r#""C:\Windows\notepad.exe""#));
    }
}

#[cfg(test)]
mod real {
    use super::*;

    /// A copy of this PC's Start menu shortcut (EVI_LNK_COPY), re-pointed, for a look at what's kept
    #[test]
    #[ignore]
    fn wrap_copy() {
        let file = PathBuf::from(std::env::var("EVI_LNK_COPY").unwrap());
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            assert!(shortcut(&file, Path::new(r"C:\Users\Public\evi-chain-test\evi\evi_starter.exe"), true, false).unwrap());
        }
    }
}
