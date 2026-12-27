//! Opening a chat, a message or a person's profile in Phoenix after your click on a plugin's own
//! control: a `discord://` link, handed to Windows as if you'd clicked it anywhere else on this PC.
//! Discord's launcher takes it to the Phoenix that's open.
use crate::{host::HostCtx, plugins::services::{complete, Ticket}};
use evi_plugin::{extensions::Error, links::Destination};
use serde_json::Value;
use std::{num::NonZeroU64, path::Path, sync::Arc};

/// Only numbers go into a link, so a plugin can't name another of Phoenix's routes
#[derive(Clone, Copy)]
pub(crate) enum Place {
    Chat(Destination),
    Person(NonZeroU64),
}

pub(crate) fn route(d: Destination) -> String {
    let guild = d.guild.map_or_else(|| "@me".to_owned(), |id| id.to_string());
    let mut link = format!("discord://-/channels/{guild}/{}", d.channel);
    if let Some(id) = d.message {
        link.push_str(&format!("/{id}"));
    }
    link
}

impl Place {
    pub(crate) fn link(self) -> String {
        match self {
            Self::Chat(to) => route(to),
            Self::Person(user) => format!("discord://-/users/{user}"),
        }
    }
}

/// For your click on something Evi drew: no plugin gets a press out of it
pub(crate) fn open_yourself(to: Place) {
    if crate::discord::confirmed().is_none() || cfg!(test) {
        return;
    }
    let _ = std::thread::Builder::new().name("evi open".into()).spawn(move || {
        if !crate::data::try_open(Path::new(&to.link())) {
            crate::log("Windows didn't take the link to what you clicked");
        }
    });
}

pub(crate) fn go(ctx: &Arc<HostCtx>, tag: u32, to: Place) -> Result<(), Error> {
    if !ctx.take_press() || crate::discord::confirmed().is_none() {
        crate::log(&format!("{}: didn't open anything: that takes your click on something of its own, just before", ctx.id));
        return Err(Error::Refused);
    }
    let ticket = Ticket::capture(ctx)?;
    let ctx = ctx.clone();
    let opens = std::thread::Builder::new().name("evi open".into()).spawn(move || {
        let done = if !cfg!(test) && crate::data::try_open(Path::new(&to.link())) {
            // It would cover what was just opened
            crate::ui::dialogs::clear_plugin(&ctx.id);
            Ok(Value::Null)
        } else {
            crate::log(&format!("{}: Windows didn't take the link to what you clicked", ctx.id));
            Err(Error::Failed("Windows declined the request".into()))
        };
        complete(&ctx, ticket, tag, done);
    });
    opens.map(drop).map_err(|e| Error::Failed(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_hold_only_numbers() {
        let id = |n| NonZeroU64::new(n).unwrap();
        assert_eq!(Place::Person(id(42)).link(), "discord://-/users/42");
        assert_eq!(Place::Chat(Destination { guild: None, channel: id(7), message: Some(id(9)) }).link(), "discord://-/channels/@me/7/9");
    }
}
