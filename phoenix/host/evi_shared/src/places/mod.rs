//! Finding places in Phoenix's code in any Phoenix build. The starter does it (`evi_starter --places`),
//! Evi reads its answers (evi_core's places/), and evi_core's `atlas` makes and checks the atlas.
//! - atlas.rs: what the places look like in the build they were written against;
//! - code.rs: how two builds' code compares;
//! - find.rs: finds them in another build;
//! - answers.rs: where they are, as the starter writes it down.
pub mod answers;
pub mod atlas;
pub mod code;
pub mod find;
