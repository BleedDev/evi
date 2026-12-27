//! DM Categories for Evi on Phoenix: your DMs in groups like Friends or Work, at the top of the list.
//!
//! - Phoenix draws the list. Evi puts a category's DMs together, with its name on them, and adds
//!   moving, collapsing and taking out to a DM's right-click menu.
//! - From here: making, renaming and deleting categories, in that menu and in the settings.
//! - Kept on this PC in the form Evi on desktop kept it, and taken over from there the first time.

mod categories;

use std::sync::{Mutex, MutexGuard};

use categories::{Categories, Wrong, CATEGORIES, DMS};
use evi_plugin::data::now_ms;
use evi_plugin::extensions::{Event, Handle, Reply, Resource};
use evi_plugin::*;
use serde_json::Value;

/// Where they're saved, and their key in desktop's settings
const SAVED: &str = "categories";
const LIST: u32 = 1;
/// The dialogs: a new category, and one you have
const NEW: &str = "new";
const EDIT: &str = "edit";

#[derive(Default)]
struct State {
    all: Categories,
    by_hand: bool,
    /// In a dialog: the DM to add, the category, the name so far, and what's wrong with it
    channel: Option<String>,
    category: String,
    name: String,
    wrong: Option<Wrong>,
}

pub struct DmCategories {
    evi: Evi,
    state: Mutex<State>,
    list: Option<Handle>,
}

/// The DM a menu is about: one with a person, or a group
fn dm(target: &MenuTarget) -> Option<&str> {
    let kind = matches!(target.kind, MenuKind::User | MenuKind::Channel);
    target.channel.as_deref().filter(|id| kind && target.guild.is_none() && id.parse::<u64>().is_ok_and(|n| n != 0))
}

fn count(n: usize) -> String {
    if n == 1 { "1 DM".into() } else { format!("{n} DMs") }
}

impl DmCategories {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Changes them, then saves and shows what's new
    fn change<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        let (out, text, full) = {
            let mut g = self.lock();
            let before = g.all.clone();
            let out = f(&mut g);
            if g.all == before {
                return out;
            }
            (out, g.all.text(), g.all.dms() > DMS && g.all.dms() > before.dms())
        };
        if !self.evi.save(SAVED, &text) {
            self.evi.log("couldn't save");
        }
        self.show();
        if full {
            self.evi.toast(format!("Categories show {DMS} DMs at most. The rest stay in the list below."), Tone::Info);
        }
        out
    }

    fn show(&self) {
        let list = {
            let g = self.lock();
            g.all.shown(!g.by_hand)
        };
        if let Some(Err(why)) = self.list.as_ref().map(|h| h.update(Resource::DmList(list))) {
            self.evi.log(&format!("the list wasn't taken: {why:?}"));
        }
    }

    fn open_new(&self, channel: Option<&str>) {
        {
            let mut g = self.lock();
            (g.channel, g.name, g.wrong) = (channel.map(String::from), String::new(), None);
        }
        self.evi.show(NEW);
    }

    fn open_edit(&self, category: &str) {
        {
            let mut g = self.lock();
            let Some(name) = g.all.get(category).map(|c| c.name.clone()) else { return };
            (g.category, g.name, g.wrong) = (category.into(), name, None);
        }
        self.evi.show(EDIT);
    }

    /// The name in the dialog is final: whether it could be used
    fn done(&self, dialog: &str) {
        let ok = self.change(|g| {
            let name = g.name.clone();
            let made = if dialog == EDIT {
                g.all.rename(&g.category, &name)
            } else {
                g.all.create(&name, now_ms()).map(|id| {
                    if let Some(channel) = g.channel.take() {
                        g.all.put(&channel, &id);
                    }
                })
            };
            g.wrong = made.err();
            g.wrong.is_none()
        });
        if ok {
            self.evi.hide(dialog);
        }
    }
}

impl Plugin for DmCategories {
    fn new(evi: Evi) -> Self {
        let all = evi.load(SAVED).and_then(|t| serde_json::from_str(&t).ok()).map(|v| Categories::read(&v)).unwrap_or_default();
        let list = evi.register(LIST, Resource::DmList(all.shown(true)));
        if let Err(why) = &list {
            evi.log(&format!("no categories in the DM list: {why:?}"));
        }
        DmCategories { evi, state: Mutex::new(State { all, ..Default::default() }), list: list.ok() }
    }

    fn settings(&self, json: &str) {
        let v: Value = serde_json::from_str(json).unwrap_or_default();
        let desktop = v.get(SAVED).map(Categories::read).unwrap_or_default();
        let first = !desktop.categories.is_empty() && self.evi.load(SAVED).is_none();
        self.change(|g| {
            g.by_hand = v.get("order").and_then(Value::as_str) == Some("hand");
            if first && g.all.categories.is_empty() {
                g.all = desktop;
            }
        });
        self.show();
    }

    fn options(&self) -> Vec<Opt> {
        let orders = [("recent", "Latest message first"), ("hand", "Your own order")];
        vec![Opt::select("order", "Order inside categories", "With your own order, right-click a DM to move it up or down.", "recent", &orders)]
    }

    fn panel(&self) -> Vec<Row> {
        let g = self.lock();
        let mut rows: Vec<Row> = g.all.categories.iter().map(|c| Row::action(format!("edit:{}", c.id), &c.name, count(c.channels.len()), "Edit")).collect();
        if rows.len() < CATEGORIES {
            rows.push(Row::action("new", "New category", "You can also right-click a DM.", "Create"));
        }
        rows
    }

    fn pressed(&self, id: &str) {
        match id.strip_prefix("edit:") {
            Some(category) => self.open_edit(category),
            None => self.open_new(None),
        }
    }

    /// Next to Evi's own items for each category
    fn menu(&self, target: &MenuTarget) -> Vec<MenuItem> {
        let Some(channel) = dm(target).filter(|_| self.list.is_some()) else { return Vec::new() };
        let g = self.lock();
        let mut items = Vec::new();
        if let Some(c) = g.all.of(channel) {
            items.push(MenuItem::new("edit", &format!("Edit {}", c.name)));
        }
        if g.all.categories.len() < CATEGORIES {
            items.push(MenuItem::new("new", "New Category"));
        }
        items
    }

    fn menu_pressed(&self, id: &str, target: &MenuTarget) {
        let Some(channel) = dm(target) else { return };
        if id == "new" {
            return self.open_new(Some(channel));
        }
        let category = self.lock().all.of(channel).map(|c| c.id.clone());
        if let Some(category) = category {
            self.open_edit(&category);
        }
    }

    fn dialog(&self, id: &str) -> Option<Dialog> {
        let g = self.lock();
        let name = Opt::text("name", "Category name", "", &g.name, "Friends, Work, Gaming…").max(64);
        let mut d = match id {
            NEW => Dialog::new("New category").item(Item::text("Categories sit above your other DMs. Right-click any DM to add it to one.")).item(name),
            EDIT => {
                let at = g.all.categories.iter().position(|c| c.id == g.category)?;
                let mut d = Dialog::new("Edit category").item(name);
                if at > 0 {
                    d = d.item(Row::action("up", "Position", format!("{} of {}", at + 1, g.all.categories.len()), "Move up"));
                }
                d.item(Row { danger: true, ..Row::action("delete", "Delete", "Its DMs go back to your other DMs.", "Delete") })
            }
            _ => return None,
        };
        if let Some(wrong) = g.wrong {
            d = d.item(Item::text(wrong.words()));
        }
        Some(d.button(Button::new("cancel", "Cancel")).button(Button::new("done", if id == NEW { "Create" } else { "Save" }).primary()))
    }

    fn input(&self, dialog: &str, id: &str, value: &str) {
        match id {
            "name" => {
                let mut g = self.lock();
                g.name = value.into();
                g.wrong = None;
            }
            "done" => self.done(dialog),
            "cancel" => drop(self.evi.hide(dialog)),
            "up" => self.change(|g| g.all.shift(&g.category, -1)),
            "delete" => {
                self.change(|g| g.all.delete(&g.category));
                self.evi.hide(dialog);
            }
            _ => {}
        }
    }

    fn extension(&self, event: Event) -> Reply {
        let Event::Dms { tag: LIST, event } = event else { return Reply::Pass };
        self.change(|g| {
            let mut list = g.all.list(!g.by_hand);
            if list.apply(&event) {
                g.all.take(list);
            }
        });
        Reply::Handled
    }
}

export!(DmCategories);

#[cfg(test)]
mod tests {
    use super::*;
    use evi_plugin::extensions::ui::DmEvent;

    /// One test at a time: `Evi::for_tests` keeps one storage, and registers nothing
    fn plugin(settings: &str) -> (MutexGuard<'static, ()>, DmCategories) {
        static ALONE: Mutex<()> = Mutex::new(());
        let alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let evi = Evi::for_tests();
        evi.forget(SAVED);
        let p = DmCategories::new(evi);
        p.settings(settings);
        (alone, p)
    }

    const DESKTOP: &str = r#"{"categories":{"categories":[{"id":"a","name":"Friends","collapsed":false,"channels":["1","2"]},{"id":"b","name":"Work","collapsed":true,"channels":["3"]}]}}"#;

    fn names(p: &DmCategories) -> Vec<(String, String)> {
        p.lock().all.categories.iter().map(|c| (c.name.clone(), c.channels.join(" "))).collect()
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    fn on(channel: &str) -> MenuTarget {
        MenuTarget { kind: MenuKind::Channel, channel: Some(channel.into()), ..Default::default() }
    }

    #[test]
    fn a_new_one_from_a_dm() {
        let (_alone, p) = plugin("{}");
        p.menu_pressed("new", &on("5"));
        p.input(NEW, "done", "");
        assert!(p.dialog(NEW).unwrap().items.contains(&Item::text("Give it a name.")));
        p.input(NEW, "name", " Close   friends ");
        p.input(NEW, "done", "");
        assert_eq!(names(&p), pairs(&[("Close friends", "5")]));
        // Made from settings: nothing is added to it
        p.pressed("new");
        p.input(NEW, "name", "Work");
        p.input(NEW, "done", "");
        assert_eq!(names(&p), pairs(&[("Close friends", "5"), ("Work", "")]));
        let again = DmCategories::new(p.evi);
        assert_eq!(names(&again).len(), 2, "saved");
    }

    #[test]
    fn desktops_are_taken_over_once_then_edited() {
        let (_alone, p) = plugin(DESKTOP);
        assert_eq!(names(&p), pairs(&[("Friends", "1 2"), ("Work", "3")]));
        assert_eq!(p.panel().iter().map(|r| r.text.as_str()).collect::<Vec<_>>(), ["2 DMs", "1 DM", "You can also right-click a DM."]);
        p.menu_pressed("edit", &on("3"));
        p.input(EDIT, "up", "");
        p.input(EDIT, "name", "friends");
        p.input(EDIT, "done", "");
        assert_eq!(p.lock().wrong, Some(Wrong::Taken));
        p.input(EDIT, "name", "Job");
        p.input(EDIT, "done", "");
        assert_eq!(names(&p), pairs(&[("Job", "3"), ("Friends", "1 2")]));
        for id in ["a", "b"] {
            p.pressed(&format!("edit:{id}"));
            p.input(EDIT, "delete", "");
        }
        p.settings(DESKTOP);
        assert!(names(&p).is_empty(), "deleted stays deleted");
        assert!(p.dialog(EDIT).is_none());
    }

    #[test]
    fn evis_own_menu_items() {
        let (_alone, p) = plugin(DESKTOP);
        let send = |event| assert_eq!(p.extension(Event::Dms { tag: LIST, event }), Reply::Handled);
        send(DmEvent::MoveChannel { id: 9, section: Some("b".into()), target: None, after: true });
        send(DmEvent::MoveChannel { id: 1, section: None, target: None, after: false });
        send(DmEvent::Toggle("a".into()));
        send(DmEvent::Toggle("gone".into()));
        assert_eq!(names(&p), pairs(&[("Friends", "2"), ("Work", "3 9")]));
        assert!(p.lock().all.categories[0].collapsed);
        assert_eq!(p.evi.load(SAVED), Some(p.lock().all.text()));
    }

    #[test]
    fn only_on_dms() {
        assert_eq!(dm(&on("5")), Some("5"));
        assert_eq!(dm(&MenuTarget { guild: Some("50".into()), ..on("5") }), None);
        assert_eq!(dm(&MenuTarget { kind: MenuKind::User, user: Some("7".into()), ..Default::default() }), None);
        assert_eq!(dm(&MenuTarget { kind: MenuKind::Message, ..on("5") }), None);
    }
}
