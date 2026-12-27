//! What Evi looks for in Phoenix, a file per part of it. The search is shared; the paths, registers and
//! byte shapes it goes by are each system's own.

#[cfg(elf)]
pub(crate) mod client;
#[cfg(elf)]
pub(crate) mod code;
#[cfg(mac)]
pub mod event_send;
pub mod gateway;
#[cfg(elf)]
pub(crate) mod memory;
#[cfg(elf)]
pub(crate) mod rows;
pub(crate) mod typing;
#[cfg(elf)]
pub(crate) mod views;
