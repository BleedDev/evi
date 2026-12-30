//! `Evi::insert_text`, `Evi::set_draft` and their `Action`s. One insert right after a press on something of the
//! plugin's own needs no question. Any other, and replacing what you typed, needs your yes, given once.
use super::{complete, consent::Consent, review, Ticket};
use crate::{host::HostCtx, native_ui::compose};
use evi_plugin::extensions::Error;
use serde_json::Value;
use std::sync::{Arc, Mutex};

pub(crate) static WRITING: Consent = Consent {
    file: "writing-access.json",
    row: "evi.writing-access",
    title: "Writing in your message box",
    icon: "pencil",
    short: "Writes in your message box",
    allowed: |_| "It can put text in the message box of the chat that's open, and replace what's in it. Nothing is sent until you send it.".into(),
    can: |_| vec!["Put text in the open chat's message box, or replace what's there".into(), "Nothing is sent until you send it".into()],
    refused: "It can't write in your message box.",
    scope: |_| "",
    bit: 128,
    answers: Mutex::new(None),
};

/// Discord takes less without Nitro, and says so itself
const LONGEST: usize = 4000;

fn fits(text: &str, all: bool) -> bool {
    (all || !text.is_empty()) && text.encode_utf16().count() <= LONGEST && review::plain(text)
}

#[derive(Debug, PartialEq)]
enum May {
    Now,
    Ask,
    No,
}

fn may(ctx: &HostCtx, all: bool) -> May {
    match WRITING.answer(ctx) {
        Some(true) => May::Now,
        Some(false) => May::No,
        None if !all && ctx.take_press() => May::Now,
        None => May::Ask,
    }
}

/// `tag`: who hears how it went. `all`: in place of everything in the box
pub(crate) fn request(ctx: &Arc<HostCtx>, tag: Option<u32>, text: &str, all: bool) -> Result<(), Error> {
    let refuse = |why: &str| {
        crate::log(&format!("{}: put nothing in the message box: {why}", ctx.id));
        Err(Error::Refused)
    };
    if !compose::available() {
        return Err(Error::Unsupported);
    }
    if !fits(text, all) {
        return Err(Error::Invalid(format!("expected up to {LONGEST} characters of plain text")));
    }
    let ticket = Ticket::capture(ctx)?;
    let Some(channel) = compose::open_channel() else { return refuse("no chat is open") };
    let text = text.to_owned();
    match may(ctx, all) {
        May::No => refuse("you turned that off in its settings"),
        May::Now => {
            put(ctx, ticket, tag, channel, text, all);
            Ok(())
        }
        May::Ask => WRITING.ask(ctx, move |ctx, ticket, yes| {
            if yes {
                put(ctx, ticket, tag, channel, text, all);
            } else {
                done(ctx, ticket, tag, Err(Error::Refused));
            }
        }),
    }
}

fn put(ctx: &Arc<HostCtx>, ticket: Ticket, tag: Option<u32>, channel: u64, text: String, all: bool) {
    let ctx = ctx.clone();
    compose::put(channel, text, all, Box::new(move |result| {
        if let Err(why) = result {
            crate::log(&format!("{}: put nothing in the message box: {why}", ctx.id));
        }
        done(&ctx, ticket, tag, result.map_err(|why| Error::Failed(why.into())));
    }));
}

fn done(ctx: &HostCtx, ticket: Ticket, tag: Option<u32>, result: Result<(), Error>) {
    if let Some(tag) = tag {
        complete(ctx, ticket, tag, result.map(|()| Value::Null));
    }
}
