//! Loading a DLL into a process that was just made suspended, before any of its own code runs:
//! LoadLibraryW queued as an APC on its first thread runs as the loader finishes the process's
//! imports, before its entry point (an "early-bird" APC). The starter, evi_chain and evi_core do it.

use std::ffi::c_void;
use std::path::Path;

use windows::core::s;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
use windows::Win32::System::Memory::{VirtualAllocEx, MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE};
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
fn pe(f: &[u8]) -> Option<usize> {
    let pe = u32_at(f, 0x3c)?;
    (u32_at(f, pe)? == 0x4550).then_some(pe)
}

/// The build of a program file or DLL: as evi_core's `scan::Image` has it for the running Phoenix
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
fn is_x64(exe: &Path) -> bool {
    headers(exe).and_then(|f| u16_at(&f, pe(&f)? + 4)) == Some(0x8664)
}

/// Queues LoadLibraryW(dll) on the suspended `thread` of `process`. Any but an x64 program is left
/// untouched: Discord's Update.exe is a 32-bit one, where LoadLibraryW is at another address, and it
/// crashed there at every sign-in.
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
pub fn is_phoenix(root: &Path, exe: &Path) -> bool {
    let name_ok = exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case("Discord.exe"));
    let dir = exe.parent();
    let in_phoenix = dir.and_then(|d| d.file_name()).and_then(|n| n.to_str()).is_some_and(|n| n.to_ascii_lowercase().starts_with("phoenix-"));
    let under_root = dir.and_then(|d| d.parent()).is_some_and(|p| same_dir(p, root));
    name_ok && in_phoenix && under_root
}

/// One of Discord's launchers: an .exe right in `<Discord>` (Discord.exe, Update.exe, updater_bootstrap.exe)
pub fn is_launcher(root: &Path, exe: &Path) -> bool {
    exe.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) && exe.parent().is_some_and(|p| same_dir(p, root))
}

pub fn same_dir(a: &Path, b: &Path) -> bool {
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
