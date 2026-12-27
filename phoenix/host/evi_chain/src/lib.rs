//! evi_chain.dll: goes into Discord's launcher (the starter loads it there), and loads Evi into the
//! Phoenix that launcher starts, before Phoenix runs any of its own code.
//!
//! Discord's launcher (`%LOCALAPPDATA%\Discord\Discord.exe`, or `Update.exe` at sign-in) picks what
//! to run itself: the app or Phoenix, which version, a staged update. evi_chain doesn't guess any of
//! that; it watches the processes the launcher makes (KernelBase's CreateProcessInternalW, which
//! every way of starting a process goes through) and:
//! - Phoenix (`<Discord>\phoenix-*\Discord.exe`): made suspended, evi_core.dll (next to this DLL)
//!   is queued to load on its first thread, then it runs. Not when it just crashed there twice in a
//!   row (guard.rs).
//! - Another of Discord's launchers (an .exe right in `<Discord>`): the same with evi_chain.dll, so
//!   it's followed too.
//! - Anything else (the Electron app, its helpers): left alone.

#[cfg(windows)]
mod follow;
#[cfg_attr(not(windows), allow(dead_code))]
pub mod guard;
#[cfg_attr(not(windows), allow(dead_code))]
pub mod inject;
