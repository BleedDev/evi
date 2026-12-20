//! evi_phoenix: starts Discord Phoenix with Evi applied.
//!
//! Today that means themes: Phoenix keeps its colours in an embedded JSON document, so
//! the launcher starts Phoenix suspended, rewrites colours in its memory and resumes it.
//! Discord.exe on disk is never touched, so Discord's updater and signature checks are unaffected.
//!
//! Usage: evi_phoenix [--theme file.theme.css] [--exe path\to\Discord.exe] [--dry-run] [-- phoenix args...]
//! Default theme file: %APPDATA%\Evi\phoenix\theme.css (skipped if missing).

mod evitheme;
mod mana;
mod theme;

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Diagnostics::Debug::{ReadProcessMemory, WriteProcessMemory};
use windows::Win32::System::Memory::{VirtualProtectEx, PAGE_PROTECTION_FLAGS, PAGE_READWRITE};
use windows::Win32::System::Threading::{
    CreateProcessW, ResumeThread, CREATE_SUSPENDED, PROCESS_INFORMATION, STARTUPINFOW,
};

#[repr(C)]
struct ProcessBasicInformation {
    exit_status: isize,
    peb: *mut c_void,
    affinity: usize,
    base_priority: isize,
    pid: usize,
    parent_pid: usize,
}

#[link(name = "ntdll")]
extern "system" {
    fn NtQueryInformationProcess(h: HANDLE, class: u32, info: *mut c_void, len: u32, ret: *mut u32) -> i32;
}

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Newest `%LOCALAPPDATA%\Discord\phoenix-<version>\Discord.exe`.
fn find_phoenix() -> Option<PathBuf> {
    let root = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Discord");
    let mut best: Option<(Vec<u64>, PathBuf)> = None;
    for e in std::fs::read_dir(&root).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(ver) = name.strip_prefix("phoenix-") else { continue };
        let exe = e.path().join("Discord.exe");
        if !exe.is_file() {
            continue;
        }
        let v: Vec<u64> = ver.split('.').map(|p| p.parse().unwrap_or(0)).collect();
        if best.as_ref().map_or(true, |(bv, _)| v > *bv) {
            best = Some((v, exe));
        }
    }
    best.map(|b| b.1)
}

/// Phoenix allows one copy: a second start just hands over to the open one, without Evi.
fn phoenix_running(exe: &Path) -> bool {
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", "Get-Process Discord -ErrorAction SilentlyContinue | ForEach-Object { $_.Path }"])
        .output();
    let Ok(out) = out else { return false };
    let want = exe.to_string_lossy().to_lowercase();
    String::from_utf8_lossy(&out.stdout).lines().any(|l| l.trim().to_lowercase() == want)
}

/// File offset → RVA using the PE section table.
fn file_offset_to_rva(exe: &Path, off: u64) -> Result<u64, String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(exe).map_err(|e| e.to_string())?;
    let mut h = vec![0u8; 0x2000];
    f.read_exact(&mut h).map_err(|e| e.to_string())?;
    let _ = f.seek(SeekFrom::Start(0));
    let u16_at = |o: usize| u16::from_le_bytes([h[o], h[o + 1]]) as usize;
    let u32_at = |o: usize| u32::from_le_bytes([h[o], h[o + 1], h[o + 2], h[o + 3]]) as u64;
    let pe = u32_at(0x3c) as usize;
    let nsec = u16_at(pe + 6);
    let opt = u16_at(pe + 20);
    for i in 0..nsec {
        let s = pe + 24 + opt + 40 * i;
        let va = u32_at(s + 12);
        let raw_size = u32_at(s + 16);
        let raw_ptr = u32_at(s + 20);
        if off >= raw_ptr && off < raw_ptr + raw_size {
            return Ok(va + off - raw_ptr);
        }
    }
    Err("theme JSON isn't inside any section".into())
}

/// --inject <pid> <dll>: loads a DLL into a running Phoenix (for testing builds without a restart).
fn inject_running() -> Option<Result<(), String>> {
    let a: Vec<String> = std::env::args().collect();
    if a.get(1).map(String::as_str) != Some("--inject") {
        return None;
    }
    Some((|| {
        use windows::Win32::System::Threading::{OpenProcess, PROCESS_ALL_ACCESS};
        let pid: u32 = a.get(2).and_then(|p| p.parse().ok()).ok_or("--inject <pid> <dll>")?;
        let dll = PathBuf::from(a.get(3).ok_or("--inject <pid> <dll>")?);
        unsafe {
            let h = OpenProcess(PROCESS_ALL_ACCESS, false, pid).map_err(|e| format!("open {pid}: {e}"))?;
            let r = load_dll(h, &dll);
            let _ = CloseHandle(h);
            println!("injected {}", r?.display());
        }
        Ok(())
    })())
}

fn run() -> Result<(), String> {
    if let Some(r) = inject_running() {
        return r;
    }
    let mut args = std::env::args().skip(1);
    let mut theme_path: Option<PathBuf> = None;
    let mut exe: Option<PathBuf> = None;
    let mut dry = false;
    let mut dll: Option<PathBuf> = None;
    let mut passthrough: Vec<String> = Vec::new();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--theme" => theme_path = Some(args.next().ok_or("--theme needs a file")?.into()),
            "--exe" => exe = Some(args.next().ok_or("--exe needs a path")?.into()),
            "--dry-run" => dry = true,
            "--dll" => dll = Some(args.next().ok_or("--dll needs a path")?.into()),
            "--" => passthrough.extend(args.by_ref()),
            other => return Err(format!("unknown option {other}")),
        }
    }
    let exe = exe.or_else(find_phoenix).ok_or("Discord Phoenix isn't installed (no %LOCALAPPDATA%\\Discord\\phoenix-*)")?;
    println!("phoenix: {}", exe.display());
    // Next to the launcher: Evi inside Phoenix (evi_core.dll: its settings section and pages)
    let here = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf));
    let sibling = |name: &str| here.as_ref().map(|h| h.join(name)).filter(|p| p.is_file());
    let dll = dll.or_else(|| sibling("evi_core.dll"));
    if !dry && phoenix_running(&exe) {
        return Err("Discord Phoenix is already open. Quit it (tray icon > Quit Discord), then run this again.".into());
    }

    // The theme CSS: a file given on the command line, else Evi's own themes and Quick CSS
    let theme_css: Option<(String, String)> = match &theme_path {
        Some(tp) => Some((std::fs::read_to_string(tp).map_err(|e| format!("read {}: {e}", tp.display()))?, tp.display().to_string())),
        None => evitheme::css().map(|(css, from)| (css, from.join(" + "))),
    };

    // Work out the patched theme JSON before starting anything.
    let mut patch: Option<(u64, Vec<u8>)> = None;
    if let Some((css, label)) = &theme_css {
        let mut json = mana::locate(&exe)?;
        let base = json.colours();
        let parsed = theme::parse(css);
        let (edits, unknown, unreadable) = theme::resolve(&parsed, &base);
        let n = json.apply(&edits);
        let tokens: usize = edits.values().map(|m| m.len()).max().unwrap_or(0);
        let themes: Vec<&str> = mana::THEME_IDS.iter().copied().filter(|t| edits.get(t).is_some_and(|m| !m.is_empty())).collect();
        println!("theme: {label} sets {tokens} Phoenix colours in {} ({n} values)", themes.join(", "));
        if !unknown.is_empty() {
            let shown: Vec<_> = unknown.iter().take(12).cloned().collect();
            println!(
                "theme: {} variables aren't Phoenix colours (helpers or old names): {}{}",
                unknown.len(),
                shown.join(", "),
                if unknown.len() > 12 { ", ..." } else { "" }
            );
        }
        for u in unreadable.iter().take(8) {
            println!("theme: can't read the colour in {u}");
        }
        if n > 0 {
            patch = Some((file_offset_to_rva(&exe, json.file_offset)?, json.bytes));
        }
    }
    if dry {
        println!("dry run: not starting Phoenix");
        return Ok(());
    }

    let dir = exe.parent().unwrap();
    let mut cmd = format!("\"{}\"", exe.display());
    for a in &passthrough {
        cmd.push_str(&format!(" \"{}\"", a.replace('"', "\\\"")));
    }
    let mut cmdw: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
    let exew = wide(exe.as_os_str());
    let dirw = wide(dir.as_os_str());

    unsafe {
        let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
        let mut pi = PROCESS_INFORMATION::default();
        CreateProcessW(
            PCWSTR(exew.as_ptr()),
            PWSTR(cmdw.as_mut_ptr()),
            None,
            None,
            false,
            CREATE_SUSPENDED,
            None,
            PCWSTR(dirw.as_ptr()),
            &si,
            &mut pi,
        )
        .map_err(|e| format!("start Phoenix: {e}"))?;

        let result = (|| -> Result<(), String> {
            let Some((rva, bytes)) = &patch else { return Ok(()) };
            let mut pbi: ProcessBasicInformation = std::mem::zeroed();
            let st = NtQueryInformationProcess(
                pi.hProcess,
                0,
                &mut pbi as *mut _ as *mut c_void,
                std::mem::size_of::<ProcessBasicInformation>() as u32,
                std::ptr::null_mut(),
            );
            if st != 0 {
                return Err(format!("NtQueryInformationProcess {st:#x}"));
            }
            let mut base: u64 = 0;
            ReadProcessMemory(
                pi.hProcess,
                (pbi.peb as usize + 0x10) as *const c_void,
                &mut base as *mut u64 as *mut c_void,
                8,
                None,
            )
            .map_err(|e| format!("read image base: {e}"))?;
            let addr = (base + rva) as *const c_void;
            // Make sure we're overwriting the document we read from disk.
            let mut check = vec![0u8; 32];
            ReadProcessMemory(pi.hProcess, addr, check.as_mut_ptr() as *mut c_void, 32, None)
                .map_err(|e| format!("read theme JSON: {e}"))?;
            if !check.starts_with(b"{\n  \"name\": \"Mana\"") {
                return Err("theme JSON isn't where the file says it is".into());
            }
            let mut old = PAGE_PROTECTION_FLAGS(0);
            VirtualProtectEx(pi.hProcess, addr, bytes.len(), PAGE_READWRITE, &mut old)
                .map_err(|e| format!("unprotect: {e}"))?;
            let w = WriteProcessMemory(pi.hProcess, addr, bytes.as_ptr() as *const c_void, bytes.len(), None);
            let mut tmp = PAGE_PROTECTION_FLAGS(0);
            let _ = VirtualProtectEx(pi.hProcess, addr, bytes.len(), old, &mut tmp);
            w.map_err(|e| format!("write theme: {e}"))?;
            println!("theme: applied");
            Ok(())
        })();

        if let Err(e) = result {
            // A failed write leaves the original bytes, so Phoenix still starts normally.
            eprintln!("theme not applied, starting Phoenix without it: {e}");
        }
        // Evi loads before any of Phoenix's own code runs (an APC on its first thread runs as the
        // loader finishes), so it sees Phoenix set up its windows and can draw in them
        let mut early = false;
        if let Some(d) = &dll {
            match queue_dll(pi.hProcess, pi.hThread, d) {
                Ok(p) => {
                    early = true;
                    println!("evi: loads with Phoenix ({})", p.display());
                }
                Err(e) => eprintln!("evi: can't load early ({e}), loading after start"),
            }
        }
        ResumeThread(pi.hThread);
        println!("started Phoenix (pid {})", pi.dwProcessId);
        if let (Some(d), false) = (&dll, early) {
            match load_dll(pi.hProcess, d) {
                Ok(p) => println!("evi: loaded {} (its pages need Evi to load early)", p.display()),
                Err(e) => eprintln!("evi: couldn't load {}: {e}", d.display()),
            }
        }
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
    }
    Ok(())
}

/// Copies Evi's DLL (a loaded DLL locks its file, so a uniquely named copy is loaded, which leaves
/// the original free to rebuild) and writes its path into Phoenix. Returns (copy, remote path,
/// LoadLibraryW).
unsafe fn stage_dll(process: HANDLE, dll: &Path) -> Result<(PathBuf, *mut c_void, unsafe extern "system" fn() -> isize), String> {
    use windows::core::s;
    use windows::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    use windows::Win32::System::Memory::{VirtualAllocEx, MEM_COMMIT, MEM_RESERVE};

    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let copy = std::env::temp_dir().join(format!("evi_core-{stamp}.dll"));
    std::fs::copy(dll, &copy).map_err(|e| format!("copy: {e}"))?;
    let path = wide(copy.as_os_str());
    let bytes = path.len() * 2;
    let mem = VirtualAllocEx(process, None, bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    if mem.is_null() {
        return Err("VirtualAllocEx failed".into());
    }
    WriteProcessMemory(process, mem, path.as_ptr() as *const c_void, bytes, None).map_err(|e| e.to_string())?;
    let k32 = GetModuleHandleA(s!("kernel32.dll")).map_err(|e| e.to_string())?;
    let load = GetProcAddress(k32, s!("LoadLibraryW")).ok_or("no LoadLibraryW")?;
    Ok((copy, mem, load))
}

/// Queues LoadLibraryW on Phoenix's suspended first thread: it runs when the loader is done with
/// Phoenix's imports, before Phoenix's entry point.
unsafe fn queue_dll(process: HANDLE, thread: HANDLE, dll: &Path) -> Result<PathBuf, String> {
    use windows::Win32::System::Threading::QueueUserAPC;
    let (copy, mem, load) = stage_dll(process, dll)?;
    if QueueUserAPC(Some(std::mem::transmute(load)), thread, mem as usize) == 0 {
        return Err("QueueUserAPC failed".into());
    }
    Ok(copy)
}

/// Loads Evi's DLL into a running Phoenix.
unsafe fn load_dll(process: HANDLE, dll: &Path) -> Result<PathBuf, String> {
    use windows::Win32::System::Threading::{CreateRemoteThread, WaitForSingleObject};
    let (copy, mem, load) = stage_dll(process, dll)?;
    let thread = CreateRemoteThread(process, None, 0, Some(std::mem::transmute(load)), Some(mem), 0, None)
        .map_err(|e| format!("CreateRemoteThread: {e}"))?;
    WaitForSingleObject(thread, 10_000);
    let _ = CloseHandle(thread);
    Ok(copy)
}

fn main() {
    let result = run();
    if let Err(e) = &result {
        eprintln!("evi_phoenix: {e}");
    }
    // Started from Explorer, the window would close before anything could be read
    if std::env::var_os("PROMPT").is_none() {
        std::thread::sleep(std::time::Duration::from_secs(if result.is_ok() { 3 } else { 10 }));
    }
    if result.is_err() {
        std::process::exit(1);
    }
}
