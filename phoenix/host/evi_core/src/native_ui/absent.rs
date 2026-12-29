//! What isn't looked for in Phoenix outside Windows yet: it says so to whoever asks.

pub(crate) mod gifs {
    pub(crate) fn available() -> bool {
        false
    }
}

pub(crate) mod quests {
    use evi_plugin::extensions::stores::QuestSummary;

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(crate) struct QuestOpError {
        pub(crate) status: Option<u16>,
        pub(crate) code: Option<u64>,
        pub(crate) retry_after_ms: Option<u64>,
        pub(crate) message: String,
    }

    fn refused() -> Result<(), QuestOpError> {
        Err(QuestOpError { status: None, code: None, retry_after_ms: None, message: "not on this system yet".into() })
    }

    pub(crate) fn available() -> bool {
        false
    }

    pub(crate) fn read_live_quests() -> Option<Vec<QuestSummary>> {
        None
    }

    pub(crate) fn refresh_quests() -> bool {
        false
    }

    pub(crate) fn enroll_quest(_quest: u64, _location: Option<u16>) -> Result<(), QuestOpError> {
        refused()
    }

    pub(crate) fn claim_quest_reward(_quest: u64, _platform: Option<u8>, _location: Option<u16>) -> Result<(), QuestOpError> {
        refused()
    }

    pub(crate) fn video_progress_quest(_quest: u64, _secs: f64) -> Result<(), QuestOpError> {
        refused()
    }

    pub(crate) fn heartbeat_quest(_quest: u64, _application: Option<u64>, _stream: Option<&str>, _terminal: bool, _exe: Option<&str>) -> Result<(), QuestOpError> {
        refused()
    }
}

/// Writing in Phoenix's message box
pub(crate) mod compose {
    pub(crate) type Done = Box<dyn FnOnce(Result<(), &'static str>) + Send>;

    pub(crate) fn available() -> bool {
        false
    }

    pub(crate) fn open_channel() -> Option<u64> {
        None
    }

    pub(crate) fn put(_channel: u64, _text: String, _all: bool, done: Done) {
        done(Err("not on this system yet"));
    }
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
off! { above_composer rail }

#[path = "rest/answers.rs"]
mod answers;

/// Requests to Discord's API for plugins
pub(crate) mod rest {
    use std::time::Duration;

    use serde_json::Value;

    pub(crate) use super::answers::*;
    use crate::plugins::services::rest::{Answer, Done, Request};

    fn refused<T>() -> Result<T, HttpError> {
        Err(HttpError::new("Evi can't ask Discord on this system yet"))
    }

    pub(crate) fn available() -> bool {
        false
    }

    pub(crate) fn start(_request: Request, done: Done) -> Result<(), Done> {
        Err(done)
    }

    pub(crate) fn ask(_account: Option<u64>, _request: Request, _within: Duration) -> Result<Answer, HttpError> {
        refused()
    }

    pub(crate) fn ask_raw(_account: Option<u64>, _request: Request, _within: Duration) -> Result<Answer, HttpError> {
        refused()
    }

    pub(crate) fn ask_json(_account: Option<u64>, _request: Request, _within: Duration) -> Result<Value, HttpError> {
        refused()
    }
}

pub(crate) mod presence {
    pub(crate) fn available() -> bool {
        false
    }

    pub(crate) fn changed(_account: u64) {}

    pub(crate) fn try_again() {}
}

/// Voice and your status
pub(crate) mod client_ops {
    const NOT_YET: &str = "not on this system yet";

    pub(crate) fn available() -> bool {
        false
    }

    pub(crate) fn can_status() -> bool {
        false
    }

    pub(crate) fn join_voice(_channel: u64) -> Result<(), String> {
        Err(NOT_YET.into())
    }

    pub(crate) fn leave_voice() -> Result<(), String> {
        Err(NOT_YET.into())
    }

    pub(crate) fn set_status(_status: u8, _ends_in_ms: Option<u64>) -> Result<(), String> {
        Err(NOT_YET.into())
    }
}

/// The headers of plugins' sections in the DM list: sections have none here, and none is ever folded
pub(crate) mod dm_headers {
    use std::{collections::HashSet, sync::Arc};

    use evi_plugin::extensions::ui::DmSection;

    use crate::plugins::services::dms::Owner;

    pub(crate) struct Head {
        pub(crate) id: u64,
        pub(crate) name: Arc<str>,
        pub(crate) count: Option<usize>,
        pub(crate) folded: bool,
    }

    impl Head {
        pub(crate) fn new(id: u64, _owner: &Owner, section: &DmSection, count: usize, folded: bool) -> Self {
            let counts = section.header.as_ref().is_none_or(|h| h.count);
            Self { id, name: section.name.as_str().into(), count: counts.then_some(count), folded }
        }
    }

    pub(crate) struct Making {
        pub(crate) changed: bool,
        pub(crate) open: u64,
    }

    impl Making {
        pub(crate) fn keep(&self, dms: &[u64]) -> HashSet<u64> {
            dms.iter().copied().collect()
        }
    }

    pub(crate) fn available() -> bool {
        false
    }

    pub(crate) fn making() -> Option<Making> {
        None
    }

    pub(crate) fn again() {}

    pub(crate) fn made<T>(_before: &T, _order: &T) {}

    pub(crate) fn heard(_event: &str, _buf: &[u8]) {}

    pub(crate) fn long_name(_id: u64) -> Option<Arc<str>> {
        None
    }
}

pub(crate) mod read_all {
    use evi_plugin::extensions::stores::UnreadCounts;

    pub(crate) fn available() -> bool {
        false
    }

    pub(crate) fn mark(_servers: &[u64], _dms: &[u64]) -> Result<UnreadCounts, &'static str> {
        Err("not on this system yet")
    }
}

/// Where things are in Discord's frames
pub(crate) mod entries {
    pub(crate) fn able() -> bool {
        false
    }

    pub(crate) fn planted() -> bool {
        false
    }

    pub(crate) fn fail(_why: &str) {}
}

pub(crate) mod mounts {
    use evi_plugin::extensions::ui::Mount;

    #[cfg(target_os = "linux")]
    pub(in crate::native_ui) fn can_draw() -> bool {
        false
    }

    /// (only asked for what moves, which takes `can_draw`)
    #[cfg(target_os = "linux")]
    pub(in crate::native_ui) unsafe fn cut_off(div: crate::native_rows::lists::Div) -> crate::native_rows::lists::Div {
        div
    }

    pub(crate) fn available(_at: &Mount) -> bool {
        false
    }
}

/// How much is unread
pub(crate) mod unread {
    use evi_plugin::extensions::stores::UnreadCounts;

    pub(crate) fn available() -> bool {
        false
    }

    pub(crate) fn now() -> Option<UnreadCounts> {
        None
    }

    pub(crate) fn start_use() {}

    pub(crate) fn end_use() {}

    pub(crate) fn poke() {}

    pub(crate) fn reset() {}

    pub(crate) fn seen(_event: &str) {}
}
