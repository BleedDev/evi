//! Each question is put to you once: when a plugin is installed, or when an update wants more.
//! Closing the window isn't an answer; the question then waits in Plugins > Consent.
use super::{chats, compose, discord_ops, history, rest, review, voice, Ticket};
use crate::{host::HostCtx, plugins::UiItem};
use evi_plugin::extensions::Error;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex},
    time::{Duration, Instant},
};

/// After this the plugin's action is dropped, but its question stays open.
pub(super) const ASK_FOR: Duration = Duration::from_secs(60);
pub(super) static ASKING: AtomicBool = AtomicBool::new(false);

struct Asking;
impl Drop for Asking {
    fn drop(&mut self) {
        ASKING.store(false, Ordering::Release);
    }
}

/// `scope` is what a yes is for, comma separated: it covers that or less, never more.
/// `row` starts with "evi.", which a plugin's own rows can't.
pub(crate) struct Consent {
    pub(super) file: &'static str,
    pub(crate) row: &'static str,
    pub(crate) title: &'static str,
    pub(crate) icon: &'static str,
    pub(crate) short: &'static str,
    pub(crate) can: fn(&str) -> Vec<String>,
    pub(super) refused: &'static str,
    pub(super) scope: fn(&HostCtx) -> &str,
    pub(super) bit: u16,
    pub(super) answers: Mutex<Option<BTreeMap<String, bool>>>,
}

static ALL: [&Consent; 9] = [&chats::SAVED, &chats::TYPING, &compose::WRITING, &voice::VOICE, &voice::RETURN, &rest::REQUESTS, &rest::SENDING, &discord_ops::STATUS, &discord_ops::SPOTIFY];

pub(super) fn rows(ctx: &HostCtx) -> impl Iterator<Item = UiItem> + '_ {
    ALL.into_iter().filter_map(|c| c.item(ctx))
}

/// True for Evi's own rows, whose presses the plugin must not hear of.
pub(crate) fn pressed(id: &str, row: &str) -> bool {
    let Some(c) = ALL.into_iter().find(|c| c.row == row) else { return false };
    if let (Some(ctx), Some(account)) = (crate::plugins::ctx_of(id), account()) {
        let need = Need { of: c, scope: (c.scope)(&ctx).into(), why: String::new() };
        choose(id, account, &need, Some(c.answer(&ctx) != Some(true)));
    }
    true
}

pub(crate) fn forget(id: &str) {
    for c in ALL {
        c.change(|a| a.retain(|k, _| k.split(' ').next() != Some(id)));
    }
    book(|b| {
        b.needs.remove(id);
        b.old.remove(id);
    });
    closed(id);
}

/// Falls back to the id when the name could spoof Evi's own text.
pub(crate) fn name(id: &str) -> String {
    crate::plugins::installed()
        .into_iter()
        .find(|p| p.id == id)
        .map(|p| p.name)
        .filter(|n| !n.trim().is_empty() && n.len() <= 100 && review::plain(n))
        .unwrap_or_else(|| id.into())
}

pub(crate) fn account() -> Option<u64> {
    crate::discord::confirmed().or(cfg!(test).then_some(0))
}

fn parts(scope: &str) -> BTreeSet<&str> {
    scope.split(',').map(str::trim).filter(|p| !p.is_empty()).collect()
}

fn covers(yes: &str, wanted: &str) -> bool {
    parts(yes).is_superset(&parts(wanted))
}

fn key(id: &str, account: u64, scope: &str) -> String {
    format!("{id} {account} {scope}").trim_end().into()
}

/// Older builds saved the same scope in other orders and spacing, so there can be several.
fn given<'a>(answers: &'a BTreeMap<String, bool>, id: &'a str, account: u64) -> impl Iterator<Item = (&'a str, bool)> {
    let account = account.to_string();
    answers.iter().filter_map(move |(k, yes)| {
        let mut k = k.splitn(3, ' ');
        (k.next() == Some(id) && k.next() == Some(&account)).then(|| (k.next().unwrap_or(""), *yes))
    })
}

/// 0.4.0 saved answers without an account: a no counts for every account, a yes for none.
/// A no to a shorter scope is also a no to a longer one.
fn said(answers: &BTreeMap<String, bool>, id: &str, account: Option<u64>, scope: &str) -> Option<bool> {
    let here = account.and_then(|a| {
        let wanted = parts(scope);
        let same = given(answers, id, a).filter(|(s, _)| parts(s) == wanted).map(|g| g.1).reduce(|a, b| a && b);
        same.or_else(|| {
            let yes: BTreeSet<&str> = given(answers, id, a).filter(|g| g.1).flat_map(|(s, _)| parts(s)).collect();
            let (any_yes, any_no) = given(answers, id, a).fold((false, false), |(y, n), g| (y || g.1, n || !g.1));
            if any_yes && yes.is_superset(&wanted) {
                Some(true)
            } else {
                (any_no && !any_yes).then_some(false)
            }
        })
    });
    here.or_else(|| answers.get(id).copied().filter(|yes| !yes))
}

/// Keeps an unreadable file as .bad, or the next save would overwrite its answers.
fn read_map<T: serde::de::DeserializeOwned + Default>(file: &Path) -> T {
    let Ok(text) = std::fs::read_to_string(file) else { return T::default() };
    serde_json::from_str(&text).unwrap_or_else(|e| {
        crate::log(&format!("plugins: {} can't be read, kept as .bad: {e}", file.display()));
        let _ = std::fs::rename(file, file.with_extension("json.bad"));
        T::default()
    })
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Known {
    scope: String,
    asked: bool,
    #[serde(default)]
    why: String,
}

type Needs = BTreeMap<String, BTreeMap<String, Known>>;

/// `old` holds plugins installed before this file existed: an earlier Evi already asked about them.
#[derive(Default)]
struct Book {
    needs: Needs,
    old: BTreeSet<String>,
}

static BOOK: Mutex<Option<Book>> = Mutex::new(None);

/// Tests must never write into the real data folder.
fn book_file() -> Option<PathBuf> {
    let dir = crate::data::dir();
    (!cfg!(test) || dir.starts_with(std::env::temp_dir())).then(|| dir.join("consent-needs.json"))
}

fn book<R>(f: impl FnOnce(&mut Book) -> R) -> R {
    let mut g = BOOK.lock().unwrap_or_else(|e| e.into_inner());
    let file = book_file();
    let mut fresh = false;
    let b = g.get_or_insert_with(|| {
        fresh = file.as_ref().is_some_and(|p| !p.exists());
        let old = if fresh { crate::plugins::installed().into_iter().map(|p| p.id).collect() } else { BTreeSet::new() };
        Book { needs: file.as_deref().map(read_map).unwrap_or_default(), old }
    });
    let before = b.needs.clone();
    let r = f(b);
    if let Some(file) = file.filter(|_| fresh || b.needs != before) {
        let text = serde_json::to_string(&b.needs).expect("consent needs");
        if let Err(e) = crate::data::write_atomic(&file, &text) {
            crate::log(&format!("plugins: couldn't save consent-needs.json: {e}"));
        }
    }
    r
}

/// Unlike `book`, copies nothing: this runs several times a frame.
fn look<R>(f: impl FnOnce(&Book) -> R) -> R {
    {
        let g = BOOK.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(b) = g.as_ref() {
            return f(b);
        }
    }
    book(|b| f(b))
}

#[derive(Clone)]
pub(crate) struct Need {
    pub(crate) of: &'static Consent,
    pub(crate) scope: String,
    pub(crate) why: String,
}

pub(super) fn uncapital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |first| first.to_lowercase().chain(c).collect())
}

impl Need {
    fn summary(&self) -> String {
        if std::ptr::eq(self.of, &rest::REQUESTS) { rest::summary(&self.scope) } else { uncapital(self.of.short) }
    }
}

pub(crate) fn summary(needs: &[Need]) -> String {
    let all = needs.iter().map(Need::summary).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ");
    let mut c = all.chars();
    c.next().map_or(String::new(), |first| first.to_uppercase().chain(c).collect())
}

/// None until the plugin has run once.
pub(crate) fn needs(id: &str) -> Option<Vec<Need>> {
    look(|b| {
        let known = b.needs.get(id)?;
        Some(ALL.into_iter().filter_map(|of| known.get(of.row).map(|k| Need { of, scope: k.scope.clone(), why: k.why.clone() })).collect())
    })
}

static WANTED: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn want(id: &str) {
    {
        let mut w = crate::lock(&WANTED);
        if !w.iter().any(|x| x == id) {
            w.push(id.into());
        }
    }
    crate::render::consent_wanted();
}

pub(crate) fn wanted() -> Option<String> {
    crate::try_lock(&WANTED)?.first().cloned()
}

pub(crate) fn is_wanted(id: &str) -> bool {
    crate::lock(&WANTED).iter().any(|x| x == id)
}

/// Counts as asked from here on, however the window is closed.
pub(crate) fn shown(id: &str) {
    if look(|b| b.needs.get(id).is_some_and(|n| n.values().any(|k| !k.asked))) {
        book(|b| b.needs.get_mut(id).into_iter().flat_map(|n| n.values_mut()).for_each(|k| k.asked = true));
    }
}

pub(crate) fn closed(id: &str) {
    crate::lock(&WANTED).retain(|x| x != id);
}

pub(super) fn close_all() {
    crate::lock(&WANTED).clear();
}

/// From here on the plugin gets nothing its `CONSENT` leaves out. Older plugins, which have none, never
/// come through here and are asked about as they use things.
pub(crate) fn declare(ctx: &HostCtx, lines: &str) {
    let listed: BTreeMap<String, String> = lines
        .lines()
        .filter_map(|l| l.split_once('\u{1f}'))
        .map(|(name, why)| (name.to_string(), if review::plain(why) { why.chars().take(evi_plugin::Need::MAX_WHY).collect() } else { String::new() }))
        .collect();
    let _ = ctx.consent.set(listed.clone());
    book(|b| {
        let old = b.old.contains(&ctx.id);
        let before = b.needs.remove(&ctx.id).unwrap_or_default();
        let mut now = BTreeMap::new();
        for c in ALL {
            let scope = (c.scope)(ctx);
            let Some(why) = listed.get(c.name()).filter(|_| !scope.is_empty() || !std::ptr::eq(c, &rest::REQUESTS)) else { continue };
            let asked = old || before.get(c.row).is_some_and(|k| k.asked && covers(&k.scope, scope));
            now.insert(c.row.to_string(), Known { scope: scope.into(), asked, why: why.clone() });
        }
        b.needs.insert(ctx.id.clone(), now);
    });
}

/// Some plugins look for a feature only when they use it, so until then a saved answer is all that shows
/// they need it. `REQUESTS` is left out: plugins declare those as they start.
fn list_answered(ctx: &HostCtx) {
    if ctx.consent.get().is_some() {
        return;
    }
    let known = look(|b| b.needs.get(&ctx.id).cloned().unwrap_or_default());
    for c in ALL.into_iter().filter(|c| !std::ptr::eq(*c, &rest::REQUESTS) && !known.contains_key(c.row)) {
        if c.with(|a| a.keys().any(|k| k.split(' ').next() == Some(&ctx.id))) {
            let answered = Known { scope: (c.scope)(ctx).into(), asked: true, why: String::new() };
            book(|b| b.needs.entry(ctx.id.clone()).or_default().insert(c.row.into(), answered));
        }
    }
}

pub(crate) fn introduce(ctx: &HostCtx) {
    list_answered(ctx);
    let Some(account) = account() else { return };
    let new = book(|b| {
        let known = b.needs.entry(ctx.id.clone()).or_default();
        ALL.into_iter().filter(|c| known.get(c.row).is_some_and(|k| !k.asked)).collect::<Vec<_>>()
    });
    if new.into_iter().any(|c| c.answer_on(&ctx.id, account, (c.scope)(ctx)).is_none()) {
        want(&ctx.id);
    }
}

/// None makes it unanswered again.
pub(crate) fn choose(id: &str, account: u64, need: &Need, answer: Option<bool>) {
    need.of.put(id, account, &need.scope, answer);
    let reads = std::ptr::eq(need.of, &chats::SAVED) || std::ptr::eq(need.of, &rest::REQUESTS);
    if answer != Some(true) && reads && self::account() == Some(account) {
        history::cancel_plugin(id);
    }
    crate::render::wake();
}

impl Consent {
    fn name(&self) -> &str {
        self.row.trim_start_matches("evi.").trim_end_matches("-access")
    }

    pub(super) fn listed(&self, ctx: &HostCtx) -> bool {
        ctx.consent.get().is_some_and(|c| c.contains_key(self.name()))
    }

    fn unlisted(&self, ctx: &HostCtx) -> bool {
        ctx.consent.get().is_some_and(|c| !c.contains_key(self.name()))
    }

    fn with<R>(&self, f: impl FnOnce(&mut BTreeMap<String, bool>) -> R) -> R {
        let mut g = self.answers.lock().unwrap_or_else(|e| e.into_inner());
        f(g.get_or_insert_with(|| read_map(&crate::data::dir().join(self.file))))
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

    /// A new yes keeps what earlier ones covered, so an update that asks for less and a later one
    /// that asks for as much again need no new answer.
    fn put(&self, id: &str, account: u64, scope: &str, answer: Option<bool>) {
        self.change(|a| {
            let mut covered = parts(scope);
            let before = a.clone();
            if answer == Some(true) {
                covered.extend(given(&before, id, account).filter(|g| g.1).flat_map(|(s, _)| parts(s)));
            }
            let mine = key(id, account, "");
            a.retain(|k, _| k.trim_end() != mine && !k.starts_with(&format!("{mine} ")));
            if let Some(yes) = answer {
                a.insert(key(id, account, &covered.into_iter().collect::<Vec<_>>().join(", ")), yes);
            }
        });
    }

    #[cfg(test)]
    pub(super) fn set(&self, ctx: &HostCtx, allow: bool) {
        let Some(account) = account() else { return };
        self.put(&ctx.id, account, (self.scope)(ctx), Some(allow));
    }

    pub(super) fn answer(&self, ctx: &HostCtx) -> Option<bool> {
        if self.unlisted(ctx) {
            if ctx.unlisted.fetch_or(self.bit, Ordering::AcqRel) & self.bit == 0 {
                crate::log(&format!("{}: refused, as its CONSENT doesn't list \"{}\"", ctx.id, self.name()));
            }
            return Some(false);
        }
        self.with(|a| said(a, &ctx.id, account(), (self.scope)(ctx)))
    }

    pub(crate) fn answer_on(&self, id: &str, account: u64, scope: &str) -> Option<bool> {
        self.with(|a| said(a, id, Some(account), scope))
    }

    pub(crate) fn may_ask(&self, ctx: &HostCtx) {
        if self.unlisted(ctx) {
            return;
        }
        ctx.may_ask.fetch_or(self.bit, Ordering::AcqRel);
        let scope = (self.scope)(ctx);
        book(|b| {
            let old = b.old.contains(&ctx.id);
            let known = b.needs.entry(ctx.id.clone()).or_default().entry(self.row.into()).or_insert_with(|| Known { scope: scope.into(), asked: old, why: String::new() });
            if known.scope != scope {
                known.asked = old || (known.asked && covers(&known.scope, scope));
                known.scope = scope.into();
            }
        });
    }

    /// Refuses when the question was put before. `then` gets false when the window is just closed.
    pub(super) fn ask(&'static self, ctx: &Arc<HostCtx>, then: impl FnOnce(&Arc<HostCtx>, Ticket, bool) + Send + 'static) -> Result<(), Error> {
        if self.answer(ctx) == Some(false) {
            return Err(Error::Refused);
        }
        let ticket = Ticket::capture(ctx)?;
        let asked_on = account().ok_or(Error::Refused)?;
        self.may_ask(ctx);
        let asked = look(|b| b.needs.get(&ctx.id).and_then(|n| n.get(self.row)).is_some_and(|k| k.asked));
        if asked && !is_wanted(&ctx.id) {
            if ctx.just_asked() {
                crate::notices::needs_consent(&ctx.id, &name(&ctx.id));
            }
            return Err(Error::Refused);
        }
        if ASKING.swap(true, Ordering::AcqRel) {
            return Err(Error::Refused);
        }
        let asking = Asking;
        want(&ctx.id);
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("evi consent".into())
            .spawn(move || {
                let valid = || ticket.valid(&ctx) && account() == Some(asked_on) && ctx.is_alive();
                let until = Instant::now() + ASK_FOR;
                let said = loop {
                    if !valid() {
                        break None;
                    }
                    let said = self.answer(&ctx);
                    if said.is_some() || !is_wanted(&ctx.id) || Instant::now() >= until {
                        break said;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                };
                drop(asking);
                then(&ctx, ticket, said == Some(true));
            })
            .map(|_| ())
            .map_err(|_| Error::Failed("couldn't ask".into()))
    }

    fn item(&self, ctx: &HostCtx) -> Option<UiItem> {
        if self.unlisted(ctx) {
            return None;
        }
        let answer = self.answer(ctx);
        if answer.is_none() && ctx.may_ask.load(Ordering::Acquire) & self.bit == 0 {
            return None;
        }
        let (text, button) = if answer == Some(true) { (format!("{}.", (self.can)((self.scope)(ctx)).join(". ")), "Turn off") } else { (self.refused.into(), "Allow") };
        Some(UiItem::Row { id: self.row.into(), title: self.title.into(), text, button: Some(button.into()), danger: false, enabled: true })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_question_is_its_own() {
        assert_eq!(ALL.len(), 9);
        assert!(ALL.iter().any(|c| std::ptr::eq(*c, &discord_ops::SPOTIFY)));
        assert_eq!(ALL.iter().fold(0u16, |bits, c| {
            assert!(c.bit.is_power_of_two() && bits & c.bit == 0, "{} shares its bit", c.row);
            bits | c.bit
        }), 0x1ff);
        for of in [|c: &Consent| c.file, |c: &Consent| c.row, |c: &Consent| c.title] {
            assert_eq!(ALL.iter().map(|c| of(c)).collect::<std::collections::HashSet<_>>().len(), ALL.len());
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

    #[test]
    fn a_yes_covers_the_same_list_in_any_order_and_less_but_not_more() {
        let kept: BTreeMap<String, bool> = serde_json::from_str(r#"{"r 1 GET /b,GET /a,DELETE /c":true,"r 1 DELETE /c, GET /a, GET /b, GET /d":true,"t 1 ":true,"v 1 menus":true,"n 1 GET /a":false}"#).unwrap();
        let on = |id, scope| said(&kept, id, Some(1), scope);
        assert_eq!(on("r", "DELETE /c, GET /a, GET /b"), Some(true));
        assert_eq!(on("r", "GET /a"), Some(true));
        assert_eq!(on("r", "GET /a, POST /e"), None);
        assert_eq!((on("t", ""), on("v", "")), (Some(true), Some(true)));
        assert_eq!(on("n", "GET /a, GET /b"), Some(false), "a no to less is one to more");
        assert_eq!(said(&kept, "r", Some(2), "GET /a"), None, "another account's");
    }

    fn kept_apart(name: &str, test: impl FnOnce(&Path)) {
        let _guard = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let old = std::env::var_os(crate::sys::EVI_DIR_VAR);
        let root = std::env::temp_dir().join(format!("evi-{name}-{}", std::process::id()));
        std::env::set_var(crate::sys::EVI_DIR_VAR, &root);
        std::fs::create_dir_all(crate::data::dir()).unwrap();
        restart();
        test(&crate::data::dir());
        restart();
        match old { Some(v) => std::env::set_var(crate::sys::EVI_DIR_VAR, v), None => std::env::remove_var(crate::sys::EVI_DIR_VAR) }
        let _ = std::fs::remove_dir_all(root);
    }

    fn restart() {
        close_all();
        *BOOK.lock().unwrap() = None;
        for c in ALL {
            *c.answers.lock().unwrap() = None;
        }
    }

    fn starts(id: &str, api: &str) -> Arc<HostCtx> {
        let ctx = HostCtx::new(id);
        ctx.rest.declare(id, api);
        rest::REQUESTS.may_ask(&ctx);
        introduce(&ctx);
        ctx
    }

    #[test]
    fn a_question_is_put_once_and_its_answer_outlives_a_restart() {
        const READS: &str = "GET /channels/*/messages";
        const MORE: &str = "GET /channels/*/messages,DELETE /channels/*/messages/*";
        kept_apart("consent-once", |_| {
            assert!(needs("once").is_none());
            starts("once", READS);
            assert_eq!(wanted().as_deref(), Some("once"), "right after it's installed");
            shown("once");
            closed("once");

            restart();
            let ctx = starts("once", READS);
            assert_eq!(wanted(), None);
            assert_eq!(rest::REQUESTS.ask(&ctx, |_, _, _| ()), Err(Error::Refused));
            assert_eq!(wanted(), None);

            let need = needs("once").unwrap().remove(0);
            choose("once", 0, &need, Some(true));
            restart();
            let ctx = starts("once", READS);
            assert_eq!((rest::REQUESTS.answer(&ctx), wanted()), (Some(true), None), "a yes is kept");

            let ctx = starts("once", MORE);
            assert_eq!((rest::REQUESTS.answer(&ctx), wanted().as_deref()), (None, Some("once")));
            shown("once");
            closed("once");
            choose("once", 0, &needs("once").unwrap().remove(0), Some(true));
            restart();
            assert_eq!(rest::REQUESTS.answer(&starts("once", READS)), Some(true), "less again");
            assert_eq!(rest::REQUESTS.answer(&starts("once", MORE)), Some(true), "and as much again");
            assert_eq!(wanted(), None);

            forget("once");
            starts("once", READS);
            assert_eq!(wanted().as_deref(), Some("once"), "installed anew");
        });
    }

    #[test]
    fn plugins_from_before_arent_all_asked_about_at_once() {
        kept_apart("consent-old", |dir| {
            let plugin = crate::plugins::dir().join("old");
            std::fs::create_dir_all(&plugin).unwrap();
            assert!(plugin.starts_with(dir));
            std::fs::write(plugin.join("old.dll"), b"MZ").unwrap();
            std::fs::write(plugin.join("manifest.json"), r#"{"id":"old","name":"Old","version":"1.0.0","dll":"old.dll"}"#).unwrap();
            starts("old", "GET /channels/*/messages");
            assert_eq!(wanted(), None);
            assert!(needs("old").is_some_and(|n| n.len() == 1), "it's in the list all the same");
            starts("new", "GET /channels/*/messages");
            assert_eq!(wanted().as_deref(), Some("new"));
        });
    }

    #[test]
    fn a_saved_answer_is_listed_before_the_plugin_needs_it() {
        kept_apart("consent-answered", |dir| {
            std::fs::write(dir.join(voice::VOICE.file), r#"{"late 7 menus":true}"#).unwrap();
            introduce(&HostCtx::new("late"));
            let needs = needs("late").unwrap();
            assert_eq!(needs.iter().map(|n| n.of.row).collect::<Vec<_>>(), [voice::VOICE.row]);
            assert_eq!(voice::VOICE.answer_on("late", 7, &needs[0].scope), Some(true));
            assert_eq!(wanted(), None);
        });
    }

    #[test]
    fn a_plugin_gets_only_what_its_consent_lists() {
        use evi_plugin::{Need, Permission};
        let started = |api: &str, needs: &[Need]| {
            let ctx = HostCtx::new("lists");
            ctx.rest.declare("lists", api);
            declare(&ctx, &needs.iter().map(Need::line).collect::<Vec<_>>().join("\n"));
            introduce(&ctx);
            ctx
        };
        let listed = || needs("lists").unwrap().into_iter().map(|n| (n.of.name().to_string(), n.why)).collect::<Vec<_>>();
        kept_apart("consent-lists", |_| {
            assert!(needs("lists").is_none());
            let voice_need = Need::new(Permission::Voice, "Puts you back.");
            let ctx = started("GET /users/*", &[voice_need, Need::new(Permission::Discord, "Finds people.")]);
            assert_eq!(listed(), [("voice".into(), "Puts you back.".into()), ("discord".into(), "Finds people.".to_string())]);
            assert_eq!(wanted().as_deref(), Some("lists"), "all of it at once, before it's used");

            assert_eq!(voice::VOICE.answer(&ctx), None);
            assert_eq!(voice::RETURN.answer(&ctx), Some(false), "a permission of its own");
            assert_eq!(compose::WRITING.answer(&ctx), Some(false), "not listed");
            compose::WRITING.may_ask(&ctx);
            assert_eq!(compose::WRITING.ask(&ctx, |_, _, _| ()), Err(Error::Refused));
            assert_eq!(listed().len(), 2);
            shown("lists");
            closed("lists");

            let ctx = started("", &[voice_need]);
            assert_eq!((listed().len(), wanted()), (1, None), "an update that needs less asks nothing");
            assert_eq!(rest::REQUESTS.answer(&ctx), Some(false));
            started("", &[voice_need, Need::new(Permission::Status, "Sets it on time.")]);
            assert_eq!(wanted().as_deref(), Some("lists"), "one that needs more does");
        });
    }

    #[test]
    fn every_permission_of_the_sdk_has_its_question() {
        use evi_plugin::Permission::*;
        let mut sdk = [Discord, Voice, ReturnToVoice, Writing, Typing, Sending, Status, Spotify, SavedChats].map(|p| p.name());
        let mut here = ALL.map(|c| c.name());
        sdk.sort_unstable();
        here.sort_unstable();
        assert_eq!(sdk, here);
    }

    #[test]
    fn a_file_that_cant_be_read_is_kept() {
        kept_apart("consent-bad", |dir| {
            let file = dir.join(chats::TYPING.file);
            std::fs::write(&file, "{\"a 0\":tr").unwrap();
            let ctx = HostCtx::new("bad");
            chats::TYPING.set(&ctx, true);
            assert_eq!(std::fs::read_to_string(&file).unwrap(), r#"{"bad 0":true}"#);
            assert_eq!(std::fs::read_to_string(file.with_extension("json.bad")).unwrap(), "{\"a 0\":tr");
        });
    }
}

#[cfg(test)]
pub(super) fn reply(ctx: &HostCtx, of: &Consent, answer: Option<bool>) {
    while !is_wanted(&ctx.id) {
        std::thread::sleep(Duration::from_millis(5));
    }
    shown(&ctx.id);
    if let Some(yes) = answer {
        of.set(ctx, yes);
    }
    closed(&ctx.id);
    while ASKING.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(5));
    }
}
