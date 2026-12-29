//! Evi for Phoenix updates itself: evi_shared's update.rs, which the starter has too, for this Evi's
//! version and into its log.

pub use evi_shared::update::{check, compare, fetch, install_newest, once, pick, pick_release, releases, wait, Found, REPO};

/// Runs for as long as Phoenix does, from the installed Evi only
pub fn run() {
    evi_shared::update::run(env!("CARGO_PKG_VERSION"), crate::log);
}
