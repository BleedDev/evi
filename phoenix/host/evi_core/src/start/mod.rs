//! Where Evi starts, on each system.

#[cfg(not(windows))]
mod crashes;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
mod upkeep;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub use self::linux::{check_build, goodbye, in_phoenix, start};
#[cfg(target_os = "macos")]
pub use self::macos::{check_build, in_phoenix, start};
#[cfg(windows)]
pub use self::windows::check_build;
