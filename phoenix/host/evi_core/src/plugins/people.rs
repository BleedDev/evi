//! The plugin owns the answer until the sink returns. Everything kept for layout belongs to Evi.
use super::LOADED;
use crate::host::HostCtx;
use crate::paint::Tokens;
use evi_plugin::extensions::{
    registry::{Registry, Render},
    ui::{Decorate, InlineIcon, Rendered},
    Answer, Call, Capability, Error, Event, Reply, Resource,
};
use evi_plugin::{covers, InlineRow, Place, Slot, Str, Vtable};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::num::NonZeroU64;
use std::sync::RwLock;

mod glyph;
pub(crate) use glyph::Mark;

pub(crate) fn sample_presence() {
    let mut msg=br#"{"t":"READY_SUPPLEMENTAL","d":{"merged_presences":{"friends":[{"user_id":"42","client_status":{"desktop":"online","mobile":"idle"}}]}}}"#.to_vec();
    super::gateway(&mut msg);
}

static THEME: RwLock<Option<Tokens>> = RwLock::new(None);

pub(crate) fn set_theme(tokens: &Tokens) {
    if let Ok(mut theme) = THEME.write() {
        *theme = Some(tokens.clone());
    }
}

/// Host-only identity. Registration keys start over on every DLL load, and
/// returning to the same account must not re-enable a stale click or dialog.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Scope(pub u64);
impl Default for Scope {
    fn default() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(Default)]
pub(crate) struct People {
    pub(super) scope: Scope,
    pub(super) registry: Registry,
    pub(super) tiles:super::services::gifs::Tiles,
    pub(super) request: Option<super::services::choices::Pending>,
    pub(super) hotkeys: super::services::hotkeys::Hotkeys,
    pub(super) sound: Option<std::sync::Arc<Vec<u8>>>,
    pub(super) sound_picker: Option<u64>,
    pub(super) viewer: Option<super::services::viewer::Viewer>,
    pub(super) review: Option<super::services::review::Review>,
    pub(super) settings: serde_json::Value,
    // Only bounded switches and choices. Text and secret fields never enter a native menu.
    pub(super) options: Vec<super::UiItem>,
    pub(super) current_user: Option<u64>,
    pub(super) revision: u64,
    pub(super) voice_channel: Option<u64>,
    pub(super) changing_account: bool,
}

impl People {
    pub(super) fn current(&self) -> bool {
        !self.changing_account && self.revision == crate::discord::revision()
            && self.current_user == crate::discord::confirmed()
    }

    pub(super) fn clear_cache(&mut self) {
        self.registry.clear_rendered();
    }

    fn decorators(&self, place: Place, native_badges: bool) -> Vec<(i32, NonZeroU64, Slot)> {
        let mut jobs = Vec::new();
        for (id, tag, resource) in self.registry.entries() {
            let Resource::Decorator {
                target: Decorate::Person { place: at, slot },
                priority,
            } = resource
            else {
                continue;
            };
            if *at != place {
                continue;
            }
            // Phoenix uses the profile's badge strip in the popout too. A render tag
            // gets the same user either way, so let the strip own that copy.
            if native_badges
                && place == Place::ProfilePopout
                && *slot == Slot::ProfileBadges
                && self.registry.entries().any(|(_, other, r)| {
                    tag == other
                        && matches!(
                            r,
                            Resource::Decorator {
                                target: Decorate::Person {
                                    place: Place::Profile,
                                    slot: Slot::ProfileBadges
                                },
                                ..
                            }
                        )
                })
            {
                continue;
            }
            jobs.push((*priority, id, *slot));
        }
        jobs.sort_by_key(|(priority, ..)| std::cmp::Reverse(*priority));
        jobs
    }

    pub(super) fn apply(&mut self, call: Call) -> Answer {
        if let Call::Probe(resource)
        | Call::Register { resource, .. }
        | Call::Update { resource, .. } = &call
        {
            let supported = match resource {
                Resource::Decorator {
                    target: Decorate::Person { place, slot },
                    ..
                } => {
                    // Row renderers may load after the decorator. Registration isn't a live row.
                    slot.fits(*place)
                }
                _ => super::services::supported(resource),
            };
            if !supported {
                return Answer::Error(Error::Unsupported);
            }
            if matches!(call, Call::Register { .. }) && self.registry.entries().count() >= 32 {
                return Answer::Error(Error::Refused);
            }
        }
        if let Call::Release(key) = &call {
            self.hotkeys.release(*key);
        }
        let removed_marks = match &call {
            Call::Release(key) | Call::Update { id: key, .. } => {
                self.registry.entries().any(|(id, _, r)| {
                    id == *key
                        && matches!(
                            r,
                            Resource::Decorator {
                                target: Decorate::Person { .. },
                                ..
                            }
                        )
                })
            }
            _ => false,
        };
        let affects_appearance = |r: &Resource| matches!(r, Resource::Look(_) | Resource::ViewerZoom(_));
        let look = match &call {
            Call::Register { resource, .. } | Call::Update { resource, .. } => affects_appearance(resource),
            Call::Release(key) => self.registry.entries().any(|(id, _, r)| id == *key && affects_appearance(r)),
            _ => false,
        };
        let layout = match &call {
            Call::Register {resource,..} | Call::Update {resource,..} => matches!(resource,Resource::DmList(_) | Resource::ChannelPins(_)),
            Call::Release(key) => self.registry.entries().any(|(k,_,r)| k==*key && matches!(r,Resource::DmList(_) | Resource::ChannelPins(_))),
            _ => false,
        };
        let repaint = layout || match &call {
            Call::Register { resource, .. } | Call::Update { resource, .. } => matches!(resource, Resource::View { .. }),
            Call::Release(key) => self.registry.entries().any(|(id, _, r)| id == *key && matches!(r, Resource::View { .. })),
            _ => false,
        };
        let answer = self.registry.apply(call, |cap| {
            matches!(
                cap,
                Capability::Decorations
                    | Capability::Menus
                    | Capability::Gateway
                    | Capability::Commands
                    | Capability::Messages
                    | Capability::Shortcuts
                    | Capability::GlobalShortcuts
                    | Capability::Sounds
                    | Capability::Voice
                    | Capability::Views
                    | Capability::Profiles
                    | Capability::Dms
                    | Capability::Media
                    | Capability::Appearance
            )
        });
        if matches!(answer, Answer::Ok)
            && self.voice_channel.is_some()
            && !self
                .registry
                .entries()
                .any(|(_, _, r)| matches!(r, Resource::VoiceJoin))
        {
            self.voice_channel = None;
        }
        if repaint && !matches!(answer, Answer::Error(_)) {
            if layout { super::services::invalidate_layout(); }
            crate::render::wake();
        }
        if removed_marks && !matches!(answer, Answer::Error(_)) {
            crate::uia::people::invalidate();
        }
        if look && !matches!(answer, Answer::Error(_)) {
            super::services::appearance::changed();
        }
        answer
    }
}

#[derive(Default)]
struct Lines {
    values: Vec<String>,
    invalid: bool,
    menu: bool,
}

unsafe extern "C" fn collect(sink: *mut c_void, line: Str) {
    let lines = &mut *sink.cast::<Lines>();
    let max=if lines.menu {64*1024} else {16*1024};
    if line.len > max || lines.values.len() >= 16 {
        lines.invalid = true;
    } else {
        lines.values.push(line.get().to_owned());
    }
}

// The caller holds LOADED for reading. An older DLL may end before either callback.
unsafe fn lines(vt: *const Vtable, user: &str, place: Place) -> Vec<String> {
    let mut result = Lines::default();
    let sink = (&mut result as *mut Lines).cast();
    if covers((*vt).size, offset_of!(Vtable, person), size_of::<usize>()) {
        ((*vt).person)(
            (*vt).state,
            Str::new(user),
            Str::new(place.name()),
            sink,
            collect,
        );
    } else if place == Place::DmList
        && covers(
            (*vt).size,
            offset_of!(Vtable, under_name),
            size_of::<usize>(),
        )
    {
        ((*vt).under_name)((*vt).state, Str::new(user), sink, collect);
        return result
            .values
            .first()
            .map(|s| evi_plugin::ui_line(&["line", s]))
            .into_iter()
            .collect();
    }
    result.values
}

pub(super) unsafe fn subtitle(vt: *const Vtable, user: &str) -> Option<String> {
    let mut row = InlineRow::<()>::new(Place::DmList);
    for line in lines(vt, user, Place::DmList) {
        row.push(&line, |_, _, _| None);
    }
    row.subtitle()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() < 200)
        .map(str::to_owned)
}

// LOADED keeps the DLL around. Don't keep the registry locked: a callback can
// invalidate or even drop the handle we're calling it about.
pub(super) unsafe fn send(vt: *const Vtable, event: &Event) -> Reply {
    if !covers(
        (*vt).size,
        offset_of!(Vtable, extension),
        size_of::<usize>(),
    ) {
        return Reply::Pass;
    }
    let Ok(json) = serde_json::to_string(event) else {
        return Reply::Pass;
    };
    let mut result = Lines{menu:matches!(event,Event::Menu{..}),..Default::default()};
    ((*vt).extension)(
        (*vt).state,
        Str::new(&json),
        (&mut result as *mut Lines).cast(),
        collect,
    );
    match result.values.as_slice() {
        [line] if !result.invalid => serde_json::from_str(line).unwrap_or(Reply::Pass),
        _ => Reply::Pass,
    }
}

unsafe fn render(ctx: &HostCtx, vt: *const Vtable, id: NonZeroU64, user: u64) -> Option<Rendered> {
    if !covers(
        (*vt).size,
        offset_of!(Vtable, extension),
        size_of::<usize>(),
    ) {
        return None;
    }
    let (pending, scope) = {
        let state = ctx.people.try_lock().ok()?;
        if !state.current() {
            return None;
        }
        match state.registry.render(id, user).ok()? {
            Render::Cached(value) => return Some(value.clone()),
            Render::Request(pending) => (pending, state.scope),
        }
    };
    let Reply::Render(value) = send(vt, &pending.event()) else {
        return None;
    };
    let mut state = ctx.people.try_lock().ok()?;
    (state.current() && state.scope == scope && state.registry.remember(pending, value.clone())).then_some(value)
}

unsafe fn append(
    row: &mut InlineRow<Mark>,
    ctx: &HostCtx,
    vt: *const Vtable,
    user: u64,
    place: Place,
) {
    for line in lines(vt, &user.to_string(), place) {
        row.push(&line, Mark::named);
    }
    let native_badges =
        place == Place::ProfilePopout && !ctx.preview_rows && crate::host::has("decorate_profiles");
    let jobs = {
        let Ok(state) = ctx.people.lock() else { return };
        state.decorators(place, native_badges)
    };
    for (_, id, slot) in jobs {
        if let Some(value) = render(ctx, vt, id, user) {
            value.add_to(row, slot, Mark::glyph);
        }
    }
}

thread_local! {
    static BUILDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn collect_row(
    user: u64,
    place: Place,
    caller: Option<&HostCtx>,
) -> Result<InlineRow<Mark>, Error> {
    if user == 0 {
        return Err(Error::Invalid("missing user".into()));
    }
    let loaded = LOADED.try_read().map_err(|_| Error::Refused)?;
    // A decorator asking for its own row would call itself, via another DLL.
    if BUILDING.replace(true) {
        return Err(Error::Refused);
    }
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            BUILDING.set(false);
        }
    }
    let _reset = Reset;
    let mut row = InlineRow::new(place);
    if !loaded.is_empty() {
        for l in loaded.iter() {
            if caller.is_some_and(|ctx| std::ptr::eq(ctx, &*l.ctx)) {
                continue;
            }
            if !l.ctx.people.try_lock().is_ok_and(|s| s.current()) { continue; }
            unsafe { append(&mut row, &l.ctx, l.vt, user, place) };
        }
    }
    Ok(row)
}

pub(crate) fn watched_rows() -> Option<Vec<Place>> {
    let mut places = Vec::new();
    let loaded = LOADED.try_read().ok()?;
    for l in loaded.iter() {
        let state = l.ctx.people.try_lock().ok()?;
        for (_, _, r) in state.registry.entries() {
            if let Resource::Decorator {
                target: Decorate::Person { place, .. },
                ..
            } = r
            {
                if !places.contains(place) {
                    places.push(*place);
                }
            }
        }
    }
    Some(places)
}

pub(crate) fn try_row(user: u64, place: Place) -> Option<InlineRow<Mark>> {
    collect_row(user, place, None).ok()
}

pub(crate) fn row(user: u64, place: Place) -> InlineRow<Mark> {
    collect_row(user, place, None).unwrap_or_else(|_| InlineRow::new(place))
}

pub(super) fn icons(caller: &HostCtx, user: u64, place: Place) -> Result<Vec<InlineIcon>, Error> {
    let row = collect_row(user, place, Some(caller))?;
    let mut icons = Vec::new();
    let mut left = 8.0;
    for slot in [
        Slot::AfterName,
        Slot::AfterBadges,
        Slot::BeforeTimestamp,
        Slot::AfterTimestamp,
        Slot::ProfileBadges,
    ] {
        row.insert(slot, &mut left, 1.0, 0.0, |m| {
            if let Some(data_url) = m.data_url() {
                icons.push(InlineIcon {
                    slot,
                    tooltip: m.tip.clone(),
                    data_url,
                });
            }
        });
    }
    Ok(icons)
}

#[cfg(test)]
mod tests {
    use super::*;
    use evi_plugin::{Decoration, Evi, Plugin};

    struct LastSeen;
    impl Plugin for LastSeen {
        fn new(_: Evi) -> Self {
            Self
        }
        fn under_name(&self, user: &str) -> Option<String> {
            (user == "42").then(|| "last seen".to_string())
        }
        fn person(&self, _: &str, _: Place) -> Vec<Decoration> {
            vec![Decoration::Line("today".into())]
        }
    }

    #[test]
    fn old_and_new_dm_subtitles() {
        unsafe extern "C" fn old_line(
            _: *mut c_void,
            user: Str,
            sink: *mut c_void,
            push: evi_plugin::Sink,
        ) {
            if user.get() == "42" {
                push(sink, Str::new("old line"));
            }
        }
        let ctx = HostCtx::new("last-seen");
        let host = crate::host::table(&ctx);
        unsafe {
            let mut vt = Box::from_raw(evi_plugin::__export::<LastSeen>(&*host).cast_mut());
            assert_eq!(subtitle(&*vt, "42").as_deref(), Some("last seen"));
            assert_eq!(subtitle(&*vt, "43").as_deref(), Some("today"));
            vt.under_name = old_line;
            vt.size = offset_of!(Vtable, person) as u32;
            assert_eq!(subtitle(&*vt, "42").as_deref(), Some("old line"));
            assert!(subtitle(&*vt, "43").is_none());
            vt.size = offset_of!(Vtable, under_name) as u32;
            assert!(subtitle(&*vt, "42").is_none());
            (vt.stop)(vt.state);
        }
    }

    fn registration(place: Place, slot: Slot) -> Call {
        Call::Register {
            tag: 1,
            resource: Resource::Decorator {
                target: Decorate::Person { place, slot },
                priority: 0,
            },
        }
    }

    #[test]
    fn decorators_can_load_before_a_row_renderer() {
        let mut state = People::default();
        for place in Place::ALL {
            assert!(matches!(
                state.apply(registration(place, Slot::AfterName)),
                Answer::Registered(_)
            ));
        }
        assert!(matches!(
            state.apply(registration(Place::FriendsList, Slot::BeforeTimestamp)),
            Answer::Error(_)
        ));
    }

    #[test]
    fn shared_profile_badge_is_not_overlaid_on_the_popout_name() {
        let mut state = People::default();
        state.apply(registration(Place::ProfilePopout, Slot::ProfileBadges));
        assert_eq!(state.decorators(Place::ProfilePopout, true).len(), 1);
        state.apply(registration(Place::Profile, Slot::ProfileBadges));
        assert_eq!(state.decorators(Place::Profile, true).len(), 1);
        assert!(state.decorators(Place::ProfilePopout, true).is_empty());
        assert_eq!(state.decorators(Place::ProfilePopout, false).len(), 1);
        state.apply(registration(Place::ProfilePopout, Slot::AfterName));
        let mut other = registration(Place::ProfilePopout, Slot::ProfileBadges);
        if let Call::Register { tag, .. } = &mut other {
            *tag = 2;
        }
        state.apply(other);
        assert_eq!(state.decorators(Place::ProfilePopout, true).len(), 2);
    }

    #[test]
    fn a_row_cant_request_another_row() {
        BUILDING.set(true);
        assert!(matches!(
            collect_row(42, Place::FriendsList, None),
            Err(Error::Refused)
        ));
        assert!(BUILDING.replace(false));
        assert!(matches!(
            collect_row(0, Place::ChatHeader, None),
            Err(Error::Invalid(_))
        ));
    }

    #[test]
    fn settings_invalidate_in_flight_renders() {
        let mut state = People::default();
        let Answer::Registered(id) = state.apply(registration(Place::Profile, Slot::ProfileBadges))
        else {
            panic!()
        };
        let Render::Request(job) = state.registry.render(id, 42).unwrap() else {
            panic!()
        };
        state.clear_cache();
        assert!(!state.registry.remember(job, Rendered::default()));
    }
}
