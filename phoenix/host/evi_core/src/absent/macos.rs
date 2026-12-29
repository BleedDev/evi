//! Not on the Mac yet: all that needs Phoenix's drawing, views or answers followed.

#[path = "../menus/entry.rs"]
mod entry;

/// Phoenix's frames
pub(crate) mod frame {
    pub fn probe() -> bool {
        false
    }

    /// 0: not known
    pub fn current() -> u64 {
        0
    }

    pub fn number() -> u64 {
        0
    }

    pub(crate) fn redraw() {}
}

/// What Phoenix draws in the chat for plugins
pub(crate) mod label {
    pub fn set(_labels: Vec<(u64, String, String)>) {}

    pub fn set_notes(_notes: Vec<(u64, String, String, bool)>) {}
}

pub(crate) mod tint {
    pub fn set(_ids: &[String]) {}

    pub fn summary() -> Option<String> {
        None
    }
}

pub(crate) mod under {
    pub fn refresh() {}
}

pub(crate) mod stand_in {
    pub fn noted(_plugin: &str, _name: &str, _kept: bool) {}
}

pub(crate) mod native_commands {
    pub(crate) fn available() -> bool {
        false
    }

    pub(crate) fn only_you(_channel: u64, _text: &str) -> Result<(), String> {
        Err("not on this system yet".into())
    }
}

/// Right-click menus
pub(crate) mod menus {
    pub(crate) use super::entry::Entry;
}

/// Evi's updates: there are no releases for the Mac
pub(crate) mod update {
    pub(crate) const REPO: &str = "BleedDev/evi";

    use serde_json::Value;

    pub struct Found {
        pub version: String,
    }

    pub fn releases() -> Result<Value, String> {
        Err("there are no releases of Evi for the Mac yet".into())
    }

    pub fn pick_release<'a>(_list: &'a Value, _current: &str, _beta: bool) -> Option<(Found, &'a Value)> {
        None
    }

    pub fn install_newest(_current: &str, _beta: bool) -> String {
        "there are no releases of Evi for the Mac yet".into()
    }
}
