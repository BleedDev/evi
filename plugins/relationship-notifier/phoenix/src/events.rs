//! What Discord's events say about friends, requests, group DMs and servers. Only the parts used are
//! read: the sign-in event is megabytes.

use serde::de::DeserializeOwned;
use serde::Deserialize;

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

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct User {
    pub id: String,
    pub username: Option<String>,
    pub global_name: Option<String>,
}

impl User {
    pub fn name(&self) -> Option<&str> {
        self.global_name.as_deref().or(self.username.as_deref()).map(str::trim).filter(|n| !n.is_empty())
    }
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
    pub since: Option<String>,
}

impl Relationship {
    pub fn person(&self) -> Option<u64> {
        id(&self.id).or_else(|| id(self.user_id.as_deref()?)).or_else(|| id(&self.user.as_ref()?.id))
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Channel {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: u32,
    pub name: Option<String>,
    pub recipients: Vec<User>,
    pub recipient_ids: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Recipient {
    pub channel_id: String,
    pub user: User,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Properties {
    name: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Guild {
    pub id: String,
    name: Option<String>,
    properties: Option<Properties>,
    pub unavailable: bool,
}

impl Guild {
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref().or(self.properties.as_ref().and_then(|p| p.name.as_deref())).filter(|n| !n.is_empty())
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Ready {
    pub user: User,
    pub users: Vec<User>,
    pub relationships: Vec<Relationship>,
    pub private_channels: Vec<Channel>,
    pub guilds: Vec<Guild>,
}
