//! Discord links constructed from numeric IDs only. No sign-in, headers or
//! session needed. `OpenUrl` and `OpenImage` still require `HOSTS` and review.
use crate::{extensions::Action, Here};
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
            (Some(guild), false) => Some(guild.parse().ok()?),
            _ => return None,
        };
        Some(Self {
            guild,
            channel: here.channel.parse().ok()?,
            message: None,
        })
    }
    /// Require the clicked message to belong to the active conversation. This
    /// also accepts the minimal payload supplied by double-click gestures.
    pub fn selected(here: &Here, id: u64, message: &serde_json::Value) -> Option<Self> {
        let mut dest = Self::current(here)?;
        if message["channel_id"].as_str()? != here.channel {
            return None;
        }
        if let Some(guild) = message.get("guild_id") {
            if Some(guild.as_str()?) != here.guild.as_deref() {
                return None;
            }
        }
        if let Some(clicked) = message.get("id") {
            if clicked.as_str()?.parse::<u64>().ok()? != id {
                return None;
            }
        }
        dest.message = Some(NonZeroU64::new(id)?);
        Some(dest)
    }
    /// Use the current visible name if Phoenix has supplied one. Saved
    /// destinations contain numeric IDs only, even after a rename.
    pub fn title(self, evi: crate::Evi) -> String {
        let id = self.channel.to_string();
        let name = evi
            .channel(&id)
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .filter(|v| {
                v["id"] == id
                    && v.get("dm").is_none_or(|b| b.as_bool() == Some(self.guild.is_none()))
                    && match (v.get("guild_id"), self.guild) {
                        (None, None) => true,
                        (Some(g), Some(id)) => g.as_str() == Some(id.to_string().as_str()),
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
        let id = self.guild?.to_string();
        let v: serde_json::Value = serde_json::from_str(&evi.guild(&id)?).ok()?;
        if v["id"] != id {
            return None;
        }
        menu_name(v["name"].as_str()?)
    }
    pub fn link(self) -> String {
        let guild = self.guild.map_or_else(|| "@me".to_owned(), |id| id.to_string());
        let mut url = format!("https://discord.com/channels/{guild}/{}", self.channel);
        if let Some(id) = self.message {
            url.push_str(&format!("/{id}"));
        }
        url
    }
}

/// Keep display names on one line, without direction overrides or hidden separators.
pub fn menu_name(s: &str) -> Option<String> {
    let name: String = s
        .trim()
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{200b}'..='\u{200f}'|'\u{2028}'|'\u{2029}')
        })
        .take(22)
        .collect();
    (!name.trim().is_empty()).then_some(name)
}

pub fn created_utc(id: NonZeroU64) -> String {
    format!("{} UTC", crate::Evi::long_date((created_ms(id) / 60_000) as i64))
}

/// Discord's public guild widget image. Only available for servers that enable it.
/// https://docs.discord.com/developers/resources/guild#get-guild-widget-image
pub fn guild_banner(guild: NonZeroU64) -> Action {
    Action::OpenImage(format!("https://discord.com/api/guilds/{guild}/widget.png?style=banner1"))
}

/// A public Discord profile link. The browser handles its own sign-in.
pub fn profile(user: NonZeroU64) -> String {
    format!("https://discord.com/users/{user}")
}

/// A Discord timestamp from a snowflake. Clients localize it when displayed.
pub fn timestamp(id: NonZeroU64, relative: bool) -> String {
    format!("<t:{}:{}>", created_ms(id) / 1000, if relative { 'R' } else { 'F' })
}

/// The documented Discord snowflake timestamp, in milliseconds since Unix epoch.
pub fn created_ms(id: NonZeroU64) -> u64 {
    (id.get() >> 22) + 1_420_070_400_000
}

/// Share targets used by the native picker. Excludes search URLs, parameters,
/// redirects, attachment URLs and any user- or session-specific media links.
pub fn gif_share(url: &str) -> bool {
    if public_gif(url) {
        return true;
    }
    let Some(slug) = url.strip_prefix("https://tenor.com/view/") else {
        return false;
    };
    let id = slug.rsplit('-').next().unwrap_or_default();
    url.len() <= 384
        && !id.is_empty()
        && id.bytes().all(|c| c.is_ascii_digit())
        && slug.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
}

/// Direct, unsigned Tenor animation link suitable for the local GIF shelf.
pub fn public_gif(url: &str) -> bool {
    let Some(path) = url.strip_prefix("https://media.tenor.com/").and_then(|s| s.strip_suffix(".gif")) else {
        return false;
    };
    url.len() <= 384
        && path.split('/').all(|segment| {
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && segment.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn destinations_are_unambiguous() {
        let mut here = Here {
            channel: "42".into(),
            guild: None,
            dm: false,
        };
        assert_eq!(Destination::current(&here), None);
        here.dm = true;
        assert_eq!(Destination::current(&here).unwrap().link(), "https://discord.com/channels/@me/42");
        here.guild = Some("1".into());
        assert_eq!(Destination::current(&here), None);
        here.dm = false;
        let mut dest = Destination::current(&here).unwrap();
        dest.message = NonZeroU64::new(56);
        assert_eq!(dest.link(), "https://discord.com/channels/1/42/56");
        here.channel = "3/4".into();
        assert_eq!(Destination::current(&here), None);
        assert_eq!(created_ms(NonZeroU64::new(1 << 22).unwrap()), 1_420_070_400_001);
    }
}
