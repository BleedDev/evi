//! Read All for Evi on Phoenix: marks every server read at once, and your DMs if you want.
//!
//! - With the button above your servers, a server's right-click menu, or /readall. The first two are
//!   only there while something is unread.
//! - Evi counts what's unread and asks Discord to mark it read, the way "Mark Folder As Read" does.
//!   The plugin only gets the numbers.

mod strings;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

use evi_plugin::extensions::commands::{Command, Outcome, Shape};
use evi_plugin::extensions::discord::DiscordOp;
use evi_plugin::extensions::stores::{StoreDomain, StoreFilter, StoreKind, UnreadCounts};
use evi_plugin::extensions::ui::{Change, Image, Mount, Node, Paint};
use evi_plugin::extensions::{Error, Event, Handle, Input, Reply, Resource};
use evi_plugin::*;
use serde_json::Value;
use strings::{t, tc, tv};

const COMMAND: u32 = 1;
const READ: u32 = 2;
const BUTTON: u32 = 3;
const UNREAD: u32 = 4;
const LANGUAGE: u32 = 5;

/// The menu item
const MENU: &str = "read";
/// The button's node
const ICON: u32 = 1;
const CHECKS: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20" viewBox="0 0 24 24" fill="none"><path d="M2 12.5l4.5 4.5L15 8.5M11.5 16l1 1L22 7.5" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/></svg>"#;

struct Config {
    dms: bool,
    button: bool,
    menu: bool,
}

struct State {
    config: Config,
    /// What was unread when Evi last counted
    unread: UnreadCounts,
    /// The button as Evi has it
    shown: Node,
}

pub struct ReadAll {
    evi: Evi,
    state: Mutex<State>,
    /// Asked, and not answered yet
    busy: AtomicBool,
    /// Where /readall was typed, if that's what asked: the answer goes there
    asked_in: Mutex<Option<String>>,
    command: Option<Handle>,
    button: Option<Handle>,
    _changes: Vec<Handle>,
}

fn command() -> Resource {
    Resource::Command(Command { name: "readall".into(), description: t("command.description").into(), icon: None, shape: Shape::Options(vec![]) })
}

fn view(root: Node) -> Resource {
    Resource::View { at: Mount::ServerList, root }
}

/// The button, or nothing with nothing unread
fn button(count: u64) -> Node {
    if count == 0 {
        return Node::row(ICON);
    }
    let green = || Paint::token("status-positive", 0xff23_a55a);
    Node::icon(ICON, Image::Svg(CHECKS.into()))
        .press()
        .background(Paint::token("background-surface-high", 0xff24_2429))
        .colour(green())
        .hover(Change::fill(green()).colour(Paint::token("white", 0xffff_ffff)))
        .tip(tc("button.label", count))
}

/// "Marked 12 channels in 3 servers as read"
fn summary(was: UnreadCounts) -> String {
    let count = u64::from(was.channels) + u64::from(was.dms);
    if count == 0 {
        return t("summary.none").into();
    }
    let channels = tc("summary.channels", count);
    if was.servers > 0 {
        tv("summary.doneInServers", &[("channels", &channels), ("servers", &tc("summary.servers", was.servers.into()))])
    } else {
        tv("summary.done", &[("channels", &channels)])
    }
}

impl State {
    fn count(&self) -> u64 {
        u64::from(self.unread.channels) + if self.config.dms { u64::from(self.unread.dms) } else { 0 }
    }

    /// The button if it should look another way now
    fn changed(&mut self) -> Option<Node> {
        let now = button(if self.config.button { self.count() } else { 0 });
        (now != self.shown).then(|| {
            self.shown = now.clone();
            now
        })
    }
}

impl ReadAll {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn change(&self, change: impl FnOnce(&mut State)) {
        let mut new = {
            let mut state = self.state();
            change(&mut state);
            state.changed()
        };
        let Some(button) = &self.button else { return };
        while let Some(root) = new.take() {
            if let Err(why) = button.update(view(root.clone())) {
                self.evi.log(&format!("button not changed: {why:?}"));
                return;
            }
            // Another thread may have changed it since, and been told first
            let state = self.state();
            new = (state.shown != root).then(|| state.shown.clone());
        }
    }

    fn recount(&self) {
        let unread = self.evi.store_snapshot::<Option<UnreadCounts>>(StoreKind::Unread).ok().flatten().unwrap_or_default();
        self.change(|s| s.unread = unread);
    }

    /// Every text again if Discord's language is another one now
    fn follow_language(&self) {
        if !strings::follow(self.evi) {
            return;
        }
        if let Some(c) = &self.command {
            let _ = c.update(command());
        }
        self.change(|_| ());
        self.evi.refresh();
    }

    /// Asks Evi to mark everything read, once at a time. It says how that went when it's done.
    fn read_all(&self, from: Option<String>) {
        if self.busy.swap(true, Ordering::AcqRel) {
            return;
        }
        *self.asked_in.lock().unwrap_or_else(|e| e.into_inner()) = from;
        let dms = self.state().config.dms;
        if let Err(why) = self.evi.discord_op(READ, DiscordOp::MarkAllRead { dms }) {
            self.done(Err(why));
        }
    }

    fn done(&self, result: Result<Value, Error>) {
        self.busy.store(false, Ordering::Release);
        let result = result.and_then(|was| serde_json::from_value::<UnreadCounts>(was).map_err(|e| Error::Failed(e.to_string())));
        match result {
            Ok(was) => self.say(&summary(was), Tone::Success),
            Err(why) => {
                self.evi.log(&format!("not marked: {why:?}"));
                // An Evi that doesn't know how, or a Discord this Evi doesn't know
                self.say(t(if why == Error::Unsupported { "error.stores" } else { "error.failed" }), Tone::Failure)
            }
        };
    }

    /// In the chat for the command, a toast for the button and the menu
    fn say(&self, text: &str, tone: Tone) {
        let from = self.asked_in.lock().unwrap_or_else(|e| e.into_inner()).take();
        if !from.is_some_and(|channel| self.evi.notice(Notice::only_you(&channel, text))) {
            self.evi.toast(text, tone);
        }
    }
}

impl Plugin for ReadAll {
    fn new(evi: Evi) -> Self {
        strings::follow(evi);
        let nothing = button(0);
        let listen = |tag, store| evi.register(tag, Resource::StoreSubscribe { store, filter: StoreFilter::default() }).ok();
        let plugin = ReadAll {
            evi,
            command: evi.register(COMMAND, command()).ok(),
            button: evi.register(BUTTON, view(nothing.clone())).ok(),
            _changes: [listen(UNREAD, StoreDomain::Unread), listen(LANGUAGE, StoreDomain::UserSettings)].into_iter().flatten().collect(),
            state: Mutex::new(State { config: Config { dms: false, button: true, menu: true }, unread: UnreadCounts::default(), shown: nothing }),
            busy: AtomicBool::new(false),
            asked_in: Mutex::default(),
        };
        plugin.recount();
        plugin
    }

    fn settings(&self, json: &str) {
        let v: Value = serde_json::from_str(json).unwrap_or_default();
        let on = |key: &str, default: bool| v.get(key).and_then(Value::as_bool).unwrap_or(default);
        self.change(|s| s.config = Config { dms: on("includeDms", false), button: on("showButton", true), menu: on("contextMenu", true) });
    }

    fn options(&self) -> Vec<Opt> {
        vec![
            Opt::switch("includeDms", t("settings.includeDms"), t("settings.includeDms.description"), false),
            Opt::switch("showButton", t("settings.showButton"), t("settings.showButton.description"), true),
            Opt::switch("contextMenu", t("settings.contextMenu"), t("settings.contextMenu.description"), true),
        ]
    }

    fn menu(&self, target: &MenuTarget) -> Vec<MenuItem> {
        let state = self.state();
        if target.kind != MenuKind::Guild || !state.config.menu || state.count() == 0 {
            return Vec::new();
        }
        vec![MenuItem::new(MENU, t("menu.markAll"))]
    }

    fn menu_pressed(&self, _: &str, _: &MenuTarget) {
        self.read_all(None);
    }

    fn extension(&self, event: Event) -> Reply {
        match event {
            Event::Run { tag: COMMAND, here, .. } => {
                self.read_all(here.map(|h| h.channel));
                return Reply::Command(Outcome::Silent);
            }
            Event::Input { tag: BUTTON, input: Input::Press, .. } => self.read_all(None),
            Event::Completed { tag: READ, result } => self.done(result),
            Event::StoreChanged { tag: UNREAD, .. } => self.recount(),
            Event::StoreChanged { tag: LANGUAGE, .. } => self.follow_language(),
            Event::AccountChanged(_) => {
                // Whatever was asked was for the account before
                self.busy.store(false, Ordering::Release);
                self.follow_language();
                self.recount();
            }
            _ => return Reply::Pass,
        }
        Reply::Handled
    }
}

export!(ReadAll);

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn unread(channels: u32, servers: u32, dms: u32) -> UnreadCounts {
        UnreadCounts { channels, servers, dms }
    }

    fn server() -> MenuTarget {
        MenuTarget { kind: MenuKind::Guild, guild: Some("5".into()), ..Default::default() }
    }

    fn tip(p: &ReadAll) -> Option<String> {
        p.state().shown.widget.style().and_then(|s| s.tip.clone())
    }

    #[test]
    fn says_what_was_marked() {
        assert_eq!(summary(unread(0, 0, 0)), "Nothing to mark: everything is already read");
        assert_eq!(summary(unread(1, 1, 0)), "Marked 1 channel in 1 server as read");
        assert_eq!(summary(unread(12, 3, 0)), "Marked 12 channels in 3 servers as read");
        // DMs count as channels, as on desktop
        assert_eq!(summary(unread(0, 0, 1)), "Marked 1 channel as read");
        assert_eq!(summary(unread(12, 3, 4)), "Marked 16 channels in 3 servers as read");
    }

    #[test]
    fn a_button_only_while_something_is_unread() {
        let p = ReadAll::new(Evi::for_tests());
        assert_eq!(tip(&p), None);
        p.change(|s| s.unread = unread(1, 1, 2));
        assert_eq!(tip(&p).as_deref(), Some("Mark 1 channel as read"));
        view(p.state().shown.clone()).validate().unwrap();
        p.settings(r#"{"includeDms":true}"#);
        assert_eq!(tip(&p).as_deref(), Some("Mark 3 channels as read"));
        p.settings(r#"{"showButton":false}"#);
        assert_eq!(tip(&p), None);
        view(p.state().shown.clone()).validate().unwrap();
        p.settings("{}");
        p.change(|s| s.unread = unread(0, 0, 2));
        assert_eq!(tip(&p), None, "DMs aren't marked");
    }

    #[test]
    fn redrawn_only_when_it_looks_another_way() {
        let p = ReadAll::new(Evi::for_tests());
        let mut state = p.state();
        assert!(state.changed().is_none());
        state.unread = unread(2, 1, 0);
        assert!(state.changed().is_some());
        state.unread = unread(2, 2, 7);
        assert!(state.changed().is_none(), "the same number of channels");
    }

    #[test]
    fn only_on_a_servers_menu() {
        let p = ReadAll::new(Evi::for_tests());
        assert!(p.menu(&server()).is_empty(), "nothing unread");
        p.change(|s| s.unread = unread(2, 1, 0));
        assert_eq!(p.menu(&server())[0].label, "Mark All Servers as Read");
        assert!(p.menu(&MenuTarget { kind: MenuKind::User, user: Some("5".into()), ..Default::default() }).is_empty());
        p.settings(r#"{"contextMenu":false}"#);
        assert!(p.menu(&server()).is_empty());
        // Without the button too
        p.settings(r#"{"showButton":false}"#);
        assert_eq!(p.menu(&server()).len(), 1);
    }

    #[test]
    fn settings_as_on_desktop() {
        let options = serde_json::to_string(&ReadAll::new(Evi::for_tests()).options().iter().map(|o| (o.key.clone(), o.label.clone())).collect::<Vec<_>>()).unwrap();
        assert_eq!(options, r#"[["includeDms","Include DMs"],["showButton","Server list button"],["contextMenu","Server menu item"]]"#);
    }

    #[test]
    fn free_again_after_an_answer() {
        let p = ReadAll::new(Evi::for_tests());
        p.read_all(None);
        assert!(!p.busy.load(Ordering::Acquire), "a test Evi does nothing in Discord");
        for result in [Ok(json!({ "channels": 2, "servers": 1 })), Ok(Value::Null), Err(Error::Refused)] {
            p.busy.store(true, Ordering::Release);
            assert_eq!(p.extension(Event::Completed { tag: READ, result }), Reply::Handled);
            assert!(!p.busy.load(Ordering::Acquire));
        }
        assert_eq!(p.extension(Event::Run { tag: COMMAND, call: Default::default(), here: None }), Reply::Command(Outcome::Silent));
    }
}
