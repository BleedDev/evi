//! A window of its own design: a list with a search field and pages. "Contacts" in the plugin's settings
//! opens it.
use evi_plugin::extensions::{ui::*, Event, Handle, Input, Reply, Resource};
use evi_plugin::{Evi, Plugin, Token};
use std::sync::{Mutex, MutexGuard};

const WINDOW: &str = "contacts";
const NAMES: [&str; 14] = ["Robin", "Ash", "Kim", "Quinn", "Sky", "Alex", "Sam", "Max", "Noor", "Jules", "Ada", "Lin", "Toni", "Someone whose name is too long for its line, so it ends in three dots"];
const ROW: f32 = 56.0;
const CLOSE: &str = "M17.3 18.7a1 1 0 0 0 1.4-1.4L13.42 12l5.3-5.3a1 1 0 0 0-1.42-1.4L12 10.58l-5.3-5.3a1 1 0 0 0-1.4 1.42L10.58 12l-5.3 5.3a1 1 0 1 0 1.42 1.4L12 13.42l5.3 5.3Z";
const BACK: &str = "M14.7 5.3a1 1 0 0 1 0 1.4L9.42 12l5.3 5.3a1 1 0 0 1-1.42 1.4l-6-6a1 1 0 0 1 0-1.4l6-6a1 1 0 0 1 1.42 0Z";
const NEXT: &str = "M9.3 5.3a1 1 0 0 0 0 1.4l5.29 5.3-5.3 5.3a1 1 0 1 0 1.42 1.4l6-6a1 1 0 0 0 0-1.4l-6-6a1 1 0 0 0-1.42 0Z";

fn strong() -> Paint { Paint::token(Token::TEXT_STRONG, 0xfff2f3f5) }
fn subtle() -> Paint { Paint::token("text-subtle", 0xffb5bac1) }
fn hover() -> Paint { Paint::token("interactive-background-hover", 0x1f97979f) }
fn divider() -> Paint { Paint::token("border-subtle", 0x1f97979f) }

fn icon_button(tag: u32, path: &str, tip: &str) -> Node {
    Node::icon(tag, Image::paths([path])).size(32.0, 32.0).pad(7.0).radius(8.0)
        .colour(Paint::token("interactive-text-default", 0xffb5bac1))
        .press().hover(Change::fill(hover()).colour(strong())).tip(tip)
}

fn row(n: usize, name: &str) -> Node {
    let line = Node::row(0).height(ROW).align(Align::Center).gap(12.0).pad((0.0, 16.0)).hover(Change::fill(hover()))
        .child(Node::text(0, &name[..1]).size(32.0, 32.0).pad((6.0, 0.0)).radius(16.0).background(Paint::token("brand-500", 0xff5865f2)).colour(0xffffffff).font(14.0, 600, 20.0).text_align(TextAlign::Center))
        .child(Node::column(0).grow()
            .child(Node::text(0, name).font(16.0, 500, 20.0).colour(strong()).lines(1))
            .child(Node::runs(0, [Run::new("Contact "), Run::new(format!("no. {}", n + 1)).weight(600)]).font(12.0, 400, 16.0).colour(subtle())));
    if n > 0 { line.border_sides((1.0, 0.0, 0.0, 0.0), divider()) } else { line }
}

struct State { query: String, page: usize, rows: usize }

pub struct Contacts { evi: Evi, state: Mutex<State>, window: Mutex<Option<Handle>>, _settings: Option<Handle> }

impl Contacts {
    fn state(&self) -> MutexGuard<'_, State> { self.state.lock().unwrap_or_else(|e| e.into_inner()) }

    fn view(&self) -> Resource {
        let s = self.state();
        let query = s.query.to_lowercase();
        let found: Vec<&str> = NAMES.into_iter().filter(|n| n.to_lowercase().contains(&query)).collect();
        let pages = found.len().div_ceil(s.rows).max(1);
        let page = s.page.min(pages - 1);
        let rows = found.iter().skip(page * s.rows).take(s.rows).enumerate().map(|(n, name)| row(n, name));
        let nothing = found.is_empty().then(|| Node::text(0, "No one by that name").pad(24.0).text_align(TextAlign::Center).font(14.0, 400, 18.0).colour(subtle()));

        let root = Node::column(1).size(440.0, 480.0).radius(16.0).background(Paint::token("background-surface-high", 0xff242429))
            .border(divider()).shadow(Shadow::High)
            .child(Node::row(0).pad((20.0, 20.0, 12.0)).align(Align::Center)
                .child(Node::text(0, "Contacts").grow().font(20.0, 600, 24.0).colour(strong()))
                .child(icon_button(2, CLOSE, "Close")))
            .child(Node::search(3, &s.query, "Search").margin((0.0, 20.0, 12.0)))
            .child(Node::column(4).grow().clip().tell_size().margin((0.0, 20.0)).radius(12.0).background(Paint::token("background-mod-subtle", 0x1f97979f))
                .children(rows).children(nothing))
            .child(Node::row(0).align(Align::Center).gap(8.0).pad((12.0, 20.0, 20.0)).font(14.0, 400, 18.0).colour(subtle())
                .child(icon_button(5, BACK, "Previous page").disabled(page == 0))
                .child(Node::text(0, format!("Page {} of {pages}", page + 1)).tabular())
                .child(icon_button(6, NEXT, "Next page").disabled(page + 1 == pages))
                .child(Node::row(0).grow())
                .child(Node::button(7, "Done", ButtonStyle::Primary)));
        Resource::View { at: Mount::Dialog { id: WINDOW.into() }, root }
    }

    fn redraw(&self) {
        if let Some(window) = &*self.window.lock().unwrap_or_else(|e| e.into_inner()) {
            let _ = window.update(self.view());
        }
    }
}

impl Plugin for Contacts {
    fn new(evi: Evi) -> Self {
        let mut contacts = Self { evi, state: Mutex::new(State { query: String::new(), page: 0, rows: 5 }), window: Mutex::default(), _settings: None };
        // An Evi from before there were such windows answers `Protocol`, as it can't read the view
        let label = match evi.probe(&contacts.view()) {
            Ok(()) => {
                *contacts.window.lock().unwrap() = evi.register(0, contacts.view()).ok();
                "Contacts"
            }
            Err(_) => "Contacts need a newer Evi",
        };
        let settings = Resource::View { at: Mount::SettingsPage, root: Node::button(1, label, ButtonStyle::Secondary) };
        contacts._settings = evi.register(1, settings).ok();
        contacts
    }

    fn extension(&self, event: Event) -> Reply {
        let Event::Input { tag, node, input, .. } = event else { return Reply::Pass };
        match (tag, node, input) {
            (1, 1, Input::Press) => return if self.evi.show(WINDOW) { Reply::Handled } else { Reply::Pass },
            (0, 2 | 7, Input::Press) => {
                self.evi.hide(WINDOW);
            }
            (0, 1, Input::Closed) => {
                // The user closed it: the next time it starts from the top
                let mut s = self.state();
                (s.query, s.page) = (String::new(), 0);
            }
            (0, 3, Input::Input(text) | Input::Submit(text)) => {
                let mut s = self.state();
                (s.query, s.page) = (text, 0);
            }
            (0, 4, Input::Size { height, .. }) => self.state().rows = ((height / ROW) as usize).max(1),
            (0, 5, Input::Press) => {
                let mut s = self.state();
                s.page = s.page.saturating_sub(1);
            }
            (0, 6, Input::Press) => self.state().page += 1,
            _ => return Reply::Pass,
        }
        self.redraw();
        Reply::Handled
    }
}

evi_plugin::export!(Contacts);
