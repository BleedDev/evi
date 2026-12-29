//! Evi for Phoenix updates itself: evi_shared's update.rs, which the programs that install Evi have
//! too, for this Evi's version and into its log.

pub use evi_shared::update::{check, compare, fetch, install_newest, once, pick, pick_release, releases, wait, Found, REPO};

/// Runs for as long as Phoenix does, from the installed Evi only
#[cfg(windows)]
pub fn run() {
    evi_shared::update::run(env!("CARGO_PKG_VERSION"), crate::log);
}

/// The same, until Evi isn't installed any more
#[cfg(target_os = "linux")]
pub fn run_while(installed_still: impl Fn() -> bool) {
    evi_shared::update::run_while(env!("CARGO_PKG_VERSION"), crate::log, installed_still);
}
