//! What Evi needs from the system it runs on. Each system has a file with the same functions, and
//! only that one is built. What a system can't do (yet) answers no (None, false, an error), never as
//! if it had worked.

#[cfg(not(windows))]
mod dates;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(not(windows))]
mod pictures;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub(crate) use self::linux::*;
#[cfg(target_os = "macos")]
pub(crate) use self::macos::*;
#[cfg(windows)]
pub(crate) use self::windows::*;

/// CPU time so far in 100 ns: the whole PC's idle and in all, and this thread's
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Usage {
    pub idle: u64,
    pub all: u64,
    pub thread: u64,
}
