//! DM Categories for Evi on Phoenix: your DMs in categories like Friends or Work, at the top of the list.
//!
//! - Phoenix draws the DMs. Evi puts a category's together under a header it draws itself, with a menu of
//!   this plugin's; which DMs a folded one still shows is up to Evi too (the open one, unread ones).
//! - From here: the categories, both menus, and the window that names one (dialog.rs).
//! - Kept on this PC in the form Evi on desktop kept them, and taken over from there the first time.

mod categories;
mod dialog;
mod names;
mod strings;

use std::sync::{Mutex, MutexGuard};

use categories::{shown, Categories, Wrong};
use evi_plugin::data::now_ms;
use evi_plugin::extensions::menus::Row as MenuRow;
use evi_plugin::extensions::stores::{StoreDomain, StoreFilter};
use evi_plugin::extensions::ui::{DmEvent, DmHeader, DmList, DmSection, Menu, MenuEntry, Mount};
use evi_plugin::extensions::{Event, Handle, Input, Reply, Resource};
use evi_plugin::*;
use names::Names;
use serde_json::Value;
use strings::{t, tv};

/// Where they're saved, and their key in desktop's settings
const SAVED: &str = "categories";

const LIST: u32 = 1;
const WINDOW: u32 = 2;
/// A DM's own menu, a person's and a group's
const MENU: u32 = 3;
const LANGUAGE: u32 = 4;
/// What names are made of has changed
const NAMES: u32 = 5;
/// The timer that reads them
const READ: &str = "names";

/// What the window is for
#[derive(Clone, Default)]
enum For {
    #[default]
    New,
    /// To put this DM in
    Dm(u64),
    Rename(String),
}

struct State {
    all: Categories,
    by_name: bool,
    counts: bool,
    /// While sorted by name, once they're read
    names: Option<Names>,
    /// The DM whose menu was opened last: its name is read before it's in a category
    looked_at: u64,
    window: For,
    name: String,
    wrong: Option<Wrong>,
}

pub struct DmCategories {
    evi: Evi,
    state: Mutex<State>,
    list: Option<Handle>,
    window: Option<Handle>,
    /// While sorted by name
    changes: Mutex<Vec<Handle>>,
    _kept: Vec<Handle>,
}

impl State {
    fn list(&self) -> DmList {
        let names = self.names.as_ref().filter(|_| self.by_name);
        let last = self.all.categories.len().saturating_sub(1);
        let section = |(at, c): (usize, &categories::Category)| {
            let mut channels: Vec<u64> = c.channels.iter().filter_map(|id| id.parse().ok()).collect();
            if let Some(names) = names {
                names.sort(&mut channels);
            }
            let or_not = |can: bool, key: &str, label: &'static str| if can { MenuRow::command(key, t(label)) } else { MenuRow::disabled(t(label)) };
            let delete = MenuRow::command("delete", t("menu.delete")).danger();
            let menu = vec![
                MenuRow::command("rename", t("menu.rename")),
                or_not(at > 0, "up", "menu.moveUp"),
                or_not(at < last, "down", "menu.moveDown"),
                MenuRow::Separator,
                MenuRow::command("new", t("menu.new")),
                if channels.is_empty() { delete } else { delete.detail(t("menu.delete.subtext")) },
            ];
            DmSection {
                id: c.id.clone(),
                name: shown(&c.name),
                collapsed: c.collapsed,
                recent_first: names.is_none(),
                channels,
                header: Some(DmHeader { count: self.counts, menu }),
                ..Default::default()
            }
        };
        DmList { sections: self.all.categories.iter().enumerate().map(section).collect(), ..Default::default() }
    }

    /// The rows a DM's menu gets
    fn menu(&self, dm: u64) -> Vec<MenuRow> {
        if self.all.categories.is_empty() {
            return vec![MenuRow::command(format!("new:{dm}"), t("menu.addNew"))];
        }
        let current = self.all.of(&dm.to_string());
        let is_in = |id: &str| current.is_some_and(|c| c.id == id);
        let mut choices: Vec<MenuRow> = self.all.categories.iter().map(|c| MenuRow::command(format!("to:{dm}:{}", c.id), shown(&c.name)).checked(is_in(&c.id))).collect();
        choices.push(MenuRow::Separator);
        choices.push(MenuRow::command(format!("new:{dm}"), t("menu.new")));
        let mut rows = vec![MenuRow::group(t(if current.is_some() { "menu.moveTo" } else { "menu.addTo" }), choices)];
        if let Some(c) = current {
            rows.push(MenuRow::command(format!("out:{dm}"), tv("menu.remove", &[("name", &shown(&c.name))])));
        }
        rows
    }

    fn view(&self) -> Resource {
        let root = dialog::view(matches!(self.window, For::Rename(_)), &self.name, self.wrong);
        Resource::View { at: Mount::Dialog { id: dialog::WINDOW.into() }, root }
    }
}

impl DmCategories {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Changes them, then saves and shows what's new
    fn change<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        let (out, text, unread) = {
            let mut g = self.lock();
            let before = g.all.clone();
            let out = f(&mut g);
            if g.all == before {
                return out;
            }
            let unread = g.names.as_ref().is_some_and(|n| g.all.ids().any(|id| !n.is_about(id)));
            (out, g.all.text(), unread)
        };
        if !self.evi.save(SAVED, &text) {
            self.evi.log("couldn't save");
        }
        self.show();
        if unread {
            self.evi.timer(READ, 250);
        }
        out
    }

    fn show(&self) {
        let list = self.lock().list();
        if let Some(Err(why)) = self.list.as_ref().map(|h| h.update(Resource::DmList(list))) {
            self.evi.log(&format!("the list wasn't taken: {why:?}"));
        }
    }

    fn redraw(&self) {
        let view = self.lock().view();
        if let Some(window) = &self.window {
            let _ = window.update(view);
        }
    }

    /// Names a new category, or renames one
    fn open(&self, window: For) {
        {
            let mut g = self.lock();
            let name = match &window {
                For::Rename(id) => g.all.get(id).map(|c| c.name.clone()),
                _ => Some(String::new()),
            };
            let Some(name) = name else { return };
            (g.window, g.name, g.wrong) = (window, name, None);
        }
        self.redraw();
        self.evi.show(dialog::WINDOW);
    }

    /// The name in the window is final, if it can be used
    fn submit(&self) {
        let wrong = self.change(|g| {
            let done = match &g.window {
                For::Rename(id) => g.all.rename(id, &g.name),
                For::New => g.all.create(&g.name, now_ms()).map(drop),
                For::Dm(dm) => g.all.create(&g.name, now_ms()).map(|id| g.all.put(&dm.to_string(), Some(&id))),
            };
            g.wrong = done.err();
            g.wrong.is_some()
        });
        if wrong {
            self.redraw();
            // Back into the field
            self.evi.show(dialog::WINDOW);
        } else {
            self.evi.hide(dialog::WINDOW);
        }
    }

    /// A row of a DM's menu
    fn picked(&self, command: &str) {
        let mut parts = command.splitn(3, ':');
        let (what, dm) = (parts.next(), parts.next().unwrap_or_default());
        let Ok(id) = dm.parse::<u64>() else { return };
        match (what, parts.next()) {
            (Some("new"), None) => self.open(For::Dm(id)),
            (Some("out"), None) => self.change(|g| g.all.put(dm, None)),
            (Some("to"), Some(category)) => self.change(|g| {
                let there = g.all.of(dm).is_some_and(|c| c.id == category);
                g.all.put(dm, Some(category).filter(|_| !there));
            }),
            _ => {}
        }
    }

    /// A row of a header's menu
    fn chosen(&self, category: &str, key: &str) {
        match key {
            "rename" => self.open(For::Rename(category.into())),
            "new" => self.open(For::New),
            "up" => self.change(|g| g.all.shift(category, -1)),
            "down" => self.change(|g| g.all.shift(category, 1)),
            "delete" => self.change(|g| g.all.delete(category)),
            _ => {}
        }
    }

    fn sort_by_name(&self, by_name: bool) {
        let mut changes = self.changes.lock().unwrap_or_else(|e| e.into_inner());
        if !by_name {
            changes.clear();
        } else if changes.is_empty() {
            let stores = [StoreDomain::Channels, StoreDomain::Users, StoreDomain::Relationships];
            *changes = self.evi.register_all(stores.map(|store| (NAMES, Resource::StoreSubscribe { store, filter: StoreFilter::default() })));
            self.evi.timer(READ, 250);
        }
    }
}

fn options() -> Vec<Opt> {
    let orders = [("recent", t("settings.order.recent")), ("name", t("settings.order.name"))];
    vec![
        Opt::select("order", t("settings.order"), "", "recent", &orders),
        Opt::switch("showCounts", t("settings.showCounts"), t("settings.showCounts.description"), true),
    ]
}

impl Plugin for DmCategories {
    fn new(evi: Evi) -> Self {
        strings::follow(evi);
        let all = evi.load(SAVED).and_then(|t| serde_json::from_str(&t).ok()).map(|v| Categories::read(&v)).unwrap_or_default();
        let state = State { all, by_name: false, counts: true, names: None, looked_at: 0, window: For::New, name: String::new(), wrong: None };
        let put = |tag, resource, what: &str| {
            let handle = evi.register(tag, resource);
            if let Err(why) = &handle {
                evi.log(&format!("no {what}: {why:?}"));
            }
            handle.ok()
        };
        let list = put(LIST, Resource::DmList(state.list()), "categories in the DM list");
        let window = put(WINDOW, state.view(), "window for a name");
        let language = Resource::StoreSubscribe { store: StoreDomain::UserSettings, filter: StoreFilter::default() };
        let menus = [Menu::User, Menu::Channel].map(|m| put(MENU, Resource::Menu(MenuEntry::dynamic(m, "DM Categories")), "DM menu"));
        let _kept = menus.into_iter().chain([put(LANGUAGE, language, "language")]).flatten().collect();
        DmCategories { evi, state: Mutex::new(state), list, window, changes: Mutex::default(), _kept }
    }

    fn settings(&self, json: &str) {
        let v: Value = serde_json::from_str(json).unwrap_or_default();
        let by_name = v.get("order").and_then(Value::as_str) == Some("name");
        let desktop = v.get(SAVED).map(Categories::read).unwrap_or_default();
        let first = !desktop.categories.is_empty() && self.evi.load(SAVED).is_none();
        self.change(|g| {
            (g.by_name, g.counts) = (by_name, v.get("showCounts").and_then(Value::as_bool).unwrap_or(true));
            if !by_name {
                g.names = None;
            }
            if first && g.all.categories.is_empty() {
                g.all = desktop;
            }
        });
        self.sort_by_name(by_name);
        self.show();
    }

    fn options(&self) -> Vec<Opt> {
        options()
    }

    fn timer(&self, id: &str) {
        if id != READ {
            return;
        }
        let dms: Vec<u64> = {
            let g = self.lock();
            if !g.by_name {
                return;
            }
            let also = Some(g.looked_at).filter(|id| *id != 0 && g.all.of(&id.to_string()).is_none());
            g.all.ids().chain(also).collect()
        };
        match Names::read(self.evi, &dms) {
            Some(names) => {
                self.lock().names = Some(names);
                self.show();
            }
            // The account isn't there yet
            None => drop(self.evi.timer(READ, 5000)),
        }
    }

    fn extension(&self, event: Event) -> Reply {
        match event {
            Event::Dms { tag: LIST, event: DmEvent::Toggle(id) } => self.change(|g| g.all.toggle(&id)),
            Event::Dms { tag: LIST, event: DmEvent::Chosen { section, key } } => self.chosen(&section, &key),
            Event::Menu { tag: MENU, dm, .. } => {
                let mut g = self.lock();
                let Some(dm) = dm.filter(|_| self.list.is_some()) else { return Reply::Hidden };
                if g.by_name && g.looked_at != dm && g.names.as_ref().is_some_and(|n| !n.is_about(dm)) {
                    g.looked_at = dm;
                    self.evi.timer(READ, 250);
                }
                return Reply::MenuRows(g.menu(dm));
            }
            Event::MenuCommand { tag: MENU, command, .. } => self.picked(&command),
            Event::Input { tag: WINDOW, node, input, .. } => match (node, input) {
                (dialog::FIELD, Input::Input(text)) => {
                    let mut g = self.lock();
                    (g.name, g.wrong) = (text, None);
                    drop(g);
                    self.redraw();
                }
                (dialog::FIELD, Input::Submit(text)) => {
                    self.lock().name = text;
                    self.submit();
                }
                (dialog::DONE, Input::Press) => self.submit(),
                (dialog::CANCEL | dialog::CLOSE, Input::Press) => drop(self.evi.hide(dialog::WINDOW)),
                _ => return Reply::Pass,
            },
            Event::StoreChanged { tag: NAMES, ids, reset, .. } => {
                let ours = self.lock().names.as_ref().is_none_or(|n| reset || ids.is_empty() || ids.iter().any(|id| n.is_about(*id)));
                if ours {
                    self.evi.timer(READ, 1000);
                }
            }
            Event::StoreChanged { tag: LANGUAGE, .. } | Event::AccountChanged(_) => {
                if strings::follow(self.evi) {
                    self.show();
                    self.redraw();
                    self.evi.refresh();
                }
                self.evi.timer(READ, 250);
            }
            _ => return Reply::Pass,
        }
        Reply::Handled
    }
}

export!(DmCategories);

#[cfg(test)]
mod tests {
    use super::*;
    use evi_plugin::extensions::MenuEvent;

    /// One test at a time: `Evi::for_tests` keeps one storage, and registers nothing
    fn plugin(settings: &str) -> (MutexGuard<'static, ()>, DmCategories) {
        static ALONE: Mutex<()> = Mutex::new(());
        let alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        strings::set("en");
        let evi = Evi::for_tests();
        evi.forget(SAVED);
        let p = DmCategories::new(evi);
        p.settings(settings);
        Evi::shown_for_tests();
        Evi::timers_for_tests();
        (alone, p)
    }

    const DESKTOP: &str = r#"{"categories":{"categories":[{"id":"a","name":"Friends","collapsed":false,"channels":["1","2"]},{"id":"b","name":"Work","collapsed":true,"channels":["3"]}]}}"#;

    fn names(p: &DmCategories) -> Vec<(String, String)> {
        p.lock().all.categories.iter().map(|c| (c.name.clone(), c.channels.join(" "))).collect()
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    fn pick(p: &DmCategories, command: &str) {
        let event = Event::MenuCommand { tag: MENU, target: Menu::User, id: 7, command: command.into(), message: None };
        assert_eq!(p.extension(event), Reply::Handled);
    }

    fn header(p: &DmCategories, section: &str, key: &str) {
        let event = DmEvent::Chosen { section: section.into(), key: key.into() };
        assert_eq!(p.extension(Event::Dms { tag: LIST, event }), Reply::Handled);
    }

    fn window(p: &DmCategories, node: u32, input: Input) {
        assert_eq!(p.extension(Event::Input { tag: WINDOW, node, input, here: None }), Reply::Handled);
    }

    /// What a menu's rows say, a checked one with a +
    fn said(rows: &[MenuRow]) -> Vec<String> {
        rows.iter()
            .flat_map(|r| match r {
                MenuRow::Group { label, children, .. } => std::iter::once(format!("{label} >")).chain(said(children)).collect(),
                MenuRow::Command { label, detail, checked, .. } => vec![format!("{}{label}{}", if *checked == Some(true) { "+" } else { "" }, detail.as_ref().map_or(String::new(), |d| format!(" ({d})")))],
                MenuRow::Disabled { label, .. } => vec![format!("-{label}")],
                _ => vec!["--".into()],
            })
            .collect()
    }

    fn menu(p: &DmCategories, dm: Option<u64>) -> Option<Vec<String>> {
        // As with an Evi that has the list: the one for tests registers nothing
        let Some(dm) = dm else {
            let event = Event::Menu { tag: MENU, target: Menu::User, id: 7, event: MenuEvent::Visible, message: None, dm };
            assert_eq!(p.extension(event), Reply::Hidden);
            return None;
        };
        Some(said(&p.lock().menu(dm)))
    }

    #[test]
    fn a_new_one_from_a_dm() {
        let (_alone, p) = plugin("{}");
        assert_eq!(menu(&p, Some(5)).unwrap(), ["Add to New Category"]);
        assert_eq!(menu(&p, None), None, "someone's menu that isn't a DM's");
        pick(&p, "new:5");
        window(&p, dialog::DONE, Input::Press);
        assert_eq!(p.lock().wrong, Some(Wrong::Empty));
        window(&p, dialog::FIELD, Input::Input(" Close   friends ".into()));
        assert_eq!(p.lock().wrong, None);
        window(&p, dialog::FIELD, Input::Submit(" Close   friends ".into()));
        assert_eq!(names(&p), pairs(&[("Close friends", "5")]));
        assert_eq!(Evi::shown_for_tests().iter().map(|(what, _)| *what).collect::<Vec<_>>(), ["show", "show", "hide"], "again after the error, for the focus");
        let id = p.lock().all.categories[0].id.clone();
        header(&p, &id, "new");
        window(&p, dialog::FIELD, Input::Submit("Work".into()));
        assert_eq!(names(&p), pairs(&[("Close friends", "5"), ("Work", "")]));
        let again = DmCategories::new(p.evi);
        assert_eq!(names(&again).len(), 2, "saved");
    }

    #[test]
    fn a_dms_menu_is_desktops() {
        let (_alone, p) = plugin(DESKTOP);
        assert_eq!(menu(&p, Some(9)).unwrap(), ["Add to Category >", "Friends", "Work", "--", "New Category"]);
        pick(&p, "to:9:b");
        assert_eq!(menu(&p, Some(9)).unwrap(), ["Move to Category >", "Friends", "+Work", "--", "New Category", "Remove from Work"]);
        pick(&p, "to:9:a");
        pick(&p, "to:3:b");
        assert_eq!(names(&p), pairs(&[("Friends", "9 1 2"), ("Work", "")]), "the one it's in takes it out");
        pick(&p, "out:9");
        for odd in ["to:9", "out:x", "", "new:5:b", "to:9:gone"] {
            pick(&p, odd);
        }
        assert_eq!(names(&p), pairs(&[("Friends", "1 2"), ("Work", "")]));
    }

    #[test]
    fn a_headers_menu_is_desktops() {
        let (_alone, p) = plugin(DESKTOP);
        let menus = || p.lock().list().sections.iter().map(|s| said(&s.header.as_ref().unwrap().menu)).collect::<Vec<_>>();
        let back = "Delete Category (Its DMs go back to Direct Messages)";
        assert_eq!(menus()[0], ["Rename Category", "-Move Up", "Move Down", "--", "New Category", back]);
        assert_eq!(menus()[1][1..3], ["Move Up", "-Move Down"]);
        header(&p, "b", "up");
        header(&p, "a", "rename");
        assert_eq!(p.lock().name, "Friends");
        window(&p, dialog::FIELD, Input::Submit("work".into()));
        assert_eq!(p.lock().wrong, Some(Wrong::Taken));
        window(&p, dialog::FIELD, Input::Submit("Pals".into()));
        assert_eq!(names(&p), pairs(&[("Work", "3"), ("Pals", "1 2")]));
        assert_eq!(p.extension(Event::Dms { tag: LIST, event: DmEvent::Toggle("b".into()) }), Reply::Handled);
        assert_eq!(p.lock().list().sections.iter().map(|s| s.collapsed).collect::<Vec<_>>(), [false, false]);
        pick(&p, "out:3");
        assert_eq!(menus()[0][5], "Delete Category", "it has none to give back");
        for id in ["a", "b", "gone"] {
            header(&p, id, "delete");
        }
        p.settings(DESKTOP);
        assert!(names(&p).is_empty(), "deleted stays deleted");
        header(&p, "a", "rename");
        assert_eq!(p.evi.load(SAVED), Some(p.lock().all.text()));
    }

    #[test]
    fn settings_are_desktops() {
        let (_alone, p) = plugin(r#"{"order":"name","showCounts":false}"#);
        assert_eq!(p.options().len(), 2);
        assert!(!p.lock().counts && p.lock().by_name);
        p.change(|g| g.all = Categories::read(&serde_json::from_str::<Value>(DESKTOP).unwrap()["categories"]));
        let lists = |p: &DmCategories| p.lock().list().sections.iter().map(|s| (s.recent_first, s.channels.clone(), s.header.as_ref().unwrap().count)).collect::<Vec<_>>();
        assert_eq!(lists(&p)[0], (true, vec![1, 2], false), "until the names are known");
        p.lock().names = Some(names::tests::made(&[(1, "Zoe"), (2, "Ash"), (3, "Kim")]));
        assert_eq!(lists(&p)[0], (false, vec![2, 1], false));
        assert!(Resource::DmList(p.lock().list()).validate().is_ok());
        p.settings("{}");
        assert_eq!(lists(&p)[0], (true, vec![1, 2], true));
        // The order the port had before desktop's
        p.settings(r#"{"order":"hand"}"#);
        assert!(!p.lock().by_name);
    }

    #[test]
    fn evi_takes_every_list() {
        let (_alone, p) = plugin("{}");
        for n in 0..categories::CATEGORIES {
            p.change(|g| g.all.create(&format!("{n} \u{202e}\u{1f600}"), 1)).unwrap();
        }
        for n in 0..categories::DMS as u64 {
            let mut g = p.lock();
            let id = g.all.categories[n as usize % categories::CATEGORIES].id.clone();
            g.all.put(&(n + 1).to_string(), Some(&id));
        }
        assert_eq!(Resource::DmList(p.lock().list()).validate(), Ok(()));
        header(&p, "x", "new");
        window(&p, dialog::FIELD, Input::Submit("One more".into()));
        assert_eq!(p.lock().wrong, Some(Wrong::TooMany));
    }
}
