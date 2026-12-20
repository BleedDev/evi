// Evi loader: find the Discord Phoenix UI process (the one owning the visible
// window under %LOCALAPPDATA%\DiscordPhoenix) and inject evi_overlay.dll via the
// classic VirtualAllocEx + CreateRemoteThread(LoadLibraryW) route.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;

use windows::core::{s, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, BOOL, HWND, LPARAM, MAX_PATH};
use windows::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Memory::{
    VirtualAllocEx, MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE,
};
use windows::Win32::System::Threading::{
    CreateRemoteThread, OpenProcess, QueryFullProcessImageNameW, WaitForSingleObject,
    LPTHREAD_START_ROUTINE, PROCESS_CREATE_THREAD, PROCESS_NAME_FORMAT,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_OPERATION, PROCESS_VM_WRITE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextLengthW, GetWindowThreadProcessId, IsWindowVisible,
};

static mut FOUND_PID: u32 = 0;

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

unsafe fn process_path(pid: u32) -> Option<String> {
    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
    let mut buf = [0u16; MAX_PATH as usize];
    let mut len = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_FORMAT(0), PWSTR(buf.as_mut_ptr()), &mut len);
    let _ = CloseHandle(h);
    if ok.is_err() {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

extern "system" fn enum_cb(hwnd: HWND, _l: LPARAM) -> BOOL {
    unsafe {
        if FOUND_PID != 0 {
            return BOOL(1);
        }
        if !IsWindowVisible(hwnd).as_bool() || GetWindowTextLengthW(hwnd) == 0 {
            return BOOL(1);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return BOOL(1);
        }
        if let Some(path) = process_path(pid) {
            let low = path.to_lowercase();
            if low.contains("discordphoenix") && low.ends_with("discord.exe") {
                FOUND_PID = pid;
                return BOOL(0);
            }
        }
        BOOL(1)
    }
}

fn main() {
    let dll = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(default_dll);
    let dll = std::fs::canonicalize(&dll).unwrap_or(dll);
    // Inject a unique copy so the build artifact never gets locked by Phoenix.
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut copy = std::env::temp_dir();
    copy.push(format!("evi_overlay_{ts}.dll"));
    if std::fs::copy(&dll, &copy).is_err() {
        eprintln!("[loader] could not copy dll to temp; injecting original");
    }
    let inject_path = if copy.exists() { copy } else { dll };
    let dll_str = inject_path.to_string_lossy().replace("\\\\?\\", "");
    println!("[loader] injecting = {dll_str}");

    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(0));
        let pid = FOUND_PID;
        if pid == 0 {
            eprintln!("[loader] no visible Discord Phoenix window found. Is it running?");
            std::process::exit(2);
        }
        println!("[loader] target pid = {pid}");

        let h = OpenProcess(
            PROCESS_CREATE_THREAD
                | PROCESS_VM_OPERATION
                | PROCESS_VM_WRITE
                | PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            pid,
        )
        .expect("OpenProcess failed (try running as admin)");

        let wpath = wide(&dll_str);
        let bytes = wpath.len() * 2;
        let remote = VirtualAllocEx(h, None, bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        if remote.is_null() {
            eprintln!("[loader] VirtualAllocEx failed");
            std::process::exit(3);
        }
        WriteProcessMemory(h, remote, wpath.as_ptr() as _, bytes, None)
            .expect("WriteProcessMemory failed");

        let k32 = GetModuleHandleW(PCWSTR(wide("kernel32.dll").as_ptr())).unwrap();
        let loadlib = GetProcAddress(k32, s!("LoadLibraryW"));
        let start: LPTHREAD_START_ROUTINE = std::mem::transmute(loadlib);

        let thread = CreateRemoteThread(h, None, 0, start, Some(remote), 0, None)
            .expect("CreateRemoteThread failed");

        WaitForSingleObject(thread, 10_000);
        let _ = CloseHandle(thread);
        let _ = CloseHandle(h);
        println!("[loader] injected. check the overlay on Phoenix.");
    }
}

fn default_dll() -> PathBuf {
    let mut p = std::env::current_exe().unwrap();
    p.pop();
    p.push("evi_overlay.dll");
    p
}
