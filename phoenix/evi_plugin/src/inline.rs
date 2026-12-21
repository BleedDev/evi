use crate::{Icon, Place, Token, LABEL_SEP};

/// Where to put a [`Mark`](crate::Mark) in a native row. The host owns the
/// spacing, theme and tooltip. Plugins never need a screen coordinate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Slot {
    /// Right after the display name, before any tags. The default for a plain mark.
    AfterName,
    /// After the last native tag or badge, even when there are none.
    AfterBadges,
    /// Between the author's badges and the time.
    BeforeTimestamp,
    /// Just after the time, before the rest of the message.
    AfterTimestamp,
    /// At the end of a profile's badge strip, separate from its display name.
    ProfileBadges,
}

impl Slot {
    /// Whether the row has this position. Skip a missing timestamp rather than
    /// moving its marks to a different part of the row.
    pub fn fits(self, place: Place) -> bool {
        match self {
            Self::AfterName => true,
            Self::AfterBadges => matches!(
                place,
                Place::DmList | Place::MemberList | Place::FriendsList | Place::ChatHeader
            ),
            Self::BeforeTimestamp | Self::AfterTimestamp => place == Place::ChatHeader,
            Self::ProfileBadges => matches!(place, Place::Profile | Place::ProfilePopout),
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::AfterName => "name",
            Self::AfterBadges => "badges",
            Self::BeforeTimestamp => "before_time",
            Self::AfterTimestamp => "after_time",
            Self::ProfileBadges => "profile_badges",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        [
            Self::AfterName,
            Self::AfterBadges,
            Self::BeforeTimestamp,
            Self::AfterTimestamp,
            Self::ProfileBadges,
        ]
        .into_iter()
        .find(|slot| slot.name() == name)
    }
}

/// Host side of [`Plugin::person`](crate::Plugin::person). Make one per visible
/// row, feed it each plugin's replies in order, then insert the marks while
/// building the native row. `T` is the host's resolved icon and tooltip.
///
/// ```
/// use evi_plugin::{InlineRow, Place, Slot};
/// let mut row = InlineRow::new(Place::FriendsList);
/// row.push("mark\u{1f}Clock\u{1f}icon-muted\u{1f}UTC+2", |icon, _, _| Some(icon.to_owned()));
/// let mut room = 80.0;
/// let mut children = Vec::new();
/// row.insert(Slot::AfterName, &mut room, 16.0, 4.0, |icon| children.push(icon.clone()));
/// assert_eq!(children, ["Clock"]);
/// assert_eq!(room, 60.0);
/// ```
pub struct InlineRow<T> {
    place: Place,
    subtitle: Option<String>,
    marks: Vec<(Slot, T)>,
}

impl<T> InlineRow<T> {
    pub fn new(place: Place) -> Self {
        Self {
            place,
            subtitle: None,
            marks: Vec::new(),
        }
    }

    /// Read one sink reply. Resolve the icon name, colour token and tooltip
    /// while the string is still valid. Return `None` for an unavailable icon.
    pub fn push(&mut self, line: &str, resolve: impl FnOnce(&str, &str, &str) -> Option<T>) {
        if let Some(("line", text)) = line.split_once(LABEL_SEP) {
            if matches!(self.place, Place::DmList | Place::MemberList)
                && self.subtitle.is_none()
                && !text.is_empty()
                && !text.contains(LABEL_SEP)
            {
                self.subtitle = Some(text.to_owned());
            }
            return;
        }
        let mut fields = line.split(LABEL_SEP);
        let slot = match fields.next() {
            Some("mark") => Slot::AfterName,
            Some("at") => {
                let Some(slot) = fields.next().and_then(Slot::parse) else {
                    return;
                };
                slot
            }
            _ => return,
        };
        let (Some(icon), Some(colour), Some(tip), None) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return;
        };
        if slot.fits(self.place) && Icon::valid(icon) && Token::valid(colour) {
            if let Some(mark) = resolve(icon, colour, tip) {
                self.marks.push((slot, mark));
            }
        }
    }

    /// Add a host-resolved rich icon to the same width budget as ordinary marks.
    pub fn push_resolved(&mut self, slot: Slot, icon: T) -> bool {
        if !slot.fits(self.place) {
            return false;
        }
        self.marks.push((slot, icon));
        true
    }

    /// Use only if Phoenix has no activity or status line of its own.
    pub fn subtitle(&self) -> Option<&str> {
        self.subtitle.as_deref()
    }

    /// Call once at each slot in layout order. `room` is the width left after
    /// native controls, tags, timestamp and the minimum name width. Give each
    /// child a non-shrinking square of `size` plus `gap` to its neighbour.
    /// Truncate the name with the remaining width. All units are logical px.
    pub fn insert<'a>(
        &'a self,
        slot: Slot,
        room: &mut f32,
        size: f32,
        gap: f32,
        mut add: impl FnMut(&'a T),
    ) {
        let step = size + gap;
        if !room.is_finite() || !step.is_finite() || size <= 0.0 || gap < 0.0 {
            return;
        }
        for (at, mark) in &self.marks {
            // half a clock isn't particularly useful
            if *room < step {
                break;
            }
            if *at == slot {
                *room -= step;
                add(mark);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{__export, push_string, ui_line, Decoration, Evi, Host, Mark, Plugin, Str};
    use std::ffi::c_void;

    struct Times;
    impl Plugin for Times {
        fn new(_: Evi) -> Self {
            Self
        }
        fn person(&self, user: &str, _: Place) -> Vec<Decoration> {
            let clock = Mark::new(Icon::CLOCK, &format!("{user}{LABEL_SEP}UTC+2"));
            vec![
                clock.clone().at(Slot::BeforeTimestamp),
                clock.clone().at(Slot::ProfileBadges),
                clock.clone().at(Slot::AfterBadges),
                clock.at(Slot::AfterName),
            ]
        }
    }

    fn replies(host: *const Host, place: Place) -> Vec<String> {
        let mut lines = Vec::new();
        unsafe {
            let table = __export::<Times>(host);
            assert!(!table.is_null());
            let table = Box::from_raw(table.cast_mut());
            let sink = &mut lines as *mut Vec<String> as *mut c_void;
            (table.person)(
                table.state,
                Str::new("42"),
                Str::new(place.name()),
                sink,
                push_string,
            );
            (table.stop)(table.state);
        }
        lines
    }

    #[test]
    fn person_only_sends_slots_the_row_can_use() {
        let host = Evi::for_tests().host;
        let mark = ui_line(&["mark", "Clock", "icon-muted", "42 UTC+2"]);
        let at = |slot| ui_line(&["at", slot, "Clock", "icon-muted", "42 UTC+2"]);
        assert_eq!(
            replies(host, Place::ChatHeader),
            [at("before_time"), at("badges"), mark.clone()]
        );
        for place in [Place::Profile, Place::ProfilePopout] {
            assert_eq!(replies(host, place), [at("profile_badges"), mark.clone()]);
        }
        for place in [Place::DmList, Place::MemberList, Place::FriendsList] {
            assert_eq!(replies(host, place), [at("badges"), mark.clone()]);
        }
        assert_eq!(replies(host, Place::ActiveNow), std::slice::from_ref(&mark));
        unsafe extern "C" fn lists_only(_: *mut c_void, feature: Str) -> bool {
            feature.get() == "decorate_dms"
        }
        let mut old = unsafe { std::ptr::read(host) };
        old.has = lists_only;
        assert_eq!(replies(&old, Place::DmList), [mark]);
    }

    #[test]
    fn header_without_native_badges() {
        let mut row = InlineRow::new(Place::ChatHeader);
        for line in replies(Evi::for_tests().host, Place::ChatHeader) {
            row.push(&line, |icon, _, _| Some(icon.to_owned()));
        }
        let second = Mark::new(Icon::GLOBE, "Browser").at(Slot::AfterTimestamp);
        row.push(&second.line(), |icon, _, _| Some(icon.to_owned()));
        let mut room = 80.0;
        let mut children = vec!["name".to_owned()];
        for slot in [Slot::AfterName, Slot::AfterBadges, Slot::BeforeTimestamp] {
            row.insert(slot, &mut room, 16.0, 4.0, |mark| {
                children.push(mark.clone())
            });
        }
        children.push("21:17".to_owned());
        row.insert(Slot::AfterTimestamp, &mut room, 16.0, 4.0, |mark| {
            children.push(mark.clone())
        });
        assert_eq!(
            children,
            ["name", "Clock", "Clock", "Clock", "21:17", "GlobeEarth"]
        );
        assert_eq!(room, 0.0);
    }

    #[test]
    fn narrow_rows_keep_whole_icons_in_plugin_order() {
        let mut row = InlineRow::new(Place::MemberList);
        for icon in [Icon::CLOCK, Icon::GLOBE, Icon::VOICE] {
            let line = Mark::new(icon, "").at(Slot::AfterBadges).line();
            row.push(&line, |icon, _, _| Some(icon.to_owned()));
        }
        let mut room = 59.5;
        let mut children = Vec::new();
        row.insert(Slot::AfterBadges, &mut room, 16.0, 4.0, |icon| {
            children.push(icon.clone())
        });
        assert_eq!(children, ["Clock", "GlobeEarth"]);
        assert_eq!(room, 19.5);
        for mut width in [0., 19.9, f32::NAN, f32::INFINITY] {
            row.insert(Slot::AfterBadges, &mut width, 16., 4., |_| {
                panic!("no room")
            });
        }
    }

    #[test]
    fn bad_or_missing_icons_leave_no_gap() {
        let mut row = InlineRow::<()>::new(Place::DmList);
        for line in [
            vec!["at", "future", "Clock", "icon-muted", ""],
            vec!["at", "before_time", "Clock", "icon-muted", ""],
            vec!["mark", "StaffBadge", "icon-muted", ""],
            vec!["mark", "Clock", "bad colour", ""],
            vec!["mark", "Clock", "icon-muted"],
            vec!["mark", "Clock", "icon-muted", "", "extra"],
        ] {
            row.push(&ui_line(&line), |_, _, _| panic!("{line:?}"));
        }
        row.push(
            &ui_line(&["mark", "Unknown", "icon-muted", ""]),
            |_, _, _| None,
        );
        let mut room = 48.;
        row.insert(Slot::AfterName, &mut room, 16., 4., |_| {
            panic!("unknown icon")
        });
        assert_eq!(room, 48.);
    }

    #[test]
    fn only_the_first_subtitle_in_lists_with_room_for_one() {
        for place in Place::ALL {
            let mut row = InlineRow::<()>::new(place);
            for text in ["", "Last seen 3h ago", "In voice"] {
                row.push(
                    &Decoration::Line(text.into()).line(),
                    |_, _, _| unreachable!(),
                );
            }
            let expected =
                matches!(place, Place::DmList | Place::MemberList).then_some("Last seen 3h ago");
            assert_eq!(row.subtitle(), expected, "{place:?}");
        }
    }
}
