//! One view in each of Phoenix's places: a joined bar above the message box, a styled line, and icons that move,
//! either always or while they're pointed at or the plugin's window is open.
use evi_plugin::extensions::{
    ui::{Badge, ButtonStyle, Change, Image, Justify, Mount, Node, TextStyle, Widget},
    Event, Handle, Input, Reply, Resource,
};
use evi_plugin::{Evi, Plugin};

const WINDOW: &str = "icons";

fn svg(inside: String) -> String {
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round">{inside}</svg>"#)
}

fn spinner() -> Image {
    let turned = |i| svg(format!(r#"<path transform="rotate({} 12 12)" d="M12 3a9 9 0 0 1 9 9"/>"#, i * 15));
    Image::Frames { svgs: (0..24).map(turned).collect(), frame_ms: 40 }
}

fn lid() -> Image {
    let lifted = |i| svg(format!(r#"<path d="M5 10v10h14V10"/><path transform="rotate(-{i} 4 7)" d="M4 7h16"/>"#));
    Image::Cued { svgs: (0..=20).map(lifted).collect(), frame_ms: 12 }
}

/// A row without a gap is one joined bar
fn bar() -> Node {
    let button = |tag, label: &str, icon, active| {
        Node::new(tag, Widget::Button { label: label.into(), icon, style: ButtonStyle::Secondary, active, disabled: false, active_rgb: None })
    };
    Node::row(0).child(Node::icon(1, spinner())).child(button(2, "Open", Some(lid()), false)).child(button(3, "On", None, true))
}

fn line() -> Node {
    let title = Node::new(0, Widget::Text { value: "1.2k".into(), style: TextStyle::Title, rgb: None });
    Node::row(0).justify(Justify::Center).gap(10.0)
        .child(Node::icon(1, spinner()).size(20.0, 20.0).colour(0xff23_a55a))
        .child(title.tip("1,234 members"))
        .child(Node::icon(2, lid()).size(20.0, 20.0))
}

struct Icons {
    evi: Evi,
    _views: Vec<Handle>,
}

impl Plugin for Icons {
    fn new(evi: Evi) -> Self {
        let window = Node::column(0).pad(24.0).child(Node::icon(1, spinner()).size(48.0, 48.0));
        let views = [
            (Mount::HeaderActions, Node::icon(2, lid())),
            (Mount::ComposerActions, Node::icon(2, spinner()).tip("A look of its own").hover(Change::text(0xff23_a55a)).badge(Badge::Count(3))),
            (Mount::AboveComposer, bar()),
            (Mount::MemberList, line()),
            (Mount::UserPanel, line()),
            (Mount::ServerList, Node::icon(2, lid()).press().tip("Moving icons")),
            (Mount::Dialog { id: WINDOW.into() }, window),
        ];
        let views = (0..).zip(views).filter_map(|(tag, (at, root))| {
            let name = format!("{at:?}");
            let view = Resource::View { at, root };
            // An older Evi may not have the place, or not all of what's in the view
            if let Err(why) = evi.probe(&view) {
                evi.log(&format!("no {name}: {why:?}"));
            }
            evi.register(tag, view).ok()
        });
        Self { evi, _views: views.collect() }
    }

    fn extension(&self, event: Event) -> Reply {
        if let Event::Input { node: 2, input: Input::Press | Input::Header(_), .. } = event {
            self.evi.show(WINDOW);
            return Reply::Handled;
        }
        Reply::Pass
    }
}

evi_plugin::export!(Icons);
