//! A stand-in for Evi's library, for the first runs on a real Mac: is it loaded, and does macOS let it
//! make and change code? Each step is written down before it's tried: when macOS ends Discord, the
//! last line of load-test.txt says at what.
#![cfg(target_os = "macos")]

use std::io::Write;

fn note(text: &str) {
    let Some(home) = std::env::var_os("HOME") else { return };
    let at = std::path::Path::new(&home).join("Library/Logs/evi-load-test.txt");
    let _ = std::fs::OpenOptions::new().append(true).create(true).open(at).and_then(|mut f| f.write_all(format!("[{}] {text}\n", std::process::id()).as_bytes()));
}

#[cfg(target_arch = "aarch64")]
const RET: &[u8] = &[0xc0, 0x03, 0x5f, 0xd6];
#[cfg(target_arch = "x86_64")]
const RET: &[u8] = &[0xc3];

extern "C" {
    static mach_task_self_: u32;
    fn vm_protect(task: u32, at: usize, len: usize, max: i32, rights: i32) -> i32;
    #[allow(clippy::too_many_arguments)]
    fn mach_vm_remap(task: u32, to: *mut u64, n: u64, mask: u64, flags: i32, from_task: u32, from: u64, copy: u32, now: *mut i32, most: *mut i32, inherit: u32) -> i32;
    fn sys_icache_invalidate(at: *mut u8, len: usize);
    fn getsectiondata(head: *const u8, segment: *const i8, section: *const i8, size: *mut u64) -> *mut u8;
    fn _dyld_get_image_header(i: u32) -> *const u8;
}

/// Memory of its own, written and then run
unsafe fn new_code(flags: i32, name: &str) {
    note(&format!("new code, {name}: trying"));
    let page = 16384;
    let at = libc::mmap(std::ptr::null_mut(), page, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANON | flags, -1, 0);
    if at == libc::MAP_FAILED {
        return note(&format!("new code, {name}: no memory, {}", std::io::Error::last_os_error()));
    }
    std::ptr::copy_nonoverlapping(RET.as_ptr(), at.cast(), RET.len());
    if libc::mprotect(at, page, libc::PROT_READ | libc::PROT_EXEC) != 0 {
        return note(&format!("new code, {name}: not allowed, {}", std::io::Error::last_os_error()));
    }
    sys_icache_invalidate(at.cast(), page);
    std::mem::transmute::<*mut libc::c_void, extern "C" fn()>(at)();
    note(&format!("new code, {name}: ok"));
}

/// A page of Discord's own code, and a `ret` in it
unsafe fn a_page() -> Option<(usize, usize)> {
    let mut size = 0;
    let code = getsectiondata(_dyld_get_image_header(0), c"__TEXT".as_ptr().cast(), c"__text".as_ptr().cast(), &mut size);
    let page = 16384;
    if code.is_null() || size < 4 * page as u64 {
        note("Discord's code: too little of it");
        return None;
    }
    let at = (code as usize + size as usize / 2) & !(page - 1);
    let Some(ret) = std::slice::from_raw_parts(at as *const u8, page).chunks_exact(4).position(|c| c.starts_with(RET)) else {
        note("Discord's code: nothing to run in that page");
        return None;
    };
    Some((at, at + 4 * ret))
}

/// The page's copy takes its place, and is run: what Evi's hooks do on Apple's processors (evi_core's
/// hook/arm64.rs), without changing anything
unsafe fn replaced_code() {
    note("replacing a page of Discord's code: trying");
    let (page, Some((at, ret))) = (16384, a_page()) else { return };
    let copy = libc::mmap(std::ptr::null_mut(), page, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANON, -1, 0);
    if copy == libc::MAP_FAILED {
        return note(&format!("replacing a page of Discord's code: no memory, {}", std::io::Error::last_os_error()));
    }
    std::ptr::copy_nonoverlapping(at as *const u8, copy.cast(), page);
    if libc::mprotect(copy, page, libc::PROT_READ | libc::PROT_EXEC) != 0 {
        return note(&format!("replacing a page of Discord's code: its copy can't be run, {}", std::io::Error::last_os_error()));
    }
    sys_icache_invalidate(copy.cast(), page);
    let (mut to, mut now, mut most) = (at as u64, 0, 0);
    // VM_FLAGS_FIXED | VM_FLAGS_OVERWRITE
    let r = mach_vm_remap(mach_task_self_, &mut to, page as u64, 0, 0x4000, mach_task_self_, copy as u64, 0, &mut now, &mut most, 1);
    if r != 0 {
        return note(&format!("replacing a page of Discord's code: not allowed, {r}"));
    }
    libc::munmap(copy, page);
    sys_icache_invalidate(at as *mut u8, page);
    note("replacing a page of Discord's code: done, running it");
    std::mem::transmute::<usize, extern "C" fn()>(ret)();
    note(&format!("replacing a page of Discord's code: ok, rights {now} of {most}"));
}

/// The same page written to in place, with what's there already, and run
unsafe fn changed_code() {
    note("changing Discord's code: trying");
    let (page, Some((at, ret))) = (16384, a_page()) else { return };
    // Read, write, and a copy of its own (0x10)
    let r = vm_protect(mach_task_self_, at, page, 0, 1 | 2 | 0x10);
    if r != 0 {
        return note(&format!("changing Discord's code: not writable, {r}"));
    }
    let to = ret as *mut u8;
    for (i, b) in RET.iter().enumerate() {
        to.add(i).write_volatile(*b);
    }
    let r = vm_protect(mach_task_self_, at, page, 0, 1 | 4);
    if r != 0 {
        return note(&format!("changing Discord's code: not runnable again, {r}"));
    }
    sys_icache_invalidate(at as *mut u8, page);
    std::mem::transmute::<*mut u8, extern "C" fn()>(to)();
    note("changing Discord's code: ok");
}

extern "C" fn start() {
    let program = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
    note(&format!("loaded into {program}"));
    // SAFETY: Discord hasn't started yet, no other thread runs its code
    unsafe {
        new_code(0, "plain");
        replaced_code();
        changed_code();
    }
    note("done");
}

#[used]
#[link_section = "__DATA,__mod_init_func"]
static START: extern "C" fn() = start;
