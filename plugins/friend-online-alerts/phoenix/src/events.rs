//! What Discord's events say about who's online. Only the parts used are read: the sign-in events
//! are megabytes.

use serde::de::DeserializeOwned;
use serde::Deserialize;

use crate::engine::Snapshot;

#[derive(Deserialize)]
struct Envelope<T> {
    d: T,
}

pub fn read<T: DeserializeOwned>(payload: &[u8]) -> Option<T> {
    serde_json::from_slice::<Envelope<T>>(payload).ok().map(|e| e.d)
}

pub fn id(s: &str) -> Option<u64> {
    s.parse().ok().filter(|id| *id != 0)
}

pub fn is_online(status: &str) -> bool {
    matches!(status, "online" | "idle" | "dnd")
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct User {
    pub id: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Activity {
    #[serde(rename = "type")]
    kind: u32,
    name: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Presence {
    user: User,
    /// In the sign-in events, in place of `user`
    user_id: Option<String>,
    guild_id: Option<String>,
    status: String,
    activities: Vec<Activity>,
}

impl Presence {
    pub fn id(&self) -> Option<u64> {
        id(self.user_id.as_deref().unwrap_or(&self.user.id))
    }
    /// The server it's from; 0 for Discord's own word (friends, DMs)
    pub fn guild(&self) -> u64 {
        self.guild_id.as_deref().and_then(id).unwrap_or(0)
    }
    pub fn snapshot(&self) -> Snapshot {
        if !is_online(&self.status) {
            return Snapshot::default();
        }
        online(self.activities.iter().map(|a| (a.kind, a.name.as_deref().unwrap_or_default())))
    }
}

/// Someone online, by what they're doing: the first game with a name, and whether they stream
pub fn online<'a>(activities: impl Iterator<Item = (u32, &'a str)> + Clone) -> Snapshot {
    let game = activities.clone().filter(|a| a.0 == 0).map(|a| a.1.trim()).find(|n| !n.is_empty());
    Snapshot { online: true, game: game.map(String::from), streaming: activities.clone().any(|a| a.0 == 1) }
}

pub fn nickname(n: Option<String>) -> Option<String> {
    n.filter(|n| !n.trim().is_empty())
}

/// Someone in voice: whether they're showing their screen there
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Voice {
    pub user_id: String,
    pub channel_id: Option<String>,
    pub self_stream: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Relationship {
    pub id: String,
    pub user_id: Option<String>,
    pub user: Option<User>,
    #[serde(rename = "type")]
    pub kind: u32,
    pub nickname: Option<String>,
}

impl Relationship {
    pub fn person(&self) -> Option<u64> {
        id(&self.id).or_else(|| id(self.user_id.as_deref()?)).or_else(|| id(&self.user.as_ref()?.id))
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Session {
    pub session_id: String,
    pub status: String,
}

/// Your own status, over all your devices
pub fn own_status(list: &[Session]) -> Option<&str> {
    list.iter().find(|s| s.session_id == "all").or(list.first()).map(|s| s.status.as_str())
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Ready {
    pub relationships: Vec<Relationship>,
    pub presences: Vec<Presence>,
    pub sessions: Vec<Session>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Guild {
    pub id: String,
    pub voice_states: Vec<Voice>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Merged {
    pub friends: Vec<Presence>,
    /// Per server, in the order of `Supplemental::guilds`
    pub guilds: Vec<Option<Vec<Presence>>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Supplemental {
    pub guilds: Vec<Guild>,
    pub merged_presences: Merged,
}
