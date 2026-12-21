//! JSON helpers for `gateway`, `settings`, and storage callbacks.
use crate::{Evi, Feature};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};

impl Evi {
    pub fn load_json<T: DeserializeOwned>(self, key: &str) -> serde_json::Result<Option<T>> {
        self.load(key).map(|s| serde_json::from_str(&s)).transpose()
    }
    pub fn save_json(self, key: &str, value: &impl Serialize) -> serde_json::Result<bool> {
        Ok(self.save(key, &serde_json::to_string(value)?))
    }
}

pub trait JsonExt {
    /// A non-zero Discord snowflake, from either a JSON integer or an ASCII-digit string.
    fn snowflake(&self) -> Option<u64>;
}

impl JsonExt for Value {
    fn snowflake(&self) -> Option<u64> {
        let id = self.as_u64().or_else(|| {
            let s = self.as_str()?;
            (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten()
        })?;
        (id != 0).then_some(id)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Filter {
    pub channel: Option<u64>,
    pub guild: Option<u64>,
    pub author: Option<u64>,
}

impl Filter {
    pub fn matches(&self, event: &Payload) -> bool {
        [(self.channel, event.channel()), (self.guild, event.guild()), (self.author, event.author())]
            .iter()
            .all(|(expected, actual)| expected.is_none() || expected == actual)
    }
}

/// The `t` and `d` fields plus the rest of the original gateway envelope.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Payload {
    #[serde(rename = "t")]
    pub event: String,
    #[serde(rename = "d")]
    pub data: Value,
    #[serde(flatten)]
    other: serde_json::Map<String, Value>,
}

impl Payload {
    pub fn parse(bytes: &[u8]) -> Option<Self> { serde_json::from_slice(bytes).ok() }
    pub fn id(&self) -> Option<u64> { self.data["id"].snowflake() }
    pub fn channel(&self) -> Option<u64> {
        self.data["channel_id"].snowflake().or_else(|| match self.event.as_str() {
            "CHANNEL_CREATE" | "CHANNEL_UPDATE" | "CHANNEL_DELETE" => self.id(),
            _ => None,
        })
    }
    pub fn guild(&self) -> Option<u64> {
        self.data["guild_id"].snowflake().or_else(|| match self.event.as_str() {
            "GUILD_CREATE" | "GUILD_UPDATE" | "GUILD_DELETE" => self.id(),
            _ => None,
        })
    }
    pub fn author(&self) -> Option<u64> {
        self.data["author"]["id"].snowflake().or_else(|| self.data["user"]["id"].snowflake()).or_else(|| self.data["user_id"].snowflake())
    }

    /// Serialize with `"t"` first so hosts checking the envelope header recognize the event name,
    /// then replace the active gateway event (falling back to in-place overwrite if it fits).
    pub fn replace(&self, evi: Evi, raw: &mut [u8]) -> bool {
        #[derive(Serialize)]
        struct Dispatch<'a> {
            t: &'a str,
            #[serde(flatten)]
            other: &'a serde_json::Map<String, Value>,
            d: &'a Value,
        }
        let Ok(json) = serde_json::to_string(&Dispatch { t: &self.event, other: &self.other, d: &self.data }) else {
            return false;
        };
        apply_replacement(evi, raw, &json)
    }
}

fn apply_replacement(evi: Evi, raw: &mut [u8], json: &str) -> bool {
    if evi.has(Feature::Rewrite) && evi.replace_event(json) {
        return true;
    }
    if json.len() > raw.len() {
        return false;
    }
    raw[..json.len()].copy_from_slice(json.as_bytes());
    raw[json.len()..].fill(b' ');
    true
}

/// Replace a gateway dispatch's `d` payload while preserving envelope metadata (`s`, `op`, ...)
/// and guaranteeing `"t"` appears first in the serialized JSON.
pub fn replace_dispatch(evi: Evi, raw: &mut [u8], event: &str, data: &Value) -> bool {
    let Ok(mut envelope) = serde_json::from_slice::<Value>(raw) else { return false };
    let Some(fields) = envelope.as_object_mut() else { return false };
    fields.remove("t");
    fields.remove("d");
    #[derive(Serialize)]
    struct Dispatch<'a> {
        t: &'a str,
        #[serde(flatten)]
        fields: &'a serde_json::Map<String, Value>,
        d: &'a Value,
    }
    let Ok(json) = serde_json::to_string(&Dispatch { t: event, fields, d: data }) else {
        return false;
    };
    apply_replacement(evi, raw, &json)
}

/// Extract numeric snowflake IDs deleted by a `MESSAGE_DELETE` or `MESSAGE_DELETE_BULK` payload.
pub fn deleted_ids(data: &Value) -> Vec<u64> {
    let mut out = Vec::new();
    if let Some(id) = data["id"].snowflake() {
        out.push(id);
    }
    if let Some(ids) = data["ids"].as_array() {
        for v in ids.iter().take(100) {
            if let Some(id) = v.snowflake() {
                out.push(id);
            }
        }
    }
    out
}

/// Best-effort single-line display name from a Discord user JSON object.
pub fn display_name(user: &Value) -> String {
    ["global_name", "username", "id"]
        .iter()
        .filter_map(|k| user[*k].as_str().map(str::trim))
        .find(|s| !s.is_empty())
        .map(|s| s.chars().take(64).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Unknown user".into())
}

/// Current wall-clock timestamp in Unix milliseconds.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Bounded insertion-ordered map keyed by non-zero Discord snowflakes.
#[derive(Clone, Debug)]
pub struct Recent<T> {
    values: HashMap<u64, T>,
    order: VecDeque<u64>,
}

impl<T> Default for Recent<T> {
    fn default() -> Self {
        Self { values: HashMap::new(), order: VecDeque::new() }
    }
}

impl<T> Recent<T> {
    pub fn insert(&mut self, key: u64, item: T, max: usize) {
        if key == 0 || max == 0 {
            return;
        }
        if self.values.insert(key, item).is_none() {
            self.order.push_back(key);
        }
        while self.order.len() > max {
            if let Some(old) = self.order.pop_front() {
                self.values.remove(&old);
            }
        }
    }
    pub fn get(&self, key: u64) -> Option<&T> { self.values.get(&key) }
    pub fn get_mut(&mut self, key: u64) -> Option<&mut T> { self.values.get_mut(&key) }
    pub fn remove(&mut self, key: u64) -> Option<T> {
        let value = self.values.remove(&key)?;
        self.order.retain(|id| *id != key);
        Some(value)
    }
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (u64, &T)> {
        self.order.iter().filter_map(|&k| self.values.get(&k).map(|v| (k, v)))
    }
    pub fn retain(&mut self, mut keep: impl FnMut(u64, &T) -> bool) {
        self.values.retain(|&k, v| keep(k, v));
        self.order.retain(|k| self.values.contains_key(k));
    }
    pub fn clear(&mut self) {
        self.values.clear();
        self.order.clear();
    }
    pub fn len(&self) -> usize { self.values.len() }
    pub fn is_empty(&self) -> bool { self.values.is_empty() }
}

/// Compact projected representation of a Discord chat message without raw session/interaction payloads.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MessageLine {
    pub id: u64,
    pub channel_id: u64,
    pub guild_id: Option<u64>,
    pub user_id: u64,
    pub author: String,
    pub bot: bool,
    pub timestamp: String,
    pub content: String,
    pub pinned: bool,
    pub kind: u64,
    pub reply_to: Option<u64>,
    pub reply_user: Option<u64>,
    pub mentions: Vec<u64>,
    pub attachments: Vec<(String, String)>,
    pub stickers: Vec<String>,
    pub embeds: Vec<(String, String, String)>,
}

impl MessageLine {
    /// Project a non-ephemeral Discord message JSON object. Returns `None` for ephemeral messages or missing IDs.
    pub fn from_value(data: &Value) -> Option<Self> {
        if data["flags"].as_u64().unwrap_or(0) & 64 != 0 {
            return None;
        }
        let mut entry = Self {
            id: data["id"].snowflake()?,
            channel_id: data["channel_id"].snowflake()?,
            guild_id: data["guild_id"].snowflake(),
            user_id: data["author"]["id"].snowflake()?,
            author: display_name(&data["author"]),
            bot: data["author"]["bot"].as_bool().unwrap_or(false),
            timestamp: data["timestamp"].as_str().unwrap_or("").chars().take(40).collect(),
            kind: data["type"].as_u64().unwrap_or(0),
            reply_to: data["message_reference"]["message_id"].snowflake(),
            reply_user: data["referenced_message"]["author"]["id"].snowflake(),
            ..Default::default()
        };
        entry.patch(data);
        Some(entry)
    }

    /// Apply a partial `MESSAGE_UPDATE` payload matching this message's ID and channel.
    pub fn patch(&mut self, d: &Value) {
        if d["channel_id"].snowflake() != Some(self.channel_id) || d["id"].snowflake() != Some(self.id) {
            return;
        }
        let clip = |v: &Value, n: usize| v.as_str().unwrap_or("").chars().take(n).collect::<String>();
        let one_line = |v: &Value, n: usize| clip(v, n).split_whitespace().collect::<Vec<_>>().join(" ");
        if d["content"].is_string() {
            self.content = clip(&d["content"], 4000);
        }
        if let Some(p) = d["pinned"].as_bool() {
            self.pinned = p;
        }
        if let Some(v) = d["mentions"].as_array() {
            self.mentions = v.iter().take(100).filter_map(|v| v["id"].snowflake()).collect();
        }
        if let Some(v) = d["sticker_items"].as_array() {
            self.stickers = v.iter().take(3).map(|v| one_line(&v["name"], 100)).collect();
        }
        if let Some(v) = d["attachments"].as_array() {
            self.attachments = v.iter().take(10).map(|v| (one_line(&v["filename"], 255), clip(&v["url"], 2048))).collect();
        }
        if let Some(v) = d["embeds"].as_array() {
            self.embeds = v
                .iter()
                .take(10)
                .map(|v| (one_line(&v["title"], 256), clip(&v["description"], 1024), clip(&v["url"], 1024)))
                .collect();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn snowflake_rejects_zero_and_signs() {
        assert_eq!(json!("42").snowflake(), Some(42));
        assert_eq!(json!(42).snowflake(), Some(42));
        for bad in [json!(0), json!("0"), json!("+42"), json!("-42"), json!("")] {
            assert_eq!(bad.snowflake(), None, "{bad}");
        }
    }

    #[test]
    fn payload_and_filter_match_ids() {
        let ev = Payload::parse(br#"{"t":"MESSAGE_CREATE","s":5,"op":0,"d":{"id":"44","channel_id":"7","author":{"id":4}}}"#).unwrap();
        assert_eq!((ev.id(), ev.channel(), ev.author()), (Some(44), Some(7), Some(4)));
        assert!(Filter { author: Some(4), channel: Some(7), guild: None }.matches(&ev));
        assert!(!Filter { guild: Some(8), ..Default::default() }.matches(&ev));
        assert!(Payload::parse(b"invalid").is_none());
    }

    #[test]
    fn stored_json_distinguishes_missing_and_invalid() {
        let evi = Evi::for_tests();
        let key = "test:json-v1";
        assert!(evi.save_json(key, &[1, 2]).unwrap());
        assert_eq!(evi.load_json::<Vec<i32>>(key).unwrap(), Some(vec![1, 2]));
        assert!(evi.load_json::<String>(key).is_err());
        assert!(evi.forget(key));
        assert_eq!(evi.load_json::<Value>(key).unwrap(), None);
    }

    #[test]
    fn replace_dispatch_places_event_type_first() {
        let evi = Evi::for_tests();
        let mut raw = br#"{"op":0,"s":7,"d":{"a":1},"t":"MESSAGE_CREATE"}"#.to_vec();
        assert!(replace_dispatch(evi, &mut raw, "MESSAGE_CREATE", &json!({"id":"9","content":"hi"})));
        let replaced = Evi::replaced_for_tests().unwrap();
        assert!(replaced.starts_with(r#"{"t":"MESSAGE_CREATE","#), "{replaced}");
        let v: Value = serde_json::from_str(&replaced).unwrap();
        assert_eq!(v["s"], 7);
        assert_eq!(v["op"], 0);
        assert_eq!(v["d"]["content"], "hi");
    }

    #[test]
    fn recent_deleted_ids_and_message_line() {
        let mut r = Recent::default();
        for k in [0, 1, 2, 1, 3] { r.insert(k, k, 2); }
        assert_eq!(r.iter().map(|(k, _)| k).collect::<Vec<_>>(), [2, 3]);
        assert_eq!(r.remove(2), Some(2));
        assert_eq!(r.len(), 1);

        assert_eq!(deleted_ids(&json!({"id":"5","ids":["6",7,"0"]})), [5, 6, 7]);
        assert_eq!(display_name(&json!({"global_name":"  Ada\nLovelace ","username":"ada"})), "Ada Lovelace");
        assert!(MessageLine::from_value(&json!({"id":"1","channel_id":"2","author":{"id":"3"},"flags":64})).is_none());
        let mut line = MessageLine::from_value(&json!({
            "id":"10","channel_id":"20","author":{"id":"30","username":"ada"},"content":"before"
        })).unwrap();
        line.patch(&json!({"id":"10","channel_id":"20","content":"after","pinned":true}));
        assert_eq!(line.content, "after");
        assert!(line.pinned);
    }
}
