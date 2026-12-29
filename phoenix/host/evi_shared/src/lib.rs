//! What Evi for Phoenix's programs have in common: the starter (evi_starter.exe, also Setup), the
//! chain (evi_chain.dll, in Discord's launcher) and Evi itself (evi_core.dll, in Phoenix).

pub mod guard;
pub mod inject;
#[cfg(feature = "places")]
pub mod places;
mod sha256;
// (there are no releases for the Mac)
#[cfg(all(feature = "update", not(target_os = "macos")))]
pub mod update;

pub use sha256::sha256;
