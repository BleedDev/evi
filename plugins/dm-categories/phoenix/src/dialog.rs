//! The window that names a new category or renames one, as desktop draws it.

use evi_plugin::extensions::ui::*;
use evi_plugin::Token;

use crate::categories::{Wrong, NAME};
use crate::strings::t;

/// Its `Mount::Dialog`
pub const WINDOW: &str = "name";

/// What can be pressed or typed in
pub const CLOSE: u32 = 2;
pub const FIELD: u32 = 3;
pub const CANCEL: u32 = 4;
pub const DONE: u32 = 5;

/// An x of two strokes as wide as desktop's, 2 by 24 with round ends
const CROSS: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M6 6l12 12M18 6L6 18"/></svg>"#;

/// Discord's stylesheet has no such names as `interactive-normal` or `input-background` any more: on desktop these
/// are what comes after them, made for dark themes. A light one gets Discord's own, or nothing could be read.
fn only_dark(light: &str, dark: u32) -> Paint {
    Paint::light_dark(Paint::token(light, dark), dark)
}

fn text() -> Paint { Paint::token("text-default", 0xffdb_dee1) }
fn muted() -> Paint { Paint::token(Token::TEXT_MUTED, 0xff94_9ba4) }
fn focus() -> Paint { Paint::Argb(0xff58_65f2) }

fn button(tag: u32, label: &str, fill: Paint, hover: Paint, colour: Paint) -> Node {
    Node::text(tag, label).height(38.0).pad((9.0, 16.0)).radius(8.0).font(14.0, 500, 20.0).text_align(TextAlign::Center).lines(1).rigid()
        .colour(colour).background(fill).press().hover(Change::fill(hover)).down(Change::scaled(0.97)).ease(150).ring(focus())
}

/// `renaming`: a category there is, which has a name already
pub fn view(renaming: bool, name: &str, wrong: Option<Wrong>) -> Node {
    let title = t(if renaming { "dialog.rename" } else { "dialog.new" });
    let subtle = Paint::token("border-subtle", 0);
    let close = Node::icon(CLOSE, Image::Svg(CROSS.into())).size(32.0, 32.0).pad(6.0).radius(8.0)
        .colour(only_dark("interactive-icon-default", 0xffb5_bac1)).press()
        .hover(Change::fill(only_dark("interactive-background-hover", 0x0fff_ffff)).colour(only_dark("interactive-icon-hover", 0xffdb_dee1)))
        .ring(focus());
    let head = Node::row(0).align(Align::Center).justify(Justify::Between).gap(16.0).pad((16.0, 16.0, 0.0, 20.0))
        .child(Node::text(0, title).font(20.0, 600, 24.0).colour(Paint::token(Token::TEXT_STRONG, 0xfff2_f3f5)))
        .child(close);

    let danger = Paint::token("status-danger", 0xfff2_3f43);
    let hint = (!renaming).then(|| Node::text(0, t("dialog.hint")).margin((0.0, 0.0, 8.0)).font(14.0, 400, 18.0).colour(muted()).pretty());
    let label = Node::text(0, t("dialog.label")).margin((8.0, 0.0, 8.0)).font(14.0, 500, 14.0);
    let field = Node::field(FIELD, name, t("dialog.placeholder")).pad((0.0, 10.0)).font(15.0, 400, 20.0).colour(text())
        .background(only_dark("input-background-default", 0xff1e_1f22))
        .border(if wrong.is_some() { danger.clone() } else { subtle.clone() })
        .limit(NAME as u16).focused().ring(focus());
    let error = wrong.map(|w| Node::text(0, t(w.key())).margin((8.0, 0.0, 0.0)).font(14.0, 400, 18.0).colour(Paint::token("text-feedback-critical", danger)));
    let foot = Node::row(0).justify(Justify::End).gap(8.0).margin((24.0, 0.0, 0.0))
        .child(button(CANCEL, t("dialog.cancel"), only_dark("control-secondary-background-default", 0x14ff_ffff), only_dark("control-secondary-background-hover", 0x1fff_ffff), text()))
        .child(button(DONE, t(if renaming { "dialog.rename" } else { "dialog.create" }), 0xff58_65f2.into(), 0xff46_54c0.into(), 0xffff_ffff.into()));

    Node::column(1).width(420.0).radius(12.0).background(Paint::token("modal-background", 0xff31_3338)).border(subtle).shadow(Shadow::High).colour(text())
        .child(head)
        .child(Node::column(0).pad((8.0, 20.0, 20.0)).children(hint).child(label).child(field).children(error).child(foot))
}

#[cfg(test)]
mod tests {
    use super::*;
    use evi_plugin::extensions::Resource;

    #[test]
    fn evi_takes_it() {
        for (renaming, wrong) in [(false, None), (true, Some(Wrong::Taken)), (false, Some(Wrong::Empty))] {
            let view = Resource::View { at: Mount::Dialog { id: WINDOW.into() }, root: view(renaming, "Friends", wrong) };
            assert_eq!(view.validate(), Ok(()));
        }
    }
}
