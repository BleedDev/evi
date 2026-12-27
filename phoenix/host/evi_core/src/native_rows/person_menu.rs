//! A right-click on someone in a row icon's popup. Phoenix opens its own person menu from an element's
//! listener, and a popup on Evi's layer has none, so this is one of Evi's with what can be done here.
use crate::plugins;
use evi_plugin::{links::Destination, MenuKind, MenuTarget};
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex, MutexGuard};

const MAX_ITEMS: usize = 16;

#[derive(Clone, Debug, PartialEq)]
enum Act {
    Profile,
    Message(Destination),
    Plugin { id: String, item: String },
    CopyId,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Item {
    pub label: String,
    pub subtext: Option<String>,
    pub danger: bool,
    /// Discord's ID picture at the end
    pub id: bool,
    /// A line above it
    pub apart: bool,
    act: Act,
}

pub(crate) struct Menu {
    /// Client pixels
    pub at: (i32, i32),
    pub items: Vec<Item>,
    person: NonZeroU64,
    target: String,
}

struct Open {
    menu: Arc<Menu>,
    area: [f32; 4],
    rows: Vec<[f32; 4]>,
    mouse: (i32, i32),
    pressed: Option<usize>,
}

static OPEN: Mutex<Option<Open>> = Mutex::new(None);

fn open_menu() -> MutexGuard<'static, Option<Open>> {
    OPEN.lock().unwrap_or_else(|e| e.into_inner())
}

/// Discord's own words, by its language setting
fn words(language: &str) -> [&'static str; 3] {
    match language.split('-').next().unwrap_or_default() {
        "de" => ["Profil", "Nachricht", "Nutzer-ID kopieren"],
        "es" => ["Perfil", "Mensaje", "Copiar ID de usuario"],
        "fr" => ["Profil", "Message", "Copier l\u{2019}identifiant de l\u{2019}utilisateur"],
        "ja" => ["\u{30d7}\u{30ed}\u{30d5}\u{30a3}\u{30fc}\u{30eb}", "\u{30e1}\u{30c3}\u{30bb}\u{30fc}\u{30b8}", "\u{30e6}\u{30fc}\u{30b6}\u{30fc}ID\u{3092}\u{30b3}\u{30d4}\u{30fc}"],
        "pl" => ["Profil", "Wiadomo\u{15b}\u{107}", "Kopiuj ID u\u{17c}ytkownika"],
        "pt" => ["Perfil", "Mensagem", "Copiar ID do usu\u{e1}rio"],
        "ru" => ["\u{41f}\u{440}\u{43e}\u{444}\u{438}\u{43b}\u{44c}", "\u{421}\u{43e}\u{43e}\u{431}\u{449}\u{435}\u{43d}\u{438}\u{435}", "\u{41a}\u{43e}\u{43f}\u{438}\u{440}\u{43e}\u{432}\u{430}\u{442}\u{44c} ID \u{43f}\u{43e}\u{43b}\u{44c}\u{437}\u{43e}\u{432}\u{430}\u{442}\u{435}\u{43b}\u{44f}"],
        "tr" => ["Profil", "Mesaj", "Kullan\u{131}c\u{131} ID\u{2019}sini Kopyala"],
        _ => ["Profile", "Message", "Copy User ID"],
    }
}

fn items(language: &str, dm: Option<NonZeroU64>, developer: bool, theirs: Vec<(String, crate::menus::Entry)>) -> Vec<Item> {
    let [profile, message, copy] = words(language);
    let own = |label: &str, act| Item { label: label.into(), subtext: None, danger: false, id: false, apart: false, act };
    let mut items = vec![own(profile, Act::Profile)];
    items.extend(dm.map(|channel| own(message, Act::Message(Destination { guild: None, channel, message: None }))));
    let first = items.len();
    let plain = theirs.into_iter().filter(|(_, e)| e.children.is_empty() && e.destination.is_none() && !e.disabled && !e.separator);
    items.extend(plain.take(MAX_ITEMS).map(|(id, e)| Item {
        subtext: e.item.subtext.clone(),
        danger: e.item.danger,
        ..own(&e.item.label, Act::Plugin { id, item: e.item.id })
    }));
    if let Some(item) = items.get_mut(first) {
        item.apart = true;
    }
    if developer {
        items.push(Item { id: true, apart: true, ..own(copy, Act::CopyId) });
    }
    items
}

/// Plugins and Phoenix's files are asked meanwhile, so neither thread that draws waits for them
fn on_a_thread(job: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().name("evi menu".into()).spawn(job);
}

pub(crate) fn open(person: NonZeroU64, at: (i32, i32)) {
    if crate::discord::confirmed().is_none() {
        return;
    }
    on_a_thread(move || {
        let target = MenuTarget { kind: MenuKind::User, user: Some(person.to_string()), ..Default::default() }.line();
        let dm = crate::discord::unique_dm(person.get()).and_then(NonZeroU64::new);
        let items = items(&crate::stores::language().unwrap_or_default(), dm, crate::stores::developer_mode(), plugins::menu_items(&target));
        *open_menu() = Some(Open { menu: Arc::new(Menu { at, items, person, target }), area: [0.0; 4], rows: Vec::new(), mouse: at, pressed: None });
        // The popup it was opened in goes
        super::tips::mouse(None);
        crate::render::wake();
    });
}

pub(crate) fn close() -> bool {
    let was_open = open_menu().take().is_some();
    if was_open {
        crate::render::wake();
    }
    was_open
}

impl Open {
    fn row(&self) -> Option<usize> {
        self.rows.iter().position(|r| super::tips::within(*r, self.mouse))
    }
}

/// The menu and the row the mouse is on
pub(crate) fn current() -> Option<(Arc<Menu>, Option<usize>)> {
    open_menu().as_ref().map(|o| (o.menu.clone(), o.row()))
}

pub(crate) fn shown(area: [f32; 4], rows: Vec<[f32; 4]>) {
    if let Some(open) = open_menu().as_mut() {
        (open.area, open.rows) = (area, rows);
    }
}

pub(crate) fn on_menu() -> bool {
    open_menu().as_ref().is_some_and(|o| super::tips::within(o.area, o.mouse))
}

pub(crate) fn on_item() -> bool {
    open_menu().as_ref().is_some_and(|o| o.row().is_some())
}

pub(crate) fn moved(at: (i32, i32)) -> bool {
    let mut guard = open_menu();
    let Some(open) = guard.as_mut() else { return false };
    let before = open.row();
    open.mouse = at;
    if open.row() != before {
        crate::render::wake();
    }
    super::tips::within(open.area, at)
}

/// True for a press the menu keeps. One anywhere else closes it and goes where it was meant.
pub(crate) fn press() -> bool {
    if !on_menu() {
        close();
        return false;
    }
    if let Some(open) = open_menu().as_mut() {
        open.pressed = open.row();
    }
    true
}

pub(crate) fn release() -> bool {
    let chosen = {
        let mut guard = open_menu();
        let Some(open) = guard.as_mut() else { return false };
        let pressed = open.pressed.take();
        match pressed.filter(|p| open.row() == Some(*p)) {
            Some(at) => (open.menu.clone(), at),
            None => return super::tips::within(open.area, open.mouse),
        }
    };
    close();
    on_a_thread(move || chosen.0.choose(chosen.1));
    true
}

impl Menu {
    fn choose(&self, item: usize) {
        match &self.items[item].act {
            Act::Profile => crate::handoff::open_yourself(crate::handoff::Place::Person(self.person)),
            Act::Message(dm) => crate::handoff::open_yourself(crate::handoff::Place::Chat(*dm)),
            Act::Plugin { id, item } => plugins::menu_pressed(id, item, &self.target),
            Act::CopyId => {
                crate::tabs::advanced::set_clipboard(&self.person.to_string());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use evi_plugin::MenuItem;

    #[test]
    fn what_can_be_done_with_someone() {
        let labels = |items: &[Item]| items.iter().map(|i| (i.label.clone(), i.apart)).collect::<Vec<_>>();
        assert_eq!(labels(&items("en-GB", None, false, vec![])), [("Profile".into(), false)]);
        let theirs = vec![
            ("p".to_string(), MenuItem::new("x", "In voice").subtext("muted").into()),
            ("p".to_string(), crate::menus::Entry::group(MenuItem::new("g", "More"), vec![MenuItem::new("y", "One").into()])),
        ];
        let all = items("de", NonZeroU64::new(7), true, theirs);
        assert_eq!(labels(&all), [("Profil".into(), false), ("Nachricht".into(), false), ("In voice".into(), true), ("Nutzer-ID kopieren".into(), true)]);
        assert_eq!((all[2].subtext.as_deref(), &all[2].act), (Some("muted"), &Act::Plugin { id: "p".into(), item: "x".into() }));
        for language in ["de", "es-419", "fr", "ja", "pl", "pt-BR", "ru", "tr"] {
            assert_ne!(words(language), words("en-US"), "{language}");
        }
    }

    #[test]
    fn a_click_elsewhere_closes_it() {
        let menu = Menu { at: (100, 100), items: items("en-US", None, false, vec![]), person: NonZeroU64::MIN, target: String::new() };
        *open_menu() = Some(Open { menu: Arc::new(menu), area: [100.0, 100.0, 290.0, 150.0], rows: vec![[108.0, 108.0, 282.0, 140.0]], mouse: (100, 100), pressed: None });
        assert!(moved((104, 104)) && on_menu() && !on_item());
        assert!(press() && release(), "its edge does nothing");
        assert!(moved((120, 120)) && on_item() && current().unwrap().1 == Some(0));
        assert!(press());
        assert!(!moved((400, 120)));
        assert!(!release() && current().is_some(), "let go elsewhere");
        assert!(!press() && current().is_none());
        assert!(!close());
    }
}
