//! Voice controls go through the existing foreground, account and confirmation
//! checks. A Windows shortcut, if requested, can only toggle the break timer.
use evi_plugin::{
    extensions::{menus::Row, ui::*, Action, Event, Handle, MenuEvent, Reply, Resource, SoundMode, Voice},
    serde_json, Evi, Notice, Opt, Plugin, Tone,
};
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

const DECK: u32 = 1;
const LOCAL: u32 = 2;
const USER_MENU: u32 = 3;
const GLOBAL: u32 = 4;
const VOICE: u32 = 6;
const SOUND: u32 = 7;
const ALERT: &str = "plugin-alert";
const PERIOD: Duration = Duration::from_secs(25 * 60);
const TIMER: &str = "break";

#[derive(Default)]
struct State {
    until: Option<Instant>,
    binding: Option<(String, Handle)>,
    sound: Option<Handle>,
}
pub struct Deck {
    evi: Evi,
    _actions: Vec<Handle>,
    state: Mutex<State>,
    on_join: Mutex<Option<Handle>>,
}
fn menu(state: &State) -> Vec<Row> {
    let mut rows = vec![
        Row::command("mute", "Toggle mute"),
        Row::command("deafen", "Toggle deafen"),
        Row::command("share", "Open screen picker…"),
        Row::command("leave", "Disconnect…").danger(),
        Row::command(
            "timer",
            if state.until.is_some() {
                "Cancel break reminder"
            } else {
                "Remind me in 25 minutes"
            },
        )
        .detail("Ctrl+Shift+F9"),
    ];
    rows.push(match &state.binding {
        Some((key, _)) => Row::command("binding", format!("Remove Ctrl+Shift+{key}")),
        None => Row::WindowsShortcut { tag: GLOBAL },
    });
    rows.push(Row::group(
        "Reminder sound",
        vec![
            Row::ImportSound {
                tag: SOUND,
                name: ALERT.into(),
            },
            Row::command("silent", "Mute reminder"),
            Row::command("default", "Use Windows chime"),
        ],
    ));
    rows.push(Row::setting(8, "onJoin"));
    rows.push(Row::AlertSettings);
    rows
}
impl Deck {
    fn notify(&self, text: &str, tone: Tone) {
        self.evi.notice(Notice::toast(text, tone));
    }
    fn set_sound(&self, state: &mut State, mode: SoundMode, confirmation: &str) {
        let resource = Resource::Sound { name: ALERT.into(), mode };
        let result = match &state.sound {
            Some(handle) => handle.update(resource),
            None => self.evi.register(SOUND, resource).map(|h| state.sound = Some(h)),
        };
        if result.is_ok() {
            self.notify(confirmation, Tone::Info);
        } else {
            self.notify("This host cannot change the alert sound.", Tone::Failure);
        }
    }
    fn toggle(&self, state: &mut State) {
        if state.until.take().is_some() {
            self.evi.forget_timer(TIMER);
            self.notify("Break reminder canceled.", Tone::Info);
        } else if self.evi.timer(TIMER, PERIOD.as_millis() as u64) {
            state.until = Some(Instant::now() + PERIOD);
            self.notify("Break reminder in 25 minutes.", Tone::Success);
        } else {
            self.notify("Timer not available.", Tone::Failure);
        }
    }
}
impl Plugin for Deck {
    fn new(evi: Evi) -> Self {
        let actions = [
            (DECK, Resource::Menu(MenuEntry::dynamic(Menu::Attach, "Call tools"))),
            (USER_MENU, Resource::Menu(MenuEntry::dynamic(Menu::User, "Call tools"))),
            (LOCAL, Resource::local_shortcut("F9")),
        ]
        .into_iter()
        .filter_map(|(tag, r)| evi.register(tag, r).ok())
        .collect();
        Self {
            evi,
            _actions: actions,
            state: Mutex::default(),
            on_join: Mutex::default(),
        }
    }
    fn options(&self) -> Vec<Opt> {
        vec![Opt::switch(
            "onJoin",
            "Remind me after joining voice",
            "Start a 25-minute break timer on the first observed call update. Existing timers are left alone.",
            false,
        )]
    }
    fn settings(&self, json: &str) {
        let enabled = serde_json::from_str::<serde_json::Value>(json).is_ok_and(|s| s["onJoin"] == true);
        let mut subscription = self.on_join.lock().unwrap();
        if enabled && subscription.is_none() {
            *subscription = self.evi.register(VOICE, Resource::VoiceJoin).ok();
        }
        if !enabled {
            *subscription = None;
        }
    }
    fn timer(&self, id: &str) {
        if id != TIMER {
            return;
        }
        let mut state = self.state.lock().unwrap();
        let Some(until) = state.until else { return };
        if let Some(left) = until.checked_duration_since(Instant::now()) {
            if self.evi.timer(TIMER, left.as_millis() as u64) {
                return;
            }
        }
        state.until = None;
        self.notify("Time for a break.", Tone::Info);
    }
    fn extension(&self, event: Event) -> Reply {
        let mut state = self.state.lock().unwrap();
        match event {
            Event::Shortcut { tag: LOCAL } => self.toggle(&mut state),
            Event::Menu { tag: USER_MENU, id, .. } if self.evi.me().and_then(|s| s.parse().ok()) != Some(id) => return Reply::Hidden,
            Event::Menu {
                tag: DECK | USER_MENU,
                event: MenuEvent::Children,
                ..
            } => return Reply::MenuTree(menu(&state)),
            Event::MenuCommand {
                tag: DECK | USER_MENU,
                command,
                ..
            } => match command.as_str() {
                "timer" => self.toggle(&mut state),
                "mute" | "deafen" | "leave" | "share" => {
                    let action = match command.as_str() {
                        "mute" => Action::Voice(Voice::ToggleMute),
                        "deafen" => Action::Voice(Voice::ToggleDeafen),
                        "leave" => Action::Voice(Voice::Leave),
                        _ => Action::OpenSharePicker,
                    };
                    if self.evi.perform(VOICE, action).is_err() {
                        self.notify(
                            "Voice action unavailable. Keep Phoenix in front and retry in five seconds.",
                            Tone::Failure,
                        );
                    }
                }
                "binding" => {
                    state.binding = None;
                }
                "silent" => self.set_sound(&mut state, SoundMode::Mute, "Call Deck chime muted."),
                "default" => {
                    state.sound = None;
                    self.notify("Using the Windows chime.", Tone::Info);
                }
                _ => return Reply::Pass,
            },
            Event::VoiceJoin { tag: VOICE, .. } if state.until.is_none() && self.on_join.lock().unwrap().is_some() => {
                self.toggle(&mut state)
            }
            Event::Shortcut { tag: GLOBAL } if state.binding.is_some() => self.toggle(&mut state),
            Event::Completed {
                tag: VOICE,
                result: Err(_),
            } => self.notify("Voice change canceled or unavailable.", Tone::Info),
            Event::Completed { tag: SOUND, result: Ok(_) } => {
                self.set_sound(&mut state, SoundMode::Imported, "Call Deck chime changed.");
            }
            Event::Completed {
                tag: SOUND,
                result: Err(_),
            } => self.notify("Sound unchanged. Choose a standard 16-bit WAV, two seconds or shorter.", Tone::Info),
            Event::Completed {
                tag: GLOBAL,
                result: Ok(value),
            } => {
                let Ok(keys) = serde_json::from_value::<Shortcut>(value) else {
                    return Reply::Pass;
                };
                let name = keys.key.clone();
                if name == "F9" {
                    self.notify("Ctrl+Shift+F9 already toggles this reminder.", Tone::Failure);
                } else if let Ok(h) = self.evi.register(GLOBAL, Resource::Shortcut { keys, global: true }) {
                    state.binding = Some((name, h));
                } else {
                    self.notify("Windows shortcut unavailable. Try another key.", Tone::Failure);
                }
            }
            Event::AccountChanged(_) => {
                self.evi.forget_timer(TIMER);
                *state = State::default();
            }
            _ => return Reply::Pass,
        }
        Reply::Handled
    }
}
evi_plugin::export!(Deck);

#[test]
fn menu_and_chord_share_a_timer() {
    let deck = Deck::new(Evi::for_tests());
    let press = || Event::Shortcut { tag: LOCAL };
    let before = menu(&deck.state.lock().unwrap());
    deck.extension(press());
    assert!(deck.state.lock().unwrap().until.is_some());
    assert_ne!(before, menu(&deck.state.lock().unwrap()));
    deck.extension(Event::MenuCommand {
        tag: DECK,
        command: "timer".into(),
        target: Menu::Attach,
        id: 1,
        message: None,
    });
    assert!(deck.state.lock().unwrap().until.is_none());
}
