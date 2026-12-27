//! libevi.so: Evi for Phoenix on Linux. Discord is started with `LD_PRELOAD=<this file>`, its launcher
//! passes that on, and the system's loader puts the library into Phoenix before any of Phoenix's own
//! code runs.
//!
//! The variable reaches every program on the way as well (the shell, Discord's launcher) and every one
//! Phoenix starts. In all of them but Phoenix this does nothing at all, and what Phoenix starts doesn't
//! get it to begin with (children.rs).
#![cfg(target_os = "linux")]

mod children;

/// Run by the loader once the library is in
extern "C" fn entry() {
    children::ready();
    if evi_core::in_phoenix() {
        children::watch();
        evi_core::start();
    }
}

/// Phoenix closes with this one, which runs nothing that was left for the end. The C library's own does
/// just this too
#[no_mangle]
unsafe extern "C" fn _exit(code: std::ffi::c_int) -> ! {
    evi_core::goodbye();
    loop {
        libc::syscall(libc::SYS_exit_group, code);
    }
}

#[used]
#[link_section = ".init_array"]
static ENTRY: extern "C" fn() = entry;
