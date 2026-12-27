//! The timezone picker, and the people list under the plugin's settings.

use evi_plugin::extensions::ui::{Align, Change, Image, Mount, Node, Paint, Shadow, TextAlign};
use evi_plugin::extensions::Resource;

use crate::clock::Clock;
use crate::strings::{t, tv};
use crate::zones::{self, offset_label, Zone};

/// The dialog that sets a zone
pub const PICK: &str = "pick";

/// Nodes of the picker; from `FIRST` on the zones, by their place in `zones::all`
pub const ROOT: u32 = 1;
pub const CLOSE: u32 = 2;
pub const SEARCH: u32 = 3;
const LIST: u32 = 4;
pub const FIRST: u32 = 100;

fn token(name: &str, or: impl Into<Paint>) -> Paint { Paint::token(name, or) }
fn strong() -> Paint { token("text-strong", 0xfff2_f3f5) }
fn normal() -> Paint { token("text-default", 0xffdb_dee1) }
fn subtle() -> Paint { token("text-subtle", 0xffb5_bac1) }
fn muted() -> Paint { token("text-muted", 0xff94_9ba4) }
fn hover() -> Paint { token("background-mod-subtle", 0x0fff_ffff) }

/// Who a zone is picked for, and how far that got
pub struct Picker<'a> {
    pub name: &'a str,
    pub current: Option<&'static Zone>,
    pub query: &'a str,
    pub clock: &'a Clock,
    pub now_ms: i64,
}

impl Picker<'_> {
    pub fn view(&self) -> Resource {
        let hint = match self.current {
            Some(zone) => tv("picker.now", &[("city", &zone.city()), ("time", &self.clock.time(zone, self.now_ms, true))]),
            None => t("picker.hint").into(),
        };
        let x = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M6 6l12 12M18 6L6 18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/></svg>"#;
        let close = Node::icon(CLOSE, Image::Svg(x.into())).size(32.0, 32.0).pad(6.0).radius(8.0).colour(token("interactive-text-default", 0xffb5_bac1))
            .press().hover(Change::fill(hover()).colour(token("interactive-text-hover", 0xffdb_dee1)));
        let head = Node::row(0).rigid().align(Align::Start).gap(16.0).pad((20.0, 20.0, 12.0))
            .child(Node::column(0).grow()
                .child(Node::text(0, tv("picker.title", &[("name", self.name)])).font(20.0, 600, 24.0).colour(strong()))
                .child(Node::text(0, hint).margin((4.0, 0.0, 0.0, 0.0)).font(14.0, 400, 18.0).colour(muted())))
            .child(close);
        // The frame around the text turns blue while it's typed in
        let field = Node::row(0).height(40.0).radius(8.0).border(token("input-border-default", 0x14ff_ffff)).background(token("input-background-default", 0xff1e_1f22))
            .child(Node::bare_field(SEARCH, self.query, t("picker.placeholder")).grow().height(38.0).pad((0.0, 12.0)).font(16.0, 400, 20.0).colour(normal()).focused());
        let search = Node::column(0).rigid().pad((0.0, 20.0, 12.0)).border_sides((0.0, 0.0, 1.0, 0.0), token("border-subtle", 0x0fff_ffff)).child(field);

        let found = zones::search(self.query, self.now_ms.div_euclid(1000));
        let nothing = found.is_empty().then(|| {
            Node::text(0, tv("picker.empty", &[("query", self.query)])).margin((16.0, 12.0)).font(14.0, 400, 18.0).colour(muted())
        });
        let list = Node::column(LIST).grow().scroll().options().pad(8.0).children(nothing).children(found.into_iter().filter_map(|zone| self.option(zone)));
        let root = Node::column(ROOT).width(520.0).height(600.0).radius(12.0).clip().shadow(Shadow::High)
            .background(token("modal-background", 0xff31_3338)).border(token("border-subtle", 0)).colour(normal())
            .child(head).child(search).child(list);
        Resource::View { at: Mount::Dialog { id: PICK.into() }, root }
    }

    fn option(&self, zone: &'static Zone) -> Option<Node> {
        let nth = zones::all().iter().position(|z| z.id == zone.id)? as u32;
        let current = self.current.is_some_and(|c| c.id == zone.id);
        let mut city = Node::row(0).align(Align::Center)
            .child(Node::text(0, zone.city()).min_width(0.0).font(15.0, 400, 20.0).colour(strong()).lines(1));
        if self.clock.yours(zone) {
            city = city.child(Node::text(0, t("picker.you")).rigid().margin((0.0, 0.0, 0.0, 6.0)).pad((1.0, 5.0)).radius(4.0).font(11.0, 600, 14.0)
                .background(token("background-mod-normal", 0x14ff_ffff)).colour(muted()));
        }
        let region = Some(zone.region()).filter(|r| !r.is_empty()).map(|r| Node::text(0, r).font(12.0, 400, 16.0).colour(muted()).lines(1));
        let side = |text: String| Node::text(0, text).width(72.0).rigid().text_align(TextAlign::End).tabular().lines(1);
        // The bar on the current one lies over its edge and takes no room
        let bar = if current { 3.0 } else { 0.0 };
        let row = Node::row(FIRST + nth).rigid().align(Align::Center).gap(12.0).pad((8.0, 10.0, 8.0, 10.0 - bar)).radius(6.0).press().hover(Change::fill(hover()))
            .child(Node::column(0).grow().child(city).children(region))
            .child(side(offset_label(self.clock.offset(zone, self.now_ms))).font(13.0, 400, 16.0).colour(muted()))
            .child(side(self.clock.time(zone, self.now_ms, false)).font(14.0, 500, 18.0));
        Some(if current { row.border_sides((0.0, 0.0, 0.0, bar), token("background-brand", 0xff58_65f2)) } else { row })
    }
}

/// The picker while nobody's zone is being picked
pub fn closed() -> Resource {
    Resource::View { at: Mount::Dialog { id: PICK.into() }, root: Node::column(ROOT).size(520.0, 600.0) }
}

/// The nodes of a person's two links in the list
pub fn change(nth: usize) -> u32 { 10 + nth as u32 * 2 }
pub fn remove(nth: usize) -> u32 { 11 + nth as u32 * 2 }

/// Everyone with a zone: (name, where and what time it is there)
pub fn people(list: &[(String, String)]) -> Resource {
    let link = |tag: u32, text: &'static str, colour: Paint| {
        Node::text(tag, text).rigid().font(14.0, 400, 14.0).colour(colour).press().hover(Change::new().underline())
    };
    let rows = list.iter().enumerate().map(|(n, (name, there))| {
        Node::row(0).align(Align::Center).gap(10.0).pad((6.0, 0.0)).font(14.0, 400, 14.0).border_sides((0.0, 0.0, 1.0, 0.0), token("border-subtle", 0x0aff_ffff))
            .child(Node::text(0, name).grow().colour(normal()).lines(1))
            .child(Node::text(0, there).rigid().colour(muted()).tabular())
            .child(link(change(n), t("saved.change"), token("text-link", 0xff00_a8fc)))
            .child(link(remove(n), t("saved.remove"), token("text-feedback-critical", 0xfff2_3f43)))
    });
    let below = if list.is_empty() {
        Node::text(0, t("saved.nobody")).font(14.0, 400, 18.0).colour(subtle()).pretty()
    } else {
        Node::column(0).margin((8.0, 0.0, 0.0, 0.0)).children(rows)
    };
    let root = Node::column(ROOT).child(Node::text(0, t("saved.people")).font(16.0, 500, 20.0).colour(strong())).child(below);
    Resource::View { at: Mount::SettingsPage, root }
}
