//! One renderer per Phoenix row. Plugins supply ordinary SDK marks; none owns a
//! Phoenix element or retains a pointer into its layout arena.
use crate::plugins::people::{self, Mark};
use evi_plugin::{InlineRow, Place, Slot};
use resvg::tiny_skia::Pixmap;
use std::{
    cell::RefCell,
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, OnceLock,
    },
};

#[cfg(windows)]
pub(crate) mod actions;
#[cfg(not(windows))]
#[path = "native_rows/no_actions.rs"]
pub(crate) mod actions;
pub(crate) mod lists;
pub(crate) mod person_menu;
mod phoenix;
#[cfg(windows)]
pub(crate) mod places;
pub(crate) mod tips;

pub(crate) use lists::pin;
pub(crate) use phoenix::{group, retained_pin, texts};
#[cfg(windows)]
pub(crate) use phoenix::text_group;
#[cfg(not(windows))]
pub(crate) use phoenix::linux::{arena, arena_child, dm_row, friend_row, kept};

fn pin_color(priority: usize) -> u32 {
    if priority == 0 { 0xffc857 } else { 0x8995ff }
}

pub(crate) fn pin_url(priority: usize) -> Option<Arc<str>> {
    static PINS: [OnceLock<Option<Arc<str>>>; 2] = [OnceLock::new(), OnceLock::new()];
    PINS[usize::from(priority != 0)]
        .get_or_init(|| {
            let glyph = evi_plugin::extensions::ui::Glyph {
                image: evi_plugin::Icon::PIN.into(),
                argb: Some(0xff00_0000 | pin_color(priority)),
                fallback: None,
            };
            artwork(&Mark::glyph(&glyph, "Pinned")?, 16.0).url()
        })
        .clone()
}

static READY: AtomicBool = AtomicBool::new(false);

pub(crate) fn owns(place: Place) -> bool {
    match place {
        Place::ChatHeader | Place::MemberList => kept_ready(),
        Place::DmList | Place::FriendsList => READY.load(Ordering::Acquire),
        #[cfg(windows)]
        _ => READY.load(Ordering::Acquire) && places::ready(place),
        #[cfg(not(windows))]
        _ => false,
    }
}

/// Whether marks can go into rows that Phoenix keeps between frames
fn kept_ready() -> bool {
    #[cfg(windows)]
    return READY.load(Ordering::Acquire);
    #[cfg(not(windows))]
    kept::READY.load(Ordering::Acquire)
}

pub(crate) fn finalize() {
    for place in Place::ALL {
        // `decorate_profiles` says whether badges.rs can add badges
        if owns(place) && place != Place::Profile {
            crate::host::able(place.feature().name(), true);
        }
    }
    crate::discord::people::history::start();
    if [Place::ChatHeader, Place::DmList].into_iter().all(owns) {
        crate::log("native person rows: chat, members, Friends and DMs ready");
    }
}

/// Averages the pixels each new one covers. Rows shrink pictures in ways of their own, so theirs are
/// made the size they're shown at.
fn shrink(px: &Pixmap, side: u32) -> Option<Pixmap> {
    let from = px.width().min(px.height());
    if side >= from {
        return Some(px.clone());
    }
    let ratio = from as f32 / side as f32;
    let shares = |i: u32| {
        let (start, end) = (i as f32 * ratio, (i + 1) as f32 * ratio);
        (start as u32..(end.ceil() as u32).min(from)).map(move |p| (p, (end.min(p as f32 + 1.0) - start.max(p as f32)) / ratio))
    };
    let mut out = Pixmap::new(side, side)?;
    for y in 0..side {
        for x in 0..side {
            let mut sum = [0.0f32; 4];
            for (sy, wy) in shares(y) {
                for (sx, wx) in shares(x) {
                    let at = ((sy * px.width() + sx) * 4) as usize;
                    for (s, c) in sum.iter_mut().zip(&px.data()[at..at + 4]) {
                        *s += *c as f32 * wx * wy;
                    }
                }
            }
            let at = ((y * side + x) * 4) as usize;
            out.data_mut()[at..at + 4].copy_from_slice(&sum.map(|c| c.round() as u8));
        }
    }
    Some(out)
}

struct Art {
    pixels: Arc<Pixmap>,
    side: u32,
    url: OnceLock<Option<Arc<str>>>,
}

impl Art {
    fn url(&self) -> Option<Arc<str>> {
        self.url.get_or_init(|| Mark::png(&shrink(&self.pixels, self.side)?).map(Arc::from)).clone()
    }
}

thread_local! {
    static ART: RefCell<VecDeque<Arc<Art>>> = const { RefCell::new(VecDeque::new()) };
}

/// `size`: logical pixels
fn artwork(mark: &Mark, size: f32) -> Arc<Art> {
    let side = (size * crate::frame::scale()).round() as u32;
    ART.with_borrow_mut(|cache| {
        if let Some(a) = cache.iter().find(|a| a.side == side && Arc::ptr_eq(&a.pixels, &mark.pixels)) {
            return a.clone();
        }
        let art = Arc::new(Art { pixels: mark.pixels.clone(), side, url: OnceLock::new() });
        if cache.len() >= 64 {
            cache.pop_front();
        }
        cache.push_back(art.clone());
        art
    })
}

/// Logical pixels
const ICON: f32 = 16.0;

/// `size` in logical pixels, as it's shown
pub(crate) fn glyph_url(glyph: &evi_plugin::extensions::ui::Glyph, size: f32) -> Option<Arc<str>> {
    artwork(&Mark::glyph(glyph, "")?, size).url()
}

/// The pictures side by side in one
pub(crate) fn strip_url(svgs: &[String], argb: u32, size: f32) -> Option<Arc<str>> {
    let side = (size * crate::frame::scale()).round().max(1.0) as u32;
    let mut strip = Pixmap::new(side * svgs.len() as u32, side)?;
    let row = strip.width() as usize * 4;
    for (i, svg) in svgs.iter().enumerate() {
        let glyph = evi_plugin::extensions::ui::Glyph::svg(svg.as_str(), Some(argb));
        let picture = shrink(&Mark::glyph(&glyph, "")?.pixels, side)?;
        if (picture.width(), picture.height()) != (side, side) {
            return None;
        }
        let one = side as usize * 4;
        for (to, from) in strip.data_mut().chunks_exact_mut(row).zip(picture.data().chunks_exact(one)) {
            to[i * one..][..one].copy_from_slice(from);
        }
    }
    Mark::png(&strip).map(Arc::from)
}

struct RowIcon {
    slot: Slot,
    what: What,
    /// Names it while the mouse is on it (tips.rs), 0 if there's nothing to show
    tag: u32,
    /// Shown by Phoenix itself, when it has no `tag`
    tip: String,
}

enum What {
    Picture(Arc<str>),
    /// A muted text this many logical pixels high
    Text(Arc<str>, u8),
}

impl RowIcon {
    fn picture(&self) -> Option<&str> {
        match &self.what {
            What::Picture(url) => Some(url),
            What::Text(..) => None,
        }
    }
}

/// Phoenix's own elements, which can have texts and tooltips of its own. Friends and the DM list are built of others.
fn retained(place: Place) -> bool {
    !matches!(place, Place::DmList | Place::FriendsList | Place::ActiveNow)
}

/// Whether Evi itself shows what's over it: Phoenix's tooltip can't be clicked and has only text
fn tagged(place: Place, mark: &Mark) -> bool {
    mark.popup.is_some() || mark.click.is_some() || !(retained(place) && phoenix::texts())
}

fn ordered(row: &InlineRow<Mark>, place: Place) -> Vec<(Slot, &Mark)> {
    let count = match place {
        Place::DmList | Place::MemberList | Place::VoiceList => 4,
        _ => 8,
    };
    let mut budget = (count * 19) as f32;
    let mut out = Vec::new();
    for slot in Slot::ALL {
        // badges.rs puts a profile's badges in its JSON
        if (place, slot) == (Place::Profile, Slot::ProfileBadges) {
            continue;
        }
        row.insert(slot, &mut budget, 16., 3., |m| out.push((slot, m)));
    }
    if !(retained(place) && phoenix::texts()) {
        out.retain(|(_, m)| m.text.is_none());
    }
    out
}

/// A picture as wide as `size` logical pixels
pub(crate) fn svg_url(svg: &str, argb: u32, size: f32) -> Option<Arc<str>> {
    let glyph = evi_plugin::extensions::ui::Glyph { image: evi_plugin::extensions::ui::Image::Svg(svg.into()), argb: Some(argb), fallback: None };
    artwork(&Mark::glyph(&glyph, "")?, size).url()
}

/// The background of the box over which a DM list header's name shows in full (`tips`)
pub(crate) fn name_tag(header: u64) -> Option<[f32; 4]> {
    let tag = crate::frame::on().then(|| tips::tag(tips::Icon { user: header, place: Place::DmList, nth: 0, click: None }))?;
    (tag != 0).then(|| tips::background(tag))
}

/// What opens over a hovered icon
pub(crate) fn popup(tag: u32) -> Option<people::Popup> {
    let icon = match tips::tagged(tag)? {
        tips::Tagged::Icon(icon) => icon,
        tips::Tagged::Moving(_) | tips::Tagged::Strip(_) => return None,
        tips::Tagged::Piece(piece) => return Some(people::Popup { tip: crate::plugins::services::lines::tip(piece)?, tree: None, lit: None }),
    };
    if let Some(name) = crate::native_ui::dm_headers::long_name(icon.user) {
        return Some(people::Popup { tip: name.to_string(), tree: None, lit: None });
    }
    ordered(&people::row(icon.user, icon.place), icon.place).into_iter().filter(|(_, m)| tagged(icon.place, m)).nth(icon.nth)?.1.popup()
}

fn size(place: Place, slot: Slot) -> f32 {
    match (place, slot) {
        (_, Slot::Actions) if actions::ready() => unsafe { actions::picture() },
        _ if retained(place) => ICON * unsafe { phoenix::zoom() },
        _ => ICON,
    }
}

/// What goes on the row's name line
fn marks(user: u64, place: Place) -> Vec<RowIcon> {
    inline(all_marks(user, place))
}

/// Over a message
fn header_marks(user: u64, message: u64) -> Vec<RowIcon> {
    if user == 0 || !owns(Place::ChatHeader) {
        return vec![];
    }
    inline(drawn(&people::message_row(user, message), user, Place::ChatHeader))
}

fn inline(mut icons: Vec<RowIcon>) -> Vec<RowIcon> {
    icons.retain(|i| i.slot != Slot::Actions || !actions::ready());
    icons
}

fn all_marks(user: u64, place: Place) -> Vec<RowIcon> {
    if user == 0 || !owns(place) {
        return vec![];
    }
    drawn(&people::row(user, place), user, place)
}

fn drawn(row: &InlineRow<Mark>, user: u64, place: Place) -> Vec<RowIcon> {
    let mut nth = 0;
    let icons = ordered(row, place).into_iter();
    icons.filter_map(|(slot, mark)| {
        let mut tag = 0;
        if tagged(place, mark) {
            // (what a tag brings is drawn by Evi's layer in Phoenix's window: on Windows)
            if cfg!(windows) && !mark.tip.is_empty() && crate::frame::on() {
                tag = tips::tag(tips::Icon { user, place, nth, click: mark.click });
            }
            nth += 1;
        }
        let what = match &mark.text {
            Some((text, px)) => What::Text(text.clone(), *px),
            None => What::Picture(artwork(mark, size(place, slot)).url()?),
        };
        Some(RowIcon { slot, what, tag, tip: if tag == 0 { mark.tip.clone() } else { String::new() } })
    }).collect()
}

/// How many marks a person's row gets
#[cfg(test)]
pub(crate) fn count(user: u64, place: Place) -> usize {
    let (row, mut n) = (people::row(user, place), 0);
    for slot in [Slot::AfterName, Slot::AfterBadges, Slot::BeforeTimestamp, Slot::AfterTimestamp, Slot::ProfileBadges] {
        row.insert(slot, &mut 200., 16., 3., |_| n += 1);
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Cleanup(&'static [&'static str]);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            for id in self.0 {
                crate::plugins::unload(id);
            }
            crate::host::able("native_person_rows", false);
        }
    }

    #[test]
    #[ignore = "EVI_PLUGIN and EVI_SECOND_PLUGIN: two device decorators for the sample presence"]
    fn native_row_between_plugins() {
        use crate::plugins;
        let _guard = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let _cleanup = Cleanup(&["second", "sample"]);
        crate::host::able("native_person_rows", true);
        for (id, var) in [("second", "EVI_SECOND_PLUGIN"), ("sample", "EVI_PLUGIN")] {
            plugins::load(id, std::path::Path::new(&std::env::var_os(var).unwrap())).unwrap();
        }
        people::sample_presence();
        for place in [Place::DmList, Place::FriendsList, Place::MemberList, Place::ChatHeader] {
            let row = people::row(42, place);
            let results = ordered(&row, place);
            assert_eq!(results.len(), 4, "{place:?}");
            if place != Place::ChatHeader {
                assert_eq!(results[0].0, Slot::AfterName);
                assert_eq!(results[2].0, Slot::AfterBadges);
            }
            assert!(results.iter().all(|(_, mark)| artwork(mark, ICON).url().is_some()));
            assert!(ordered(&people::row(43, place), place).is_empty());
        }
        plugins::unload("second");
        assert_eq!(ordered(&people::row(42, Place::DmList), Place::DmList).len(), 2);
        plugins::unload("sample");
        assert!(ordered(&people::row(42, Place::DmList), Place::DmList).is_empty());
    }

    #[test]
    fn pictures_shrink_without_losing_colour() {
        let mut px = Pixmap::new(48, 48).unwrap();
        for (i, p) in px.data_mut().chunks_exact_mut(4).enumerate() {
            if i % 48 < 24 { p.copy_from_slice(&[200, 100, 50, 255]); }
        }
        for side in [16, 20, 24, 32] {
            let small = shrink(&px, side).unwrap();
            assert_eq!((small.width(), small.height()), (side, side));
            assert_eq!(&small.data()[..4], &[200, 100, 50, 255]);
            assert_eq!(&small.data()[small.data().len() - 4..], &[0; 4]);
            let sum: u32 = small.pixels().iter().map(|p| p.alpha() as u32).sum();
            assert!(sum.abs_diff(255 * side * side / 2) < side * side);
        }
        assert_eq!(shrink(&px, 48).unwrap().data(), px.data());
    }

    #[test]
    fn an_action_goes_after_the_name_where_buttons_cant_take_it() {
        let mut row = InlineRow::new(Place::FriendsList);
        for slot in [Slot::Actions, Slot::AfterName] {
            row.push_resolved(slot, Mark::named("Clock", "icon-muted", "late").unwrap());
        }
        let marks = ordered(&row, Place::FriendsList);
        assert_eq!(marks.iter().map(|m| m.0).collect::<Vec<_>>(), [Slot::AfterName, Slot::Actions]);
        assert!(!actions::ready() && size(Place::FriendsList, Slot::Actions) == ICON, "as large as the others there");
    }

    #[test]
    fn native_marks_share_one_budget_and_one_image_per_glyph() {
        let mut row = InlineRow::new(Place::DmList);
        row.push_resolved(Slot::AfterBadges, Mark::named("Clock", "icon-muted", "late").unwrap());
        for tip in ["a", "b", "c"] {
            row.push_resolved(Slot::AfterName, Mark::named("Clock", "icon-muted", tip).unwrap());
        }
        let marks = ordered(&row, Place::DmList);
        assert_eq!(marks.len(), 4);
        assert_eq!(marks[0].0, Slot::AfterName);
        assert_eq!(marks[3].0, Slot::AfterBadges);
        assert!(Arc::ptr_eq(&artwork(marks[0].1, ICON), &artwork(marks[3].1, ICON)));
        assert!(artwork(marks[0].1, ICON).url().unwrap().starts_with("data:image/png;base64,"));
        row.push_resolved(Slot::AfterName, Mark::named("Clock", "icon-muted", "d").unwrap());
        assert!(ordered(&row, Place::DmList).iter().all(|m| m.0 == Slot::AfterName));
    }
}
