//! Evi's hooks in Phoenix's own views and requests, on the Mac: only the typing request so far. The rest
//! answers as Evi does on a Phoenix where its hooks didn't go in.

use evi_plugin::extensions::Call;

mod absent;
pub(crate) use absent::{above_composer, client_ops, compose, dm_headers, entries, gifs, mounts, presence, quests, rail, read_all, rest, unread};
pub(crate) mod custom_status;
pub(crate) mod messages;
pub(crate) mod spotify;
pub(crate) mod typing;

pub(crate) fn asked(_plugin: &str, _integration: &'static str) {}

pub(crate) fn needed_by(_call: &Call) -> Option<&'static str> {
    None
}

/// Plugins' icons that move
pub(crate) mod motion {
    use crate::native_rows::tips::{Piece, Spot};

    #[derive(Clone, Copy)]
    pub(crate) struct Owner<'a> {
        pub plugin: &'a str,
        pub piece: Piece,
    }

    pub(crate) fn drawn(_spots: Vec<Spot>) {}

    pub(crate) fn forget(_strips: &[u32]) {}
}

macro_rules! off {
    ($($name:ident)*) => {
        $(pub(crate) mod $name {
            pub(crate) fn available() -> bool {
                false
            }
        })*
    };
}
off! { channels composer_actions header identify menu navigation notifications sidebar }

pub(crate) mod discord_ops {
    pub(crate) struct MarkReadOutcome {
        pub(crate) acked: bool,
        pub(crate) message_id: Option<u64>,
    }

    pub(crate) fn available() -> bool {
        false
    }

    pub(crate) fn mark_read(_channel: u64, _message: Option<u64>) -> Result<MarkReadOutcome, &'static str> {
        Err("not on this system yet")
    }
}

pub(crate) mod fonts {
    pub(crate) type Families = [[u8; 24]; 2];

    pub(crate) fn available() -> bool {
        false
    }

    pub(crate) fn pair(_main: &str, _mono: &str) -> Option<Families> {
        None
    }

    pub(crate) fn configure(_families: Option<Families>) {}
}

pub(crate) mod history_ops {
    pub(crate) fn has_client() -> bool {
        false
    }

    pub(crate) fn reset() {}

    pub(crate) fn trigger_fetch(_channel: u64) -> bool {
        false
    }
}

pub(crate) mod labels {
    pub(crate) fn reset() {}

    pub(crate) fn lookup(_kind: &str, _key: &str) -> Option<String> {
        None
    }
}

pub(crate) mod viewer {
    use evi_plugin::extensions::ui::ViewerZoom;

    pub(crate) fn available() -> bool {
        cfg!(test) && crate::host::has("fixture_viewer_zoom")
    }

    pub(crate) fn configure(_zoom: Option<ViewerZoom>) {}
}
