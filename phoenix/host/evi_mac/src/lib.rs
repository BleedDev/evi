//! libevi.dylib: Evi for Phoenix on the Mac. evi_setup_mac tells Discord's program to load it, so the
//! system's loader puts it into Phoenix before any of Phoenix's own code runs. Discord's helpers and what
//! Phoenix starts aren't told, and don't get it.
#![cfg(target_os = "macos")]

/// Run by the loader once the library is in
extern "C" fn entry() {
    if evi_core::in_phoenix() {
        evi_core::start();
    }
}

#[used]
#[link_section = "__DATA,__mod_init_func"]
static ENTRY: extern "C" fn() = entry;
