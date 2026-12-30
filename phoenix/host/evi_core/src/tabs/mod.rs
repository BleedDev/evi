//! One file per tab group; each keeps its own state in Ui (ui.rs `tabs` field).

pub mod store;
pub mod inbox;
pub mod consent;
pub mod themes;
pub mod quickcss;
pub mod editor;
pub mod wallpaper;
pub mod general;
pub mod developer;
pub mod dev_review;
pub mod dev_people;
pub mod advanced;

#[derive(Default)]
pub struct Tabs {
    pub store: store::State,
    pub inbox: inbox::State,
    pub consent: consent::State,
    pub themes: themes::State,
    pub quickcss: quickcss::State,
    pub editor: editor::State,
    pub wallpaper: wallpaper::State,
    pub general: general::State,
    pub advanced: advanced::State,
    pub developer: developer::State,
}
