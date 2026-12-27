//! evi_core's finder of Phoenix's code (evi_core/src/places), for `--places`.

#[path = "../../evi_core/src/places/answers.rs"]
pub mod answers;
#[path = "../../evi_core/src/places/atlas.rs"]
pub mod atlas;
#[path = "../../evi_core/src/places/code.rs"]
pub mod code;
#[path = "../../evi_core/src/places/find.rs"]
pub mod find;

/// Below nothing: Phoenix may be waiting for this
pub(crate) fn quiet() {}
