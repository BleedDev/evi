//! The plugin owns the answer until the sink returns. Everything kept for layout belongs to Evi.
use super::{registry::{Kept, Registry, Render}, LOADED};
use crate::host::{HostCtx, Subject};
use crate::paint::Tokens;
use evi_plugin::extensions::{ui::{Decorate, InlineIcon}, Answer, Call, Capability, Error, Event, Input, Reply, Resource};
use evi_plugin::{covers, InlineRow, Place, Slot, Str, Vtable};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::num::NonZeroU64;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{atomic::{AtomicBool, AtomicU64, Ordering}, RwLock};
use std::time::{Duration, Instant};

mod glyph;
pub(crate) use glyph::{named_svg, svg_tree, Mark, Popup, Tree};

pub(crate) fn sample_presence() {
    let mut msg = br#"{"t":"READY_SUPPLEMENTAL","d":{"merged_presences":{"friends":[{"user_id":"42","client_status":{"desktop":"online","mobile":"idle"}}]}}}"#.to_vec();
    super::gateway(&mut msg);
}

static THEME: RwLock<Option<Tokens>> = RwLock::new(None);

pub(crate) fn set_theme(tokens: &Tokens) {
    if let Ok(mut theme) = THEME.write() { *theme = Some(tokens.clone()); }
}

pub(crate) fn interactive_argb() -> u32 {
    token_argb(&["interactive-icon-default", "icon-muted"])
}

/// The first of these tokens the theme has
pub(crate) fn token_argb(names: &[&str]) -> u32 {
    THEME
        .try_read()
        .ok()
        .and_then(|g| {
            let t = g.as_ref()?;
            names.iter().find_map(|name| t.maybe(name))
        })
        .map_or(0xffb5_bac1, argb)
}

/// A plugin's colour in Phoenix's own views
pub(crate) fn paint_argb(paint: &evi_plugin::extensions::ui::Paint) -> u32 {
    let theme = THEME.try_read().ok();
    argb(crate::ui::boxes::colour(paint, &|name| theme.as_ref()?.as_ref()?.maybe(name)))
}

fn argb(c: crate::paint::Colour) -> u32 {
    let [r, g, b, a] = c.0.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
    u32::from_be_bytes([a, r, g, b])
}

/// Host-only identity. Registration keys restart on every DLL load, and
/// returning to the same account must not re-enable a stale click or dialog.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Scope(pub u64);
impl Default for Scope {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// Which decorator hears of a click on an icon, and in which of its pieces that is
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Click { pub scope: Scope, pub key: NonZeroU64, pub piece: u32 }

/// The row marks are for: whose, where, and over which message
#[derive(Clone, Copy)]
struct Asked { user: u64, place: Place, message: Option<u64> }

/// What a decorator answers for
#[derive(Clone, Copy)]
enum About { Person, Message(u64) }

#[derive(Default)]
pub(crate) struct People {
    pub(super) scope: Scope,
    pub(super) registry: Registry,
    pub(super) tiles: super::services::gifs::Tiles,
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
    pub(super) menu_rev: u64,
    pub(super) voice_channel: Option<u64>,
    pub(super) changing_account: bool,
}

impl People {
    pub(super) fn current(&self) -> bool {
        !self.changing_account && self.revision == crate::discord::revision() && self.current_user == crate::discord::confirmed()
    }

    pub(super) fn clear_cache(&mut self) { self.registry.clear_rendered(); }

    /// The best first: what each goes by (the person, or the message), and where it goes
    fn decorators(&self, asked: Asked, native_badges: bool) -> Vec<(NonZeroU64, About, Slot)> {
        let mut jobs = Vec::new();
        let place = asked.place;
        for (id, tag, resource) in self.registry.entries() {
            let Resource::Decorator { target, priority } = resource else { continue };
            let slot = match target {
                Decorate::Person { place: at, slot } if *at == place => slot,
                Decorate::Message { slot } if place == Place::ChatHeader => {
                    if let Some(message) = asked.message { jobs.push((*priority, id, About::Message(message), *slot)); }
                    continue;
                }
                _ => continue,
            };
            // Phoenix uses the profile's badge strip in the popout too. Let the strip own that copy.
            if native_badges && place == Place::ProfilePopout && *slot == Slot::ProfileBadges
                && self.registry.entries().any(|(_, other, r)| {
                    tag == other && matches!(r, Resource::Decorator { target: Decorate::Person { place: Place::Profile, slot: Slot::ProfileBadges }, .. })
                })
            {
                continue;
            }
            jobs.push((*priority, id, About::Person, *slot));
        }
        jobs.sort_by_key(|(priority, ..)| std::cmp::Reverse(*priority));
        jobs.into_iter().map(|(_, id, about, slot)| (id, about, slot)).collect()
    }

    pub(super) fn apply(&mut self, call: Call) -> Answer {
        if let Call::Probe(r) | Call::Register { resource: r, .. } | Call::Update { resource: r, .. } = &call {
            let supported = match r {
                Resource::Decorator { target: Decorate::Person { place, slot }, .. } => slot.fits(*place),
                Resource::Decorator { target: Decorate::Message { slot }, .. } => slot.fits(Place::ChatHeader),
                _ => super::services::supported(r),
            };
            if !supported { return Answer::Error(Error::Unsupported); }
            if matches!(call, Call::Register { .. }) && self.registry.entries().count() >= 32 {
                return Answer::Error(Error::Refused);
            }
        }
        if let Call::Release(key) = &call { self.hotkeys.release(*key); }
        let touches = |pred: &dyn Fn(&Resource) -> bool, include_register: bool| match &call {
            Call::Register { resource, .. } if include_register => pred(resource),
            Call::Update { resource, .. } => pred(resource),
            Call::Release(key) => self.registry.entries().any(|(id, _, r)| id == *key && pred(r)),
            _ => false,
        };
        let look = touches(&|r| matches!(r, Resource::Look(_) | Resource::ViewerZoom(_)), true);
        let layout = touches(&|r| matches!(r, Resource::DmList(_) | Resource::ChannelPins(_)), true);
        let repaint = layout || touches(&|r| matches!(r, Resource::View { .. }), true);
        let mutates = matches!(call, Call::Register { .. } | Call::Update { .. } | Call::Release(_));
        let answer = self.registry.apply(call, |cap| match cap {
            Capability::DiscordOps => crate::native_ui::discord_ops::available() || cfg!(test),
            Capability::Decorations | Capability::Menus | Capability::Gateway | Capability::Commands
            | Capability::Messages | Capability::Shortcuts | Capability::GlobalShortcuts | Capability::Sounds
            | Capability::Voice | Capability::Views | Capability::Dms | Capability::Media | Capability::Appearance
            | Capability::History | Capability::Stores | Capability::StreamCover | Capability::OnScreen => true,
            _ => false,
        });
        if !matches!(answer, Answer::Error(_)) {
            if mutates { self.menu_rev = self.menu_rev.wrapping_add(1); }
            if matches!(answer, Answer::Ok) && self.voice_channel.is_some()
                && !self.registry.entries().any(|(_, _, r)| matches!(r, Resource::VoiceJoin))
            {
                self.voice_channel = None;
            }
            if repaint {
                if layout { super::services::invalidate_layout(); }
                crate::render::wake();
            }
            if look { super::services::appearance::changed(); }
        }
        answer
    }
}

#[derive(Default)]
struct Lines { values: Vec<String>, invalid: bool, long: bool }

unsafe extern "C" fn collect(sink: *mut c_void, line: Str) {
    let lines = &mut *sink.cast::<Lines>();
    let max = if lines.long { 64 * 1024 } else { 16 * 1024 };
    if line.len > max || lines.values.len() >= 16 { lines.invalid = true; } else { lines.values.push(line.get().to_owned()); }
}

unsafe fn lines(vt: *const Vtable, user: &str, place: Place) -> Vec<String> {
    let mut result = Lines::default();
    let sink = (&mut result as *mut Lines).cast();
    if covers((*vt).size, offset_of!(Vtable, person), size_of::<usize>()) {
        super::called(vt, "person", || ((*vt).person)((*vt).state, Str::new(user), Str::new(place.name()), sink, collect));
    } else if place == Place::DmList && covers((*vt).size, offset_of!(Vtable, under_name), size_of::<usize>()) {
        super::called(vt, "line under a name", || ((*vt).under_name)((*vt).state, Str::new(user), sink, collect));
        return result.values.first().map(|s| evi_plugin::ui_line(&["line", s])).into_iter().collect();
    }
    result.values
}

/// What a plugin says about one person in the DM list, and when it was asked
struct Said {
    /// `ROWS` and the account's revision then: anything newer and it's asked again
    at: (u64, u64),
    since: Instant,
    lines: Rc<[String]>,
}

thread_local! {
    /// Phoenix builds every DM row twice over: its marks and its line, each frame. The plugin's
    /// answer holds both, so it's asked once and kept until something changes (5 s at most).
    /// By plugin (its context's address) and person
    static DM_LINES: RefCell<HashMap<(usize, u64), Said>> = RefCell::new(HashMap::new());
}

unsafe fn dm_lines(ctx: &HostCtx, vt: *const Vtable, user: u64) -> Rc<[String]> {
    let key = (ctx as *const HostCtx as usize, user);
    let at = (super::ROWS.load(Ordering::Acquire), crate::discord::revision());
    let kept = DM_LINES.with_borrow(|m| m.get(&key).filter(|s| s.at == at && s.since.elapsed() < Duration::from_secs(5)).map(|s| s.lines.clone()));
    if let Some(lines) = kept { return lines; }
    // Not borrowed meanwhile: the plugin may ask Evi about a row itself
    let lines: Rc<[String]> = lines(vt, &user.to_string(), Place::DmList).into();
    DM_LINES.with_borrow_mut(|m| {
        if m.len() >= 1024 { m.clear(); }
        m.insert(key, Said { at, since: Instant::now(), lines: lines.clone() });
    });
    lines
}

pub(super) unsafe fn subtitle(ctx: &HostCtx, vt: *const Vtable, user: u64) -> Option<String> {
    let mut row = InlineRow::<()>::new(Place::DmList);
    for line in dm_lines(ctx, vt, user).iter() { row.push(line, |_, _, _| None); }
    row.subtitle().map(str::trim).filter(|s| !s.is_empty() && s.len() < 200).map(str::to_owned)
}

// LOADED keeps the DLL around. Don't keep the registry locked across plugin callbacks.
pub(super) unsafe fn send(vt: *const Vtable, event: &Event) -> Reply {
    if !covers((*vt).size, offset_of!(Vtable, extension), size_of::<usize>()) { return Reply::Pass; }
    let Ok(json) = serde_json::to_string(event) else { return Reply::Pass };
    let mut result = Lines { long: matches!(event, Event::Menu { .. } | Event::Render { .. } | Event::RenderMessage { .. }), ..Default::default() };
    let what = if matches!(event, Event::Gateway { .. }) { "gateway" } else { "extension" };
    super::called(vt, what, || ((*vt).extension)((*vt).state, Str::new(&json), (&mut result as *mut Lines).cast(), collect));
    if matches!(event, Event::Input { .. } | Event::MenuCommand { .. } | Event::Shortcut { .. } | Event::Completed { .. } | Event::AccountChanged(_)
        | Event::Run { .. } | Event::Gif { .. } | Event::DoubleTap { .. } | Event::MessageClick { .. } | Event::IconClick { .. } | Event::PopupInput { .. } | Event::ChannelPin { .. } | Event::HistoryPage { .. } | Event::HistoryDone { .. }) {
        super::changed();
    }
    match result.values.as_slice() {
        [line] if !result.invalid => serde_json::from_str(line).unwrap_or(Reply::Pass),
        _ => Reply::Pass,
    }
}

unsafe fn render(ctx: &HostCtx, vt: *const Vtable, id: NonZeroU64, user: u64, about: About) -> Option<Kept> {
    if !covers((*vt).size, offset_of!(Vtable, extension), size_of::<usize>()) { return None; }
    let (pending, scope) = {
        let state = ctx.people.try_lock().ok()?;
        if !state.current() { return None; }
        let (item, author) = match about { About::Person => (user, None), About::Message(message) => (message, Some(user)) };
        match state.registry.render(id, item, author).ok()? {
            Render::Cached(value) => return Some(value.clone()),
            Render::Request(pending) => (pending, state.scope),
        }
    };
    let Reply::Render(mut value) = send(vt, &pending.event()) else { return None };
    let refused = value.validate().err().or_else(|| value.popup.as_ref().filter(|p| !crate::ui::boxes::supported(p)).map(|_| "Evi can't draw it".into()));
    if let Some(why) = refused {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Ordering::Relaxed) {
            crate::log(&format!("row icons: {}'s popup isn't shown: {why}", ctx.id));
        }
        value.popup = None;
    }
    let value = Kept::from(value);
    let mut state = ctx.people.try_lock().ok()?;
    (state.current() && state.scope == scope && state.registry.remember(pending, value.clone())).then_some(value)
}

unsafe fn append(row: &mut InlineRow<Mark>, ctx: &HostCtx, vt: *const Vtable, asked: Asked) {
    let Asked { user, place, .. } = asked;
    let native_badges = place == Place::ProfilePopout && !ctx.preview_rows && crate::host::has("decorate_profiles");
    if place == Place::DmList {
        for line in dm_lines(ctx, vt, user).iter() { row.push(line, Mark::named); }
    } else {
        // The popout's badge strip already has what the plugin gave for the profile
        let mut in_strip = if native_badges { lines(vt, &user.to_string(), Place::Profile) } else { Vec::new() };
        in_strip.retain(|line| line.starts_with(&evi_plugin::ui_line(&["at", "profile_badges", ""])));
        for line in lines(vt, &user.to_string(), place) {
            if !in_strip.contains(&line) { row.push(&line, Mark::named); }
        }
    }
    let (scope, jobs) = {
        let Ok(state) = ctx.people.try_lock() else { return };
        (state.scope, state.decorators(asked, native_badges))
    };
    for (id, about, slot) in jobs {
        let Some(value) = render(ctx, vt, id, user, about) else { continue };
        // What opens or hears a click is found again by the person alone (tips.rs)
        let live = matches!(about, About::Person);
        let tree = value.popup.filter(|_| live).map(|root| Tree { plugin: ctx.id.as_str().into(), root, from: Click { scope, key: id, piece: 0 } });
        for (piece, from) in value.row.pieces.iter().zip(0..) {
            if let Some(text) = Mark::small_text(piece) {
                row.push_resolved(slot, text);
            }
            let tip = if piece.px.is_some() { piece.tip.as_deref().unwrap_or_default() } else { &piece.text };
            for glyph in piece.icons.iter().filter(|g| g.image.valid()) {
                let Some(mark) = Mark::glyph(glyph, tip) else { continue };
                // A press can allow a deletion, so an icon that takes one has to say it's there
                let click = (value.row.clickable && live && !mark.tip.trim().is_empty()).then_some(Click { scope, key: id, piece: from });
                row.push_resolved(slot, Mark { popup: tree.clone(), click, ..mark });
            }
        }
    }
}

/// The tag a decorator is still registered under
fn heard_by(ctx: &HostCtx, click: Click) -> Option<u32> {
    let state = ctx.people.lock().ok()?;
    if state.scope != click.scope || !state.current() { return None; }
    let found = state.registry.entries().find_map(|(key, tag, r)| (key == click.key && matches!(r, Resource::Decorator { .. })).then_some(tag));
    found
}

unsafe fn deliver(ctx: &HostCtx, vt: *const Vtable, click: Click, user: u64, double: bool) -> bool {
    let Some(tag) = heard_by(ctx, click) else { return false };
    // The first click of two may be for something else: only the second is about the person
    ctx.pressed_about(double.then_some(Subject::Person(user)));
    send(vt, &Event::IconClick { tag, user, piece: click.piece, double });
    true
}

unsafe fn deliver_popup(ctx: &HostCtx, vt: *const Vtable, from: Click, user: u64, (node, input, meant): &(u32, Input, bool)) -> bool {
    let Some(tag) = heard_by(ctx, from) else { return false };
    if *meant { ctx.pressed_about(Some(Subject::Person(user))); }
    send(vt, &Event::PopupInput { tag, user, node: *node, input: input.clone() });
    true
}

/// What you did in the popup over `user`'s icon
pub(crate) fn popup_said(from: Click, user: u64, said: &(u32, Input, bool)) {
    let Ok(loaded) = LOADED.try_read() else { return };
    loaded.iter().any(|l| unsafe { deliver_popup(&l.ctx, l.vt, from, user, said) });
}

/// `at` is where the icon is, in client pixels
pub(crate) fn clicked(click: Click, user: u64, double: bool, at: [f32; 4]) {
    let Ok(loaded) = LOADED.try_read() else { return };
    let Some(l) = loaded.iter().find(|l| heard_by(&l.ctx, click).is_some()) else { return };
    // Before it hears of the click: it may open a popout there
    crate::ui::plugin_windows::pressed_icon(&l.id, at);
    unsafe { deliver(&l.ctx, l.vt, click, user, double) };
}

thread_local! { static BUILDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

fn each(asked: Asked, caller: Option<&HostCtx>, mut add: impl FnMut(&super::Loaded)) -> Result<(), Error> {
    if asked.user == 0 { return Err(Error::Invalid("missing user".into())); }
    let loaded = LOADED.try_read().map_err(|_| Error::Refused)?;
    if BUILDING.replace(true) { return Err(Error::Refused); }
    struct Reset;
    impl Drop for Reset { fn drop(&mut self) { BUILDING.set(false); } }
    let _reset = Reset;
    for l in loaded.iter() {
        if caller.is_some_and(|ctx| std::ptr::eq(ctx, &*l.ctx)) { continue; }
        if !l.ctx.people.try_lock().is_ok_and(|s| s.current()) { continue; }
        add(l);
    }
    Ok(())
}

fn collect_row(asked: Asked, caller: Option<&HostCtx>) -> Result<InlineRow<Mark>, Error> {
    let mut row = InlineRow::new(asked.place);
    each(asked, caller, |l| unsafe { append(&mut row, &l.ctx, l.vt, asked) })?;
    Ok(row)
}

/// What each plugin (its id) puts on someone's profile
pub(crate) fn on_profile(user: u64) -> Vec<(String, InlineRow<Mark>)> {
    let asked = Asked { user, place: Place::Profile, message: None };
    let mut rows = Vec::new();
    let _ = each(asked, None, |l| {
        let mut row = InlineRow::new(asked.place);
        unsafe { append(&mut row, &l.ctx, l.vt, asked) };
        rows.push((l.id.clone(), row));
    });
    rows
}

pub(crate) fn row(user: u64, place: Place) -> InlineRow<Mark> {
    collect_row(Asked { user, place, message: None }, None).unwrap_or_else(|_| InlineRow::new(place))
}

/// Over a message in chat
pub(crate) fn message_row(user: u64, message: u64) -> InlineRow<Mark> {
    collect_row(Asked { user, place: Place::ChatHeader, message: Some(message) }, None).unwrap_or_else(|_| InlineRow::new(Place::ChatHeader))
}

pub(super) fn icons(caller: &HostCtx, user: u64, place: Place) -> Result<Vec<InlineIcon>, Error> {
    let row = collect_row(Asked { user, place, message: None }, Some(caller))?;
    let mut icons = Vec::new();
    let mut left = 8.0;
    for slot in Slot::ALL {
        row.insert(slot, &mut left, 1.0, 0.0, |m| {
            if let Some(data_url) = m.data_url() {
                icons.push(InlineIcon { slot, tooltip: m.tip.clone(), data_url });
            }
        });
    }
    Ok(icons)
}

#[cfg(test)]
mod tests {
    use super::*;
    use evi_plugin::extensions::ui::{Node, Piece, Rendered};
    use evi_plugin::{Decoration, Evi, Plugin};

    struct LastSeen;
    impl Plugin for LastSeen {
        fn new(_: Evi) -> Self { Self }
        fn under_name(&self, user: &str) -> Option<String> { (user == "42").then(|| "last seen".to_string()) }
        fn person(&self, _: &str, _: Place) -> Vec<Decoration> { vec![Decoration::Line("today".into())] }
    }

    #[test]
    fn old_and_new_dm_subtitles() {
        let _alone = crate::discord::fixture_alone();
        unsafe extern "C" fn old_line(_: *mut c_void, user: Str, sink: *mut c_void, push: evi_plugin::Sink) {
            if user.get() == "42" { push(sink, Str::new("old line")); }
        }
        let ctx = HostCtx::new("last-seen");
        let host = crate::host::table(&ctx);
        unsafe {
            let mut vt = Box::from_raw(evi_plugin::__export::<LastSeen>(&*host).cast_mut());
            assert_eq!(subtitle(&ctx, &*vt, 42).as_deref(), Some("last seen"));
            assert_eq!(subtitle(&ctx, &*vt, 43).as_deref(), Some("today"));
            vt.under_name = old_line;
            vt.size = offset_of!(Vtable, person) as u32;
            super::super::changed();
            assert_eq!(subtitle(&ctx, &*vt, 42).as_deref(), Some("old line"));
            assert!(subtitle(&ctx, &*vt, 43).is_none());
            vt.size = offset_of!(Vtable, under_name) as u32;
            super::super::changed();
            assert!(subtitle(&ctx, &*vt, 42).is_none());
            (vt.stop)(vt.state);
        }
    }

    /// Asked once for a DM row's marks and line, again once something may have changed. Counted by
    /// person, as other tests say things changed meanwhile
    #[test]
    fn a_dm_row_asks_a_plugin_once() {
        let _alone = crate::discord::fixture_alone();
        use std::sync::atomic::AtomicU32;
        static ASKED: AtomicU32 = AtomicU32::new(0);
        struct Counts;
        impl Plugin for Counts {
            fn new(_: Evi) -> Self { Self }
            fn person(&self, _: &str, _: Place) -> Vec<Decoration> {
                ASKED.fetch_add(1, Ordering::SeqCst);
                vec![Decoration::Line("today".into())]
            }
        }
        let ctx = HostCtx::new("counts");
        let host = crate::host::table(&ctx);
        unsafe {
            let vt = evi_plugin::__export::<Counts>(&*host);
            let row = |user: u64| {
                let mut row = InlineRow::new(Place::DmList);
                append(&mut row, &ctx, vt, at(user, Place::DmList));
                assert_eq!(subtitle(&ctx, vt, user).as_deref(), Some("today"));
                assert_eq!(row.subtitle(), Some("today"));
            };
            // Other tests may say something changed between the two: one quiet try is enough
            assert!((0..50).any(|i| {
                let before = ASKED.load(Ordering::SeqCst);
                row(7000 + i);
                row(7000 + i);
                ASKED.load(Ordering::SeqCst) - before == 1
            }));
            let before = ASKED.load(Ordering::SeqCst);
            super::super::changed();
            row(7000);
            assert!(ASKED.load(Ordering::SeqCst) > before);
            ((*vt).stop)((*vt).state);
        }
    }

    fn at(user: u64, place: Place) -> Asked { Asked { user, place, message: None } }

    fn registration(place: Place, slot: Slot) -> Call {
        Call::Register { tag: 1, resource: Resource::Decorator { target: Decorate::Person { place, slot }, priority: 0 } }
    }

    #[test]
    fn decorators_can_load_before_a_row_renderer() {
        let _alone = crate::discord::fixture_alone();
        let mut state = People::default();
        for place in Place::ALL {
            assert!(matches!(state.apply(registration(place, Slot::AfterName)), Answer::Registered(_)));
        }
        assert!(matches!(state.apply(registration(Place::FriendsList, Slot::BeforeTimestamp)), Answer::Error(_)));
    }

    #[test]
    fn shared_profile_badge_is_not_overlaid_on_the_popout_name() {
        let _alone = crate::discord::fixture_alone();
        let mut state = People::default();
        state.apply(registration(Place::ProfilePopout, Slot::ProfileBadges));
        assert_eq!(state.decorators(at(1, Place::ProfilePopout), true).len(), 1);
        state.apply(registration(Place::Profile, Slot::ProfileBadges));
        assert_eq!(state.decorators(at(1, Place::Profile), true).len(), 1);
        assert!(state.decorators(at(1, Place::ProfilePopout), true).is_empty());
        assert_eq!(state.decorators(at(1, Place::ProfilePopout), false).len(), 1);
        state.apply(registration(Place::ProfilePopout, Slot::AfterName));
        let mut other = registration(Place::ProfilePopout, Slot::ProfileBadges);
        if let Call::Register { tag, .. } = &mut other { *tag = 2; }
        state.apply(other);
        assert_eq!(state.decorators(at(1, Place::ProfilePopout), true).len(), 2);
    }

    static CLICKS: std::sync::Mutex<Vec<(u32, u64, bool)>> = std::sync::Mutex::new(Vec::new());
    struct Clickable;
    impl Plugin for Clickable {
        fn new(_: Evi) -> Self { Self }
        fn extension(&self, event: Event) -> Reply {
            match event {
                Event::Render { id, .. } => {
                    let icons = vec![evi_plugin::extensions::ui::Glyph { image: evi_plugin::Icon::CLOCK.into(), argb: None, fallback: None }];
                    let text = if id == 44 { " " } else { "In voice" }.into();
                    let popup = if id == 45 { Node::field(1, "", "") } else { Node::text(1, "Open").press() };
                    Reply::Render(Rendered { pieces: vec![Piece { text, icons, ..Default::default() }], clickable: id != 43, popup: Some(popup), ..Default::default() })
                }
                Event::IconClick { tag, user, piece: 0, double } => { CLICKS.lock().unwrap().push((tag, user, double)); Reply::Handled }
                Event::PopupInput { tag, user, node: 1, input: Input::Press } => { CLICKS.lock().unwrap().push((tag, user, false)); Reply::Handled }
                _ => Reply::Pass,
            }
        }
    }

    #[test]
    fn a_clicked_icon_is_a_press_for_its_own_plugin() {
        let ctx = HostCtx::new("clickable");
        let host = crate::host::table(&ctx);
        unsafe {
            let vt = evi_plugin::__export::<Clickable>(&*host);
            ctx.people.lock().unwrap().revision = crate::discord::revision();
            let Answer::Registered(key) = ctx.people.lock().unwrap().apply(registration(Place::DmList, Slot::AfterName)) else { panic!() };
            let click = |user| {
                let mut row = InlineRow::new(Place::DmList);
                append(&mut row, &ctx, vt, at(user, Place::DmList));
                let mut found = None;
                row.insert(Slot::AfterName, &mut 100.0, 16.0, 3.0, |m| found = Some((m.click, m.popup.clone())));
                found.expect("an icon")
            };
            assert!(click(45).1.is_none(), "it could collect what's typed");
            let from = click(43).1.expect("a popup needs no click").from;
            let click = |user| click(user).0;
            assert_eq!(click(43), None);
            assert_eq!(click(44), None, "nothing would tell you it's there");
            let made = click(42).unwrap();
            assert_eq!(made.key, key);
            assert!(deliver(&ctx, vt, made, 42, true) && ctx.take_press_about() == Some(Some(Subject::Person(42))));
            assert!(deliver(&ctx, vt, made, 42, false) && ctx.take_press_about() == Some(None));
            let said = |meant| (1, Input::Press, meant);
            assert!(deliver_popup(&ctx, vt, from, 43, &said(true)) && ctx.take_press_about() == Some(Some(Subject::Person(43))));
            assert!(deliver_popup(&ctx, vt, from, 43, &said(false)) && !ctx.take_press());
            assert_eq!(CLICKS.lock().unwrap().drain(2..).collect::<Vec<_>>(), [(1, 43, false); 2]);
            assert_eq!(*CLICKS.lock().unwrap(), [(1, 42, true), (1, 42, false)]);
            assert!(!deliver(&ctx, vt, Click { scope: Scope::default(), ..made }, 42, false), "another plugin's, or from before a restart");
            ctx.people.lock().unwrap().apply(Call::Release(key));
            assert!(!deliver(&ctx, vt, made, 42, false) && !ctx.take_press());
            assert_eq!(CLICKS.lock().unwrap().len(), 2);
            ((*vt).stop)((*vt).state);
        }
    }

    struct Sent;
    impl Plugin for Sent {
        fn new(_: Evi) -> Self { Self }
        fn extension(&self, event: Event) -> Reply {
            let Event::RenderMessage { message, user, .. } = event else { return Reply::Pass };
            let piece = Piece::small_text(format!("{user} {message}"), 12, "Their time when sent");
            Reply::Render(Rendered { pieces: vec![piece], clickable: true, popup: Some(Node::text(1, "Open").press()), ..Default::default() })
        }
    }

    #[test]
    fn a_text_over_each_message_is_its_own() {
        let ctx = HostCtx::new("sent");
        let host = crate::host::table(&ctx);
        unsafe {
            let vt = evi_plugin::__export::<Sent>(&*host);
            ctx.people.lock().unwrap().revision = crate::discord::revision();
            let resource = Resource::Decorator { target: Decorate::Message { slot: Slot::AfterName }, priority: 0 };
            let Answer::Registered(_) = ctx.people.lock().unwrap().apply(Call::Register { tag: 1, resource }) else { panic!() };
            let said = |place: Place, message: Option<u64>| {
                let mut row = InlineRow::new(place);
                append(&mut row, &ctx, vt, Asked { user: 42, place, message });
                let mut found = vec![];
                row.insert(Slot::AfterName, &mut 1000.0, 16.0, 3.0, |m| found.push((m.text.clone(), m.tip.clone(), m.click.is_some() || m.popup.is_some())));
                found
            };
            let text = |t: &str| vec![(Some((t.into(), 12)), "Their time when sent".to_string(), false)];
            assert_eq!(said(Place::ChatHeader, Some(7)), text("42 7"));
            assert_eq!(said(Place::ChatHeader, Some(8)), text("42 8"), "no click: it's found again by the person alone");
            assert!(said(Place::ChatHeader, None).is_empty() && said(Place::MemberList, Some(7)).is_empty());
            ((*vt).stop)((*vt).state);
        }
    }

    struct EverywhereAndPopout;
    impl Plugin for EverywhereAndPopout {
        fn new(_: Evi) -> Self { Self }
        fn person(&self, _: &str, place: Place) -> Vec<Decoration> {
            let mark = |tip| evi_plugin::Mark::new(evi_plugin::Icon::CLOCK, tip);
            let mut marks = vec![Decoration::At(Slot::ProfileBadges, mark("both")), Decoration::Mark(mark("name"))];
            if place == Place::ProfilePopout { marks.push(Decoration::At(Slot::ProfileBadges, mark("popout"))); }
            marks
        }
    }

    #[test]
    fn the_popouts_strip_shows_a_shared_badge_once() {
        let _guard = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let had = crate::host::has("decorate_profiles");
        let ctx = HostCtx::new("popout");
        let host = crate::host::table(&ctx);
        let tips = |strip_is_native| {
            crate::host::able("decorate_profiles", strip_is_native);
            let mut row = InlineRow::new(Place::ProfilePopout);
            unsafe {
                let vt = evi_plugin::__export::<EverywhereAndPopout>(&*host);
                append(&mut row, &ctx, vt, at(42, Place::ProfilePopout));
                ((*vt).stop)((*vt).state);
            }
            let (mut room, mut tips) = (100.0, Vec::new());
            row.insert(Slot::ProfileBadges, &mut room, 1.0, 0.0, |m| tips.push(m.tip.clone()));
            tips
        };
        assert_eq!(tips(true), ["popout"]);
        assert_eq!(tips(false), ["both", "popout"]);
        crate::host::able("decorate_profiles", had);
    }

    #[test]
    fn a_row_cant_request_another_row() {
        BUILDING.set(true);
        assert!(matches!(collect_row(at(42, Place::FriendsList), None), Err(Error::Refused)));
        assert!(BUILDING.replace(false));
        assert!(matches!(collect_row(at(0, Place::ChatHeader), None), Err(Error::Invalid(_))));
    }

    #[test]
    fn settings_invalidate_in_flight_renders() {
        let _alone = crate::discord::fixture_alone();
        let mut state = People::default();
        let Answer::Registered(id) = state.apply(registration(Place::Profile, Slot::ProfileBadges)) else { panic!() };
        let Render::Request(job) = state.registry.render(id, 42, None).unwrap() else { panic!() };
        state.clear_cache();
        assert!(!state.registry.remember(job, Kept::default()));
    }
}
