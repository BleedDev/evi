//! What Discord's events say about devices. Only the parts used are read: the sign-in events are
//! megabytes.

use serde::de::DeserializeOwned;
use serde::Deserialize;

use crate::device::{device_of, ClientStatus, Device, Status};

#[derive(Deserialize)]
struct Envelope<T> {
    d: T,
}

pub fn read<T: DeserializeOwned>(payload: &[u8]) -> Option<T> {
    serde_json::from_slice::<Envelope<T>>(payload).ok().map(|e| e.d)
}

fn id(s: &str) -> Option<u64> {
    s.parse().ok().filter(|id| *id != 0)
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct User {
    id: String,
    bot: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Presence {
    user: User,
    /// In the sign-in events, in place of `user`
    user_id: Option<String>,
    guild_id: Option<String>,
    status: String,
    pub client_status: ClientStatus,
}

impl Presence {
    pub fn id(&self) -> Option<u64> {
        id(self.user_id.as_deref().unwrap_or(&self.user.id))
    }
    pub fn bot(&self) -> bool {
        self.user.bot
    }
    pub fn guild(&self) -> u64 {
        self.guild_id.as_deref().and_then(id).unwrap_or(0)
    }
    pub fn online(&self) -> bool {
        Status::parse(&self.status).is_some()
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Ready {
    pub presences: Vec<Presence>,
    pub sessions: Vec<Session>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Guild {
    id: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Merged {
    friends: Vec<Presence>,
    /// Per server, in the order of `Supplemental::guilds`
    guilds: Vec<Option<Vec<Presence>>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Supplemental {
    guilds: Vec<Guild>,
    merged_presences: Merged,
}

impl Supplemental {
    pub fn presences(&self) -> impl Iterator<Item = (u64, &Presence)> {
        let guilds = self.merged_presences.guilds.iter().enumerate().flat_map(|(i, list)| {
            // A server without an id still counts as one of its own
            let guild = self.guilds.get(i).and_then(|g| id(&g.id)).unwrap_or(i as u64 + 1);
            list.iter().flatten().map(move |p| (guild, p))
        });
        self.merged_presences.friends.iter().map(|p| (0, p)).chain(guilds)
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Member {
    user: User,
    presence: Option<Presence>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Item {
    member: Option<Member>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Op {
    item: Option<Item>,
    items: Vec<Item>,
}

#[derive(Default, Deserialize)]
#[serde(from = "RawMemberList")]
pub struct MemberList {
    guild: u64,
    presences: Vec<Presence>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawMemberList {
    guild_id: String,
    ops: Vec<Op>,
}

impl From<RawMemberList> for MemberList {
    fn from(raw: RawMemberList) -> Self {
        let presences = raw.ops.into_iter().flat_map(|op| op.items.into_iter().chain(op.item)).filter_map(|item| {
            let member = item.member?;
            let mut presence = member.presence?;
            // The person is only said next to it
            presence.user = member.user;
            presence.user_id = None;
            Some(presence)
        });
        MemberList { guild: id(&raw.guild_id).unwrap_or(0), presences: presences.collect() }
    }
}

impl MemberList {
    pub fn presences(&self) -> impl Iterator<Item = (u64, &Presence)> {
        self.presences.iter().filter(|_| self.guild != 0).map(|p| (self.guild, p))
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Chunk {
    guild_id: String,
    presences: Vec<Presence>,
}

impl Chunk {
    pub fn presences(&self) -> impl Iterator<Item = (u64, &Presence)> {
        let guild = id(&self.guild_id).unwrap_or(0);
        self.presences.iter().filter(move |_| guild != 0).map(move |p| (guild, p))
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Client {
    client: String,
}

/// One device you're signed in on
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Session {
    session_id: String,
    status: String,
    active: Option<bool>,
    client_info: Client,
}

/// The device you're on: the ones in use, each with your status unless it's idle there
pub fn own_device(list: &[Session]) -> Option<Device> {
    let there = |s: &&Session| s.active != Some(false) && Status::parse(&s.status).is_some();
    let live: Vec<&Session> = list.iter().filter(there).collect();
    let counted = if live.iter().any(|s| s.session_id != "all") { live } else { list.iter().collect() };
    let overall = list.iter().find(|s| s.session_id == "all").map(|s| s.status.as_str());
    let mut status = ClientStatus::default();
    for s in counted.into_iter().filter(|s| s.session_id != "all") {
        let slot = match s.client_info.client.as_str() {
            "desktop" => &mut status.desktop,
            "mobile" => &mut status.mobile,
            "web" => &mut status.web,
            "embedded" => &mut status.embedded,
            _ => continue,
        };
        *slot = Some(if s.status == "idle" { "idle" } else { overall.unwrap_or(&s.status) }.to_string());
    }
    device_of(&status)
}
