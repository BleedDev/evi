//! Whether a plugin may read your saved chats (history, search, drafts). Evi asks the first time a
//! plugin wants them and keeps the answer; its settings have a row to change it.
use super::{history, review, Ticket};
use crate::{host::HostCtx, plugins::UiItem};
use evi_plugin::extensions::{stores::{EntityKind, StoreKind}, Action, Error, Query};
use std::{
    collections::BTreeMap,
    sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex},
    time::Duration,
};

/// The row in a plugin's settings (`plugins::press` hands it here, not to the plugin)
pub(crate) const ROW: &str = "evi.chat-access";
const ASK_FOR: Duration = Duration::from_secs(60);

/// Answers by plugin id, as in chat-access.json
static ANSWERS: Mutex<Option<BTreeMap<String, bool>>> = Mutex::new(None);
/// One question at a time, whichever plugin asks
static ASKING: AtomicBool = AtomicBool::new(false);

struct Asking;
impl Drop for Asking {
    fn drop(&mut self) {
        ASKING.store(false, Ordering::Release);
    }
}

fn with<R>(f: impl FnOnce(&mut BTreeMap<String, bool>) -> R) -> R {
    let mut g = ANSWERS.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(|| {
        std::fs::read_to_string(crate::data::dir().join("chat-access.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }))
}

fn answer(id: &str) -> Option<bool> {
    with(|a| a.get(id).copied())
}

/// None forgets the answer, so Evi asks again
fn set(id: &str, allow: Option<bool>) {
    with(|a| {
        let before = match allow {
            Some(v) => a.insert(id.into(), v),
            None => a.remove(id),
        };
        if before == allow {
            return;
        }
        let text = serde_json::to_string(a).expect("chat access");
        if let Err(e) = crate::data::write_atomic(&crate::data::dir().join("chat-access.json"), &text) {
            crate::log(&format!("plugins: couldn't save who may read chats: {e}"));
        }
    });
}

/// A removed plugin is asked about again if it comes back
pub(crate) fn forget(id: &str) {
    set(id, None);
}

pub(super) fn reads(query: &Query) -> bool {
    match query {
        Query::History(_) | Query::HistorySearch(_) | Query::StoreSnapshot(StoreKind::Draft { .. }) => true,
        Query::Entity(e) => e.kind == EntityKind::Draft,
        Query::Entities(batch) => batch.items.iter().any(|e| e.kind == EntityKind::Draft),
        _ => false,
    }
}

/// For a query, which can't wait: refused while Evi asks, answered once you allowed it
pub(super) fn check(ctx: &Arc<HostCtx>) -> Result<(), Error> {
    match answer(&ctx.id) {
        Some(true) => Ok(()),
        Some(false) => Err(Error::Refused),
        None => {
            let _ = ask(ctx, |_, _, _| ());
            Err(Error::Refused)
        }
    }
}

/// A history job: it starts once you allow it, or ends with `Error::Refused`
pub(super) fn start(ctx: &Arc<HostCtx>, tag: u32, action: Action) -> Result<(), Error> {
    action.validate()?;
    match answer(&ctx.id) {
        Some(true) => run(ctx, tag, action),
        Some(false) => Err(Error::Refused),
        None => ask(ctx, move |ctx, ticket, yes| {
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

fn ask(ctx: &Arc<HostCtx>, then: impl FnOnce(&Arc<HostCtx>, Ticket, bool) + Send + 'static) -> Result<(), Error> {
    let ticket = Ticket::capture(ctx)?;
    if ASKING.swap(true, Ordering::AcqRel) {
        return Err(Error::Refused);
    }
    let asking = Asking;
    let ctx = ctx.clone();
    std::thread::Builder::new()
        .name("evi chat access".into())
        .spawn(move || {
            let valid = || ticket.valid(&ctx) && ctx.alive.read().is_ok_and(|alive| *alive);
            // No answer (closed, timed out, another account) isn't a no: Evi asks again next time
            let said = question(&ctx).ok().and_then(|q| q.answer(ASK_FOR, valid)).filter(|_| valid());
            if said.is_some() {
                set(&ctx.id, said);
            }
            drop(asking);
            then(&ctx, ticket, said == Some(true));
        })
        .map(|_| ())
        .map_err(|_| Error::Failed("couldn't ask".into()))
}

fn question(ctx: &Arc<HostCtx>) -> Result<review::ConfirmGuard, Error> {
    let name = crate::plugins::installed()
        .into_iter()
        .find(|p| p.id == ctx.id)
        .map(|p| p.name)
        .filter(|n| !n.trim().is_empty() && n.len() <= 100 && review::plain(n))
        .unwrap_or_else(|| ctx.id.clone());
    review::confirm(
        ctx,
        format!("Let {name} read your chats?"),
        "It can then read and search the messages saved on this PC, DMs included, and your drafts. You can change this in its settings.".into(),
        "Allow",
        false,
    )
}

/// The settings row, once you've answered
pub(super) fn row(id: &str) -> Option<UiItem> {
    let allowed = answer(id)?;
    let (text, button) = if allowed {
        ("It can read and search the messages saved on this PC, DMs included, and your drafts.", "Turn off")
    } else {
        ("It can't read the messages saved on this PC or your drafts.", "Allow")
    };
    Some(UiItem::Row { id: ROW.into(), title: "Reading your chats".into(), text: text.into(), button: Some(button.into()), danger: false, enabled: true })
}

pub(crate) fn pressed(id: &str) {
    let Some(allowed) = answer(id) else { return };
    set(id, Some(!allowed));
    if allowed {
        history::cancel_plugin(id);
    }
    crate::render::wake();
}

#[cfg(test)]
mod tests {
    use super::*;
    use evi_plugin::extensions::{history::*, stores::*};
    use std::num::NonZeroU64;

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
        assert!(row(&ctx.id).is_none());
        // Unanswered: it's asked, and nothing is read meanwhile
        assert_eq!(check(&ctx), Err(Error::Refused));
        let token = loop {
            if let Some(r) = &ctx.people.lock().unwrap().review { break r.token; }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(start(&ctx, 1, Action::HistorySearch(search.clone())), Err(Error::Refused), "one question at a time");
        review::reply(token, true);
        while ASKING.load(Ordering::Acquire) { std::thread::sleep(Duration::from_millis(5)); }
        assert_eq!(check(&ctx), Ok(()));
        let saved = std::fs::read_to_string(crate::data::dir().join("chat-access.json")).unwrap();
        assert_eq!(serde_json::from_str::<BTreeMap<String, bool>>(&saved).unwrap().get(&ctx.id), Some(&true));

        // Turned off in its settings: refused without asking
        pressed(&ctx.id);
        assert_eq!(check(&ctx), Err(Error::Refused));
        assert_eq!(start(&ctx, 2, Action::HistorySearch(search)), Err(Error::Refused));
        assert!(ctx.people.lock().unwrap().review.is_none());
        assert!(matches!(row(&ctx.id), Some(UiItem::Row { button: Some(b), .. }) if b == "Allow"));
        forget(&ctx.id);
        assert_eq!(answer(&ctx.id), None);

        match old { Some(v) => std::env::set_var(crate::sys::EVI_DIR_VAR, v), None => std::env::remove_var(crate::sys::EVI_DIR_VAR) }
        let _ = std::fs::remove_dir_all(root);
    }
}
