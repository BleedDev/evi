//! Discord links constructed from numeric IDs only. No sign-in, headers or
//! session needed. `OpenUrl` and `OpenImage` still require `HOSTS` and review.
use crate::{data::JsonExt, Here};
use serde::{Deserialize, Serialize};
use std::num::NonZeroU64;

/// A channel or message bookmark. Only a confirmed DM can omit the guild.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct Destination {
    pub guild: Option<NonZeroU64>,
    pub channel: NonZeroU64,
    pub message: Option<NonZeroU64>,
}

impl Destination {
    pub fn current(here: &Here) -> Option<Self> {
        let guild = match (&here.guild, here.dm) {
            (None, true) => None,
            (Some(g), false) => Some(g.parse().ok()?),
            _ => return None,
        };
        Some(Self { guild, channel: here.channel.parse().ok()?, message: None })
    }

    /// Require the clicked message to belong to the active conversation (accepts double-click payloads too).
    pub fn selected(here: &Here, id: u64, message: &serde_json::Value) -> Option<Self> {
        let mut dest = Self::current(here)?;
        if message["channel_id"].snowflake()? != dest.channel.get() { return None; }
        if let Some(guild) = message.get("guild_id") {
            let ok = if guild.is_null() {
                dest.guild.is_none()
            } else {
                Some(guild.snowflake()?) == dest.guild.map(NonZeroU64::get)
            };
            if !ok { return None; }
        }
        if let Some(clicked) = message.get("id") {
            if clicked.snowflake()? != id { return None; }
        }
        dest.message = Some(NonZeroU64::new(id)?);
        Some(dest)
    }

    /// Use the current visible name if Phoenix supplied one. Saved destinations store numeric IDs only.
    pub fn title(self, evi: crate::Evi) -> String {
        let id = self.channel.to_string();
        let name = evi
            .channel(&id)
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .filter(|v| {
                v["id"].snowflake() == Some(self.channel.get())
                    && v.get("dm").is_none_or(|b| b.as_bool() == Some(self.guild.is_none()))
                    && match (v.get("guild_id"), self.guild) {
                        (None, None) => true,
                        (Some(g), None) if g.is_null() => true,
                        (Some(g), Some(gid)) => g.snowflake() == Some(gid.get()),
                        _ => false,
                    }
            })
            .and_then(|v| menu_name(v["name"].as_str()?));
        match (name, self.guild) {
            (Some(s), Some(_)) => format!("#{s}"),
            (Some(s), None) => s,
            (None, Some(_)) => format!("Channel {id}"),
            (None, None) => format!("DM {id}"),
        }
    }

    /// Server label for disambiguating channels with the same name.
    pub fn server_title(self, evi: crate::Evi) -> Option<String> {
        let gid = self.guild?;
        let v: serde_json::Value = serde_json::from_str(&evi.guild(&gid.to_string())?).ok()?;
        (v["id"].snowflake() == Some(gid.get())).then(|| menu_name(v["name"].as_str()?)).flatten()
    }

    pub fn link(self) -> String {
        let guild = self.guild.map_or_else(|| "@me".to_owned(), |id| id.to_string());
        match self.message {
            Some(msg) => format!("https://discord.com/channels/{guild}/{}/{msg}", self.channel),
            None => format!("https://discord.com/channels/{guild}/{}", self.channel),
        }
    }
}

/// One-line display name without bidi/control chars, capped to <= 22 chars and <= 64 UTF-8 bytes
/// so composed menu labels stay within the host's 128-byte menu text limit.
pub fn menu_name(s: &str) -> Option<String> {
    let (mut name, mut count) = (String::new(), 0usize);
    for c in s.trim().chars() {
        let hidden = c.is_control()
            || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200b}'..='\u{200f}' | '\u{2028}' | '\u{2029}');
        if hidden { continue; }
        if count >= 22 || name.len() + c.len_utf8() > 64 { break; }
        name.push(c);
        count += 1;
    }
    let trimmed = name.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

pub fn created_utc(id: NonZeroU64) -> String {
    format!("{} UTC", crate::Evi::long_date((created_ms(id) / 60_000) as i64))
}

/// A public Discord profile link. The browser handles its own sign-in.
pub fn profile(user: NonZeroU64) -> String { format!("https://discord.com/users/{user}") }

/// A Discord timestamp from a snowflake. Clients localize it when displayed.
pub fn timestamp(id: NonZeroU64, relative: bool) -> String {
    format!("<t:{}:{}>", created_ms(id) / 1000, if relative { 'R' } else { 'F' })
}

/// Documented Discord snowflake timestamp in milliseconds since Unix epoch.
pub fn created_ms(id: NonZeroU64) -> u64 { (id.get() >> 22) + 1_420_070_400_000 }

/// Share targets used by the native picker (excludes query params, redirects, and signed media).
pub fn gif_share(url: &str) -> bool {
    if public_gif(url) { return true; }
    let Some(slug) = url.strip_prefix("https://tenor.com/view/") else { return false };
    let id = slug.rsplit('-').next().unwrap_or_default();
    url.len() <= 384
        && !id.is_empty()
        && id.bytes().all(|c| c.is_ascii_digit())
        && slug.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
}

/// Direct, unsigned Tenor animation link suitable for the local GIF shelf.
pub fn public_gif(url: &str) -> bool {
    let Some(path) = url.strip_prefix("https://media.tenor.com/").and_then(|s| s.strip_suffix(".gif")) else { return false };
    url.len() <= 384
        && path.split('/').all(|seg| {
            !seg.is_empty() && seg != "." && seg != ".." && seg.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn destinations_are_unambiguous() {
        let mut here = Here { channel: "42".into(), guild: None, dm: false };
        assert_eq!(Destination::current(&here), None);
        here.dm = true;
        assert_eq!(Destination::current(&here).unwrap().link(), "https://discord.com/channels/@me/42");
        let dm_msg = json!({"id": 56, "channel_id": 42, "guild_id": null});
        assert_eq!(Destination::selected(&here, 56, &dm_msg).unwrap().link(), "https://discord.com/channels/@me/42/56");
        here.guild = Some("1".into());
        assert_eq!(Destination::current(&here), None);
        here.dm = false;
        assert_eq!(Destination::selected(&here, 56, &dm_msg), None);
        let mut dest = Destination::current(&here).unwrap();
        dest.message = NonZeroU64::new(56);
        assert_eq!(dest.link(), "https://discord.com/channels/1/42/56");
        here.channel = "3/4".into();
        assert_eq!(Destination::current(&here), None);
        assert_eq!(created_ms(NonZeroU64::new(1 << 22).unwrap()), 1_420_070_400_001);
    }

    #[test]
    fn title_accepts_dm_null_guild_and_menu_name_caps_utf8_bytes() {
        let evi = crate::Evi::for_tests();
        crate::Evi::put_for_tests("channel", "900", r#"{"id":"900","name":"Alice","dm":true,"guild_id":null}"#);
        let dm = Destination { guild: None, channel: NonZeroU64::new(900).unwrap(), message: None };
        assert_eq!(dm.title(evi), "Alice");
        let capped = menu_name(&"🚀".repeat(22)).unwrap();
        assert!(capped.len() <= 64);
        assert_eq!(capped.chars().count(), 16);
    }
}
