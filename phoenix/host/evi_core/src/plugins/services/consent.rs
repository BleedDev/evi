//! What a plugin may do once you've said yes. Evi asks one time, keeps the answer for the account
//! shown, and the plugin's settings have a row to change it.
use super::{chats, compose, discord_ops, history, rest, review, voice, Ticket};
use crate::{host::HostCtx, plugins::UiItem};
use evi_plugin::extensions::Error;
use std::{
    collections::BTreeMap,
    sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex},
    time::Duration,
};

pub(super) const ASK_FOR: Duration = Duration::from_secs(60);
/// One question at a time, whichever plugin asks
pub(super) static ASKING: AtomicBool = AtomicBool::new(false);

struct Asking;
impl Drop for Asking {
    fn drop(&mut self) {
        ASKING.store(false, Ordering::Release);
    }
}

pub(crate) struct Consent {
    /// In Evi's data folder: answers by plugin, account and `scope`
    pub(super) file: &'static str,
    /// The row's id in the plugin's settings. Starts with "evi.", which a plugin's own can't
    pub(super) row: &'static str,
    pub(super) title: &'static str,
    /// The question, after "Let <plugin> "
    pub(super) asks: &'static str,
    pub(super) allowed: fn(&HostCtx) -> String,
    pub(super) refused: &'static str,
    /// What the yes is for: another scope is another question
    pub(super) scope: fn(&HostCtx) -> &str,
    /// Its bit in `HostCtx::asked` and `HostCtx::may_ask`
    pub(super) bit: u8,
    pub(super) answers: Mutex<Option<BTreeMap<String, bool>>>,
}

static ALL: [&Consent; 8] = [&chats::SAVED, &chats::TYPING, &compose::WRITING, &voice::VOICE, &rest::REQUESTS, &rest::SENDING, &discord_ops::STATUS, &discord_ops::SPOTIFY];

/// The settings rows of what a plugin was answered on, or may ask
pub(super) fn rows(ctx: &HostCtx) -> impl Iterator<Item = UiItem> + '_ {
    ALL.into_iter().filter_map(|c| c.item(ctx))
}

/// Whether the row was one of these (the plugin doesn't hear of it)
pub(crate) fn pressed(id: &str, row: &str) -> bool {
    let Some(c) = ALL.into_iter().find(|c| c.row == row) else { return false };
    if let Some(ctx) = crate::plugins::ctx_of(id) {
        let allow = c.answer(&ctx) != Some(true);
        c.set(&ctx, allow);
        // A history job reads what's saved, and may ask Discord for the rest
        if !allow && (std::ptr::eq(c, &chats::SAVED) || std::ptr::eq(c, &rest::REQUESTS)) {
            history::cancel_plugin(id);
        }
        crate::render::wake();
    }
    true
}

/// A removed plugin is asked about again if it comes back
pub(crate) fn forget(id: &str) {
    for c in ALL {
        c.change(|a| a.retain(|k, _| k.split(' ').next() != Some(id)));
    }
}

/// A plugin's name, as a question may say it
pub(crate) fn name(id: &str) -> String {
    crate::plugins::installed()
        .into_iter()
        .find(|p| p.id == id)
        .map(|p| p.name)
        .filter(|n| !n.trim().is_empty() && n.len() <= 100 && review::plain(n))
        .unwrap_or_else(|| id.into())
}

fn account() -> Option<u64> {
    crate::discord::confirmed().or(cfg!(test).then_some(0))
}

fn key(id: &str, account: u64, scope: &str) -> String {
    format!("{id} {account} {scope}").trim_end().into()
}

/// 0.4.0 kept answers without an account: a no holds for every account, a yes for none, as it can't
/// be told which account it was given on.
fn said(answers: &BTreeMap<String, bool>, id: &str, account: Option<u64>, scope: &str) -> Option<bool> {
    let here = account.and_then(|a| answers.get(&key(id, a, scope)));
    here.or_else(|| answers.get(id).filter(|yes| !**yes)).copied()
}

impl Consent {
    fn with<R>(&self, f: impl FnOnce(&mut BTreeMap<String, bool>) -> R) -> R {
        let mut g = self.answers.lock().unwrap_or_else(|e| e.into_inner());
        f(g.get_or_insert_with(|| {
            std::fs::read_to_string(crate::data::dir().join(self.file)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
        }))
    }

    fn change(&self, f: impl FnOnce(&mut BTreeMap<String, bool>)) {
        self.with(|a| {
            let before = a.clone();
            f(a);
            if *a == before {
                return;
            }
            let text = serde_json::to_string(a).expect("consent");
            if let Err(e) = crate::data::write_atomic(&crate::data::dir().join(self.file), &text) {
                crate::log(&format!("plugins: couldn't save {}: {e}", self.file));
            }
        });
    }

    pub(super) fn set(&self, ctx: &HostCtx, allow: bool) {
        let Some(account) = account() else { return };
        self.change(|a| {
            a.insert(key(&ctx.id, account, (self.scope)(ctx)), allow);
        });
    }

    pub(super) fn answer(&self, ctx: &HostCtx) -> Option<bool> {
        self.with(|a| said(a, &ctx.id, account(), (self.scope)(ctx)))
    }

    /// The plugin found out it can ask, so you can answer in its settings before it does: for what
    /// it needs while you're away
    pub(crate) fn may_ask(&self, ctx: &HostCtx) {
        ctx.may_ask.fetch_or(self.bit, Ordering::AcqRel);
    }

    /// Asks, unless you left the same question open since the plugin started or you last pressed
    /// something of its. `then` hears whether you allowed it; closing the question isn't a no.
    pub(super) fn ask(&'static self, ctx: &Arc<HostCtx>, then: impl FnOnce(&Arc<HostCtx>, Ticket, bool) + Send + 'static) -> Result<(), Error> {
        let ticket = Ticket::capture(ctx)?;
        let asked_on = account().ok_or(Error::Refused)?;
        if ctx.asked.load(Ordering::Acquire) & self.bit != 0 || ASKING.swap(true, Ordering::AcqRel) {
            return Err(Error::Refused);
        }
        let asking = Asking;
        ctx.asked.fetch_or(self.bit, Ordering::AcqRel);
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("evi consent".into())
            .spawn(move || {
                let valid = || ticket.valid(&ctx) && account() == Some(asked_on) && ctx.alive.read().is_ok_and(|alive| *alive);
                let title = format!("Let {} {}", name(&ctx.id), self.asks);
                let body = format!("{} This is for the account you're using now. You can change it in its settings.", (self.allowed)(&ctx));
                let said = review::confirm(&ctx, title, body, "Allow", false).ok().and_then(|q| q.answer(ASK_FOR, valid)).filter(|_| valid());
                if let Some(yes) = said {
                    self.set(&ctx, yes);
                }
                drop(asking);
                then(&ctx, ticket, said == Some(true));
            })
            .map(|_| ())
            .map_err(|_| Error::Failed("couldn't ask".into()))
    }

    fn item(&self, ctx: &HostCtx) -> Option<UiItem> {
        let answer = self.answer(ctx);
        if answer.is_none() && ctx.may_ask.load(Ordering::Acquire) & self.bit == 0 {
            return None;
        }
        let (text, button) = if answer == Some(true) { ((self.allowed)(ctx), "Turn off") } else { (self.refused.into(), "Allow") };
        Some(UiItem::Row { id: self.row.into(), title: self.title.into(), text, button: Some(button.into()), danger: false, enabled: true })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_question_is_its_own() {
        assert_eq!(ALL.len(), 8);
        assert!(ALL.iter().any(|c| std::ptr::eq(*c, &discord_ops::SPOTIFY)));
        assert_eq!(ALL.iter().fold(0u8, |bits, c| {
            assert!(c.bit.is_power_of_two() && bits & c.bit == 0, "{} shares its bit", c.row);
            bits | c.bit
        }), 0xff);
        for of in [|c: &Consent| c.file, |c: &Consent| c.row, |c: &Consent| c.title] {
            assert_eq!(ALL.iter().map(|c| of(c)).collect::<std::collections::HashSet<_>>().len(), 8);
        }
        assert!(ALL.iter().all(|c| c.row.starts_with("evi.")));
    }

    #[test]
    fn an_answer_is_for_one_account() {
        let kept: BTreeMap<String, bool> = serde_json::from_str(r#"{"a":false,"b":true,"c 1":true,"c 2":false,"a 1":true,"d 1 x":true}"#).unwrap();
        let on = |id, account| said(&kept, id, account, "");
        assert_eq!((on("c", Some(1)), on("c", Some(2)), on("c", Some(3)), on("c", None)), (Some(true), Some(false), None, None));
        assert_eq!((on("a", Some(2)), on("a", None)), (Some(false), Some(false)), "a no without an account is one on each");
        assert_eq!(on("a", Some(1)), Some(true), "until you allow it there");
        assert_eq!((on("b", Some(1)), on("b", None)), (None, None), "a yes without one is asked again");
        assert_eq!((said(&kept, "d", Some(1), "x"), said(&kept, "d", Some(1), "y")), (Some(true), None), "a yes is for one scope");
    }
}
