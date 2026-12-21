//! One renderer per Phoenix row. Plugins supply ordinary SDK marks; none owns a
//! Phoenix element or retains a pointer into its layout arena.
use crate::{
    plugins::people::{self, Mark},
    scan::Image,
};
use evi_plugin::{InlineRow, Place, Slot};
use resvg::tiny_skia::Pixmap;
use std::{
    cell::RefCell,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, OnceLock,
    },
};

mod lists;
mod phoenix;
mod tiles;

pub(crate) use lists::pin;
pub(crate) use phoenix::retained_pin;

fn pin_color(priority:usize)->u32 {
    if priority==0 {0xffc857} else {0x8995ff}
}

static READY: AtomicBool = AtomicBool::new(false);
static BASE: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn owns(place: Place) -> bool {
    READY.load(Ordering::Acquire)
        && matches!(
            place,
            Place::ChatHeader | Place::MemberList | Place::DmList | Place::FriendsList
        )
}

pub(crate) unsafe fn install(img: &Image) -> Result<(), String> {
    phoenix::install(img)?;
    for place in Place::ALL {
        if owns(place) {
            crate::host::able(place.feature().name(), true);
        }
    }
    crate::host::able("native_person_rows", true);
    crate::discord::people::history::start();
    Ok(())
}

struct Art {
    pixels: Arc<Pixmap>,
    url: OnceLock<Option<Arc<str>>>,
    tiles: OnceLock<Vec<tiles::Tile>>,
}
impl Art {
    fn url(&self) -> Option<Arc<str>> {
        self.url
            .get_or_init(|| Mark::png(&self.pixels).map(Arc::from))
            .clone()
    }
    fn tiles(&self) -> &[tiles::Tile] {
        self.tiles.get_or_init(|| tiles::compile(&self.pixels))
    }
}
thread_local! {
    // Like the SVG cache, key this by artwork, not a user, plugin or tooltip.
    static ART: RefCell<std::collections::VecDeque<Arc<Art>>> = const {RefCell::new(std::collections::VecDeque::new())};
}
fn artwork(mark: &Mark) -> Arc<Art> {
    ART.with_borrow_mut(|cache| {
        if let Some(a) = cache.iter().find(|a| Arc::ptr_eq(&a.pixels, &mark.pixels)) {
            return a.clone();
        }
        let art = Arc::new(Art {
            pixels: mark.pixels.clone(),
            url: OnceLock::new(),
            tiles: OnceLock::new(),
        });
        if cache.len() >= 64 {
            cache.pop_front();
        }
        cache.push_back(art.clone());
        art
    })
}

fn ordered(row: &InlineRow<Mark>, place: Place) -> Vec<(Slot, Arc<Art>)> {
    // Cap the work per row, not per plugin. Phoenix owns the actual name
    // truncation and viewport clip. Never let a group of plugins fill the DM rail.
    let count = match place {
        Place::DmList | Place::MemberList => 4,
        _ => 8,
    };
    let mut budget = (count * 19) as f32;
    let mut out = Vec::new();
    for slot in [
        Slot::AfterName,
        Slot::AfterBadges,
        Slot::BeforeTimestamp,
        Slot::AfterTimestamp,
    ] {
        row.insert(slot, &mut budget, 16., 3., |m| out.push((slot, artwork(m))));
    }
    out
}
fn marks(user: u64, place: Place) -> Vec<(Slot, Arc<Art>)> {
    if user == 0 || !owns(place) {
        return vec![];
    }
    ordered(&people::row(user, place), place)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "EVI_PLUGIN and EVI_SECOND_PLUGIN: two device decorators for the sample presence"]
    fn native_row_between_plugins() {
        use crate::plugins;
        let _guard = crate::data::TEST_APPDATA.lock().unwrap();
        crate::host::able("native_person_rows", true);
        for (id, var) in [("second", "EVI_SECOND_PLUGIN"), ("sample", "EVI_PLUGIN")] {
            plugins::load(id, std::path::Path::new(&std::env::var_os(var).unwrap())).unwrap();
        }
        people::sample_presence();
        for place in [
            Place::DmList,
            Place::FriendsList,
            Place::MemberList,
            Place::ChatHeader,
        ] {
            let results = ordered(&people::row(42, place), place);
            assert_eq!(results.len(), 4, "{place:?}");
            if place != Place::ChatHeader {
                assert_eq!(results[0].0, Slot::AfterName);
                assert_eq!(results[2].0, Slot::AfterBadges);
            }
            assert!(results
                .iter()
                .all(|(_, art)| !art.tiles().is_empty() && art.url().is_some()));
            assert!(ordered(&people::row(43, place), place).is_empty());
        }
        plugins::unload("second");
        assert_eq!(
            ordered(&people::row(42, Place::DmList), Place::DmList).len(),
            2
        );
        plugins::unload("sample");
        assert!(ordered(&people::row(42, Place::DmList), Place::DmList).is_empty());
        crate::host::able("native_person_rows", false);
    }

    #[test]
    fn native_marks_share_one_budget_and_one_image_per_glyph() {
        let mut row = InlineRow::new(Place::DmList);
        row.push_resolved(
            Slot::AfterBadges,
            Mark::named("Clock", "icon-muted", "late").unwrap(),
        );
        for tip in ["a", "b", "c"] {
            row.push_resolved(
                Slot::AfterName,
                Mark::named("Clock", "icon-muted", tip).unwrap(),
            );
        }
        let marks = ordered(&row, Place::DmList);
        assert_eq!(marks.len(), 4);
        assert_eq!(marks[0].0, Slot::AfterName);
        assert_eq!(marks[3].0, Slot::AfterBadges);
        assert!(Arc::ptr_eq(&marks[0].1, &marks[3].1));
        assert!(marks[0]
            .1
            .url()
            .unwrap()
            .starts_with("data:image/png;base64,"));
        assert!(!marks[0].1.tiles().is_empty());
        row.push_resolved(
            Slot::AfterName,
            Mark::named("Clock", "icon-muted", "d").unwrap(),
        );
        assert!(ordered(&row, Place::DmList)
            .iter()
            .all(|m| m.0 == Slot::AfterName));
    }
}
