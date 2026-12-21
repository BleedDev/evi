//! Inspect another plugin's icons without opening Discord. Try `place=friends user=42 width=44` with `people` loaded.
use evi_plugin::extensions::{
    commands::{Argument, Command, Invocation, Kind, Outcome, Parameter, Shape},
    ui::{Mount, Node, Person, Widget},
    Event, Handle, Reply, Resource,
};
use evi_plugin::{Evi, Place, Plugin, Slot};

struct Inspector {
    evi: Evi,
    _command: Option<Handle>,
    panel: Option<Handle>,
}

impl Inspector {
    fn panel(user: u64, place: Place) -> Resource {
        let person = Person {
            user,
            place,
            name: format!("User {user}"),
            badge: None,
            timestamp: (place == Place::ChatHeader).then(|| "12:00".into()),
        };
        Resource::View {
            at: Mount::SettingsPage,
            root: Node::new(1, Widget::Person(person)),
        }
    }
    fn inspect(&self, call: &Invocation) -> Option<String> {
        let Argument::Text(name) = call.arguments.get("place")? else {
            return None;
        };
        let place = Place::parse(name)?;
        let Argument::User(user) = *call.arguments.get("user")? else {
            return None;
        };
        let Argument::Integer(width) = *call.arguments.get("width")? else {
            return None;
        };
        if let Some(panel) = &self.panel {
            let _ = panel.update(Self::panel(user, place));
        }
        let mut room = width as f32;
        let Ok(row) = self.evi.inline_row(user, place) else {
            return Some("Row unavailable".into());
        };
        let mut labels = vec![];
        for slot in [
            Slot::AfterName,
            Slot::AfterBadges,
            Slot::BeforeTimestamp,
            Slot::AfterTimestamp,
            Slot::ProfileBadges,
        ] {
            row.insert(slot, &mut room, 18., 4., |mark| {
                if mark.data_url.starts_with("data:image/png;base64,iVBOR") {
                    labels.push(format!("{slot:?}: {}", mark.tooltip));
                }
            });
        }
        Some(if labels.is_empty() {
            "No icons".to_owned()
        } else {
            labels.join(", ")
        })
    }
}
impl Plugin for Inspector {
    fn new(evi: Evi) -> Self {
        let field = |name: &str, kind| Parameter {
            name: name.into(),
            description: name.into(),
            required: true,
            kind,
            choices: vec![],
        };
        let command = Command {
            name: "row".into(),
            description: "Inspect icons: place=friends user=42 width=44".into(),
            icon: None,
            shape: Shape::Options(vec![
                field(
                    "place",
                    Kind::Text {
                        min: Some(1),
                        max: Some(64),
                        autocomplete: true,
                    },
                ),
                field("user", Kind::User),
                field(
                    "width",
                    Kind::Integer {
                        min: Some(0),
                        max: Some(65535),
                    },
                ),
            ]),
        };
        Self {
            evi,
            panel: evi.register(2, Self::panel(42, Place::FriendsList)).ok(),
            _command: evi.register(1, Resource::Command(command)).ok(),
        }
    }
    fn extension(&self, event: Event) -> Reply {
        if let Event::Suggest { tag: 1, typed, .. } = &event {
            return Reply::Suggestions(
                Place::ALL
                    .into_iter()
                    .map(|p| p.name())
                    .filter(|s| s.starts_with(typed))
                    .map(|s| (s.into(), s.into()))
                    .collect(),
            );
        }
        let Event::Run { tag: 1, call, .. } = event else {
            return Reply::Pass;
        };
        Reply::Command(Outcome::Reply(
            self.inspect(&call).unwrap_or_else(|| "Unknown row".into()),
        ))
    }
}
evi_plugin::export!(Inspector);
