//! JSON helpers for `gateway`, `settings`, and storage callbacks.
use crate::Evi;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;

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
}
