//! Evi for Phoenix's starter (installed as evi_starter.exe; the release's Setup is the same program).
//!
//! - `evi_starter.exe --run <command>`: what Discord's shortcuts, autostart and discord:// links run
//!   (entries.rs). It runs <command> (Discord's own launcher, with its own arguments) and, when
//!   Discord isn't set to the classic app and evi_chain.dll is beside it, loads evi_chain.dll into
//!   that launcher first, which loads Evi into any Phoenix it starts. Discord's launcher still picks
//!   the version and installs updates; if Phoenix is already running, the launcher just focuses it
//!   and exits. Set to the classic app, <command> just runs.
//! - no arguments, from anywhere but the install folder: Setup. Puts Evi for Phoenix in
//!   %LOCALAPPDATA%\Evi\phoenix, points Discord's entries at it, and lists it in Windows' apps (so it
//!   can be removed there).
//! - no arguments, from the install folder: starts Discord (its launcher), with Evi.
//! - `--heal`: points Discord's entries at the starter again (Discord can rewrite them when it
//!   updates; Evi runs this each time Phoenix starts with it).
//! - `--uninstall`: puts every entry back as Discord had it and removes Evi for Phoenix.

#![windows_subsystem = "windows"]

use std::path::{Path, PathBuf};

use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Environment::GetCommandLineW;
use windows::Win32::System::Threading::{CreateProcessW, GetStartupInfoW, ResumeThread, CREATE_SUSPENDED, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, STARTUPINFOW};
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_ICONINFORMATION, MB_OK};

#[path = "../../evi_chain/src/inject.rs"]
#[allow(dead_code)]
mod inject;
mod entries;

pub use inject::log;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const CORE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/evi_core.dll"));
const CHAIN: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/evi_chain.dll"));
const RUN_ONCE: &str = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\EviForPhoenix";

fn install_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join(r"Evi\phoenix")
}

fn message(text: &str, error: bool) {
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), &HSTRING::from("Evi for Phoenix"), MB_OK | if error { MB_ICONERROR } else { MB_ICONINFORMATION });
    }
}

/// Discord's setting for what its launcher runs: "phoenix" or "app" (None when it can't be read)
fn distribution(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(root.join("launcher_settings.toml")).ok()?;
    text.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == "distribution").then(|| v.trim().trim_matches('"').to_string())
    })
}

/// A Phoenix of this Discord is running
fn phoenix_open(root: &Path) -> bool {
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return false };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut found = false;
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok && !found {
            let name = String::from_utf16_lossy(&e.szExeFile[..e.szExeFile.iter().position(|&c| c == 0).unwrap_or(0)]);
            if name.eq_ignore_ascii_case("Discord.exe") {
                if let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, e.th32ProcessID) {
                    found = inject::image_path(h).is_some_and(|p| inject::is_phoenix(root, &p));
                    let _ = CloseHandle(h);
                }
            }
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
        found
    }
}

/// Whether to load evi_chain.dll into Discord's launcher. We always chain unless Discord is set
/// to the classic app or evi_chain.dll is missing: if Phoenix is already running, the launcher just
/// focuses it and exits; if Phoenix is still exiting, skipping the chain would start the new
/// Phoenix without Evi.
fn should_chain(dist: Option<&str>, chain_exists: bool) -> bool {
    dist != Some("app") && chain_exists
}

/// Runs `cmd` (a command line: program and arguments), with evi_chain.dll (next to the starter)
/// in it when Discord isn't set to the classic app and evi_chain.dll exists
fn run(cmd: &str) -> Result<(), String> {
    let exe = PathBuf::from(entries::first_token(cmd));
    let root = exe.parent().map(Path::to_path_buf).unwrap_or_else(entries::discord_root);
    let chain = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("evi_chain.dll");
    let dist = distribution(&root);
    let with_evi = should_chain(dist.as_deref(), chain.is_file());
    if !with_evi {
        log(&format!("starter: runs {} as is (Discord set to {}, chain {})", exe.display(), dist.as_deref().unwrap_or("?"), if chain.is_file() { "here" } else { "missing" }));
    }
    let mut cmdw: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
    // The starter's own startup info: from a shortcut it names that shortcut (STARTF_TITLEISLINKNAME),
    // which Windows' taskbar groups Discord's windows by, and says how to show the window
    let mut si = STARTUPINFOW::default();
    unsafe { GetStartupInfoW(&mut si) };
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    si.lpReserved = PWSTR::null();
    si.cbReserved2 = 0;
    si.lpReserved2 = std::ptr::null_mut();
    let mut pi = PROCESS_INFORMATION::default();
    let flags = if with_evi { CREATE_SUSPENDED } else { PROCESS_CREATION_FLAGS(0) };
    unsafe {
        CreateProcessW(None, PWSTR(cmdw.as_mut_ptr()), None, None, false, flags, None, None, &si, &mut pi).map_err(|e| format!("can't start {}: {e}", exe.display()))?;
        if with_evi {
            match inject::queue_dll(pi.hProcess, pi.hThread, &chain) {
                Ok(()) => log(&format!("starter: runs {} (pid {}) with the chain", exe.display(), pi.dwProcessId)),
                Err(e) => log(&format!("starter: runs {} without Evi: {e}", exe.display())),
            }
            ResumeThread(pi.hThread);
        }
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
    }
    Ok(())
}

/// Writes `bytes` to `path`. A file in use (a DLL Phoenix has loaded) is moved aside first:
/// Windows lets a file in use be renamed, and the old copy goes the next time this runs.
fn put(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if std::fs::read(path).is_ok_and(|b| b == bytes) {
        return Ok(());
    }
    let tmp = path.with_extension("new");
    std::fs::write(&tmp, bytes).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    if path.exists() && std::fs::remove_file(path).is_err() {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
        let aside = path.with_extension(format!("old-{stamp}"));
        std::fs::rename(path, &aside).map_err(|e| format!("{} is in use: {e}", path.display()))?;
    }
    std::fs::rename(&tmp, path).map_err(|e| format!("write {}: {e}", path.display()))
}

/// Old copies moved aside by `put`, once nothing uses them
fn sweep(dir: &Path) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().to_string();
        if n.contains(".old-") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

fn setup() -> Result<String, String> {
    if CORE.is_empty() || CHAIN.is_empty() {
        return Err("This build of Evi for Phoenix has nothing to install (it was built without Evi inside).".into());
    }
    let dir = install_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("can't make {}: {e}", dir.display()))?;
    sweep(&dir);
    // An uninstall before this one may have left the folder to go at the next sign-in
    unsafe { entries::reg_delete_value(RUN_ONCE, "EviForPhoenixCleanup") };
    let me = std::fs::read(std::env::current_exe().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let starter = dir.join("evi_starter.exe");
    put(&starter, &me)?;
    put(&dir.join("evi_chain.dll"), CHAIN)?;
    put(&dir.join("evi_core.dll"), CORE)?;
    let changes = entries::set(&starter, true, false);
    for c in &changes {
        log(&format!("starter: setup: {} {}", c.what, if c.done { "now starts Evi" } else { "couldn't be changed" }));
    }
    unsafe {
        let k = UNINSTALL_KEY;
        entries::reg_set(k, Some("DisplayName"), "Evi for Phoenix");
        entries::reg_set(k, Some("DisplayVersion"), VERSION);
        entries::reg_set(k, Some("Publisher"), "Evi");
        entries::reg_set(k, Some("DisplayIcon"), &starter.display().to_string());
        entries::reg_set(k, Some("InstallLocation"), &dir.display().to_string());
        entries::reg_set(k, Some("UninstallString"), &format!("\"{}\" --uninstall", starter.display()));
        entries::reg_set(k, Some("QuietUninstallString"), &format!("\"{}\" --uninstall --quiet", starter.display()));
        entries::reg_set_dword(k, "NoModify", 1);
        entries::reg_set_dword(k, "NoRepair", 1);
        entries::reg_set_dword(k, "EstimatedSize", ((me.len() + CORE.len() + CHAIN.len()) / 1024) as u32);
    }
    let root = entries::discord_root();
    let failed = changes.iter().filter(|c| !c.done).count();
    let mut text = format!("Evi for Phoenix {VERSION} is installed.\n\nOpen Discord the way you always do: Evi starts with it.");
    if distribution(&root).as_deref() == Some("app") {
        text.push_str("\n\nDiscord is set to the classic app right now. Evi for Phoenix starts once Discord is set to Phoenix; until then Discord opens as usual.");
    } else if phoenix_open(&root) {
        text.push_str("\n\nDiscord is open now: quit it (tray icon > Quit Discord) and open it again to start Evi.");
    }
    if changes.is_empty() {
        text.push_str("\n\nNo Discord shortcuts were found. Open Discord once, then run this again.");
    }
    if failed > 0 {
        text.push_str(&format!("\n\n{failed} of Discord's shortcuts couldn't be changed (see %TEMP%\\evi_phoenix.log): those open Discord without Evi."));
    }
    Ok(text)
}

fn uninstall() -> String {
    let dir = install_dir();
    let starter = dir.join("evi_starter.exe");
    let changes = entries::set(&starter, false, false);
    for c in &changes {
        log(&format!("starter: uninstall: {} {}", c.what, if c.done { "put back" } else { "couldn't be put back" }));
    }
    unsafe {
        entries::reg_delete_tree(UNINSTALL_KEY);
    }
    // Files: what isn't in use now goes now, the rest (this program, a DLL Phoenix has loaded) at
    // the next sign-in
    sweep(&dir);
    for f in ["evi_chain.dll", "evi_core.dll"] {
        let _ = std::fs::remove_file(dir.join(f));
    }
    unsafe {
        entries::reg_set(RUN_ONCE, Some("EviForPhoenixCleanup"), &format!("cmd.exe /c rmdir /s /q \"{}\"", dir.display()));
    }
    let failed = changes.iter().filter(|c| !c.done).count();
    let mut text = "Evi for Phoenix is removed. Discord opens without it from now on.".to_string();
    if failed > 0 {
        text.push_str(&format!("\n\n{failed} of Discord's shortcuts couldn't be put back (see %TEMP%\\evi_phoenix.log)."));
    }
    if phoenix_open(&entries::discord_root()) {
        text.push_str("\n\nEvi stays in the Discord that's open now until you quit it.");
    }
    text
}

fn main() {
    // The raw command line, so what follows --run reaches Discord exactly as Windows gave it
    let raw = unsafe { GetCommandLineW().to_string().unwrap_or_default() };
    let rest = raw.trim_start();
    let after_exe = if let Some(r) = rest.strip_prefix('"') { r.split_once('"').map_or("", |x| x.1) } else { rest.split_once(char::is_whitespace).map_or("", |x| x.1) }.trim_start();
    let quiet = after_exe.contains("--quiet");
    if let Some(cmd) = after_exe.strip_prefix("--run ") {
        if let Err(e) = run(cmd.trim()) {
            log(&format!("starter: {e}"));
            message(&format!("Discord couldn't be started: {e}"), true);
        }
        return;
    }
    match after_exe.split_whitespace().next() {
        Some("--dry") => {
            // What Setup (or with --uninstall, uninstalling) would change, into the log
            let starter = install_dir().join("evi_starter.exe");
            for c in entries::set(&starter, !after_exe.contains("--uninstall"), true) {
                log(&format!("starter: dry: {}", c.what));
            }
        }
        Some("--heal") => {
            let starter = install_dir().join("evi_starter.exe");
            for c in entries::set(&starter, true, false) {
                log(&format!("starter: heal: {} {}", c.what, if c.done { "starts Evi again" } else { "couldn't be changed" }));
            }
            sweep(&install_dir());
        }
        Some("--uninstall") => {
            let text = uninstall();
            if !quiet {
                message(&text, false);
            }
        }
        _ => {
            let here = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf));
            if here.is_some_and(|h| inject::same_dir(&h, &install_dir())) {
                let launcher = entries::discord_root().join("Discord.exe");
                if let Err(e) = run(&format!("\"{}\"", launcher.display())) {
                    message(&format!("Discord couldn't be started: {e}"), true);
                }
                return;
            }
            match setup() {
                Ok(text) => {
                    if !quiet {
                        message(&text, false);
                    }
                }
                Err(e) => {
                    log(&format!("starter: setup: {e}"));
                    message(&format!("Evi for Phoenix couldn't be installed: {e}"), true);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chains_unless_classic_app_or_missing_dll() {
        assert!(should_chain(Some("phoenix"), true));
        assert!(should_chain(None, true));
        assert!(!should_chain(Some("app"), true));
        assert!(!should_chain(Some("phoenix"), false));
        assert!(!should_chain(None, false));
        assert!(!should_chain(Some("app"), false));
    }
}
