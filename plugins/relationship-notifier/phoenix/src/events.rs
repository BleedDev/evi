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
    owner_id: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Guild {
    pub id: String,
    name: Option<String>,
    owner_id: Option<String>,
    properties: Option<Properties>,
    pub unavailable: bool,
}

impl Guild {
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref().or(self.properties.as_ref().and_then(|p| p.name.as_deref())).filter(|n| !n.is_empty())
    }
    pub fn owner(&self) -> Option<u64> {
        id(self.owner_id.as_deref().or_else(|| self.properties.as_ref()?.owner_id.as_deref())?)
    }
}

/// A request Phoenix makes to Discord
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Request {
    pub method: String,
    pub path: String,
}

/// What you're about to do yourself: end a friendship or a request, or block someone (which reads the
/// same as asking for a friendship: it's one only for who's in your lists), leave a server or a group DM
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Yours {
    Person(u64),
    Server(u64),
    Channel(u64),
}

impl Request {
    pub fn yours(&self) -> Option<Yours> {
        let put = self.method == "PUT";
        if !put && self.method != "DELETE" {
            return None;
        }
        let of = |before: &str| self.path.strip_prefix(before).and_then(id);
        if let Some(id) = of("/users/@me/relationships/") {
            return Some(Yours::Person(id));
        }
        of("/users/@me/guilds/").map(Yours::Server).or_else(|| of("/channels/").map(Yours::Channel)).filter(|_| !put)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_you_do_yourself() {
        let yours = |method: &str, path: &str| Request { method: method.into(), path: path.into() }.yours();
        assert_eq!(yours("DELETE", "/users/@me/relationships/7"), Some(Yours::Person(7)));
        assert_eq!(yours("PUT", "/users/@me/relationships/7"), Some(Yours::Person(7)));
        assert_eq!(yours("DELETE", "/users/@me/guilds/50"), Some(Yours::Server(50)));
        assert_eq!(yours("DELETE", "/channels/30"), Some(Yours::Channel(30)));
        for (method, path) in [("PATCH", "/users/@me/relationships/7"), ("DELETE", "/channels/30/messages/5"), ("PUT", "/users/@me/guilds/50"), ("GET", "/channels/30")] {
            assert_eq!(yours(method, path), None);
        }
    }

    #[test]
    fn whose_server() {
        let owner = |json: &str| serde_json::from_str::<Guild>(json).unwrap().owner();
        assert_eq!(owner(r#"{"id":"5","owner_id":"1"}"#), Some(1));
        assert_eq!(owner(r#"{"id":"5","properties":{"name":"Club","owner_id":"1"}}"#), Some(1));
        assert_eq!(owner(r#"{"id":"5"}"#), None);
    }
}
