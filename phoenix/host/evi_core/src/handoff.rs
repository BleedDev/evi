//! Opening a chat or a message in Phoenix after your click on a plugin's own control: a `discord://`
//! link, handed to Windows as if you'd clicked it anywhere else on this PC. Discord's launcher takes
//! it to the Phoenix that's open.
use crate::{host::HostCtx, native_ui::navigation, plugins::services::{complete, Ticket}};
use evi_plugin::{extensions::Error, links::Destination};
use serde_json::Value;
use std::{path::Path, sync::Arc};

pub(crate) fn go(ctx: &Arc<HostCtx>, tag: u32, to: Destination) -> Result<(), Error> {
    if !ctx.take_press() || crate::discord::confirmed().is_none() {
        crate::log(&format!("{}: didn't open a chat: that takes your click on something of its own, just before", ctx.id));
        return Err(Error::Refused);
    }
    let ticket = Ticket::capture(ctx)?;
    let ctx = ctx.clone();
    let opens = std::thread::Builder::new().name("evi open".into()).spawn(move || {
        let done = if !cfg!(test) && crate::data::try_open(Path::new(&navigation::route(to))) {
            // It would cover what was just opened
            crate::ui::dialogs::clear_plugin(&ctx.id);
            Ok(Value::Null)
        } else {
            crate::log(&format!("{}: Windows didn't take the link to a chat", ctx.id));
            Err(Error::Failed("Windows declined the request".into()))
        };
        complete(&ctx, ticket, tag, done);
    });
    opens.map(drop).map_err(|e| Error::Failed(e.to_string()))
}
