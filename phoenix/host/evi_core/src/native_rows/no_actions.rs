//! Phoenix's own buttons at a row's end: plugins' actions aren't among them here, they go after the name.

pub(crate) fn ready() -> bool {
    false
}

pub(super) unsafe fn picture() -> f32 {
    super::ICON
}
