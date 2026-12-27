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

pub(crate) mod lists;
mod phoenix;

pub(crate) use lists::pin;
pub(crate) use phoenix::{group, retained_pin};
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
            artwork(&Mark::glyph(&glyph, "Pinned")?).url()
        })
        .clone()
}

static READY: AtomicBool = AtomicBool::new(false);

pub(crate) fn owns(place: Place) -> bool {
    match place {
        Place::ChatHeader | Place::MemberList => kept_ready(),
        Place::DmList | Place::FriendsList => READY.load(Ordering::Acquire),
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
        if owns(place) {
            crate::host::able(place.feature().name(), true);
        }
    }
    crate::discord::people::history::start();
    if [Place::ChatHeader, Place::DmList].into_iter().all(owns) {
        crate::log("native person rows: chat, members, Friends and DMs ready");
    }
}

struct Art {
    pixels: Arc<Pixmap>,
    url: OnceLock<Option<Arc<str>>>,
}

impl Art {
    fn url(&self) -> Option<Arc<str>> {
        self.url.get_or_init(|| Mark::png(&self.pixels).map(Arc::from)).clone()
    }
}

thread_local! {
    static ART: RefCell<VecDeque<Arc<Art>>> = const { RefCell::new(VecDeque::new()) };
}

fn artwork(mark: &Mark) -> Arc<Art> {
    ART.with_borrow_mut(|cache| {
        if let Some(a) = cache.iter().find(|a| Arc::ptr_eq(&a.pixels, &mark.pixels)) {
            return a.clone();
        }
        let art = Arc::new(Art { pixels: mark.pixels.clone(), url: OnceLock::new() });
        if cache.len() >= 64 {
            cache.pop_front();
        }
        cache.push_back(art.clone());
        art
    })
}

fn ordered(row: &InlineRow<Mark>, place: Place) -> Vec<(Slot, Arc<Art>)> {
    let count = match place {
        Place::DmList | Place::MemberList => 4,
        _ => 8,
    };
    let mut budget = (count * 19) as f32;
    let mut out = Vec::new();
    for slot in [Slot::AfterName, Slot::AfterBadges, Slot::BeforeTimestamp, Slot::AfterTimestamp] {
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
            let results = ordered(&people::row(42, place), place);
            assert_eq!(results.len(), 4, "{place:?}");
            if place != Place::ChatHeader {
                assert_eq!(results[0].0, Slot::AfterName);
                assert_eq!(results[2].0, Slot::AfterBadges);
            }
            assert!(results.iter().all(|(_, art)| art.url().is_some()));
            assert!(ordered(&people::row(43, place), place).is_empty());
        }
        plugins::unload("second");
        assert_eq!(ordered(&people::row(42, Place::DmList), Place::DmList).len(), 2);
        plugins::unload("sample");
        assert!(ordered(&people::row(42, Place::DmList), Place::DmList).is_empty());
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
        assert!(Arc::ptr_eq(&marks[0].1, &marks[3].1));
        assert!(marks[0].1.url().unwrap().starts_with("data:image/png;base64,"));
        row.push_resolved(Slot::AfterName, Mark::named("Clock", "icon-muted", "d").unwrap());
        assert!(ordered(&row, Place::DmList).iter().all(|m| m.0 == Slot::AfterName));
    }
}
