//! The system's own notifications: Evi raises none on this system yet, and says so to the plugin.

pub(crate) fn show(_id: &str, _title: &str, _text: &str) -> bool {
    false
}

pub(crate) fn person(_id: &str, _user: &str, _tag: &str, _title: &str, _text: &str, _busy_too: bool) -> bool {
    false
}
