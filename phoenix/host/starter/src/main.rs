//! Evi for Phoenix's starter (installed as evi_starter.exe; the release's Setup is the same program).
//!
//! - `evi_starter.exe --run <command>`: what Discord's shortcuts, autostart and discord:// links run
//!   (entries.rs). It runs <command> (Discord's own launcher, with its own arguments) and, when
//!   Discord isn't set to the classic app and evi_chain.dll is beside it, loads evi_chain.dll into
//!   that launcher first, which loads Evi into any Phoenix it starts. Discord's launcher still picks
//!   the version and installs updates; if Phoenix is already running, the launcher just focuses it
//!   and exits. Set to the classic app, <command> just runs. `Update.exe --processStart Discord.exe`
//!   (autostart) becomes that launcher; Update.exe's other commands run as they are.
//! - no arguments, from anywhere but the install folder: Setup. Puts Evi for Phoenix in
//!   %LOCALAPPDATA%\Evi\phoenix, points Discord's entries at it, and lists it in Windows' apps (so it
//!   can be removed there).
//! - no arguments, from the install folder: starts Discord (its launcher), with Evi.
//! - `--heal`: points Discord's entries at the starter again (Discord can rewrite them when it
//!   updates; Evi runs this each time Phoenix starts with it).
//! - `--heal --watch <pid> <evi> <phoenix>`: waits for the first minute of a Phoenix that starts with
//!   Evi and notes it when that crashes; after two in a row Evi is left out, and this looks for a
//!   newer Evi (evi_chain's guard.rs). `--without` instead of `--watch`: Evi was left out. Both do
//!   what `--heal` does too, as the Evi that would ask for it crashed or isn't there.
//! - `--places <Discord.exe> <file> <key>`: finds what Evi's hooks need in that Phoenix build and
//!   writes where it is to <file> (evi_core/src/places). Evi runs this once per Phoenix build.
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
#[path = "../../evi_chain/src/guard.rs"]
#[allow(dead_code)]
mod guard;
mod entries;
/// evi_core's own updater, for when Evi crashes Discord before it gets to that
#[path = "../../evi_core/src/update.rs"]
#[allow(dead_code)]
mod update;
/// What update.rs has from evi_core
mod data {
    /// Where Evi's settings are
    pub fn dir() -> std::path::PathBuf {
        std::path::PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("Evi")
    }
}
mod tabs {
    pub mod store {
        pub fn sha256(bytes: &[u8]) -> String {
            use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};
            let mut out = [0u8; 32];
            // Not hashed: no release's sha256 is this
            if unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, bytes, &mut out) }.is_err() {
                return "?".repeat(64);
            }
            out.iter().map(|b| format!("{b:02x}")).collect()
        }
    }
}
/// evi_core's own finder: this program has it, as Evi can't start threads where it needs the answers
#[allow(dead_code)]
mod places {
    #[path = "../../../evi_core/src/places/answers.rs"]
    pub mod answers;
    #[path = "../../../evi_core/src/places/atlas.rs"]
    pub mod atlas;
    #[path = "../../../evi_core/src/places/code.rs"]
    pub mod code;
    #[path = "../../../evi_core/src/places/find.rs"]
    pub mod find;

    /// Below nothing: Phoenix may be waiting for this
    pub(crate) fn quiet() {}
}

pub use inject::log;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const CORE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/evi_core.dll"));
const CHAIN: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/evi_chain.dll"));
const ATLAS: &[u8] = include_bytes!("../../evi_core/atlas.bin");
const RUN_ONCE: &str = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";
/// Its value for what uninstalling leaves to the next sign-in
const CLEANUP: &str = "EviForPhoenixCleanup";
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

/// Windows' own splitting of a command line into arguments
fn split(cmd: &str) -> Vec<String> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::UI::Shell::CommandLineToArgvW;
    let mut n = 0;
    unsafe {
        let argv = CommandLineToArgvW(&HSTRING::from(cmd), &mut n);
        if argv.is_null() {
            return Vec::new();
        }
        let out = std::slice::from_raw_parts(argv, n as usize).iter().map(|a| a.to_string().unwrap_or_default()).collect();
        let _ = LocalFree(HLOCAL(argv as *mut _));
        out
    }
}

/// `cmd` runs Discord's Update.exe
fn is_update(cmd: &str) -> bool {
    Path::new(&entries::first_token(cmd)).file_name().is_some_and(|n| n.eq_ignore_ascii_case("Update.exe"))
}

/// The arguments of `Update.exe --processStart Discord.exe [--process-start-args <arguments>]`, which
/// is how Windows starts Discord at sign-in. They're what Update.exe would put after the program's
/// name, as they are. None when Update.exe is to do anything else, or in another way.
fn started_by_update(cmd: &str) -> Option<String> {
    let args = split(cmd);
    let mut args = args.iter().skip(1).map(String::as_str);
    let (mut exe, mut inner) = (None, None);
    while let Some(a) = args.next() {
        let slot = match a {
            "--processStart" => &mut exe,
            "--process-start-args" | "-a" => &mut inner,
            _ => return None,
        };
        if slot.replace(args.next()?).is_some() {
            return None;
        }
    }
    exe?.eq_ignore_ascii_case("Discord.exe").then(|| inner.unwrap_or("").trim().to_string())
}

/// Runs `cmd` (a command line: program and arguments), with evi_chain.dll (next to the starter)
/// in it when Discord isn't set to the classic app and evi_chain.dll exists.
///
/// Discord's autostart is Update.exe, a 32-bit program that Evi can't be in and that starts the
/// classic app. The launcher beside it picks what to start and hands on arguments it doesn't know
/// (--start-inactive, which keeps the window closed), so that runs instead.
fn run(cmd: &str) -> Result<(), String> {
    let exe = PathBuf::from(entries::first_token(cmd));
    let root = exe.parent().map(Path::to_path_buf).unwrap_or_else(entries::discord_root);
    let launcher = root.join("Discord.exe");
    let instead = if is_update(cmd) { started_by_update(cmd).filter(|_| launcher.is_file()) } else { None };
    let chain = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("evi_chain.dll");
    let dist = distribution(&root);
    let with_evi = should_chain(dist.as_deref(), chain.is_file()) && (!is_update(cmd) || instead.is_some());
    let (exe, cmd) = match instead.filter(|_| with_evi) {
        Some(args) => (launcher.clone(), format!("\"{}\" {args}", launcher.display()).trim_end().to_string()),
        None => (exe, cmd.to_string()),
    };
    if !with_evi && is_update(&cmd) {
        log(&format!("starter: runs {} as is, without Evi", exe.display()));
    } else if !with_evi {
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
    unsafe { entries::reg_delete_value(RUN_ONCE, CLEANUP) };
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
    read_ahead(&starter, &root);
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
    // First, as it also keeps a starter that still watches Discord from undoing the rest (`uninstalled`)
    unsafe {
        entries::reg_set(RUN_ONCE, Some(CLEANUP), &format!("cmd.exe /c rmdir /s /q \"{}\"", dir.display()));
    }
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

/// Evi was removed, and its last files go at the next sign-in
fn uninstalled() -> bool {
    unsafe { entries::reg_get(RUN_ONCE, Some(CLEANUP)) }.is_some()
}

/// Points Discord's entries at the starter again, where Discord put its own back
fn heal() {
    if uninstalled() {
        return;
    }
    for c in entries::set(&install_dir().join("evi_starter.exe"), true, false) {
        log(&format!("starter: heal: {} {}", c.what, if c.done { "starts Evi again" } else { "couldn't be changed" }));
    }
}

/// Waits for the first minute (`most`) of the Phoenix `pid`, which just started with Evi (or without,
/// as it crashed with it), and notes how it went
fn watch(dir: &Path, pid: u32, pair: guard::Pair, with_evi: bool, most: std::time::Duration) {
    use windows::Win32::Foundation::WAIT_OBJECT_0;
    use windows::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE};
    let t = std::time::Instant::now();
    let mut code = 0;
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, false, pid) else { return };
        let over = WaitForSingleObject(h, most.as_millis() as u32) == WAIT_OBJECT_0;
        let known = GetExitCodeProcess(h, &mut code).is_ok();
        let _ = CloseHandle(h);
        if !over {
            if with_evi {
                guard::healthy(dir);
            }
            return;
        }
        if !known || !guard::crashed(code) {
            return;
        }
    }
    log(&format!("starter: Discord (pid {pid}) crashed {:.1} s after starting with{} Evi (code {code:#x})", t.elapsed().as_secs_f32(), if with_evi { "" } else { "out" }));
    guard::note(dir, pair, if with_evi { guard::Event::Crash } else { guard::Event::Own });
}

/// The process `pid` ends within `most` (or is over already)
fn ends_within(pid: u32, most: std::time::Duration) -> bool {
    use windows::Win32::Foundation::WAIT_TIMEOUT;
    use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else { return true };
        let r = WaitForSingleObject(h, most.as_millis() as u32);
        let _ = CloseHandle(h);
        r != WAIT_TIMEOUT
    }
}

/// Looks for a newer Evi with `check` until that worked once, or the Phoenix `pid` is over (the next
/// one looks again). At sign-in the PC's network often isn't up yet.
fn look_for_update(dir: &Path, pid: u32, pair: guard::Pair, check: impl Fn() -> Result<String, String>, wait: impl Fn(u32) -> std::time::Duration) {
    use guard::Event;
    use std::os::windows::fs::OpenOptionsExt;
    const DELETE_ON_CLOSE: u32 = 0x0400_0000;
    let mut failed = 0;
    loop {
        // Not at every click on Discord's icon
        if uninstalled() || guard::since(dir, pair, Event::Checked).is_some_and(|t| t <= std::time::Duration::from_secs(600)) {
            return;
        }
        // One starter at a time, or two would write and run the same Setup
        let turn = std::fs::OpenOptions::new().write(true).create(true).share_mode(0).custom_flags(DELETE_ON_CLOSE).open(dir.join("updating"));
        if !turn.as_ref().is_err_and(|e| e.raw_os_error() == Some(32)) {
            let r = check();
            let worked = r.is_ok();
            log(&format!("starter: updates: {}", r.unwrap_or_else(|e| e)));
            if worked {
                guard::note(dir, pair, Event::Checked);
                return;
            }
        }
        drop(turn);
        failed += 1;
        if ends_within(pid, wait(failed)) {
            return;
        }
    }
}

/// evi.rest's list of what's turned off (evi_core's pulls.rs), which Evi can't ask for when it's left
/// out: `answer` is kept for its next start. Whether it turns off a hook that wasn't off before.
fn keep_turned_off(data: &Path, answer: &serde_json::Value) -> Result<bool, String> {
    use serde_json::{json, Value};
    let Some(pulled) = answer.get("pulled").filter(|p| p.is_object()) else {
        return Err("evi.rest's answer has no list of what's turned off".into());
    };
    let hooks = answer.get("hooks").and_then(Value::as_array).cloned().unwrap_or_default();
    let path = data.join("phoenix-pulled.json");
    let now = json!({ "pulled": pulled, "hooks": hooks });
    let before: Value = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    if before == now {
        return Ok(false);
    }
    // Whole or not at all: Evi may read it while this writes
    let tmp = path.with_extension(format!("tmp-starter-{}", std::process::id()));
    std::fs::write(&tmp, now.to_string()).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("can't write {}: {e}", path.display())
    })?;
    let had = before.get("hooks").and_then(Value::as_array);
    Ok(hooks.iter().any(|h| !had.is_some_and(|b| b.contains(h))))
}

/// Asks evi.rest which of Evi's hooks are off. When that's news, the crashes before it don't count any
/// more: Evi is back at Discord's next start, without the hook.
fn look_for_turned_off(dir: &Path) -> Result<String, String> {
    use std::io::Read;
    let agent = ureq::AgentBuilder::new().timeout(std::time::Duration::from_secs(20)).user_agent("Evi-Phoenix").build();
    let r = agent.get("https://evi.rest/v1/phoenix/health").set("Accept", "application/json").call().map_err(|e| format!("couldn't ask what's turned off: {e}"))?;
    let mut body = Vec::new();
    r.into_reader().take(8 << 20).read_to_end(&mut body).map_err(|e| e.to_string())?;
    let answer = serde_json::from_slice(&body).map_err(|_| "evi.rest answered without JSON".to_string())?;
    if !keep_turned_off(&data::dir(), &answer)? {
        return Ok("nothing new is turned off".into());
    }
    guard::healthy(dir);
    Ok("evi.rest turned one of Evi's hooks off, so Evi is back the next time Discord starts".into())
}

/// Asks all of `asks` once; again only those that failed before
fn each_until_it_works<'a>(asks: Vec<Box<dyn Fn() -> Result<String, String> + 'a>>) -> impl Fn() -> Result<String, String> + 'a {
    let left = std::cell::RefCell::new(asks);
    move || {
        let (mut said, mut failed) = (Vec::new(), false);
        left.borrow_mut().retain(|ask| {
            let r = ask();
            let again = r.is_err();
            failed |= again;
            said.push(r.unwrap_or_else(|e| e));
            again
        });
        let said = said.join("; ");
        if failed { Err(said) } else { Ok(said) }
    }
}

/// Evi is left out of Discord: gets a newer Evi if there is one and what evi.rest turned off, and says
/// so once
fn rescue(dir: &Path, pid: u32, pair: guard::Pair) {
    use guard::Event;
    let update = {
        let dir = dir.to_path_buf();
        std::thread::spawn(move || {
            let ask = each_until_it_works(vec![Box::new(|| look_for_turned_off(&dir)), Box::new(|| update::check(VERSION))]);
            look_for_update(&dir, pid, pair, ask, update::wait)
        })
    };
    if guard::since(dir, pair, Event::Told).is_none() && guard::note(dir, pair, Event::Told) {
        message("Discord crashed right after starting, twice in a row, so Evi stays out of it for now. Discord opens without Evi.\n\nThere's nothing you need to do. Evi looks for an update by itself, and comes back with the next version or in a few hours.", false);
    }
    let _ = update.join();
}

/// The first minute (`most`) of the Phoenix `pid`. `heal` runs when it's over, as Discord may put its
/// own entries back in it; with Evi left out also right away.
fn first_minute(dir: &Path, pid: u32, pair: guard::Pair, with_evi: bool, most: std::time::Duration, heal: impl Fn() + Sync, rescue: impl FnOnce()) {
    if with_evi {
        watch(dir, pid, pair, true, most);
        heal();
        if guard::left_out(dir, pair) {
            rescue();
        }
    } else {
        heal();
        // `rescue` waits for the user to close its message
        std::thread::scope(|s| {
            s.spawn(|| {
                watch(dir, pid, pair, false, most);
                heal();
            });
            rescue();
        });
    }
}

/// `--heal --watch|--without <pid> <evi> <phoenix>`
fn guard_start(args: &[std::ffi::OsString]) -> Option<()> {
    let [_, what, pid, evi, phoenix] = args else { return None };
    let with_evi = what == "--watch";
    if !with_evi && what != "--without" {
        return None;
    }
    let id = |s: &std::ffi::OsString| u64::from_str_radix(s.to_str()?, 16).ok();
    let (pid, pair) = (pid.to_str()?.parse().ok()?, guard::Pair { evi: id(evi)?, phoenix: id(phoenix)? });
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let installed = inject::same_dir(&dir, &install_dir());
    let heal = || {
        if installed {
            heal();
        }
    };
    first_minute(&dir, pid, pair, with_evi, guard::HEALTHY, heal, || rescue(&dir, pid, pair));
    Some(())
}

/// Has the Phoenix builds that are here read now, in the background: at Discord's next start a slow
/// PC would have to wait for it, or start without most of Evi
fn read_ahead(starter: &Path, root: &Path) {
    use places::{answers, atlas::Atlas};
    use std::os::windows::process::CommandExt;
    const NO_WINDOW: u32 = 0x0800_0000;
    let Some(atlas) = Atlas::read(ATLAS) else { return };
    let key = answers::key(atlas.places.iter().copied());
    for dir in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let exe = dir.path().join("Discord.exe");
        if !dir.file_name().to_string_lossy().starts_with("phoenix-") {
            continue;
        }
        let Some(out) = inject::build_of(&exe).and_then(|b| answers::file(b, key)).filter(|f| !f.exists()) else { continue };
        let _ = out.parent().map(std::fs::create_dir_all);
        if let Err(e) = std::process::Command::new(starter).arg("--places").arg(&exe).arg(&out).arg(format!("{key:016x}")).creation_flags(NO_WINDOW).spawn() {
            log(&format!("starter: setup: {} isn't read yet: {e}", exe.display()));
        }
    }
}

/// Where Evi's hooks' places are in `exe`, into `out`. `key`: the list of places Evi asks about, so
/// one from another version of Evi than this isn't answered with this one's.
fn find_places(exe: &Path, out: &Path, key: &str) -> Result<(), String> {
    use places::{answers, atlas::Atlas, code::Program, find};
    let atlas = Atlas::read(ATLAS).ok_or("no atlas")?;
    if u64::from_str_radix(key, 16) != Ok(answers::key(atlas.places.iter().copied())) {
        return Err("this starter is for another version of Evi".into());
    }
    let found = find::find(&atlas, &Program::open(exe)?);
    let found = found.places.iter().map(|(&was, f)| (was, (f.at, f.sure()))).collect();
    // Whole or not at all: Evi may look while this writes
    let tmp = out.with_extension(format!("{}", std::process::id()));
    std::fs::write(&tmp, answers::write(&found)).and_then(|_| std::fs::rename(&tmp, out)).map_err(|e| format!("can't write {}: {e}", out.display()))
}

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let [what, exe, out, key] = &args[..] {
        if what == "--places" {
            if let Err(e) = find_places(Path::new(exe), Path::new(out), &key.to_string_lossy()) {
                log(&format!("starter: places: {e}"));
                std::process::exit(1);
            }
            return;
        }
    }
    if guard_start(&args).is_some() {
        return;
    }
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
            heal();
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

    /// Sign-in: what Update.exe would pass on goes to Discord's launcher; its other commands stay its own
    #[test]
    fn update_exe_only_gives_way_when_it_starts_discord() {
        let u = r#""C:\Users\A B\AppData\Local\Discord\Update.exe""#;
        let of = |args: &str| started_by_update(&format!("{u} {args}"));
        assert!(is_update(u) && is_update(r"C:\Discord\update.exe --processStart Discord.exe"));
        assert!(!is_update(r#""C:\Users\A B\AppData\Local\Discord\Discord.exe" --url -- "discord://Update.exe""#));
        let some = |s: &str| Some(s.to_string());
        assert_eq!(of("--processStart Discord.exe"), some(""));
        assert_eq!(of(r#"--processStart Discord.exe --process-start-args "--start-inactive""#), some("--start-inactive"));
        assert_eq!(of("--processStart Discord.exe --process-start-args --start-minimized"), some("--start-minimized"));
        assert_eq!(of(r#"--process-start-args "--start-inactive --start-minimized" --processStart "discord.exe""#), some("--start-inactive --start-minimized"));
        assert_eq!(of(r#"--processStart Discord.exe -a "--url -- \"discord://a b\"""#), some(r#"--url -- "discord://a b""#));
        assert_eq!(of(r#"--processStart Discord.exe --process-start-args """#), some(""));
        for other in [
            "",
            "--uninstall",
            "--uninstall -s",
            "--update https://example.com",
            "--processStartAndWait Discord.exe",
            "--processStart",
            "--processStart Other.exe",
            "--processStart Discord.exe --process-start-args",
            "--processStart Discord.exe --processStart Discord.exe",
            "--processStart Discord.exe --start-inactive",
            "--processStart Discord.exe --uninstall",
            "--process-start-args --start-inactive",
        ] {
            assert_eq!(of(other), None, "{other}");
        }
    }

    /// Stand-ins that end like a closed, a killed and a crashed Discord
    #[test]
    fn only_a_crash_is_noted() {
        use guard::{left_out, Pair};
        use std::os::windows::process::CommandExt;
        use std::time::Duration;
        let dir = std::env::temp_dir().join(format!("evi-watch-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pair = Pair { evi: 1, phoenix: 2 };
        let run = |code: u32, with_evi: bool| {
            let mut c = std::process::Command::new("cmd.exe").args(["/c", "exit", &(code as i32).to_string()]).creation_flags(0x0800_0000).spawn().unwrap();
            watch(&dir, c.id(), pair, with_evi, Duration::from_secs(30));
            assert_eq!(c.wait().unwrap().code(), Some(code as i32));
        };
        for closed in [0, 1, 0x4001_0004, u32::MAX] {
            run(closed, true);
            run(closed, true);
            assert!(!left_out(&dir, pair));
        }
        run(0xc000_0005, true);
        run(0, true);
        assert!(!left_out(&dir, pair));
        run(0xc000_0409, true);
        assert!(left_out(&dir, pair));
        // It crashes without Evi too
        run(0xc000_0005, false);
        assert!(!left_out(&dir, pair));
        run(0xc000_0005, true);
        assert!(left_out(&dir, pair));
        // One that's still open after its first minute
        let mut c = std::process::Command::new("ping.exe").args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).creation_flags(0x0800_0000).spawn().unwrap();
        watch(&dir, c.id(), pair, true, Duration::from_millis(200));
        assert!(!left_out(&dir, pair));
        let _ = c.kill();
        let _ = c.wait();
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn quiet_command(program: &str, args: &[&str]) -> std::process::Child {
        use std::os::windows::process::CommandExt;
        std::process::Command::new(program).args(args).stdout(std::process::Stdio::null()).creation_flags(0x0800_0000).spawn().unwrap()
    }

    /// Discord's entries are repaired after a start that crashed, and around one without Evi, also
    /// while its message is still open
    #[test]
    fn entries_are_repaired_when_evi_cannot() {
        use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
        use std::time::Duration;
        let dir = std::env::temp_dir().join(format!("evi-minute-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pair = guard::Pair { evi: 1, phoenix: 2 };
        let healed = AtomicU32::new(0);
        let heal = || {
            healed.fetch_add(1, SeqCst);
        };
        let most = Duration::from_secs(30);
        let crash = (0xc000_0005u32 as i32).to_string();
        let rescued = AtomicU32::new(0);
        for n in 1..=2 {
            let mut c = quiet_command("cmd.exe", &["/c", "exit", &crash]);
            first_minute(&dir, c.id(), pair, true, most, heal, || {
                assert_eq!(healed.load(SeqCst), 2);
                rescued.fetch_add(1, SeqCst);
            });
            assert_eq!((healed.load(SeqCst), rescued.load(SeqCst)), (n, n / 2));
            let _ = c.wait();
        }
        let mut c = quiet_command("cmd.exe", &["/c", "exit", "0"]);
        first_minute(&dir, c.id(), pair, false, most, heal, || {
            assert!(healed.load(SeqCst) >= 3);
            let t = std::time::Instant::now();
            while healed.load(SeqCst) < 4 {
                assert!(t.elapsed() < most, "not repaired while the message is open");
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        assert_eq!(healed.load(SeqCst), 4);
        let _ = c.wait();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_check_is_repeated_until_it_works() {
        use guard::Event;
        use std::cell::Cell;
        use std::time::Duration;
        let dir = std::env::temp_dir().join(format!("evi-look-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pair = guard::Pair { evi: 1, phoenix: 2 };
        let soon = |_| Duration::from_millis(20);
        let tries = Cell::new(0);
        let works_at = |n: u32| {
            let (tries, dir) = (&tries, &dir);
            move || {
                // Another starter can't get in while this one checks
                assert!(std::fs::File::open(dir.join("updating")).is_err());
                tries.set(tries.get() + 1);
                if tries.get() < n { Err("no network".to_string()) } else { Ok("newest".to_string()) }
            }
        };
        let mut c = quiet_command("ping.exe", &["-n", "60", "127.0.0.1"]);
        look_for_update(&dir, c.id(), pair, works_at(3), soon);
        assert_eq!(tries.get(), 3);
        assert!(guard::since(&dir, pair, Event::Checked).is_some() && !dir.join("updating").exists());
        // Just checked: not again
        look_for_update(&dir, c.id(), pair, works_at(1), soon);
        assert_eq!(tries.get(), 3);
        // Another starter is checking: waits for it, then sees that it's done
        guard::healthy(&dir);
        {
            use std::os::windows::fs::OpenOptionsExt;
            let other = std::fs::OpenOptions::new().write(true).create(true).share_mode(0).open(dir.join("updating")).unwrap();
            let waits = Cell::new(0);
            look_for_update(&dir, c.id(), pair, works_at(1), |n| {
                waits.set(n);
                guard::note(&dir, pair, Event::Checked);
                Duration::from_millis(20)
            });
            assert_eq!((waits.get(), tries.get()), (1, 3));
            drop(other);
        }
        // Discord is over: one try, and the next start isn't kept from trying
        guard::healthy(&dir);
        let _ = c.kill();
        let _ = c.wait();
        look_for_update(&dir, c.id(), pair, works_at(u32::MAX), |_| Duration::from_secs(3600));
        assert_eq!(tries.get(), 4);
        assert!(guard::since(&dir, pair, Event::Checked).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Left out, Evi still gets to know that evi.rest turned the hook off that crashed it
    #[test]
    fn what_is_turned_off_is_kept_for_evi() {
        use serde_json::{json, Value};
        let dir = std::env::temp_dir().join(format!("evi-off-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let kept = || serde_json::from_str::<Value>(&std::fs::read_to_string(dir.join("phoenix-pulled.json")).unwrap()).unwrap();
        let hook = |id: &str| json!({ "id": id, "builds": "all", "evi": "all", "reason": "Crashes" });
        let none = json!({ "pulled": {}, "hooks": [] });
        assert_eq!(keep_turned_off(&dir, &none), Ok(false));
        assert_eq!(kept(), none);
        // A plugin: Evi hears of it, but it isn't why Evi was left out
        let plugin = json!({ "pulled": { "a": { "versions": "all", "reason": "Broken", "at": 5.0 } }, "hooks": [] });
        assert_eq!(keep_turned_off(&dir, &plugin), Ok(false));
        assert_eq!(kept(), plugin);
        let one = json!({ "pulled": {}, "hooks": [hook("tint")] });
        assert_eq!(keep_turned_off(&dir, &one), Ok(true));
        assert_eq!(keep_turned_off(&dir, &one), Ok(false));
        assert_eq!(keep_turned_off(&dir, &json!({ "pulled": {}, "hooks": [hook("tint"), hook("label")] })), Ok(true));
        // Turned on again
        assert_eq!(keep_turned_off(&dir, &one), Ok(false));
        for bad in [json!({}), json!([]), json!({ "error": "busy" })] {
            assert!(keep_turned_off(&dir, &bad).is_err());
        }
        assert_eq!(kept(), one);
        // An evi.rest that doesn't know about hooks
        assert_eq!(keep_turned_off(&dir, &json!({ "plugins": {}, "pulled": {} })), Ok(false));
        assert_eq!(kept(), none);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_what_failed_is_asked_again() {
        use std::cell::Cell;
        let (a, b) = (Cell::new(0), Cell::new(0));
        let count = |c: &Cell<u32>, works_at: u32| {
            c.set(c.get() + 1);
            if c.get() < works_at { Err("no".to_string()) } else { Ok("yes".to_string()) }
        };
        let ask = each_until_it_works(vec![Box::new(|| count(&a, 3)), Box::new(|| count(&b, 1))]);
        assert_eq!([ask(), ask(), ask()], [Err("no; yes".into()), Err("no".into()), Ok("yes".into())]);
        assert_eq!((a.get(), b.get()), (3, 1));
    }

    #[test]
    #[ignore = "alone, as it moves LOCALAPPDATA; needs EVI_STARTER (evi_starter.exe) and EVI_DISCORD (a Discord.exe)"]
    fn setup_reads_the_phoenix_that_is_here() {
        let dir = std::env::temp_dir().join(format!("evi-ahead-test-{}", std::process::id()));
        let phoenix = dir.join(r"Discord\phoenix-1");
        std::fs::create_dir_all(&phoenix).unwrap();
        std::env::set_var("LOCALAPPDATA", &dir);
        let exe = phoenix.join("Discord.exe");
        std::fs::hard_link(std::env::var_os("EVI_DISCORD").unwrap(), &exe).unwrap();
        read_ahead(Path::new(&std::env::var_os("EVI_STARTER").unwrap()), &dir.join("Discord"));
        let key = places::answers::key(places::atlas::Atlas::read(ATLAS).unwrap().places);
        let out = places::answers::file(inject::build_of(&exe).unwrap(), key).unwrap();
        let t = std::time::Instant::now();
        while !out.exists() && t.elapsed() < std::time::Duration::from_secs(60) {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(places::answers::parse(&std::fs::read_to_string(&out).unwrap()).unwrap().len() > 1000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sha256_is_sha256() {
        assert_eq!(tabs::store::sha256(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
