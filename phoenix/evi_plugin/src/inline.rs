use crate::{Icon, Place, Token, LABEL_SEP};

/// Where to put a [`Mark`](crate::Mark) in a native row. The host owns spacing, theme, and tooltip.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[non_exhaustive]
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
    /// With the round buttons at the row's end, before the first. After the name on a Discord version
    /// where Evi can't. An Evi older than this place draws nothing: ask with `Evi::probe` of a
    /// `Decorate::Person` there.
    Actions,
}

impl Slot {
    /// In a row's order
    pub const ALL: [Slot; 6] = [Slot::AfterName, Slot::AfterBadges, Slot::BeforeTimestamp, Slot::AfterTimestamp, Slot::ProfileBadges, Slot::Actions];

    /// Whether the row has this position. Skip a missing timestamp rather than moving marks.
    pub fn fits(self, place: Place) -> bool {
        match self {
            Self::AfterName => true,
            Self::AfterBadges => matches!(place, Place::DmList | Place::MemberList | Place::FriendsList | Place::ChatHeader),
            Self::BeforeTimestamp | Self::AfterTimestamp => place == Place::ChatHeader,
            Self::ProfileBadges => matches!(place, Place::Profile | Place::ProfilePopout),
            Self::Actions => place == Place::FriendsList,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::AfterName => "name",
            Self::AfterBadges => "badges",
            Self::BeforeTimestamp => "before_time",
            Self::AfterTimestamp => "after_time",
            Self::ProfileBadges => "profile_badges",
            Self::Actions => "actions",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.name() == name)
    }
}

/// Host side of [`Plugin::person`](crate::Plugin::person). Feed each plugin's replies in order,
/// then insert marks while building the native row. `T` is the host's resolved icon and tooltip.
///
/// ```
/// use evi_plugin::{InlineRow, Place, Slot};
/// let mut row = InlineRow::new(Place::FriendsList);
/// row.push("mark\u{1f}Clock\u{1f}icon-muted\u{1f}UTC+2", |icon, _, _| Some(icon.to_owned()));
/// let (mut room, mut children) = (80.0, Vec::new());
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
        Self { place, subtitle: None, marks: Vec::new() }
    }

    /// Read one sink reply; resolve icon, colour token, and tooltip while borrowed.
    pub fn push(&mut self, line: &str, resolve: impl FnOnce(&str, &str, &str) -> Option<T>) {
        if let Some(("line", text)) = line.split_once(LABEL_SEP) {
            if matches!(self.place, Place::DmList | Place::MemberList) && self.subtitle.is_none() && !text.is_empty() && !text.contains(LABEL_SEP) {
                self.subtitle = Some(text.to_owned());
            }
            return;
        }
        let mut fields = line.split(LABEL_SEP);
        let slot = match fields.next() {
            Some("mark") => Slot::AfterName,
            Some("at") => match fields.next().and_then(Slot::parse) {
                Some(slot) => slot,
                None => return,
            },
            _ => return,
        };
        let (Some(icon), Some(colour), Some(tip), None) = (fields.next(), fields.next(), fields.next(), fields.next()) else { return };
        if slot.fits(self.place) && Icon::valid(icon) && Token::valid(colour) {
            if let Some(mark) = resolve(icon, colour, tip) {
                self.marks.push((slot, mark));
            }
        }
    }

    /// Add a host-resolved rich icon to the same width budget as ordinary marks.
    pub fn push_resolved(&mut self, slot: Slot, icon: T) -> bool {
        if !slot.fits(self.place) { return false; }
        self.marks.push((slot, icon));
        true
    }

    /// Use only if Phoenix has no activity or status line of its own.
    pub fn subtitle(&self) -> Option<&str> { self.subtitle.as_deref() }

    /// Call once per slot in layout order; consumes `size + gap` logical px per whole icon.
    pub fn insert<'a>(&'a self, slot: Slot, room: &mut f32, size: f32, gap: f32, mut add: impl FnMut(&'a T)) {
        let step = size + gap;
        if !room.is_finite() || !step.is_finite() || size <= 0.0 || gap < 0.0 { return; }
        for (at, mark) in &self.marks {
            if *room < step { break; }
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
        fn new(_: Evi) -> Self { Self }
        fn person(&self, user: &str, _: Place) -> Vec<Decoration> {
            let clock = Mark::new(Icon::CLOCK, &format!("{user}{LABEL_SEP}UTC+2"));
            [Slot::BeforeTimestamp, Slot::ProfileBadges, Slot::AfterBadges, Slot::AfterName]
                .into_iter()
                .map(|slot| clock.clone().at(slot))
                .collect()
        }
    }

    fn replies(host: *const Host, place: Place) -> Vec<String> {
        let mut lines = Vec::new();
        unsafe {
            let table = Box::from_raw(__export::<Times>(host).cast_mut());
            (table.person)(table.state, Str::new("42"), Str::new(place.name()), std::ptr::from_mut(&mut lines).cast(), push_string);
            (table.stop)(table.state);
        }
        lines
    }

    #[test]
    fn person_only_sends_slots_the_row_can_use() {
        let host = Evi::for_tests().host;
        let mark = ui_line(&["mark", "Clock", "icon-muted", "42 UTC+2"]);
        let at = |slot| ui_line(&["at", slot, "Clock", "icon-muted", "42 UTC+2"]);
        assert_eq!(replies(host, Place::ChatHeader), [at("before_time"), at("badges"), mark.clone()]);
        for place in [Place::Profile, Place::ProfilePopout] {
            assert_eq!(replies(host, place), [at("profile_badges"), mark.clone()]);
        }
        for place in [Place::DmList, Place::MemberList, Place::FriendsList] {
            assert_eq!(replies(host, place), [at("badges"), mark.clone()]);
        }
        assert_eq!(replies(host, Place::ActiveNow), std::slice::from_ref(&mark));
        unsafe extern "C" fn lists_only(_: *mut c_void, feature: Str) -> bool { feature.get() == "decorate_dms" }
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
        let (mut room, mut children) = (80.0, vec!["name".to_owned()]);
        for slot in [Slot::AfterName, Slot::AfterBadges, Slot::BeforeTimestamp] {
            row.insert(slot, &mut room, 16.0, 4.0, |m| children.push(m.clone()));
        }
        children.push("21:17".to_owned());
        row.insert(Slot::AfterTimestamp, &mut room, 16.0, 4.0, |m| children.push(m.clone()));
        assert_eq!(children, ["name", "Clock", "Clock", "Clock", "21:17", "GlobeEarth"]);
        assert_eq!(room, 0.0);
    }

    #[test]
    fn narrow_rows_keep_whole_icons_in_plugin_order() {
        let mut row = InlineRow::new(Place::MemberList);
        for icon in [Icon::CLOCK, Icon::GLOBE, Icon::VOICE] {
            row.push(&Mark::new(icon, "").at(Slot::AfterBadges).line(), |i, _, _| Some(i.to_owned()));
        }
        let (mut room, mut children) = (59.5, Vec::new());
        row.insert(Slot::AfterBadges, &mut room, 16.0, 4.0, |icon| children.push(icon.clone()));
        assert_eq!(children, ["Clock", "GlobeEarth"]);
        assert_eq!(room, 19.5);
        assert!(Slot::ALL.into_iter().all(|s| Slot::parse(s.name()) == Some(s)));
        assert!(Place::ALL.into_iter().filter(|p| Slot::Actions.fits(*p)).eq([Place::FriendsList]));
        for mut width in [0., 19.9, f32::NAN, f32::INFINITY] {
            row.insert(Slot::AfterBadges, &mut width, 16., 4., |_| panic!("no room"));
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
        row.push(&ui_line(&["mark", "Unknown", "icon-muted", ""]), |_, _, _| None);
        let mut room = 48.;
        row.insert(Slot::AfterName, &mut room, 16., 4., |_| panic!("unknown icon"));
        assert_eq!(room, 48.);
    }

    #[test]
    fn only_the_first_subtitle_in_lists_with_room_for_one() {
        for place in Place::ALL {
            let mut row = InlineRow::<()>::new(place);
            for text in ["", "Last seen 3h ago", "In voice"] {
                row.push(&Decoration::Line(text.into()).line(), |_, _, _| unreachable!());
            }
            let expected = matches!(place, Place::DmList | Place::MemberList).then_some("Last seen 3h ago");
            assert_eq!(row.subtitle(), expected, "{place:?}");
        }
    }
}
