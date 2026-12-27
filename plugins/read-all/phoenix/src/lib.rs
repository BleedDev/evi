//! Read All for Evi on Phoenix: marks every server read at once, and your DMs if you want.
//!
//! - With /readall, a server's right-click menu, or the button in the plugin's settings.
//! - Evi asks Discord to do it, the way "Mark Folder As Read" does. The plugin never sees what
//!   was unread, only how many channels.
//! - Phoenix has no place for a button above the server list, so desktop's isn't here.

use std::sync::atomic::{AtomicBool, Ordering};

use evi_plugin::extensions::commands::{Command, Outcome, Shape};
use evi_plugin::extensions::discord::DiscordOp;
use evi_plugin::extensions::{Error, Event, Handle, Reply, Resource};
use evi_plugin::*;
use serde_json::Value;

const COMMAND: u32 = 1;
const READ: u32 = 2;

pub struct ReadAll {
    evi: Evi,
    dms: AtomicBool,
    in_menu: AtomicBool,
    /// Asked, and not answered yet
    busy: AtomicBool,
    _command: Option<Handle>,
}

fn count(n: u64, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

/// What it says after marking them
fn summary(answer: &Value) -> String {
    let n = |key: &str| answer.get(key).and_then(Value::as_u64).unwrap_or(0);
    let (channels, dms) = (n("channels"), n("dms"));
    let what = match (channels, dms) {
        (0, 0) => return "Nothing to mark: everything is already read".into(),
        (c, 0) => count(c, "channel"),
        (0, d) => count(d, "DM"),
        (c, d) => format!("{} and {}", count(c, "channel"), count(d, "DM")),
    };
    // Evi marks some DMs at a time
    let more = if answer.get("more").and_then(Value::as_bool) == Some(true) { ". Do it again for the rest of your DMs" } else { "" };
    format!("Marked {what} as read{more}")
}

impl ReadAll {
    /// Asks Evi to mark everything read. What to say if it can't.
    fn read_all(&self) -> Result<(), &'static str> {
        if self.busy.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        let asked = self.evi.discord_op(READ, DiscordOp::MarkAllRead { dms: self.dms.load(Ordering::Relaxed) });
        let Err(why) = asked else { return Ok(()) };
        self.busy.store(false, Ordering::Release);
        self.evi.log(&format!("not marked: {why:?}"));
        Err(match why {
            Error::Refused => "Couldn't mark everything as read. Try again in a few seconds.",
            // An Evi that doesn't know how, or a Discord this Evi doesn't know
            _ => "This version of Evi can't mark everything as read here. Check for an update to Evi.",
        })
    }

    fn read_all_and_say(&self) {
        if let Err(why) = self.read_all() {
            self.evi.toast(why, Tone::Failure);
        }
    }
}

impl Plugin for ReadAll {
    fn new(evi: Evi) -> Self {
        let command = Command { name: "readall".into(), description: "Mark every server as read".into(), icon: None, shape: Shape::Options(vec![]) };
        ReadAll {
            evi,
            dms: AtomicBool::new(false),
            in_menu: AtomicBool::new(true),
            busy: AtomicBool::new(false),
            _command: evi.register(COMMAND, Resource::Command(command)).ok(),
        }
    }

    fn settings(&self, json: &str) {
        let v: Value = serde_json::from_str(json).unwrap_or_default();
        let on = |key: &str, default: bool| v.get(key).and_then(Value::as_bool).unwrap_or(default);
        self.dms.store(on("includeDms", false), Ordering::Relaxed);
        self.in_menu.store(on("contextMenu", true), Ordering::Relaxed);
    }

    fn options(&self) -> Vec<Opt> {
        vec![
            Opt::switch("includeDms", "Include DMs", "Also mark direct messages and group DMs as read.", false),
            Opt::switch("contextMenu", "Server menu item", "\"Mark All Servers as Read\" when you right-click a server.", true),
        ]
    }

    fn panel(&self) -> Vec<Row> {
        vec![Row::action("read", "Mark everything as read", "You can also type /readall in any chat.", "Mark as read")]
    }

    fn pressed(&self, _: &str) {
        self.read_all_and_say();
    }

    fn menu(&self, target: &MenuTarget) -> Vec<MenuItem> {
        if target.kind != MenuKind::Guild || !self.in_menu.load(Ordering::Relaxed) {
            return Vec::new();
        }
        vec![MenuItem::new("read", "Mark All Servers as Read")]
    }

    fn menu_pressed(&self, _: &str, _: &MenuTarget) {
        self.read_all_and_say();
    }

    fn extension(&self, event: Event) -> Reply {
        match event {
            Event::Run { tag: COMMAND, .. } => Reply::Command(match self.read_all() {
                Ok(()) => Outcome::Silent,
                Err(why) => Outcome::Reply(why.into()),
            }),
            Event::Completed { tag: READ, result } => {
                self.busy.store(false, Ordering::Release);
                match result {
                    Ok(answer) => self.evi.toast(summary(&answer), Tone::Success),
                    Err(why) => {
                        self.evi.log(&format!("couldn't mark: {why:?}"));
                        self.evi.toast("Couldn't mark everything as read", Tone::Failure)
                    }
                };
                Reply::Handled
            }
            _ => Reply::Pass,
        }
    }
}

export!(ReadAll);

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn says_what_was_marked() {
        let say = |c: u64, d: u64, more: bool| summary(&json!({ "channels": c, "dms": d, "more": more }));
        assert_eq!(say(0, 0, false), "Nothing to mark: everything is already read");
        assert_eq!(say(1, 0, false), "Marked 1 channel as read");
        assert_eq!(say(12, 0, false), "Marked 12 channels as read");
        assert_eq!(say(0, 1, false), "Marked 1 DM as read");
        assert_eq!(say(3, 40, true), "Marked 3 channels and 40 DMs as read. Do it again for the rest of your DMs");
        assert_eq!(summary(&Value::Null), "Nothing to mark: everything is already read");
    }

    #[test]
    fn only_on_a_servers_menu() {
        let p = ReadAll::new(Evi::for_tests());
        let server = MenuTarget { kind: MenuKind::Guild, guild: Some("5".into()), ..Default::default() };
        assert_eq!(p.menu(&server).len(), 1);
        assert!(p.menu(&MenuTarget { kind: MenuKind::User, user: Some("5".into()), ..Default::default() }).is_empty());
        p.settings(r#"{"contextMenu":false,"includeDms":true}"#);
        assert!(p.menu(&server).is_empty());
        assert!(p.dms.load(Ordering::Relaxed));
        p.settings("{}");
        assert_eq!(p.menu(&server).len(), 1);
        assert!(!p.dms.load(Ordering::Relaxed));
    }

    #[test]
    fn an_evi_that_cant_is_said_and_asked_again() {
        let p = ReadAll::new(Evi::for_tests());
        for _ in 0..2 {
            assert!(p.read_all().is_err(), "a test Evi does nothing in Discord");
        }
        assert!(matches!(p.extension(Event::Run { tag: COMMAND, call: Default::default(), here: None }), Reply::Command(Outcome::Reply(_))));
    }

    #[test]
    fn free_again_after_an_answer() {
        let p = ReadAll::new(Evi::for_tests());
        for result in [Ok(json!({ "channels": 2 })), Err(Error::Refused)] {
            p.busy.store(true, Ordering::Release);
            assert!(p.read_all().is_ok(), "asked once at a time");
            assert_eq!(p.extension(Event::Completed { tag: READ, result }), Reply::Handled);
            assert!(!p.busy.load(Ordering::Acquire));
        }
    }
}
