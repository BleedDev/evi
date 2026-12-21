//! JSON helpers for the ordinary `gateway`, `settings`, storage and fetch callbacks.
//! Keep the envelope: an edit to a message shouldn't throw away fields we don't know yet.
//!
//! ```
//! use evi_plugin::{Evi, data::{Payload, Filter}};
//! fn on_message(evi: Evi, bytes: &[u8]) -> Option<()> {
//!     let mut event = Payload::parse(bytes)?;
//!     let filter = Filter { channel: Some(42), ..Filter::default() };
//!     if !filter.matches(&event) { return None; }
//!     let mut message = event.message()?;
//!     let text = message.content()?.replace("spoiler", "||spoiler||");
//!     message.set_content(text);
//!     event.replace(evi).then_some(())
//! }
//! ```
use crate::{Evi, Response};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

/// A tagged job sent through the ordinary timer callback. Evi merges repeat requests for the
/// same tag and id, so several repaints can ask for one refresh without filling the timer queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Deferred {
    pub tag: u32,
    pub id: u64,
}
impl Deferred {
    fn key(self) -> String {
        format!("evi:defer:{}:{}", self.tag, self.id)
    }
    pub fn from_timer(key: &str) -> Option<Self> {
        let (tag, id) = key.strip_prefix("evi:defer:")?.split_once(':')?;
        Some(Self {
            tag: tag.parse().ok()?,
            id: id.parse().ok()?,
        })
    }
    pub fn cancel(self, evi: Evi) -> bool {
        evi.forget_timer(&self.key())
    }
}

impl Evi {
    /// Evi's usual minimum wait (250 ms) applies. See [`Deferred::from_timer`].
    pub fn defer(self, tag: u32, id: u64) -> bool {
        self.timer(&Deferred { tag, id }.key(), 0)
    }
    pub fn log_at(self, level: Level, line: &str) {
        self.log(&format!("[{level:?}] {line}"));
    }

    pub fn load_json<T: DeserializeOwned>(self, key: &str) -> serde_json::Result<Option<T>> {
        self.load(key).map(|s| serde_json::from_str(&s)).transpose()
    }

    pub fn save_json(self, key: &str, value: &impl Serialize) -> serde_json::Result<bool> {
        Ok(self.save(key, &serde_json::to_string(value)?))
    }

    pub fn now_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    }

    pub fn platform() -> &'static str {
        std::env::consts::OS
    }

    /// As with `message`, only available for the edit or deletion currently being handled.
    pub fn message_json(self, channel: &str, id: &str) -> Option<Value> {
        serde_json::from_str(&self.message(channel, id)?).ok()
    }

    /// Local display update, never a request to Discord.
    pub fn show_update(self, message: &Value) -> bool {
        message["id"].snowflake().is_some()
            && message["channel_id"].snowflake().is_some()
            && self.dispatch(&json!({"t":"MESSAGE_UPDATE","d":message}).to_string())
    }
}

impl Response {
    pub fn json<T: DeserializeOwned>(&self) -> serde_json::Result<T> {
        serde_json::from_slice(&self.body)
    }
}

pub trait JsonExt {
    fn snowflake(&self) -> Option<u64>;
    fn fields<const N: usize>(&self, keys: [&str; N]) -> [Option<&Value>; N];
    /// A nested object inherits the owner of the enclosing object unless it has its own user or id.
    fn remove_deep(&mut self, keys: &[&str], keep: Option<u64>) -> bool;
}

impl JsonExt for Value {
    fn snowflake(&self) -> Option<u64> {
        self.as_u64().or_else(|| self.as_str()?.parse().ok())
    }
    fn fields<const N: usize>(&self, keys: [&str; N]) -> [Option<&Value>; N] {
        keys.map(|key| self.get(key))
    }
    fn remove_deep(&mut self, keys: &[&str], keep: Option<u64>) -> bool {
        let mut pending = vec![(self, None)];
        let mut changed = false;
        while let Some((value, parent)) = pending.pop() {
            match value {
                Value::Array(items) => pending.extend(items.iter_mut().map(|v| (v, parent))),
                Value::Object(obj) => {
                    let owner = obj
                        .get("user")
                        .and_then(|u| u["id"].snowflake())
                        .or_else(|| obj.get("id").and_then(JsonExt::snowflake))
                        .or(parent);
                    if keep.is_none() || keep != owner {
                        for key in keys {
                            changed |= obj.remove(*key).is_some();
                        }
                    }
                    pending.extend(obj.values_mut().map(|v| (v, owner)));
                }
                _ => {}
            }
        }
        changed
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
        [
            (self.channel, event.channel()),
            (self.guild, event.guild()),
            (self.author, event.author()),
        ]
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
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        serde_json::from_slice(bytes).ok()
    }
    pub fn id(&self) -> Option<u64> {
        self.data["id"].snowflake()
    }
    pub fn channel(&self) -> Option<u64> {
        self.data["channel_id"]
            .snowflake()
            .or_else(|| match self.event.as_str() {
                "CHANNEL_CREATE" | "CHANNEL_UPDATE" | "CHANNEL_DELETE" => self.id(),
                _ => None,
            })
    }
    pub fn guild(&self) -> Option<u64> {
        self.data["guild_id"]
            .snowflake()
            .or_else(|| match self.event.as_str() {
                "GUILD_CREATE" | "GUILD_UPDATE" | "GUILD_DELETE" => self.id(),
                _ => None,
            })
    }
    pub fn author(&self) -> Option<u64> {
        self.data["author"]["id"]
            .snowflake()
            .or_else(|| self.data["user"]["id"].snowflake())
            .or_else(|| self.data["user_id"].snowflake())
    }
    pub fn channels(&self) -> Vec<&Value> {
        let mut out = vec![];
        if matches!(
            self.event.as_str(),
            "CHANNEL_CREATE" | "CHANNEL_UPDATE" | "CHANNEL_DELETE"
        ) {
            out.push(&self.data);
        }
        out.extend(items(&self.data["channels"]));
        out.extend(items(&self.data["private_channels"]));
        for guild in items(&self.data["guilds"]) {
            out.extend(items(&guild["channels"]));
        }
        out
    }
    pub fn content(&self) -> Option<&str> {
        self.data["content"].as_str()
    }
    pub fn message(&mut self) -> Option<Message<'_>> {
        match self.event.as_str() {
            "MESSAGE_CREATE" | "MESSAGE_UPDATE" => Message::edit(&mut self.data),
            _ => None,
        }
    }
    pub fn replace(&self, evi: Evi) -> bool {
        serde_json::to_string(self).is_ok_and(|s| evi.replace_event(&s))
    }
    pub fn dispatch(&self, evi: Evi) -> bool {
        matches!(
            self.event.as_str(),
            "MESSAGE_CREATE" | "MESSAGE_UPDATE" | "MESSAGE_DELETE" | "MESSAGE_DELETE_BULK"
        ) && serde_json::to_string(self).is_ok_and(|s| evi.dispatch(&s))
    }
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// A borrowed, editable message. `detach` makes a snapshot, including unknown Discord fields.
pub struct Message<'a>(&'a mut Value);

impl<'a> Message<'a> {
    pub fn edit(value: &'a mut Value) -> Option<Self> {
        value.is_object().then_some(Self(value))
    }
    pub fn json(&self) -> &Value {
        self.0
    }
    pub fn detach(&self) -> Value {
        self.0.clone()
    }
    pub fn id(&self) -> Option<u64> {
        self.0["id"].snowflake()
    }
    pub fn channel(&self) -> Option<u64> {
        self.0["channel_id"].snowflake()
    }
    pub fn guild(&self) -> Option<u64> {
        self.0["guild_id"].snowflake()
    }
    pub fn author(&self) -> Option<&Value> {
        self.0.get("author").filter(|v| v.is_object())
    }
    pub fn content(&self) -> Option<&str> {
        self.0["content"].as_str()
    }
    pub fn set_content(&mut self, text: impl Into<String>) {
        self.0["content"] = Value::String(text.into());
    }
    pub fn flags(&self) -> u64 {
        self.0["flags"].as_u64().unwrap_or_default()
    }
    /// Bit 11 is unassigned. Keep it and any future flags, even on a full replacement.
    pub fn encode_flags(&self, flags: u64) -> u64 {
        const KNOWN: u64 = ((1 << 20) - 1) & !(1 << 11);
        (self.flags() & !KNOWN) | (flags & KNOWN)
    }
    pub fn set_flags(&mut self, flags: u64) {
        self.0["flags"] = self.encode_flags(flags).into();
    }
    pub fn nonce(&self) -> Option<&Value> {
        self.0.get("nonce")
    }
    pub fn reply_to(&self) -> Option<u64> {
        self.0["message_reference"]["message_id"].snowflake()
    }
    pub fn reply_ping(&self) -> bool {
        self.0["allowed_mentions"]["replied_user"]
            .as_bool()
            .unwrap_or(true)
    }
    pub fn set_reply_ping(&mut self, ping: bool) -> bool {
        let mentions = &mut self.0["allowed_mentions"];
        if !mentions.is_null() && !mentions.is_object() {
            return false;
        }
        mentions["replied_user"] = ping.into();
        true
    }
    pub fn referenced(&mut self) -> Option<Message<'_>> {
        Message::edit(self.0.get_mut("referenced_message")?)
    }
    pub fn snapshots_mut(&mut self) -> impl Iterator<Item = Message<'_>> {
        self.0
            .get_mut("message_snapshots")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
            .filter_map(|s| Message::edit(s.get_mut("message")?))
    }
    pub fn snapshots(&self) -> impl Iterator<Item = &Value> {
        items(&self.0["message_snapshots"])
            .iter()
            .filter_map(|s| s.get("message"))
    }
    pub fn stickers(&self) -> &[Value] {
        items(&self.0["sticker_items"])
    }
    pub fn set_stickers(&mut self, stickers: Vec<Value>) {
        self.0["sticker_items"] = stickers.into();
    }
    pub fn attachments(&self) -> &[Value] {
        items(&self.0["attachments"])
    }
    pub fn attachment(&mut self, index: usize) -> Option<&mut Value> {
        self.0
            .get_mut("attachments")?
            .get_mut(index)
            .filter(|v| v.is_object())
    }
    pub fn embeds(&self) -> &[Value] {
        items(&self.0["embeds"])
    }
    pub fn embed(&mut self, index: usize) -> Option<&mut Value> {
        self.0
            .get_mut("embeds")?
            .get_mut(index)
            .filter(|v| v.is_object())
    }
    pub fn remove_embeds(&mut self, indices: &[usize]) {
        if let Some(embeds) = self.0.get_mut("embeds").and_then(Value::as_array_mut) {
            let mut index = 0;
            embeds.retain(|_| {
                let remove = indices.contains(&index);
                index += 1;
                !remove
            });
        }
    }
}

/// Common fields on Discord objects. A missing field in a partial update stays missing.
pub trait Entity {
    fn id(&self) -> Option<u64>;
    fn username(&self) -> Option<&str>;
    fn bot(&self) -> bool;
    fn nsfw(&self) -> bool;
    fn url(&self) -> Option<&str>;
    fn proxy_url(&self) -> Option<&str>;
    fn title(&self) -> Option<&str>;
    fn set_title(&mut self, title: Option<&str>) -> bool;
    fn set_thumbnail(&mut self, url: &str) -> bool;
    fn filename(&self) -> Option<&str>;
    fn set_filename(&mut self, filename: &str) -> bool;
    fn uploaded_filename(&self) -> Option<&str>;
    fn content_type(&self) -> Option<&str>;
    fn set_attachment_flags(&mut self, flags: u8) -> bool;
}
impl Entity for Value {
    fn id(&self) -> Option<u64> {
        self["id"].snowflake()
    }
    fn username(&self) -> Option<&str> {
        self["username"].as_str()
    }
    fn bot(&self) -> bool {
        self["bot"].as_bool().unwrap_or(false)
    }
    fn nsfw(&self) -> bool {
        self["nsfw"].as_bool().unwrap_or(false)
    }
    fn url(&self) -> Option<&str> {
        self["url"].as_str()
    }
    fn proxy_url(&self) -> Option<&str> {
        self["proxy_url"].as_str()
    }
    fn title(&self) -> Option<&str> {
        self["title"].as_str()
    }
    fn set_title(&mut self, title: Option<&str>) -> bool {
        let Some(obj) = self.as_object_mut() else {
            return false;
        };
        match title {
            Some(s) => obj.insert("title".into(), s.into()),
            None => obj.remove("title"),
        };
        true
    }
    fn set_thumbnail(&mut self, url: &str) -> bool {
        let Some(image) = self.get_mut("thumbnail").and_then(Value::as_object_mut) else {
            return false;
        };
        image.insert("url".into(), url.into());
        image.insert("proxy_url".into(), url.into());
        true
    }
    fn filename(&self) -> Option<&str> {
        self["filename"].as_str()
    }
    fn set_filename(&mut self, filename: &str) -> bool {
        if !self.is_object() {
            return false;
        }
        self["filename"] = filename.into();
        true
    }
    fn uploaded_filename(&self) -> Option<&str> {
        self["uploaded_filename"].as_str()
    }
    fn content_type(&self) -> Option<&str> {
        self["content_type"].as_str()
    }
    fn set_attachment_flags(&mut self, flags: u8) -> bool {
        if !self.is_object() {
            return false;
        }
        self["flags"] =
            ((self["flags"].as_u64().unwrap_or_default() & !255) | u64::from(flags)).into();
        true
    }
}

/// Walk a supplied JSON document, not the current user's message history. In particular don't
/// treat `referenced_message` as another search hit.
pub fn messages(value: &mut Value, mut edit: impl FnMut(Message<'_>)) {
    let mut pending = vec![value];
    while let Some(v) = pending.pop() {
        match v {
            Value::Array(values) => pending.extend(values.iter_mut().rev()),
            Value::Object(obj) if obj.contains_key("channel_id") && obj.contains_key("id") => {
                edit(Message(v))
            }
            Value::Object(obj) => {
                for (key, child) in obj.iter_mut().rev() {
                    if matches!(
                        key.as_str(),
                        "message" | "messages" | "items" | "tabs" | "results"
                    ) {
                        pending.push(child);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Files in a JSON upload description, not attachment bytes.
pub fn uploads(value: &mut Value) -> impl Iterator<Item = &mut Value> {
    value
        .get_mut("files")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .filter(|v| v.is_object())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_keep_the_envelope_and_unknown_bits() {
        let evi = Evi::for_tests();
        let mut event=Payload::parse(br#"{"t":"MESSAGE_CREATE","s":5,"op":0,"future":9,"d":{"id":"44","channel_id":"7","author":{"id":4},"flags":1050625,"content":"old","allowed_mentions":{"users":[]}}}"#).unwrap();
        assert_eq!(event.author(), Some(4));
        assert!(Filter {
            author: Some(4),
            channel: Some(7),
            guild: None
        }
        .matches(&event));
        assert!(!Filter {
            guild: Some(8),
            ..Default::default()
        }
        .matches(&event));
        let mut m = event.message().unwrap();
        let before = m.detach();
        assert!(m.reply_ping());
        assert!(m.set_reply_ping(false));
        m.set_content("longer text");
        m.set_flags(4);
        assert_eq!(before["content"], "old");
        assert!(event.replace(evi));
        let sent: Value = serde_json::from_str(&Evi::replaced_for_tests().unwrap()).unwrap();
        assert_eq!(sent["op"], 0);
        assert_eq!(sent["s"], 5);
        assert_eq!(sent["future"], 9);
        assert_eq!(sent["d"]["content"], "longer text");
        assert_eq!(sent["d"]["flags"], 1050628);
        assert_eq!(
            sent["d"]["allowed_mentions"],
            json!({"users":[],"replied_user":false})
        );
        assert!(evi.show_update(&sent["d"]));
        assert_eq!(Evi::dispatched_for_tests().len(), 1);
    }

    #[test]
    fn partial_updates_are_not_filled_in_by_getters() {
        let mut p = Payload::parse(br#"{"t":"MESSAGE_UPDATE","d":{"id":"42"}}"#).unwrap();
        let mut m = p.message().unwrap();
        assert!(m.content().is_none());
        assert!(m.referenced().is_none());
        assert!(m.embed(0).is_none());
        m.remove_embeds(&[2]);
        assert_eq!(m.detach(), json!({"id":"42"}));
        assert!(!Evi::for_tests().show_update(m.json()));
        assert!(Payload::parse(b"invalid").is_none());
    }

    #[test]
    fn attachments_replies_embeds_and_snapshots() {
        let mut value = json!({"attachments":[{"flags":256,"title":"x"}],"embeds":[{"thumbnail":{}},{},{}],"referenced_message":{"id":123},"message_snapshots":[{"message":{"content":"old"}}]});
        let mut m = Message::edit(&mut value).unwrap();
        let a = m.attachment(0).unwrap();
        assert!(a.set_filename("file.txt"));
        assert!(a.set_title(None));
        assert!(a.set_attachment_flags(1));
        assert_eq!(a["flags"], 257);
        assert_eq!(a.filename(), Some("file.txt"));
        assert_eq!(a.title(), None);
        assert!(!m.embed(1).unwrap().set_thumbnail("x"));
        assert!(m.embed(0).unwrap().set_thumbnail("https://example.org/i"));
        m.remove_embeds(&[2, 1, 1, 999]);
        assert_eq!(m.embeds().len(), 1);
        assert_eq!(
            m.embeds()[0]["thumbnail"].url(),
            m.embeds()[0]["thumbnail"].proxy_url()
        );
        assert_eq!(m.referenced().unwrap().id(), Some(123));
        m.snapshots_mut().next().unwrap().set_content("new");
        assert_eq!(m.snapshots().next().unwrap()["content"], "new");
    }

    #[test]
    fn nested_search_and_pins_keep_order() {
        let mut v = json!([{"tabs":[{"messages":[[{"id":1,"channel_id":"33"}],[{"id":2,"channel_id":"33"}]]}]},{"items":[{"message":{"id":3,"channel_id":33,"referenced_message":{"id":4,"channel_id":33}}}]}]);
        let mut ids = vec![];
        messages(&mut v, |mut m| {
            ids.push(m.id().unwrap());
            m.set_content("changed");
        });
        assert_eq!(ids, [1, 2, 3]);
        assert_eq!(v[1]["items"][0]["message"]["content"], "changed");
        let mut files = json!({"files":[{},null]});
        assert!(uploads(&mut files).next().unwrap().set_filename("new"));
        assert_eq!(files["files"][0].filename(), Some("new"));
    }

    #[test]
    fn ready_channels_and_nested_field_removal() {
        let mut p=Payload::parse(br#"{"t":"READY","d":{"private_channels":[{"id":"7"}],"guilds":[{"id":8,"channels":[{"id":"10","nsfw":true}]}]}}"#).unwrap();
        assert_eq!(p.channels().len(), 2);
        assert!(p.channels()[1].nsfw());
        assert!(!p.dispatch(Evi::for_tests()));
        assert!(p.message().is_none());
        let mut people = json!([{"user":{"id":"1"},"profile":{"theme":1},"friend":{"id":2,"theme":2}},{"theme":3}]);
        assert!(people.remove_deep(&["theme"], Some(1)));
        assert_eq!(
            people,
            json!([{"user":{"id":"1"},"profile":{"theme":1},"friend":{"id":2}},{}])
        );
    }

    #[test]
    fn deferred_refresh_coalesces_without_claiming_unrelated_timers() {
        let evi = Evi::for_tests();
        let job = Deferred {
            tag: 7,
            id: u64::MAX,
        };
        assert!(evi.defer(job.tag, job.id));
        assert!(evi.defer(job.tag, job.id));
        let timers = Evi::timers_for_tests();
        assert_eq!(timers.len(), 1);
        assert_eq!(Deferred::from_timer(&timers[0].0), Some(job));
        assert_eq!(Deferred::from_timer("refresh"), None);
        assert!(job.cancel(evi));
        assert!(Evi::timers_for_tests().is_empty());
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
        let pattern = crate::regex::Regex::new(r"(\w+) (\w+)").unwrap();
        assert_eq!(pattern.replace("a b", "$2 $1"), "b a");
    }
}
