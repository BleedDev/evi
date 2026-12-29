//! Loading a DLL into a process that was just made suspended, before any of its own code runs:
//! LoadLibraryW queued as an APC on its first thread runs as the loader finishes the process's
//! imports, before its entry point (an "early-bird" APC). The starter, evi_chain and evi_core do it.

#[cfg(windows)]
use std::ffi::c_void;
use std::path::Path;

#[cfg(windows)]
use windows::core::s;
#[cfg(windows)]
use windows::Win32::Foundation::HANDLE;
#[cfg(windows)]
use windows::Win32::System::Diagnostics::Debug::WriteProcessMemory;
#[cfg(windows)]
use windows::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
#[cfg(windows)]
use windows::Win32::System::Memory::{VirtualAllocEx, MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE};
#[cfg(windows)]
use windows::Win32::System::Threading::QueueUserAPC;

/// The first bytes of a program file or DLL: its headers
fn headers(file: &Path) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut f = Vec::new();
    std::fs::File::open(file).ok()?.take(0x2000).read_to_end(&mut f).ok()?;
    Some(f)
}

fn u32_at(f: &[u8], i: usize) -> Option<usize> {
    Some(u32::from_le_bytes(f.get(i..i + 4)?.try_into().ok()?) as usize)
}

fn u16_at(f: &[u8], i: usize) -> Option<usize> {
    Some(u16::from_le_bytes(f.get(i..i + 2)?.try_into().ok()?) as usize)
}

/// Where the PE header is
#[cfg(windows)]
fn pe(f: &[u8]) -> Option<usize> {
    let pe = u32_at(f, 0x3c)?;
    (u32_at(f, pe)? == 0x4550).then_some(pe)
}

/// The build of a program file or library: as evi_core's `scan::Image` has it for the running Phoenix
#[cfg(not(windows))]
pub fn build_of(file: &Path) -> Option<u64> {
    elf_build(&headers(file)?)
}

/// The first 8 bytes of a Linux program's GNU build id, in `f`, its first bytes
#[cfg(any(not(windows), test))]
fn elf_build(f: &[u8]) -> Option<u64> {
    // 64-bit, little-endian
    f.strip_prefix(b"\x7fELF\x02\x01")?;
    let (first, each, count) = (u32_at(f, 0x20)?, u16_at(f, 0x36)?, u16_at(f, 0x38)?);
    // Notes (4), at their place in the file and as long as they are
    let segments = (0..count).filter_map(|n| first.checked_add(n * each)).filter(|&s| u32_at(f, s) == Some(4));
    segments.filter_map(|s| build_id(f.get(u32_at(f, s + 8)?..)?, u32_at(f, s + 0x20)?)).next()
}

#[cfg(any(not(windows), test))]
fn build_id(notes: &[u8], len: usize) -> Option<u64> {
    let mut notes = &notes[..len.min(notes.len())];
    loop {
        let (name, desc) = (u32_at(notes, 0)?, u32_at(notes, 4)?);
        let at = name.checked_add(15)? & !3;
        if u32_at(notes, 8)? == 3 && desc >= 8 && notes.get(12..at)? == b"GNU\0" {
            return Some(u64::from_be_bytes(notes.get(at..at + 8)?.try_into().ok()?));
        }
        notes = notes.get(at.checked_add(desc.checked_add(3)? & !3)?..)?;
    }
}

/// The build of a program file or DLL: as evi_core's `scan::Image` has it for the running Phoenix
#[cfg(windows)]
pub fn build_of(file: &Path) -> Option<u64> {
    let f = headers(file)?;
    let pe = pe(&f)?;
    let first = pe + 24 + u16_at(&f, pe + 20)?;
    let mut id = 0xcbf2_9ce4_8422_2325u64;
    for part in [pe + 8..pe + 12, pe + 80..pe + 84, pe + 88..pe + 92, first..first + 40 * u16_at(&f, pe + 6)?] {
        for &b in f.get(part)? {
            id = (id ^ b as u64).wrapping_mul(0x100_0000_01b3);
        }
    }
    Some(id)
}

/// A program file for x64, as Evi's DLLs are
#[cfg(windows)]
fn is_x64(exe: &Path) -> bool {
    headers(exe).and_then(|f| u16_at(&f, pe(&f)? + 4)) == Some(0x8664)
}

/// Queues LoadLibraryW(dll) on the suspended `thread` of `process`. Any but an x64 program is left
/// untouched: Discord's Update.exe is a 32-bit one, where LoadLibraryW is at another address, and it
/// crashed there at every sign-in.
#[cfg(windows)]
pub unsafe fn queue_dll(process: HANDLE, thread: HANDLE, dll: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    if !image_path(process).is_some_and(|exe| is_x64(&exe)) {
        return Err("it isn't a 64-bit program".into());
    }
    let path: Vec<u16> = dll.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let bytes = path.len() * 2;
    let mem = VirtualAllocEx(process, None, bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    if mem.is_null() {
        return Err("VirtualAllocEx failed".into());
    }
    WriteProcessMemory(process, mem, path.as_ptr() as *const c_void, bytes, None).map_err(|e| format!("WriteProcessMemory: {e}"))?;
    // kernel32 is at the same address in every process of a boot
    let k32 = GetModuleHandleA(s!("kernel32.dll")).map_err(|e| e.to_string())?;
    let load = GetProcAddress(k32, s!("LoadLibraryW")).ok_or("no LoadLibraryW")?;
    if QueueUserAPC(Some(std::mem::transmute(load)), thread, mem as usize) == 0 {
        return Err("QueueUserAPC failed".into());
    }
    Ok(())
}

/// The full path of a process's image
#[cfg(windows)]
pub unsafe fn image_path(process: HANDLE) -> Option<std::path::PathBuf> {
    use windows::core::PWSTR;
    use windows::Win32::System::Threading::{QueryFullProcessImageNameW, PROCESS_NAME_WIN32};
    let mut buf = vec![0u16; 1024];
    let mut n = buf.len() as u32;
    QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n).ok()?;
    Some(std::path::PathBuf::from(String::from_utf16_lossy(&buf[..n as usize])))
}

/// Discord's Phoenix: `<Discord>\phoenix-<version>\Discord.exe`, where `<Discord>` is the folder of
/// Discord's launcher (`root`)
#[cfg(windows)]
pub fn is_phoenix(root: &Path, exe: &Path) -> bool {
    let name_ok = exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case("Discord.exe"));
    let dir = exe.parent();
    let in_phoenix = dir.and_then(|d| d.file_name()).and_then(|n| n.to_str()).is_some_and(|n| n.to_ascii_lowercase().starts_with("phoenix-"));
    let under_root = dir.and_then(|d| d.parent()).is_some_and(|p| same_dir(p, root));
    name_ok && in_phoenix && under_root
}

/// Discord's Phoenix: `phoenix-<version>/bin/discord-phoenix` in the folder Discord's launcher keeps its
/// clients in (`root`, ~/.config/discord), or the script beside `bin` that starts it
#[cfg(not(windows))]
pub fn is_phoenix(root: &Path, exe: &Path) -> bool {
    let Ok(rest) = exe.strip_prefix(root) else { return false };
    let parts: Vec<_> = rest.iter().map(|p| p.to_str().unwrap_or_default()).collect();
    matches!(parts[..], [v, "bin", "discord-phoenix"] | [v, "Discord"] if v.starts_with("phoenix-"))
}

/// One of Discord's launchers, right in the folder it's installed in (/usr/share/discord)
#[cfg(not(windows))]
pub fn is_launcher(root: &Path, exe: &Path) -> bool {
    let name = exe.file_name().and_then(|n| n.to_str());
    matches!(name, Some("discord" | "Discord" | "updater_bootstrap")) && exe.parent().is_some_and(|p| same_dir(p, root))
}

/// One of Discord's launchers: an .exe right in `<Discord>` (Discord.exe, Update.exe, updater_bootstrap.exe)
#[cfg(windows)]
pub fn is_launcher(root: &Path, exe: &Path) -> bool {
    exe.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) && exe.parent().is_some_and(|p| same_dir(p, root))
}

/// (names that differ only in case are two folders on Linux)
pub fn same_dir(a: &Path, b: &Path) -> bool {
    #[cfg(not(windows))]
    return a.components().eq(b.components());
    #[cfg(windows)]
    same_name(a, b)
}

#[cfg(windows)]
fn same_name(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().trim_end_matches(['\\', '/']).to_ascii_lowercase();
    norm(a) == norm(b)
}

/// Evi's log, in %TEMP%
pub const LOG: &str = "evi_phoenix.log";
/// Unit tests' own, so they don't write into the log of the Evi that's in use
pub const TESTS_LOG: &str = "evi_phoenix_tests.log";

/// Appends a line to Evi's log
pub fn log(line: &str) {
    log_to(if cfg!(test) { TESTS_LOG } else { LOG }, line);
}

/// Appends a line to the log `name` in %TEMP%, in one write, as others append to it too. For crates
/// with tests of their own: this one isn't built as a test for those.
pub fn log_to(name: &str, line: &str) {
    use std::io::Write;
    let path = std::env::var_os("EVI_PHOENIX_LOG").map_or_else(|| std::env::temp_dir().join(name), std::path::PathBuf::from);
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(format!("[{ms}] {line}\n").as_bytes());
    }
}

#[cfg(test)]
mod elf_tests {
    use super::*;

    #[test]
    fn reads_a_linux_programs_build() {
        let mut f = vec![0u8; 0x200];
        let mut put = |at: usize, b: &[u8]| f[at..at + b.len()].copy_from_slice(b);
        put(0, b"\x7fELF\x02\x01");
        put(0x20, &0x40u32.to_le_bytes());
        put(0x36, &56u16.to_le_bytes());
        put(0x38, &2u16.to_le_bytes());
        // Something to load, then the notes: one that isn't the build id before the one that is
        put(0x40, &1u32.to_le_bytes());
        put(0x78, &4u32.to_le_bytes());
        put(0x80, &0x100u32.to_le_bytes());
        put(0x98, &0x40u32.to_le_bytes());
        for (at, kind, len) in [(0x100, 5u32, 4u32), (0x114, 3, 20)] {
            put(at, &4u32.to_le_bytes());
            put(at + 4, &len.to_le_bytes());
            put(at + 8, &kind.to_le_bytes());
            put(at + 12, b"GNU\0");
        }
        put(0x124, &[0x67, 0x41, 0xc1, 0x72, 5, 0x9e, 0x14, 0xe0]);
        assert_eq!(elf_build(&f), Some(0x6741c172059e14e0));
        // Cut off or not a program: nothing, and never past its end
        for n in 0..0x12c {
            assert_eq!(elf_build(&f[..n]), None, "{n}");
        }
        f[0x98] = 0x14;
        assert_eq!(elf_build(&f), None);
        // Lengths that make no sense
        f[0x98] = 0x40;
        f[0x100..0x108].fill(0xff);
        assert_eq!(elf_build(&f), None);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn knows_discords_programs() {
        let at = Path::new("/home/a/.config/discord");
        for exe in ["phoenix-2.0.102204/bin/discord-phoenix", "phoenix-2.0.102204/Discord"] {
            assert!(is_phoenix(at, &at.join(exe)), "{exe}");
        }
        for exe in ["phoenix/bin/discord-phoenix", "phoenix-2/bin/other", "0.0.90/Discord", "phoenix-2/lib/bin/discord-phoenix", "Discord"] {
            assert!(!is_phoenix(at, &at.join(exe)), "{exe}");
        }
        assert!(!is_phoenix(at, Path::new("/tmp/phoenix-2/Discord")));
        let installed = Path::new("/usr/share/discord");
        assert!(is_launcher(installed, &installed.join("discord")) && is_launcher(Path::new("/usr/share/discord/"), &installed.join("updater_bootstrap")));
        assert!(!is_launcher(installed, &installed.join("libffmpeg.so")) && !is_launcher(installed, Path::new("/usr/bin/discord")));
        assert!(!same_dir(Path::new("/home/a/Discord"), Path::new("/home/a/discord")));
        // This test's own program has one, or it's no Linux program to Evi
        assert_eq!(build_of(Path::new("/proc/self/environ")), None);
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use windows::core::{HSTRING, PWSTR};
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{CreateProcessW, GetExitCodeProcess, ResumeThread, TerminateProcess, WaitForSingleObject, CREATE_NO_WINDOW, CREATE_SUSPENDED, PROCESS_INFORMATION, STARTUPINFOW};

    fn windows_dir(rel: &str) -> std::path::PathBuf {
        std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(rel)
    }

    /// Starts `cmd.exe /c exit 7` suspended, with `queue_dll` before it runs: its answer, and how it ended
    fn start(cmd: &Path) -> (Result<(), String>, u32) {
        let mut line: Vec<u16> = "cmd.exe /c exit 7".encode_utf16().chain(std::iter::once(0)).collect();
        let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
        let mut p = PROCESS_INFORMATION::default();
        unsafe {
            CreateProcessW(&HSTRING::from(cmd.as_os_str()), PWSTR(line.as_mut_ptr()), None, None, false, CREATE_SUSPENDED | CREATE_NO_WINDOW, None, None, &si, &mut p).unwrap();
            // A DLL of Windows' own, which does nothing by itself
            let r = queue_dll(p.hProcess, p.hThread, &windows_dir(r"System32\version.dll"));
            ResumeThread(p.hThread);
            if WaitForSingleObject(p.hProcess, 20_000).0 != 0 {
                let _ = TerminateProcess(p.hProcess, 99);
                WaitForSingleObject(p.hProcess, 5_000);
            }
            let mut code = 0;
            GetExitCodeProcess(p.hProcess, &mut code).unwrap();
            let _ = CloseHandle(p.hThread);
            let _ = CloseHandle(p.hProcess);
            (r, code)
        }
    }

    /// Discord's Update.exe is one of these
    #[test]
    fn a_32_bit_program_is_left_alone() {
        let (r, code) = start(&windows_dir(r"SysWOW64\cmd.exe"));
        assert!(r.unwrap_err().contains("64-bit"));
        assert_eq!(code, 7);
        let (r, code) = start(&windows_dir(r"System32\cmd.exe"));
        assert_eq!((r, code), (Ok(()), 7));
    }

    #[test]
    fn reads_program_files() {
        let (small, big) = (windows_dir(r"SysWOW64\cmd.exe"), windows_dir(r"System32\cmd.exe"));
        assert!(!is_x64(&small) && is_x64(&big));
        assert!(build_of(&big).is_some() && build_of(&big) != build_of(&small));
        // Not programs
        assert!(!is_x64(&windows_dir("win.ini")) && build_of(&windows_dir("win.ini")).is_none());
        assert!(!is_x64(&windows_dir("none.exe")) && build_of(&windows_dir("none.exe")).is_none());
    }
}
