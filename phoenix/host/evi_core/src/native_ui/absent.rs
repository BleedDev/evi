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
