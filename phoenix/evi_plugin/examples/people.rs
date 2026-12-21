//! Platform icons from Discord's client_status. The preview supplies its own presences.
use evi_plugin::extensions::{
    ui::{Decorate, Glyph, Image, Piece, Rendered},
    Event, Handle, Reply, Resource,
};
use evi_plugin::{Evi, Place, Plugin, Slot};
use serde::Deserialize;
use std::{collections::HashMap, sync::RwLock};

struct Devices {
    rows: Vec<Handle>,
    users: RwLock<HashMap<u64, Clients>>,
    account: std::sync::atomic::AtomicU64,
}

#[derive(Default, Deserialize, PartialEq)]
#[serde(default)]
struct Clients {
    desktop: String,
    mobile: String,
    web: String,
    console: String,
}

impl Clients {
    fn render(&self) -> Rendered {
        let devices = [
            (
                &self.desktop,
                "Desktop",
                "M1 3h22v15h-9v2h4v2H6v-2h4v-2H1z M3 5v10h18V5z",
            ),
            (
                &self.mobile,
                "Mobile",
                "M5 1h14v22H5z M7 4v14h10V4z M11 19v2h2v-2z",
            ),
            (
                &self.console,
                "Console",
                "M6 5h12l3 3 2 11-2 2-6-5H9l-6 5-2-2L3 8z M6 8v2H4v2h2v2h2v-2h2v-2H8V8z M14 10v2h2v-2z M17 8v2h2V8z",
            ),
            (
                &self.web,
                "Web",
                "M1 2h22v20H1z M3 8v12h18V8z M3 4v2h2V4z M7 4v2h2V4z",
            ),
        ];
        let mut pieces = vec![];
        for (status, label, path) in devices {
            let tint = match status.as_str() {
                "online" => 0xff43be83,
                "idle" => 0xffefb541,
                "dnd" => 0xffed4245,
                "streaming" => 0xff9146ff,
                _ => continue,
            };
            pieces.push(Piece {
                text: label.into(),
                icons: vec![Glyph {
                    image: Image::Svg(format!(
                        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill-rule="evenodd" d="{path}"/></svg>"#
                    )),
                    argb: Some(tint), fallback: None,
                }],
                ..Piece::default()
            });
        }
        Rendered {
            pieces,
            ..Rendered::default()
        }
    }
}

#[derive(Deserialize)]
struct User {
    id: String,
}
#[derive(Deserialize)]
struct Presence {
    user: Option<User>,
    user_id: Option<String>,
    status: Option<String>,
    client_status: Option<Clients>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Merged {
    friends: Vec<Presence>,
    guilds: Vec<Vec<Presence>>,
}
#[derive(Deserialize)]
struct Packet<T> {
    d: T,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Snapshot {
    user: Option<User>,
    members: Vec<Member>,
    ops: Vec<Operation>,
    merged_presences: Merged,
    presences: Vec<Presence>,
}

#[derive(Deserialize)]
struct Member {
    user: Option<User>,
    user_id: Option<String>,
    presence: Option<Presence>,
}
impl Member {
    fn presence(self) -> Option<Presence> {
        // Member rows usually leave the id off the nested presence.
        let id = self.user_id.or_else(|| self.user.map(|user| user.id))?;
        let mut p = self.presence?;
        if p.user_id.as_ref().is_some_and(|uid| *uid != id)
            || p.user.is_some_and(|user| user.id != id)
        {
            return None;
        }
        p.user = None;
        p.user_id = Some(id);
        Some(p)
    }
}
#[derive(Deserialize)]
struct Item {
    member: Option<Member>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Operation {
    items: Vec<Item>,
    item: Option<Item>,
}

fn updates(event: &str, bytes: &[u8], account: u64) -> Option<Vec<Presence>> {
    fn data<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Option<T> {
        Some(serde_json::from_slice::<Packet<T>>(bytes).ok()?.d)
    }
    match event {
        "LOGOUT" => Some(vec![]),
        "PRESENCE_UPDATE" => Some(vec![data(bytes)?]),
        "PRESENCES_REPLACE" => data(bytes),
        "GUILD_MEMBER_ADD" | "GUILD_MEMBER_UPDATE" => {
            Some(vec![data::<Member>(bytes)?.presence()?])
        }
        "READY"
        | "READY_SUPPLEMENTAL"
        | "GUILD_CREATE"
        | "GUILD_MEMBERS_CHUNK"
        | "GUILD_MEMBER_LIST_UPDATE" => {
            let snapshot = data::<Snapshot>(bytes)?;
            if event == "READY" && account != 0 && snapshot.user?.id.parse::<u64>().ok()? != account
            {
                return None;
            }
            let merged = snapshot.merged_presences;
            // Scrolling someone out of the member list doesn't take them offline.
            let members = snapshot
                .ops
                .into_iter()
                .flat_map(|op| op.items.into_iter().chain(op.item))
                .filter_map(|i| i.member)
                .chain(snapshot.members)
                .filter_map(Member::presence);
            Some(
                members
                    .chain(merged.guilds.into_iter().flatten())
                    .chain(snapshot.presences)
                    .chain(merged.friends)
                    .collect(),
            )
        }
        _ => None,
    }
}

fn apply(users: &mut HashMap<u64, Clients>, p: Presence) -> Option<u64> {
    let uid = p
        .user_id
        .or_else(|| p.user.map(|u| u.id))?
        .parse::<u64>()
        .ok()
        .filter(|&n| n != 0)?;
    if matches!(p.status.as_deref(), Some("offline" | "invisible")) {
        users.remove(&uid)?;
    } else {
        // A partial presence without client_status says nothing about devices.
        let clients = p.client_status?;
        if clients == Clients::default() {
            users.remove(&uid)?;
        } else if users.get(&uid) == Some(&clients)
            || (users.len() >= 50_000 && !users.contains_key(&uid))
        {
            return None;
        } else {
            users.insert(uid, clients);
        }
    }
    Some(uid)
}

fn slot(place: Place) -> Slot {
    match place {
        Place::ChatHeader => Slot::BeforeTimestamp,
        Place::Profile | Place::ProfilePopout => Slot::ProfileBadges,
        _ => Slot::AfterName,
    }
}

impl Plugin for Devices {
    const EVENTS: &'static str = concat!(
        "READY,READY_SUPPLEMENTAL,LOGOUT,GUILD_CREATE,GUILD_MEMBERS_CHUNK,",
        "GUILD_MEMBER_ADD,GUILD_MEMBER_UPDATE,GUILD_MEMBER_LIST_UPDATE,",
        "PRESENCE_UPDATE,PRESENCES_REPLACE"
    );
    fn new(evi: Evi) -> Self {
        let rows = Place::ALL
            .into_iter()
            .filter_map(|place| {
                evi.register(
                    1,
                    Resource::Decorator {
                        target: Decorate::Person {
                            place,
                            slot: slot(place),
                        },
                        priority: 0,
                    },
                )
                .ok()
            })
            .collect();
        Self {
            rows,
            users: RwLock::default(),
            account: Default::default(),
        }
    }
    fn gateway(&self, event: &str, bytes: &mut [u8]) {
        // A background account can finish signing in after the visible friend list.
        let account = self.account.load(std::sync::atomic::Ordering::Relaxed);
        let Some(changes) = updates(event, bytes, account) else {
            return;
        };
        let reset = event == "LOGOUT" || (event == "READY" && account != 0);
        let changed = {
            let mut users = self.users.write().unwrap();
            if reset {
                users.clear();
            }
            let mut changed = None;
            let mut all = reset;
            for p in changes {
                if let Some(id) = apply(&mut users, p) {
                    all |= changed.is_some_and(|previous| previous != id);
                    changed = Some(id);
                }
            }
            if all {
                None
            } else if changed.is_some() {
                changed
            } else {
                return;
            }
        };
        for row in &self.rows {
            let _ = row.invalidate(changed);
        }
    }
    fn extension(&self, event: Event) -> Reply {
        if let Event::AccountChanged(id) = event {
            // The first ID sometimes arrives after the friend list.
            let previous = self.account.swap(id, std::sync::atomic::Ordering::Relaxed);
            if previous != 0 && previous != id {
                self.users.write().unwrap().clear();
            }
            return Reply::Pass;
        }
        let Event::Render { tag: 1, id } = event else {
            return Reply::Pass;
        };
        let users = self.users.read().unwrap();
        Reply::Render(users.get(&id).map(Clients::render).unwrap_or_default())
    }
}

evi_plugin::export!(Devices);

#[test]
fn console_is_separate_from_mobile_and_web() {
    let mut users = HashMap::new();
    let event =
        br#"{"d":{"user":{"id":"42"},"client_status":{"console":"online","mobile":"idle"}}}"#;
    for change in updates("PRESENCE_UPDATE", event, 1).unwrap() {
        apply(&mut users, change);
    }
    let rendered = users[&42].render();
    assert_eq!(
        rendered
            .pieces
            .iter()
            .map(|p| p.text.as_str())
            .collect::<Vec<_>>(),
        ["Mobile", "Console"]
    );
}
