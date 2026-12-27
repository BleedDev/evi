//! Whether a plugin may read your saved chats (history, search, drafts). Evi asks the first time a
//! plugin wants them and keeps the answer for the account shown; its settings have a row to change it.
//! What you type, as you type it, is a question of its own (`TYPING`).
use super::{consent::Consent, history};
use crate::host::HostCtx;
use evi_plugin::extensions::{stores::{EntityKind, StoreKind}, Action, Error, Query};
use std::sync::{Arc, Mutex};

pub(super) static SAVED: Consent = Consent {
    file: "chat-access.json",
    row: "evi.chat-access",
    title: "Reading your chats",
    asks: "read your chats?",
    allowed: |_| "It can read and search the messages saved on this PC, DMs included, and your drafts.".into(),
    refused: "It can't read the messages saved on this PC or your drafts.",
    scope: |_| "",
    bit: 1,
    answers: Mutex::new(None),
};

pub(super) fn reads(query: &Query) -> bool {
    match query {
        Query::History(_) | Query::HistorySearch(_) | Query::StoreSnapshot(StoreKind::Draft { .. }) => true,
        Query::Entity(e) => e.kind == EntityKind::Draft,
        Query::Entities(batch) => batch.items.iter().any(|e| e.kind == EntityKind::Draft),
        _ => false,
    }
}

/// Events that carry what you write
pub(super) fn private(event: &str) -> bool {
    event == crate::composer::TYPED
}

pub(super) static TYPING: Consent = Consent {
    file: "typing-access.json",
    row: "evi.typing-access",
    title: "Reading what you type",
    asks: "read what you type?",
    allowed: |_| "It sees what's in the message box as you type it, also what you never send.".into(),
    refused: "It can't see what you type.",
    scope: |_| "",
    bit: 2,
    answers: Mutex::new(None),
};

/// Whether a plugin gets an event. Events come by themselves, so an unanswered question isn't asked
/// again with every key.
pub(in crate::plugins) fn may_hear(ctx: &Arc<HostCtx>, event: &str) -> bool {
    if !private(event) {
        return true;
    }
    TYPING.answer(ctx).unwrap_or_else(|| {
        TYPING.may_ask(ctx);
        let _ = TYPING.ask(ctx, |_, _, _| ());
        false
    })
}

/// For a query, which can't wait: refused while Evi asks, answered once you allowed it
pub(super) fn check(ctx: &Arc<HostCtx>) -> Result<(), Error> {
    match SAVED.answer(ctx) {
        Some(true) => Ok(()),
        Some(false) => Err(Error::Refused),
        None => {
            let _ = SAVED.ask(ctx, |_, _, _| ());
            Err(Error::Refused)
        }
    }
}

/// A history job: it starts once you allow it, or ends with `Error::Refused`
pub(super) fn start(ctx: &Arc<HostCtx>, tag: u32, action: Action) -> Result<(), Error> {
    action.validate()?;
    match SAVED.answer(ctx) {
        Some(true) => run(ctx, tag, action),
        Some(false) => Err(Error::Refused),
        None => SAVED.ask(ctx, move |ctx, ticket, yes| {
            let started = if yes { run(ctx, tag, action) } else { Err(Error::Refused) };
            if let Err(e) = started {
                history::refuse(ctx, ticket, tag, e);
            }
        }),
    }
}

fn run(ctx: &Arc<HostCtx>, tag: u32, action: Action) -> Result<(), Error> {
    match action {
        Action::HistoryFetch(req) => history::start_fetch(ctx, tag, req),
        Action::HistorySearch(q) => history::start_search(ctx, tag, q),
        _ => Err(Error::Unsupported),
    }
}

#[cfg(test)]
mod tests {
    use super::{super::{consent, review}, *};
    use crate::plugins::UiItem;
    use evi_plugin::extensions::{history::*, stores::*};
    use std::{num::NonZeroU64, sync::atomic::Ordering, time::Duration};

    #[test]
    fn chats_need_your_yes() {
        let _guard = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let old = std::env::var_os(crate::sys::EVI_DIR_VAR);
        let root = std::env::temp_dir().join(format!("evi-chat-access-{}", std::process::id()));
        std::env::set_var(crate::sys::EVI_DIR_VAR, &root);
        std::fs::create_dir_all(crate::data::dir()).unwrap();

        let one = NonZeroU64::MIN;
        let search = SearchQuery::new(SearchScope::AllLocal, 20);
        let draft = EntityLookup::new(EntityKind::Draft, one);
        assert!(reads(&Query::HistorySearch(search.clone())));
        assert!(reads(&Query::Entity(draft)));
        assert!(reads(&Query::Entities(BatchEntityLookup { items: vec![EntityLookup::new(EntityKind::User, one), draft] })));
        assert!(reads(&Query::StoreSnapshot(StoreKind::Draft { channel: one })));
        assert!(!reads(&Query::Entity(EntityLookup::new(EntityKind::User, one))));

        let ctx = HostCtx::new("chat-access-test");
        {
            // As it starts: with the account that's shown, whatever tests before this one showed
            let mut people = ctx.people.lock().unwrap();
            (people.revision, people.current_user) = crate::discord::panel_snapshot();
        }
        let row = || consent::rows(&ctx).next();
        assert!(row().is_none());
        // Unanswered: it's asked, and nothing is read meanwhile
        assert_eq!(check(&ctx), Err(Error::Refused));
        let token = loop {
            if let Some(r) = &ctx.people.lock().unwrap().review { break r.token; }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(start(&ctx, 1, Action::HistorySearch(search.clone())), Err(Error::Refused), "one question at a time");
        review::reply(token, true);
        while consent::ASKING.load(Ordering::Acquire) { std::thread::sleep(Duration::from_millis(5)); }
        assert_eq!(check(&ctx), Ok(()));
        let saved = std::fs::read_to_string(crate::data::dir().join("chat-access.json")).unwrap();
        assert_eq!(saved, format!(r#"{{"{} 0":true}}"#, ctx.id), "kept with the account it's for");

        // Turned off in its settings: refused without asking
        SAVED.set(&ctx, false);
        assert_eq!(check(&ctx), Err(Error::Refused));
        assert_eq!(start(&ctx, 2, Action::HistorySearch(search)), Err(Error::Refused));
        assert!(ctx.people.lock().unwrap().review.is_none());
        assert!(matches!(row(), Some(UiItem::Row { button: Some(b), .. }) if b == "Allow"));
        consent::forget(&ctx.id);
        assert_eq!(SAVED.answer(&ctx), None);

        match old { Some(v) => std::env::set_var(crate::sys::EVI_DIR_VAR, v), None => std::env::remove_var(crate::sys::EVI_DIR_VAR) }
        let _ = std::fs::remove_dir_all(root);
    }

}
