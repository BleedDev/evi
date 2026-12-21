//! Only mark people observed in the current call. Don't keep an index of
//! other calls, or persist anyone's participation after a leave or switch.
use evi_plugin::{
    data::JsonExt,
    extensions::{
        ui::{Decorate, Glyph, Image, Piece, Rendered},
        Event, Handle, Reply, Resource,
    },
    serde_json::{self, Value},
    Evi, Place, Plugin, Slot,
};
use std::{collections::HashSet, sync::Mutex};

#[derive(Default)]
struct Call {
    owner: u64,
    channel: Option<u64>,
    peers: HashSet<u64>,
}
impl Call {
    fn update(&mut self, me: u64, data: &Value) -> bool {
        if self.owner != me {
            *self = Self {
                owner: me,
                ..Self::default()
            };
        }
        let Some(user) = data["user_id"].snowflake().filter(|id| *id != 0) else {
            return false;
        };
        let channel = data["channel_id"].snowflake().filter(|id| *id != 0);
        if user == me {
            if self.channel == channel {
                return false;
            }
            self.peers.clear();
            self.channel = channel;
            return true;
        }
        if channel.is_some() && channel == self.channel {
            self.peers.len() < 1024 && self.peers.insert(user)
        } else {
            self.peers.remove(&user)
        }
    }
}

pub struct VoiceIndicator {
    evi: Evi,
    call: Mutex<Call>,
    rows: Vec<Handle>,
}
impl Plugin for VoiceIndicator {
    const EVENTS: &'static str = "VOICE_STATE_UPDATE,LOGOUT,READY";
    fn new(evi: Evi) -> Self {
        let rows = Place::ALL
            .into_iter()
            .filter_map(|place| {
                let slot = match place {
                    Place::VoiceList => return None,
                    Place::ChatHeader => Slot::BeforeTimestamp,
                    Place::Profile | Place::ProfilePopout => Slot::ProfileBadges,
                    _ => Slot::AfterName,
                };
                evi.register(
                    1,
                    Resource::Decorator {
                        target: Decorate::Person { place, slot },
                        priority: 0,
                    },
                )
                .ok()
            })
            .collect();
        Self {
            evi,
            call: Mutex::default(),
            rows,
        }
    }
    fn gateway(&self, event: &str, payload: &mut [u8]) {
        let changed = if event == "VOICE_STATE_UPDATE" {
            let Some(me) = self.evi.me().and_then(|id| id.parse().ok()) else {
                return;
            };
            let Ok(frame) = serde_json::from_slice::<Value>(payload) else {
                return;
            };
            self.call.lock().unwrap().update(me, &frame["d"])
        } else {
            *self.call.lock().unwrap() = Call::default();
            true
        };
        if changed {
            for row in &self.rows {
                let _ = row.invalidate(None);
            }
        }
    }
    fn extension(&self, event: Event) -> Reply {
        if let Event::AccountChanged(id) = event {
            let mut call = self.call.lock().unwrap();
            if call.owner != id {
                *call = Call::default();
            }
        }
        let Event::Render { tag: 1, id } = event else {
            return Reply::Pass;
        };
        let Ok(call) = self.call.try_lock() else {
            return Reply::Pass;
        };
        let mut rendered = Rendered::default();
        if call.peers.contains(&id) {
            rendered.pieces.push(Piece {
                text: "In your call".into(),
                icons: vec![Glyph {
                    image: Image::Svg(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M2 9h4l6-5v16l-6-5H2z M15 8q5 4 0 8l-1-2q3-2 0-4z M18 5q9 7 0 14l-1-2q7-5 0-10z"/></svg>"#.into()),
                    argb: Some(0xff43be83), fallback: None,
                }],
                ..Piece::default()
            });
        }
        Reply::Render(rendered)
    }
}
evi_plugin::export!(VoiceIndicator);

#[test]
fn only_the_current_call() {
    use serde_json::json;
    let mut call = Call::default();
    let state = |user, channel: Option<u64>| json!({"user_id":user,"channel_id":channel});
    assert!(!call.update(1, &state(2, Some(4))));
    call.update(1, &state(1, Some(4)));
    assert!(call.update(1, &state(2, Some(4))));
    assert!(!call.update(1, &state(2, Some(4))));
    assert!(call.update(1, &state(2, None)));
    call.update(1, &state(3, Some(4)));
    call.update(1, &state(1, Some(5)));
    assert!(call.peers.is_empty());
    call.update(1, &state(2, Some(5)));
    call.update(9, &state(3, Some(5)));
    assert!(call.peers.is_empty() && call.channel.is_none());
}
