//! Silent Typing for Evi on Phoenix: others don't see "is typing…" while you type.
//!
//! Evi does the hiding: while `Resource::HideTyping` is registered, Phoenix doesn't make its typing
//! request. This keeps that registration in step with the setting, and adds /silenttyping to flip it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use evi_plugin::extensions::commands::{Command, Outcome, Shape};
use evi_plugin::extensions::{Action, Event, Handle, Reply, Resource};
use evi_plugin::*;
use serde_json::Value;

const ENABLED: &str = "enabled";
const HIDE: u32 = 1;
const COMMAND: u32 = 2;
const SAVE: u32 = 3;

pub struct SilentTyping {
    evi: Evi,
    /// What the setting says
    on: AtomicBool,
    /// Held while typing is hidden: dropping it shows it again
    hiding: Mutex<Option<Handle>>,
    /// Whether this Evi, on this Phoenix, can hide it at all
    works: bool,
    _command: Option<Handle>,
}

impl SilentTyping {
    fn apply(&self, on: bool) {
        self.on.store(on, Ordering::Relaxed);
        let mut hiding = self.hiding.lock().unwrap_or_else(|e| e.into_inner());
        if !on {
            *hiding = None;
        } else if hiding.is_none() && self.works {
            match self.evi.register(HIDE, Resource::HideTyping) {
                Ok(handle) => *hiding = Some(handle),
                Err(e) => self.evi.log(&format!("couldn't hide typing: {e:?}")),
            }
        }
    }

    /// Flips it, and says what it is now
    fn toggle(&self) -> &'static str {
        if !self.works {
            return "Silent Typing doesn't work on this version of Discord yet.";
        }
        let on = !self.on.load(Ordering::Relaxed);
        // Saved as the setting, so Evi's switch and the next start agree
        if self.evi.perform(SAVE, Action::SetSetting { key: ENABLED.into(), value: on.into() }).is_err() {
            return "Couldn't change Silent Typing. Try its switch in Evi's settings.";
        }
        self.apply(on);
        if on {
            "Silent typing is on: others won't see you typing."
        } else {
            "Silent typing is off."
        }
    }
}

fn enabled(json: &str) -> bool {
    serde_json::from_str::<Value>(json).ok().and_then(|v| v.get(ENABLED)?.as_bool()).unwrap_or(true)
}

impl Plugin for SilentTyping {
    fn new(evi: Evi) -> Self {
        let command = Command { name: "silenttyping".into(), description: "Turn silent typing on or off".into(), icon: None, shape: Shape::Options(vec![]) };
        SilentTyping {
            evi,
            on: AtomicBool::new(true),
            hiding: Mutex::new(None),
            works: evi.probe(&Resource::HideTyping).is_ok(),
            _command: evi.register(COMMAND, Resource::Command(command)).ok(),
        }
    }

    fn settings(&self, json: &str) {
        self.apply(enabled(json));
    }

    fn options(&self) -> Vec<Opt> {
        vec![Opt::switch(ENABLED, "Hide that you're typing", "Others don't see \"is typing…\" while you write. /silenttyping turns this on and off too.", true)]
    }

    fn panel(&self) -> Vec<Row> {
        if self.works {
            return Vec::new();
        }
        vec![Row::info("Not working yet", "Evi can't hide typing on this version of Discord yet, so others still see it.")]
    }

    fn extension(&self, event: Event) -> Reply {
        match event {
            Event::Run { tag: COMMAND, .. } => Reply::Command(Outcome::Reply(self.toggle().into())),
            // It couldn't be saved: back to what the setting still says
            Event::Completed { tag: SAVE, result: Err(_) } => {
                self.apply(!self.on.load(Ordering::Relaxed));
                Reply::Handled
            }
            _ => Reply::Pass,
        }
    }
}

export!(SilentTyping);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_unless_switched_off() {
        assert!(enabled("{}"));
        assert!(enabled("not json"));
        assert!(enabled(r#"{"enabled":true,"showButton":false}"#));
        assert!(!enabled(r#"{"enabled":false}"#));
    }

    #[test]
    fn says_so_where_it_cant_hide() {
        // The test Evi has no extensions, like an Evi from before HideTyping
        let p = SilentTyping::new(Evi::for_tests());
        p.settings("{}");
        assert!(p.hiding.lock().unwrap().is_none());
        assert_eq!(p.panel().len(), 1);
        assert!(p.toggle().contains("doesn't work"));
        assert!(p.on.load(Ordering::Relaxed), "a refused toggle changes nothing");
    }
}
