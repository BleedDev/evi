//! Where Phoenix's code is, in any Phoenix build.
//!
//! Evi's hooks name places in one Phoenix build. Those move with every Discord update, so each start
//! uses where they are in the Phoenix that's running, not where they were:
//! - atlas.rs: what the places look like in the build they were written against (`atlas.bin`, made
//!   with `atlas make` whenever a hook's places change), and code.rs, how two builds' code compares;
//! - find.rs: finds them in another build. The starter does it (`evi_starter --places`);
//! - known.rs: asking it, and its answers (answers.rs), kept per build.
pub mod answers;
pub mod atlas;
pub mod code;
pub mod find;
pub mod known;

/// Below everything else on the PC: this runs while Discord is in use
pub(crate) fn quiet() {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

pub use crate::native_ui::trial;

pub fn wanted() -> std::collections::BTreeSet<u32> {
    crate::native_ui::places()
}
