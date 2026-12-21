//! Counts messages in one example channel without keeping the messages themselves.
use evi_plugin::data::Filter;
use evi_plugin::extensions::{
    commands::{Command, Outcome, Shape},
    settings::{Control, Field},
    ui::{Choice, Image, Menu, MenuEntry, Mount, Node, Scale, Shortcut, Widget},
    Action, Event, Handle, Input, MenuEvent, Query, Reply, Resource,
};
use evi_plugin::{Evi, Plugin};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

struct Counter {
    evi: Evi,
    count: AtomicUsize,
    _registrations: Vec<Handle>,
}

impl Plugin for Counter {
    fn new(evi: Evi) -> Self {
        let resources = [
            Resource::Subscribe {
                event: "MESSAGE_CREATE".into(),
                filter: Filter {
                    channel: Some(42),
                    ..Filter::default()
                },
            },
            Resource::Command(Command {
                name: "count".into(),
                description: "Show the count with an optional prefix".into(),
                icon: None,
                shape: Shape::Raw,
            }),
            Resource::Menu(MenuEntry {
                menu: Menu::Channel,
                row: Choice {
                    label: "Reset message count".into(),
                    icon: None,
                    danger: false,
                },
                conditional: true,
                priority: 0,
                children: vec![],
                placement: None,
            }),
            Resource::View {
                at: Mount::SettingsPage,
                root: Node::new(
                    1,
                    Widget::Button {
                        label: "Reset count and limit".into(),
                        icon: None,
                        style: evi_plugin::extensions::ui::ButtonStyle::Primary,
                        active: false,
                        disabled: false,
                        active_rgb: None,
                    },
                ),
            },
            Resource::Shortcut {
                keys: Shortcut {
                    ctrl: true,
                    alt: false,
                    shift: true,
                    key: "F9".into(),
                },
                global: false,
            },
            Resource::DoubleTap(Some(evi_plugin::extensions::Modifier::Ctrl)),
            Resource::View {
                at: Mount::HeaderActions,
                root: Node::new(7, Widget::Icon(Image::Named("Clock".into()))),
            },
        ];
        Self {
            evi,
            count: AtomicUsize::new(0),
            _registrations: resources
                .into_iter()
                .enumerate()
                .filter_map(|(tag, r)| evi.register(tag as u32, r).ok())
                .collect(),
        }
    }
    fn fields(&self) -> Vec<Field> {
        vec![
            Field::new(
                "limit",
                "Count up to",
                Control::Slider {
                    default: 100.,
                    scale: Scale {
                        min: 1.,
                        max: 100.,
                        step: 1.,
                    },
                },
            ),
            Field::new("notes", "Notes", Control::Multiline(String::new())),
            Field::new(
                "colour",
                "Highlight colour",
                Control::Colour("#43be83".into()),
            ),
        ]
    }
    fn extension(&self, event: Event) -> Reply {
        match event {
            Event::Gateway { tag: 0, .. } => {
                self.count.fetch_add(1, Relaxed);
            }
            Event::Run { tag: 1, call, .. } => {
                let limit = self
                    .evi
                    .query::<f64>(Query::Setting("limit".into()))
                    .unwrap_or(100.) as usize;
                let prefix = call.raw.unwrap_or_default();
                return Reply::Command(Outcome::Reply(format!(
                    "{prefix}{}",
                    self.count.load(Relaxed).min(limit)
                )));
            }
            Event::DoubleTap { tag: 5, message } if message["channel_id"] == "42" => {
                self.count.store(0, Relaxed)
            }
            // Handle the button here instead of opening the settings panel.
            Event::Input {
                tag: 6,
                node: 7,
                input: Input::Header(_),
                ..
            } => self.count.store(0, Relaxed),
            Event::Shortcut { tag: 4 } => self.count.store(0, Relaxed),
            Event::Menu {
                tag: 2,
                id,
                event: MenuEvent::Visible,
                ..
            } if id != 42 => return Reply::Hidden,
            Event::Menu {
                tag: 2,
                id: 42,
                event: MenuEvent::Pressed(None),
                ..
            }
            | Event::AccountChanged(_) => self.count.store(0, Relaxed),
            Event::Input {
                tag: 3,
                node: 1,
                input: Input::Press,
                ..
            } => {
                self.count.store(0, Relaxed);
                let _ = self.evi.perform(
                    4,
                    Action::SetSetting {
                        key: "limit".into(),
                        value: 100.into(),
                    },
                );
            }
            _ => return Reply::Pass,
        }
        Reply::Handled
    }
}
evi_plugin::export!(Counter);
