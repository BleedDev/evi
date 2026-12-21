//! In-memory follow-ups scoped to an account and this plugin session. There
//! is no general message lookup and no text, channel names or sender cache.
use evi_plugin::{
    extensions::{
        menus::{Clip, Row},
        ui::{Menu, MenuEntry},
        Event, Handle, MenuEvent, Modifier, Reply, Resource,
    },
    links::{created_utc, Destination},
    Evi, Notice, Plugin, Tone,
};
use std::{
    num::NonZeroU64,
    sync::Mutex,
    time::{Duration, Instant},
};
const MENU: u32 = 1;
const DOUBLE: u32 = 2;
const FOLLOW: u32 = 3;
const LOCAL: u32 = 4;
const LIMIT: usize = 12;
struct Reminder {
    link: Destination,
    due: Instant,
}
#[derive(Default)]
struct State {
    account: Option<NonZeroU64>,
    reminders: Vec<Reminder>,
}
impl State {
    fn rows(&self, evi: Evi) -> Vec<Row> {
        let now = Instant::now();
        self.reminders
            .iter()
            .map(|r| {
                let id = r.link.message.unwrap();
                let status = if r.due <= now { "Due" } else { "Scheduled" };
                Row::group(
                    r.link.title(evi),
                    vec![
                        Row::Jump(r.link),
                        Row::Copy(Clip::Link(r.link)),
                        Row::command(format!("ten-{id}"), "Remind me in 10 minutes"),
                        Row::command(format!("hour-{id}"), "Remind me in an hour"),
                        Row::command(format!("dismiss-{id}"), "Dismiss reminder").danger(),
                    ],
                )
                .detail(format!("{status} · Message from {}", created_utc(id)))
            })
            .collect()
    }
    fn dismiss(&mut self, evi: Evi, id: NonZeroU64) {
        evi.forget_timer(&id.to_string());
        self.reminders.retain(|r| r.link.message != Some(id));
    }
    fn reset(&mut self, evi: Evi) {
        for r in &self.reminders {
            evi.forget_timer(&r.link.message.unwrap().to_string());
        }
        *self = Self::default();
    }
    fn schedule(&mut self, evi: Evi, link: Destination, minutes: u64) -> Result<(), &'static str> {
        let id = link.message.ok_or("No message selected.")?;
        if self.reminders.len() >= LIMIT && !self.reminders.iter().any(|r| r.link == link) {
            return Err("Dismiss a reminder first.");
        }
        if !evi.timer(&id.to_string(), minutes * 60_000) {
            return Err("Cannot schedule this reminder.");
        }
        self.reminders.retain(|r| r.link != link);
        self.reminders.push(Reminder {
            link,
            due: Instant::now() + Duration::from_secs(minutes * 60),
        });
        self.reminders.sort_by_key(|r| r.due);
        Ok(())
    }
}
pub struct Tools {
    evi: Evi,
    state: Mutex<State>,
    _handles: Vec<Handle>,
}
impl Tools {
    fn account(&self) -> Option<NonZeroU64> {
        self.evi.me()?.parse().ok()
    }
    fn act(&self, event: Event) -> Result<Reply, &'static str> {
        if let Event::Shortcut { tag: LOCAL } = event {
            return Ok(Reply::OpenChannelActions);
        }
        let mut state = if matches!(event, Event::Menu { .. }) {
            let Ok(s) = self.state.try_lock() else { return Ok(Reply::Hidden) };
            s
        } else {
            self.state.lock().unwrap()
        };
        if let Event::AccountChanged(id) = event {
            state.reset(self.evi);
            state.account = NonZeroU64::new(id);
            return Ok(Reply::Pass);
        }
        let verified = state.account.is_some() && state.account == self.account();
        let selected =
            |id, m: &evi_plugin::serde_json::Value| self.evi.here().and_then(|h| Destination::selected(&h, id, m)).filter(|_| verified);
        match event {
            Event::Menu {
                tag: MENU,
                event: MenuEvent::Children,
                id,
                message: Some(m),
                ..
            } => {
                let Some(message) = NonZeroU64::new(id) else {
                    return Ok(Reply::Hidden);
                };
                let mut rows = vec![Row::group(
                    format!("Sent {}", created_utc(message)),
                    Row::timestamps(message).into(),
                )];
                if let Some(link) = selected(id, &m) {
                    rows.push(Row::Copy(Clip::Link(link)));
                    rows.push(Row::command("ten", "Remind me in 10 minutes").detail("Shift + double-click"));
                    rows.push(Row::command("hour", "Remind me in an hour"));
                    if state.reminders.iter().any(|r| r.link == link) {
                        rows.push(Row::command("dismiss", "Dismiss reminder").danger());
                    }
                }
                return Ok(Reply::MenuTree(rows));
            }
            Event::Menu {
                tag: FOLLOW,
                event: MenuEvent::Children,
                ..
            } => {
                return Ok(if !verified || state.reminders.is_empty() {
                    Reply::Hidden
                } else {
                    Reply::MenuTree(state.rows(self.evi))
                })
            }
            Event::MenuCommand {
                tag: MENU,
                id,
                command,
                message: Some(m),
                ..
            } => {
                let link = selected(id, &m).ok_or("Reopen the message in its channel.")?;
                match command.as_str() {
                    "ten" | "hour" => state.schedule(self.evi, link, if command == "ten" { 10 } else { 60 })?,
                    "dismiss" => state.dismiss(self.evi, link.message.unwrap()),
                    _ => return Ok(Reply::Pass),
                }
            }
            Event::DoubleTap { tag: DOUBLE, message } => {
                let Some(link) = message["id"]
                    .as_str()
                    .and_then(|s| s.parse().ok())
                    .and_then(|id| selected(id, &message))
                else {
                    return Ok(Reply::Pass);
                };
                state.schedule(self.evi, link, 10)?;
            }
            Event::MenuCommand { tag: FOLLOW, command, .. } if verified => {
                let Some((op, id)) = command.split_once('-') else {
                    return Ok(Reply::Pass);
                };
                let Some(id) = id.parse::<NonZeroU64>().ok() else {
                    return Ok(Reply::Pass);
                };
                let Some(link) = state.reminders.iter().find(|r| r.link.message == Some(id)).map(|r| r.link) else {
                    return Ok(Reply::Pass);
                };
                match op {
                    "ten" | "hour" => state.schedule(self.evi, link, if op == "ten" { 10 } else { 60 })?,
                    "dismiss" => state.dismiss(self.evi, id),
                    _ => return Ok(Reply::Pass),
                }
            }
            _ => return Ok(Reply::Pass),
        }
        Ok(Reply::Handled)
    }
}
impl Plugin for Tools {
    fn new(evi: Evi) -> Self {
        let handles = [
            (MENU, Resource::Menu(MenuEntry::dynamic(Menu::Message, "Message tools"))),
            (FOLLOW, Resource::Menu(MenuEntry::dynamic(Menu::Attach, "Follow-ups"))),
            (DOUBLE, Resource::DoubleTap(Some(Modifier::Shift))),
            (LOCAL, Resource::local_shortcut("F6")),
        ]
        .into_iter()
        .filter_map(|(tag, r)| evi.register(tag, r).ok())
        .collect();
        Self {
            evi,
            state: Mutex::default(),
            _handles: handles,
        }
    }
    fn timer(&self, id: &str) {
        let state = self.state.lock().unwrap();
        if state.account.is_none() || state.account != self.account() {
            return;
        }
        if let Some(r) = state.reminders.iter().find(|r| r.link.message.unwrap().to_string() == id) {
            if let Some(left) = r.due.checked_duration_since(Instant::now()) {
                self.evi.timer(id, (left.as_millis() as u64).max(1));
                return;
            }
            self.evi
                .notice(Notice::toast("Message follow-up due. Press Ctrl+Shift+F6 in Phoenix.", Tone::Info));
        }
    }
    fn extension(&self, event: Event) -> Reply {
        self.act(event).unwrap_or_else(|text| {
            self.evi.notice(Notice::toast(text, Tone::Failure));
            Reply::Handled
        })
    }
}
evi_plugin::export!(Tools);

#[test]
fn rescheduling_moves_one_timer_and_reset_clears_all() {
    let mut state = State::default();
    let evi = Evi::for_tests();
    let mut link = Destination {
        guild: None,
        channel: NonZeroU64::new(1).unwrap(),
        message: None,
    };
    for id in 1..=LIMIT as u64 {
        link.message = NonZeroU64::new(id);
        state.schedule(evi, link, 10).unwrap();
    }
    state.schedule(evi, link, 60).unwrap();
    assert_eq!(state.reminders.len(), LIMIT);
    link.message = NonZeroU64::new(90);
    assert!(state.schedule(evi, link, 10).is_err());
    assert_eq!(state.rows(evi).len(), LIMIT);
    state.reset(evi);
    assert!(state.reminders.is_empty());
}
