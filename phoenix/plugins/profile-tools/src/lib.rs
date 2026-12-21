//! Account age inside Phoenix's profile badge strip and user menu.
use evi_plugin::{
    extensions::{
        menus::{Clip, Row},
        ui::{Decorate, Glyph, Image, Menu, MenuEntry, Piece, Rendered},
        Event, Handle, MenuEvent, Reply, Resource,
    },
    links::created_utc,
    Evi, Place, Plugin, Slot,
};
use std::num::NonZeroU64;
const MENU: u32 = 1;
const BADGE: u32 = 2;
const CALENDAR: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill-rule="evenodd" d="M6 2h2v3h8V2h2v3h3v16H3V5h3z M5 10v9h14v-9z M8 12h3v3H8z M13 12h3v3h-3z"/></svg>"#;
pub struct Tools {
    _handles: Vec<Handle>,
}
fn menu(id: NonZeroU64) -> Vec<Row> {
    vec![
        Row::group(format!("Joined Discord {}", created_utc(id)), Row::timestamps(id).into()),
        Row::Copy(Clip::Profile(id)),
        Row::Copy(Clip::Id(id)),
    ]
}
fn badge(id: NonZeroU64) -> Rendered {
    Rendered {
        pieces: vec![Piece {
            text: format!("Discord member since {}", created_utc(id)),
            icons: vec![Glyph {
                image: Image::Svg(CALENDAR.into()),
                argb: Some(0xff91a4fa),
                fallback: None,
            }],
            ..Piece::default()
        }],
        ..Rendered::default()
    }
}
impl Plugin for Tools {
    fn new(evi: Evi) -> Self {
        let mut handles = Vec::new();
        for place in [Place::Profile, Place::ProfilePopout] {
            if let Ok(h) = evi.register(
                BADGE,
                Resource::Decorator {
                    target: Decorate::Person {
                        place,
                        slot: Slot::ProfileBadges,
                    },
                    priority: 10,
                },
            ) {
                handles.push(h);
            }
        }
        if let Ok(h) = evi.register(MENU, Resource::Menu(MenuEntry::dynamic(Menu::User, "Profile tools"))) {
            handles.push(h);
        }
        Self { _handles: handles }
    }
    fn extension(&self, event: Event) -> Reply {
        match event {
            Event::Menu {
                tag: MENU,
                event: MenuEvent::Children,
                id,
                ..
            } => NonZeroU64::new(id).map_or(Reply::Hidden, |id| Reply::MenuTree(menu(id))),
            Event::Render { tag: BADGE, id } => NonZeroU64::new(id).map_or(Reply::Pass, |id| Reply::Render(badge(id))),
            _ => Reply::Pass,
        }
    }
}
evi_plugin::export!(Tools);
#[test]
fn same_creation_date_in_both_places() {
    let id = NonZeroU64::MIN;
    assert!(badge(id).pieces[0].text.ends_with(&created_utc(id)));
    let Row::Group { label, children, .. } = &menu(id)[0] else {
        panic!()
    };
    assert!(label.ends_with(&created_utc(id)));
    assert_eq!(children, &Row::timestamps(id));
}
