//! Where Phoenix's code is, in any Phoenix build.
//!
//! Evi's hooks name places in one Phoenix build. Those move with every Discord update, so each start
//! uses where they are in the Phoenix that's running, not where they were. In evi_shared's places/,
//! as the starter has them too:
//! - atlas.rs: what the places look like in the build they were written against (`atlas.bin`, made
//!   with `atlas make` whenever a hook's places change), and code.rs, how two builds' code compares;
//! - find.rs: finds them in another build. The starter does it (`evi_starter --places`).
//!
//! Here: known.rs, asking it, and its answers (answers.rs), kept per build. Linux's is linux.rs: Evi finds
//! them itself there, and most of what it needs has a rule of its own (phoenix/).
pub use evi_shared::places::{answers, atlas, code};
#[cfg(windows)]
pub mod known;
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
pub mod known;

/// evi_shared's finder, below everything else on the PC (`quiet`)
pub mod find {
    pub use evi_shared::places::find::{Answer, Found};

    pub fn find(atlas: &super::atlas::Atlas, p: &super::code::Program) -> Answer {
        evi_shared::places::find::find(atlas, p, super::quiet)
    }
}

/// Below everything else on the PC: this runs while Discord is in use
#[cfg(windows)]
pub(crate) fn quiet() {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

/// Below everything else on the PC (on Linux each thread has its own)
#[cfg(target_os = "linux")]
pub(crate) fn quiet() {
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 5);
    }
}

#[cfg(target_os = "linux")]
pub use known::wanted;

#[cfg(windows)]
pub use crate::native_ui::trial;

#[cfg(windows)]
pub fn wanted() -> std::collections::BTreeSet<u32> {
    crate::native_ui::places()
}
