//! Shared services use the same lifetime and callback table as a person's decorations.
use super::{by_ctx, by_id, people::send, snapshot, try_by_id, try_snapshot, Loaded};
use crate::host::HostCtx;
use evi_plugin::{
    data::Payload,
    extensions::{on_screen, stores::{StoreDomain, StoreKind}, ui::*, Action, Answer, Call, Error, Event, MenuEvent, Query, Reply, Resource},
    MenuItem, MenuKind, MenuTarget, Str, Vtable,
};
use serde_json::{json, Value};
use std::{num::NonZeroU64, path::Path, sync::atomic::{AtomicBool, AtomicU64, Ordering}, sync::Arc};

use crate::{native_rows::tips::Piece, native_ui::motion};

pub(crate) mod appearance;
pub(crate) mod chats;
pub(crate) mod choices;
pub(crate) use choices::alerts_on;
pub(crate) mod compose;
pub(crate) mod consent;
pub(crate) mod discord_ops;
pub(crate) mod dms;
pub(crate) mod files;
pub(in crate::plugins) mod native_menu;
pub(crate) mod gifs;
pub(crate) mod gestures;
pub(crate) mod history;
pub(crate) mod hotkeys;
#[cfg_attr(not(windows), path = "services/intl/absent.rs")]
mod intl;
pub(crate) mod lines;
mod panel;
pub(crate) mod rest;
pub(crate) mod review;
pub(crate) mod sounds;
pub(crate) mod viewer;
pub(crate) mod voice;
pub(super) use panel::items;
#[cfg(test)]
pub(crate) use panel::header_pressed;
#[cfg(test)]
pub(crate) use panel::run;
pub(crate) use panel::{dialog_supported, flush, mount_icon_pressed, run_local, valid_arguments, window_input};

pub(super) fn supported(resource: &Resource) -> bool {
    if matches!(resource, Resource::Shortcut { global: false, .. }) && !crate::sys::IN_WINDOW {
        return false;
    }
    match resource {
        Resource::Sound { name, mode } => sounds::accepts(name, mode),
        Resource::Look(evi_plugin::extensions::Look::PhoenixFonts { .. }) => crate::native_ui::fonts::available(),
        Resource::Look(_) => true,
        Resource::Subscribe { event, .. } => {
            event.len() <= 96 && event.bytes().all(|b| b.is_ascii_uppercase() || b == b'_' || b.is_ascii_digit())
        }
        Resource::IdentifyProperties { .. } => crate::native_ui::identify::available() || cfg!(test),
        Resource::HideTyping => crate::native_ui::typing::available() || cfg!(test),
        Resource::Menu(m) if m.menu == Menu::Gif => {
            crate::native_ui::gifs::available()
                && !m.conditional && m.children.is_empty() && valid_choice(&m.row)
                && !m.row.danger && review::plain(&m.row.label)
        }
        Resource::Menu(m) => {
            matches!(m.menu, Menu::Message | Menu::User | Menu::Channel | Menu::Guild | Menu::Attach)
                && m.children.len() <= 8 && valid_choice(&m.row) && m.children.iter().all(valid_choice)
        }
        Resource::View { at: Mount::HeaderActions, root } => {
            (crate::native_ui::header::available() || crate::preview::shows_windows() || cfg!(test))
                && bar_icon(root).is_some()
        }
        Resource::View { at: Mount::ComposerActions, root } => {
            (crate::native_ui::composer_actions::available() || cfg!(test))
                && bar_icon(root).is_some()
        }
        Resource::View { at: Mount::AboveComposer, root } => {
            (crate::native_ui::above_composer::available() || cfg!(test)) && bar(root).is_some()
        }
        Resource::View { at: at @ (Mount::MemberList | Mount::UserPanel), root } => {
            (crate::native_ui::mounts::available(at) || cfg!(test)) && lines::supported(root)
        }
        Resource::View { at: Mount::ServerList, root } => {
            (crate::native_ui::rail::available() || cfg!(test)) && (empty(root) || list_button(root).is_some())
        }
        Resource::View { at: Mount::Dialog { .. } | Mount::Popout { .. } | Mount::Card { .. } | Mount::SettingsPage, root } if root.widget.style().is_some() => {
            crate::ui::boxes::supported(root)
        }
        Resource::View { at: Mount::SettingsPage, root } => panel::supported(root),
        Resource::View { at: Mount::Dialog { .. }, root } => panel::dialog_supported(root),
        Resource::StoreSubscribe { store: StoreDomain::Unread, .. } => crate::native_ui::unread::available() || cfg!(test),
        Resource::StoreSubscribe { .. } => true,
        Resource::OnScreen { .. } => crate::native_ui::entries::able() || cfg!(test),
        Resource::StreamCover { areas, .. } | Resource::CaptureCover { areas, .. } => {
            cfg!(windows) && areas.iter().all(|a| *a == evi_plugin::extensions::cover::Area::Window) || crate::native_ui::entries::able() || cfg!(test)
        }
        Resource::DmList(list) => crate::native_ui::sidebar::available() && dms::supported(list),
        Resource::ChannelPins(_) => crate::native_ui::channels::available(),
        Resource::ViewerZoom(_) => crate::native_ui::viewer::available(),
        Resource::VoiceJoin => true,
        // Which message is under the mouse came from Phoenix's accessibility tree (pages.rs)
        Resource::MessageClick | Resource::DoubleTap(_) => false,
        Resource::Shortcut { keys, global: false } => gestures::supported(keys),
        Resource::Shortcut { keys, global: true } => hotkeys::supported(keys),
        #[cfg(target_os = "linux")]
        Resource::Command(_) if !crate::native_commands::available() => false,
        Resource::Command(c) => c.icon.is_none(),
        _ => false,
    }
}

/// Visit every loaded plugin whose state is unlocked and matches the active account.
pub(super) fn for_current_plugins(mut visit: impl FnMut(&Loaded, &super::people::People)) -> Option<()> {
    for plugin in &try_snapshot()? {
        let Some(state) = crate::try_lock(&plugin.ctx.people) else { continue };
        if state.current() { visit(plugin, &state); }
    }
    Some(())
}

/// Everything plugins have registered, by its scope and key. None while one is busy
pub(crate) fn registered() -> Option<std::collections::HashSet<(u64, NonZeroU64)>> {
    let mut all = std::collections::HashSet::new();
    for plugin in &try_snapshot()? {
        let state = crate::try_lock(&plugin.ctx.people)?;
        all.extend(state.registry.entries().map(|(key, ..)| (state.scope.0, key)));
    }
    Some(all)
}

/// Phoenix's own views can't load a picture from elsewhere
pub(super) fn local(image: &Image) -> bool {
    let fits = |svg: &String| svg.len() <= 8192;
    image.valid() && match image {
        Image::Named(_) => true,
        Image::Svg(svg) => fits(svg),
        Image::Frames { svgs, .. } | Image::Cued { svgs, .. } => svgs.iter().all(fits),
        _ => false,
    }
}

/// One launcher per plugin, even if it registers more than one view.
#[derive(Clone, PartialEq)]
pub(crate) struct HeaderIcon {
    pub id: String,
    pub face: Face,
    pub image: Image,
    scope: super::people::Scope,
    key: NonZeroU64,
}

/// `Node::icon` and `Node::row` start with an empty style, which is none either
fn unstyled(node: &Node) -> Option<&Widget> {
    node.widget.style().is_none_or(|s| *s == Style::default()).then(|| node.widget.plain())
}

/// What a plugin says of how its icon in the toolbar or the message box looks. The rest is as Discord's
/// own there.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Face {
    pub label: Option<String>,
    /// At rest and under the mouse
    pub back: [Option<Paint>; 2],
    pub ink: [Option<Paint>; 2],
    pub radius: Option<f32>,
    pub selected: bool,
    pub disabled: bool,
    pub badge: Option<Badge>,
}

/// What `Face` is read from, for the plugin's author
const ICON_TAKES: &str = "tip, colour, background, hover (its background and colour), one radius, selected, disabled and badge";

/// Whatever else its node says is left out, so that place keeps Discord's look: `icon_leaves_out` has its names
fn bar_icon(root: &Node) -> Option<(&Image, Face)> {
    read_bar_icon(root).map(|(image, face, _)| (image, face))
}

fn read_bar_icon(root: &Node) -> Option<(&Image, Face, Vec<String>)> {
    let Widget::Icon(image) = root.widget.plain() else { return None };
    if !local(image) || !root.children.is_empty() {
        return None;
    }
    let mut rest = root.widget.style().cloned().unwrap_or_default();
    let mut hover = rest.hover.take().unwrap_or_default();
    let pair = |rest: Option<Paint>, hover: Option<Paint>| { let lit = hover.or_else(|| rest.clone()); [rest, lit] };
    let round = std::mem::take(&mut rest.radius);
    let even = round == Corners::from(round.top_left);
    let tip = rest.tip.take();
    let label = tip.clone().filter(|t| is_label(t));
    let mut left_out = Vec::new();
    left_out.extend((tip != label).then(|| "tip (one short line)".to_string()));
    left_out.extend((!even).then(|| "radius (one for all corners)".to_string()));
    let face = Face {
        label,
        back: pair(rest.background.take(), hover.background.take()),
        ink: pair(rest.font.colour.take(), hover.colour.take()),
        radius: (even && round != Corners::default()).then_some(round.top_left),
        selected: std::mem::take(&mut rest.selected),
        disabled: std::mem::take(&mut rest.disabled),
        badge: rest.badge.take().filter(|b| *b != Badge::Count(0)),
    };
    rest.press = false;
    // Only what's set is written out, under the name it's set by
    let set = |value: Value, of: &str| value.as_object().map(|o| o.keys().map(|k| format!("{of}{k}")).collect::<Vec<_>>()).unwrap_or_default();
    // This runs for every drawing of a toolbar too, and hardly any icon has something left
    if rest != Style::default() || hover != Change::default() {
        left_out.extend(set(json!(std::mem::take(&mut rest.font)), ""));
        left_out.extend(set(json!(rest), ""));
        left_out.extend(set(json!(hover), "hover's "));
    }
    Some((image, face, left_out))
}

/// Why an icon in the toolbar or the message box won't look as its node says, or None when it will
fn icon_leaves_out(resource: &Resource) -> Option<String> {
    let Resource::View { at: at @ (Mount::HeaderActions | Mount::ComposerActions), root } = resource else { return None };
    let (.., left_out) = read_bar_icon(root)?;
    let place = if *at == Mount::HeaderActions { "toolbar" } else { "message box" };
    (!left_out.is_empty()).then(|| format!("an icon in the {place} can't set {}. It takes {ICON_TAKES}", left_out.join(", ")))
}

impl HeaderIcon {
    /// The tag of its view and of the node in it, while the plugin still has it there to be pressed
    fn view<'a>(&self, mount: &Mount, entries: impl IntoIterator<Item = (NonZeroU64, u32, &'a Resource)>) -> Option<(u32, u32)> {
        entries.into_iter().find_map(|(key, tag, resource)| match resource {
            Resource::View { at, root } if at == mount && key == self.key => {
                bar_icon(root).filter(|(_, face)| !face.disabled).map(|_| (tag, root.tag))
            }
            _ => None,
        })
    }

    pub(crate) fn owner(&self) -> motion::Owner<'_> {
        motion::Owner { plugin: &self.id, piece: Piece { scope: self.scope.0, key: self.key, nth: 0 } }
    }
}

fn mount_icons(target: Mount) -> Option<Vec<HeaderIcon>> {
    let mut icons = Vec::new();
    for_current_plugins(|plugin, state| {
        for (key, _, resource) in state.registry.entries() {
            let Resource::View { at, root } = resource else { continue };
            if let Some((image, face)) = bar_icon(root).filter(|_| *at == target) {
                let mut face = face;
                face.label.get_or_insert_with(|| plugin.ctx.name.get().unwrap_or(&plugin.id).clone());
                icons.push(HeaderIcon { id: plugin.id.clone(), face, image: image.clone(), scope: state.scope, key });
                break;
            }
        }
    })?;
    Some(icons)
}

pub(crate) fn header_icons() -> Option<Vec<HeaderIcon>> {
    mount_icons(Mount::HeaderActions)
}

pub(crate) fn composer_icons() -> Option<Vec<HeaderIcon>> {
    mount_icons(Mount::ComposerActions)
}

/// A button of a plugin's bar above the message box
#[derive(Clone)]
pub(crate) struct BarButton {
    pub plugin: String,
    pub label: String,
    pub image: Option<Image>,
    pub style: ButtonStyle,
    pub active: bool,
    pub disabled: bool,
    scope: super::people::Scope,
    key: NonZeroU64,
    node: u32,
    nth: u32,
}

impl BarButton {
    pub(crate) fn owner(&self) -> motion::Owner<'_> {
        motion::Owner { plugin: &self.plugin, piece: Piece { scope: self.scope.0, key: self.key, nth: self.nth } }
    }
    pub(crate) fn press(&self) {
        press(self.plugin.clone(), self.scope.0, self.key, self.node);
    }
}

/// Off Phoenix's UI thread: the plugin may take its time
fn off_ui(press: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().name("evi press".into()).spawn(press);
}

pub(crate) fn press(plugin: String, scope: u64, key: NonZeroU64, node: u32) {
    off_ui(move || window_input(&plugin, scope, key, node, evi_plugin::extensions::Input::Press, true));
}

pub(crate) fn press_icon(mount: Mount, icon: HeaderIcon, anchor: evi_plugin::extensions::HeaderAnchor) {
    off_ui(move || {
        if matches!(mount_icon_pressed(mount, &icon, anchor), Some(Reply::Pass)) {
            crate::render::open_plugin_dialog(icon.id);
        }
    });
}

pub(crate) struct Bar {
    /// One bar with lines between the buttons
    pub joined: bool,
    pub buttons: Vec<BarButton>,
}

struct Written<'a> {
    node: u32,
    label: &'a str,
    image: Option<&'a Image>,
    style: ButtonStyle,
    active: bool,
    disabled: bool,
}

/// Whether they're joined, and the buttons. None for what Evi doesn't draw there
fn bar(root: &Node) -> Option<(bool, Vec<Written<'_>>)> {
    let mut style = root.widget.style().cloned().unwrap_or_default();
    let (nodes, gap) = match root.widget.plain() {
        Widget::Stack { horizontal: true, gap, .. } if root.children.len() <= 4 => (root.children.as_slice(), Some(style.gap.take().unwrap_or(f32::from(*gap)))),
        Widget::Stack { .. } => return None,
        _ => (std::slice::from_ref(root), None),
    };
    if style != Style::default() {
        return None;
    }
    let buttons = nodes.iter().map(|n| {
        let written = match unstyled(n)? {
            Widget::Button { label, icon, style, active, disabled, .. } => Written { node: n.tag, label, image: icon.as_ref(), style: *style, active: *active, disabled: *disabled },
            Widget::Icon(image) => Written { node: n.tag, label: "", image: Some(image), style: ButtonStyle::Secondary, active: false, disabled: false },
            _ => return None,
        };
        let Written { label, image, .. } = written;
        let drawn = image.is_none_or(local) && !(label.trim().is_empty() && image.is_none());
        (drawn && label.chars().count() <= 40 && review::plain(label) && !label.contains('\n')).then_some(written)
    });
    let buttons = buttons.collect::<Option<Vec<_>>>()?;
    Some((gap == Some(0.0) && buttons.iter().all(|b| b.style == ButtonStyle::Secondary), buttons))
}

pub(crate) fn above_composer() -> Option<Vec<Bar>> {
    let mut out = Vec::new();
    for_current_plugins(|plugin, state| {
        for (key, _, resource) in state.registry.entries() {
            let Resource::View { at: Mount::AboveComposer, root } = resource else { continue };
            let Some((joined, written)) = bar(root).filter(|(_, b)| !b.is_empty()) else { continue };
            let button = |(nth, w): (u32, Written)| BarButton {
                plugin: plugin.id.clone(),
                label: w.label.into(),
                image: w.image.cloned(),
                style: w.style,
                active: w.active,
                disabled: w.disabled,
                scope: state.scope,
                key,
                node: w.node,
                nth,
            };
            out.push(Bar { joined, buttons: (0..).zip(written).map(button).collect() });
        }
    })?;
    Some(out)
}

/// A plugin's button in the server list
#[derive(Clone, PartialEq)]
pub(crate) struct ListButton {
    plugin: String,
    pub label: String,
    pub image: Image,
    paints: [Paint; 4],
    scope: super::people::Scope,
    key: NonZeroU64,
    node: u32,
}

impl ListButton {
    pub(crate) fn owner(&self) -> motion::Owner<'_> {
        motion::Owner { plugin: &self.plugin, piece: Piece { scope: self.scope.0, key: self.key, nth: 0 } }
    }
    pub(crate) fn press(&self) {
        press(self.plugin.clone(), self.scope.0, self.key, self.node);
    }
    /// Background, icon, and both under the mouse
    pub(crate) fn paints(&self) -> [&Paint; 4] {
        self.paints.each_ref()
    }
}

/// A `Stack` without anything in it: there's nothing to show
fn empty(root: &Node) -> bool {
    matches!(root.widget.plain(), Widget::Stack { .. }) && root.children.is_empty()
}

pub(super) fn is_label(text: &str) -> bool {
    !text.is_empty() && text.chars().count() <= 100 && review::plain(text) && !text.contains('\n')
}

/// The icon, tooltip and colours of a button in the server list. Anything else a node can say is refused,
/// as Evi wouldn't draw it.
fn list_button(root: &Node) -> Option<(&Image, &str, [Paint; 4])> {
    let (Widget::Icon(image), Some(style)) = (root.widget.plain(), root.widget.style()) else { return None };
    if !local(image) {
        return None;
    }
    let mut rest = style.clone();
    let mut hover = rest.hover.take().unwrap_or_default();
    let back = rest.background.take().unwrap_or_else(|| Paint::token("background-surface-high", 0xff24_2429));
    let ink = rest.font.colour.take().unwrap_or_else(|| Paint::token("interactive-icon-default", 0xffb5_bac1));
    let hovered = [hover.background.take().unwrap_or_else(|| back.clone()), hover.colour.take().unwrap_or_else(|| ink.clone())];
    let pressed = std::mem::take(&mut rest.press);
    rest.tip.take();
    let label = style.tip.as_deref().filter(|t| is_label(t))?;
    let [back_hovered, ink_hovered] = hovered;
    (pressed && rest == Style::default() && hover == Change::default() && root.children.is_empty()).then_some((image, label, [back, ink, back_hovered, ink_hovered]))
}

/// None while a plugin is busy: which of them has buttons there can't be told then
pub(crate) fn server_list() -> Option<Vec<ListButton>> {
    let mut out = Vec::new();
    for plugin in &try_snapshot()? {
        let state = crate::try_lock(&plugin.ctx.people)?;
        if !state.current() {
            continue;
        }
        for (key, _, resource) in state.registry.entries() {
            let Resource::View { at: Mount::ServerList, root } = resource else { continue };
            if let Some((image, label, paints)) = list_button(root) {
                out.push(ListButton { plugin: plugin.id.clone(), label: label.into(), image: image.clone(), paints, scope: state.scope, key, node: root.tag });
            }
        }
    }
    Some(out)
}

/// Snapshot the registrations, not plugin pointers. A picker can outlive its DLL.
#[derive(Clone)]
pub(crate) struct LocalCommand {
    pub plugin: String,
    pub command: evi_plugin::extensions::commands::Command,
    scope: super::people::Scope,
    key: NonZeroU64,
    owner: std::sync::Weak<HostCtx>,
}
impl PartialEq for LocalCommand {
    fn eq(&self, other: &Self) -> bool {
        self.owner.ptr_eq(&other.owner) && self.scope == other.scope && self.key == other.key && self.command == other.command
    }
}
impl LocalCommand {
    pub(crate) fn current(&self) -> bool {
        self.owner.upgrade().is_some_and(|ctx| Ticket(self.scope).valid(&ctx))
    }
}

pub(crate) fn dialog_mount(plugin_id: &str, dialog_id: &str) -> Option<(u64, NonZeroU64, Node)> {
    let l = try_by_id(plugin_id)?;
    let s = crate::try_lock(&l.ctx.people)?;
    if !s.current() {
        return None;
    }
    let found = s.registry.entries().find_map(|(key, _, r)| match r {
        Resource::View { at: Mount::Dialog { id }, root } if id == dialog_id && root.widget.style().is_none() => Some((s.scope.0, key, root.clone())),
        _ => None,
    });
    found
}

/// A view that is a window of its plugin's own design: (its mount, scope, key and root). The outer None: that
/// can't be told right now
pub(crate) fn window_mount(plugin_id: &str, id: &str) -> Option<Option<(Mount, u64, NonZeroU64, Node)>> {
    let g = try_snapshot()?;
    let Some(l) = g.iter().find(|l| l.id == plugin_id) else { return Some(None) };
    let state = crate::try_lock(&l.ctx.people)?;
    let found = state.registry.entries().find_map(|(key, _, r)| match r {
        Resource::View { at: at @ (Mount::Dialog { id: own } | Mount::Popout { id: own } | Mount::Card { id: own, .. }), root } if own == id && root.widget.style().is_some() => {
            Some((at.clone(), state.scope.0, key, root.clone()))
        }
        _ => None,
    });
    Some(found.filter(|_| state.current()))
}

#[cfg(test)]
pub(crate) fn test_command(command: evi_plugin::extensions::commands::Command) -> LocalCommand {
    LocalCommand {
        plugin: "test".into(), command, key: NonZeroU64::MIN,
        scope: Default::default(), owner: std::sync::Weak::new(),
    }
}

pub(crate) fn local_commands() -> Option<Vec<LocalCommand>> {
    let mut out = Vec::new();
    for_current_plugins(|l, state| {
        for (key, _, r) in state.registry.entries() {
            if let Resource::Command(command) = r {
                out.push(LocalCommand {
                    plugin: l.id.clone(), command: command.clone(), scope: state.scope,
                    key, owner: Arc::downgrade(&l.ctx),
                });
            }
        }
    })?;
    Some(out)
}

fn operation(available: bool) -> Answer {
    if available { Answer::Ok } else { Answer::Error(Error::Unsupported) }
}

const MAX_EXCHANGE_BYTES: usize = 64 * 1024;
const MAX_SAVE_EXCHANGE_BYTES: usize = 64 * 1024 * 1024;
const MAX_DMS_EXCHANGE_BYTES: usize = 1024 * 1024;
/// A window of 4096 nodes with short texts takes about 1 MB
const MAX_VIEW_EXCHANGE_BYTES: usize = 4 * 1024 * 1024;

fn parse_call(request: &str) -> Option<Call> {
    if request.len() <= MAX_EXCHANGE_BYTES {
        return serde_json::from_str(request).ok();
    }
    if request.len() > MAX_SAVE_EXCHANGE_BYTES {
        return None;
    }
    // Only Action::SaveFile payloads may exceed 64 KiB (up to 64 MiB JSON), views (up to 4 MiB) and
    // DM lists (up to 1 MiB).
    let head = &request.as_bytes()[..request.len().min(256)];
    if request.len() <= MAX_VIEW_EXCHANGE_BYTES && head.windows(8).any(|w| w == b"\"view\":{") {
        return serde_json::from_str(request).ok().filter(|call| {
            matches!(call, Call::Probe(r) | Call::Register { resource: r, .. } | Call::Update { resource: r, .. } if matches!(r, Resource::View { .. }))
        });
    }
    if request.len() <= MAX_DMS_EXCHANGE_BYTES && head.windows(11).any(|w| w == b"\"dm_list\":{") {
        return serde_json::from_str(request).ok().filter(|call| {
            matches!(call, Call::Probe(r) | Call::Register { resource: r, .. } | Call::Update { resource: r, .. } if matches!(r, Resource::DmList(_)))
        });
    }
    if !head.windows(9).any(|w| w == b"\"perform\"") || !head.windows(11).any(|w| w == b"\"save_file\"") {
        return None;
    }
    let call: Call = serde_json::from_str(request).ok()?;
    matches!(call, Call::Perform { action: Action::SaveFile { .. }, .. }).then_some(call)
}

fn supports_action(action: &Action) -> bool {
    match action {
        Action::ImportSound(name) => choices::enabled() && sounds::supported(name),
        Action::RecordShortcut => choices::enabled(),
        Action::SaveFile { extension, .. } => files::sanitize_extension(extension).is_ok(),
        Action::HistoryFetch(_) | Action::HistorySearch(_) | Action::HistoryCancel { .. } | Action::Navigate(_) | Action::OpenProfile(_) => true,
        Action::DiscordOp(op) => discord_ops::supports(op),
        Action::InsertComposer(_) | Action::ReplaceComposer(_) => crate::native_ui::compose::available(),
        Action::Choose { .. } | Action::Copy(_) | Action::Notify { .. } | Action::Fetch { .. } | Action::OpenUrl(_)
        | Action::OpenImage(_) | Action::OpenThemesFolder | Action::SetSetting { .. } => true,
        _ => false,
    }
}

/// How much is unread is Evi's own number: it takes none of what the other stores keep
fn uses_unread(call: &Call) -> bool {
    match call {
        Call::Read(Query::StoreSnapshot(kind)) | Call::ProbeQuery(Query::StoreSnapshot(kind)) => *kind == StoreKind::Unread,
        Call::Probe(Resource::StoreSubscribe { store, .. }) | Call::Register { resource: Resource::StoreSubscribe { store, .. }, .. } => *store == StoreDomain::Unread,
        _ => false,
    }
}

fn uses_stores(call: &Call) -> bool {
    use evi_plugin::extensions::Capability::Stores;
    match call {
        _ if uses_unread(call) => false,
        Call::Read(q) | Call::ProbeQuery(q) => q.capability() == Stores,
        Call::Probe(r) | Call::Register { resource: r, .. } => r.capability() == Stores,
        _ => false,
    }
}

/// Where a plugin's buttons sit between Phoenix's own
fn among_phoenixs(at: &Mount) -> bool {
    matches!(at, Mount::HeaderActions | Mount::ComposerActions | Mount::AboveComposer | Mount::MemberList | Mount::UserPanel | Mount::ServerList)
}

/// How many pieces a view there shows: an empty stack none, a widget by itself one
fn drawn(root: &Node) -> usize {
    if matches!(root.widget.plain(), Widget::Stack { .. }) { root.children.len() } else { 1 }
}

/// Whether a call changes what such buttons look like: GPUI shows a view it wasn't told about as it was
fn redraws_phoenix(now: &super::registry::Registry, call: &Call) -> bool {
    let had = |key: &NonZeroU64| now.entries().find(|(k, ..)| k == key).map(|(_, _, r)| r);
    match call {
        Call::Register { resource: Resource::View { at, .. }, .. } => among_phoenixs(at),
        Call::Update { id, resource } => matches!(resource, Resource::View { at, .. } if among_phoenixs(at)) && had(id) != Some(resource),
        Call::Release(id) => matches!(had(id), Some(Resource::View { at, .. }) if among_phoenixs(at)),
        _ => false,
    }
}

/// Whether a call changes the DM list's sections, which are drawn with the next frame: it's what a click
/// on a header leads to
fn changes_dms(now: &super::registry::Registry, call: &Call) -> bool {
    let had = |key: &NonZeroU64| now.entries().find(|(k, ..)| k == key).map(|(_, _, r)| r);
    match call {
        Call::Register { resource: Resource::DmList(_), .. } => true,
        Call::Update { id, resource: resource @ Resource::DmList(_) } => had(id) != Some(resource),
        Call::Release(id) => matches!(had(id), Some(Resource::DmList(_))),
        _ => false,
    }
}

/// Whether a call moves what's around such buttons
fn shifts(now: &super::registry::Registry, call: &Call) -> bool {
    let pieces = |key: &NonZeroU64| {
        now.entries().find_map(|(k, _, r)| match r {
            Resource::View { ref at, ref root } if k == *key && among_phoenixs(at) => Some(drawn(root)),
            _ => None,
        })
    };
    match call {
        Call::Register { resource: Resource::View { at, .. }, .. } => among_phoenixs(at),
        Call::Update { id, resource: Resource::View { at, root } } => among_phoenixs(at) && pieces(id) != Some(drawn(root)),
        Call::Release(id) => pieces(id).is_some(),
        _ => false,
    }
}

pub(crate) fn exchange(ctx: &Arc<HostCtx>, request: &str) -> String {
    let call = parse_call(request);
    if let Some(ref call) = call {
        if !matches!(call, Call::Release(_)) && !ctx.is_alive() {
            return serde_json::to_string(&Answer::Error(Error::Refused)).expect("extension answer");
        }
    }
    if call.as_ref().is_some_and(uses_stores) {
        ctx.uses.stores();
    }
    if call.as_ref().is_some_and(uses_unread) && crate::native_ui::unread::available() {
        ctx.uses.unread();
    }
    if let Some(integration) = call.as_ref().and_then(crate::native_ui::needed_by) {
        crate::native_ui::asked(&ctx.id, integration);
    }
    let left_out = match &call {
        Some(Call::Probe(r) | Call::Register { resource: r, .. } | Call::Update { resource: r, .. }) => icon_leaves_out(r),
        _ => None,
    };
    let mut dropped_hotkey = None;
    let answer = match call {
        Some(Call::Probe(ref resource)) if left_out.is_some() && supported(resource) => Answer::Error(Error::Invalid(left_out.clone().unwrap_or_default())),
        Some(Call::ProbeAction(action)) => {
            if !supports_action(&action) {
                Answer::Error(Error::Unsupported)
            } else if let Err(e) = action.validate() {
                Answer::Error(e)
            } else {
                match &action {
                    Action::DiscordOp(op) => discord_ops::probed(ctx, op),
                    Action::InsertComposer(_) | Action::ReplaceComposer(_) => compose::WRITING.may_ask(ctx),
                    _ => {}
                }
                Answer::Ok
            }
        }
        Some(Call::ProbeQuery(ref query @ (Query::Format { .. } | Query::TimeZone { .. } | Query::SortKeys { .. }))) if query.validate().is_ok() => operation(intl::available()),
        Some(Call::ProbeQuery(Query::StoreSnapshot(StoreKind::Unread))) => operation(crate::native_ui::unread::available()),
        Some(Call::ProbeQuery(Query::FavoriteGifs)) => operation(crate::native_ui::gifs::available()),
        Some(Call::ProbeQuery(query)) => {
            if let Err(e) = query.validate() {
                Answer::Error(e)
            } else {
                operation(matches!(
                    query,
                    Query::Version | Query::LocalOffset(_) | Query::Region | Query::KeysHeld | Query::StorageKeys | Query::Setting(_)
                    | Query::Themes | Query::Fonts | Query::SoundNames | Query::OnlineFriends | Query::DrawnMessage(_)
                    | Query::InlineMarks { .. } | Query::Entity(_) | Query::Entities(_) | Query::StoreSnapshot(_)
                    | Query::History(_) | Query::HistorySearch(_) | Query::PluginEnabled(_) | Query::StreamCover
                ))
            }
        }
        Some(Call::Read(query)) => read(ctx, query).map_or_else(Answer::Error, Answer::Data),
        Some(Call::Probe(Resource::View { ref root, .. }) | Call::Register { resource: Resource::View { ref root, .. }, .. }
            | Call::Update { resource: Resource::View { ref root, .. }, .. })
            if !crate::ui::pictures::permitted(ctx, root) => Answer::Error(Error::Refused),
        Some(Call::Perform { tag, action }) => perform(ctx, tag, action).map_or_else(Answer::Error, |_| Answer::Ok),
        Some(mut call) => match appearance::prepare(&mut call) {
            Err(e) => Answer::Error(e),
            Ok(()) => {
                let mut dialog_update: Option<(String, u64, NonZeroU64, Node)> = None;
                let mut dialog_release: Option<NonZeroU64> = None;
                let (redraws, dms, rows, covers, follows, shortcut);
                let ans = {
                    let mut state = crate::lock(&ctx.people);
                    redraws = redraws_phoenix(&state.registry, &call);
                    dms = changes_dms(&state.registry, &call);
                    (covers, follows) = match &call {
                        Call::Register { resource, .. } | Call::Update { resource, .. } => reads(resource),
                        Call::Release(key) => state.registry.entries().find(|e| e.0 == *key).map_or((false, false), |e| reads(e.2)),
                        _ => (false, false),
                    };
                    if shifts(&state.registry, &call) {
                        ctx.moved();
                    }
                    rows = state.registry.outdates_a_row(&call);
                    match &call {
                        Call::Update { id, resource: Resource::View { at: Mount::Dialog { id: dialog_id } | Mount::Popout { id: dialog_id } | Mount::Card { id: dialog_id, .. }, root } } => {
                            dialog_update = Some((dialog_id.clone(), state.scope.0, *id, root.clone()));
                        }
                        Call::Release(key) => {
                            dropped_hotkey = crate::lock(&ctx.hotkeys).take_release(*key);
                            if state.registry.entries().any(|(k, _, r)| {
                                k == *key && matches!(r, Resource::View { at: Mount::Dialog { .. } | Mount::Popout { .. } | Mount::Card { .. }, .. })
                            }) {
                                dialog_release = Some(*key);
                            }
                        }
                        _ => {}
                    }
                    let (answer, approved) = hotkeys::apply(ctx, &mut state, call);
                    shortcut = approved;
                    answer
                };
                // Windows is asked for its key with nothing locked
                let ans = match shortcut {
                    Some(approved) => hotkeys::finish(ctx, approved),
                    None => ans,
                };
                if !matches!(ans, Answer::Error(_)) {
                    if redraws {
                        crate::redraw::soon();
                    }
                    if dms {
                        crate::redraw::everything();
                    }
                    if let Some((dialog_id, scope, key, root)) = dialog_update {
                        crate::ui::dialogs::update_mount(&ctx.id, &dialog_id, scope, key, root);
                    }
                    if let Some(key) = dialog_release {
                        crate::ui::dialogs::release_mount(&ctx.id, key);
                    }
                    // Not at once: plugins hear of an event before Phoenix does, and these may come by the dozen
                    if rows {
                        crate::redraw::soon();
                    }
                    refresh_frames((covers, follows));
                }
                ans
            }
        },
        None => Answer::Error(Error::Protocol),
    };
    drop(dropped_hotkey);
    if let (Some(why), Answer::Registered(_) | Answer::Ok) = (left_out, &answer) {
        if crate::lock(&ctx.said_icons).insert(why.clone()) {
            crate::log(&format!("{}: {why}. The rest looks as Discord's own", ctx.id));
        }
    }
    serde_json::to_string(&answer).expect("extension answer")
}

fn read(ctx: &Arc<HostCtx>, query: Query) -> Result<Value, Error> {
    query.validate()?;
    if chats::reads(&query) {
        chats::check(ctx)?;
    }
    Ok(match query {
        Query::SoundNames => json!(sounds::names()),
        Query::FavoriteGifs if crate::native_ui::gifs::available() => json!(gifs::favorites(ctx)?),
        Query::KeysHeld => gestures::modifiers()?,
        Query::OnlineFriends => json!(crate::discord::friends::online()),
        Query::Version => json!(env!("CARGO_PKG_VERSION")),
        Query::LocalOffset(ms) => json!(crate::sys::offset_at(ms).ok_or_else(|| Error::Invalid("timestamp out of range".into()))?),
        Query::Region => json!(crate::sys::region().ok_or(Error::Missing)?),
        Query::Format { .. } | Query::TimeZone { .. } | Query::SortKeys { .. } if !intl::available() => return Err(Error::Unsupported),
        Query::Format { language, formats } => {
            let language = language.or_else(crate::sys::region).ok_or(Error::Missing)?;
            json!(intl::write(&language, &formats).ok_or(Error::Missing)?)
        }
        Query::TimeZone { id, since_ms } => json!(intl::zone(id.as_deref(), since_ms).ok_or(Error::Missing)?),
        Query::SortKeys { language, texts } => {
            let language = language.or_else(crate::sys::region).ok_or(Error::Missing)?;
            json!(intl::sort_keys(&language, &texts).ok_or(Error::Missing)?)
        }
        Query::StorageKeys => json!(files(&crate::host::data_dir(&ctx.id).ok_or(Error::Refused)?, key)?),
        Query::Fonts => json!(appearance::fonts()?),
        Query::Themes => json!(files(&crate::data::dir().join("themes"), |f| f.ends_with(".css").then(|| f.to_owned()))?),
        Query::Setting(key) => crate::lock(&ctx.people).settings.get(&key).cloned().unwrap_or(Value::Null),
        Query::InlineMarks { user, place } => json!(super::people::icons(ctx, user, place)?),
        Query::Entity(lookup) => crate::stores::entity(&lookup)?,
        Query::Entities(batch) => crate::stores::entities(&batch)?,
        Query::StoreSnapshot(StoreKind::Unread) if !crate::native_ui::unread::available() => return Err(Error::Unsupported),
        Query::StoreSnapshot(StoreKind::Unread) => json!(crate::native_ui::unread::now()),
        Query::StoreSnapshot(kind) => crate::stores::snapshot(&kind)?,
        Query::History(req) => json!(history::query(&req)?),
        Query::HistorySearch(q) => json!(history::search(&q)?),
        Query::PluginEnabled(id) => {
            Query::PluginEnabled(id.clone()).validate()?;
            json!(crate::plugins::any_running(&id))
        }
        Query::StreamCover => json!(crate::cover::current()),
        _ => return Err(Error::Unsupported),
    })
}

fn perform(ctx: &Arc<HostCtx>, tag: u32, action: Action) -> Result<(), Error> {
    match action {
        Action::InsertComposer(text) => compose::request(ctx, Some(tag), &text, false),
        Action::ReplaceComposer(text) => compose::request(ctx, Some(tag), &text, true),
        // Needed Phoenix's accessibility tree (pages.rs)
        Action::Voice(_) | Action::OpenSharePicker => Err(Error::Unsupported),
        Action::Notify { title, body, sticky } => {
            crate::notices::plugin(&ctx.id, &title, &body, "info", sticky).then_some(()).ok_or(Error::Refused)
        }
        Action::ImportSound(_) | Action::RecordShortcut => choices::queue(ctx, tag, action),
        Action::Copy(_) => review::copy(ctx, tag, action),
        Action::Choose { .. } | Action::OpenUrl(_) | Action::OpenImage(_) | Action::OpenThemesFolder => {
            review::queue(ctx, tag, action)
        }
        Action::Fetch { request, hosts } => crate::host::fetch_extension(ctx, tag, request, hosts),
        Action::SetSetting { key, value } => panel::queue(ctx, tag, key, value),
        Action::SaveFile { default_name, extension, content, reveal } => {
            files::save(ctx, tag, default_name, extension, content, reveal)
        }
        Action::HistoryFetch(_) | Action::HistorySearch(_) => chats::start(ctx, tag, action),
        Action::HistoryCancel { tag: target } => history::cancel(ctx, target),
        Action::DiscordOp(op) => discord_ops::perform(ctx, tag, op),
        Action::Navigate(to) => crate::handoff::go(ctx, tag, crate::handoff::Place::Chat(to)),
        Action::OpenProfile(user) => crate::handoff::go(ctx, tag, crate::handoff::Place::Person(user)),
        _ => Err(Error::Unsupported),
    }
}

// No response is delivered to a replacement DLL or to another account,
// including when the same account returns while a worker is in flight.
#[derive(Clone, Copy)]
pub(crate) struct Ticket(super::people::Scope);
impl Ticket {
    pub(crate) fn capture(ctx: &HostCtx) -> Result<Self, Error> {
        let state = crate::lock(&ctx.people);
        state.current().then_some(Self(state.scope)).ok_or(Error::Refused)
    }
    pub(crate) fn valid(self, ctx: &HostCtx) -> bool {
        let s = crate::lock(&ctx.people);
        s.current() && self.0 == s.scope
    }
}

pub(crate) fn complete(ctx: &HostCtx, ticket: Ticket, tag: u32, result: Result<Value, Error>) {
    let Some(l) = by_ctx(ctx) else { return };
    let Some((_call, vt)) = l.enter() else { return };
    if ticket.valid(ctx) { unsafe { send(vt, &Event::Completed { tag, result }) }; }
}

fn files(dir: &Path, decode: impl Fn(&str) -> Option<String>) -> Result<Vec<String>, Error> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(Error::Failed("can't list files".into())),
    };
    let mut names = Vec::new();
    for entry in entries.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_file())) {
        if let Some(name) = entry.file_name().to_str().and_then(&decode) {
            if names.len() >= 8192 { return Err(Error::Failed("too many keys".into())); }
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

fn key(s: &str) -> Option<String> {
    if !(2..=128).contains(&s.len()) || !s.len().is_multiple_of(2) || !s.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()) {
        return None;
    }
    let bytes = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16)).collect::<Result<Vec<_>, _>>().ok()?;
    String::from_utf8(bytes).ok()
}

pub(super) fn configure(ctx: &HostCtx, vt: *const Vtable, json: &str) {
    let settings = serde_json::from_str::<Value>(json).unwrap_or(Value::Null);
    let previous = {
        let mut state = crate::lock(&ctx.people);
        state.clear_cache();
        state.menu_rev = state.menu_rev.wrapping_add(1);
        std::mem::replace(&mut state.settings, settings.clone())
    };
    super::called(vt, "settings", || unsafe { ((*vt).settings)((*vt).state, Str::new(json)) });
    super::changed();
    // First delivery is a snapshot, not a change to every single setting.
    if let (Some(old), Some(new)) = (previous.as_object(), settings.as_object()) {
        for key in old.keys().chain(new.keys().filter(|k| !old.contains_key(*k))) {
            if old.get(key) != new.get(key) {
                unsafe { send(vt, &Event::Setting { key: key.clone(), value: new.get(key).cloned().unwrap_or(Value::Null) }) };
            }
        }
    }
}

/// Whether the plugin runs and has your yes to changing your status, for what it left to be done later
pub(crate) fn may_change_status(id: &str) -> bool {
    by_id(id).is_some_and(|l| l.ctx.is_alive() && discord_ops::STATUS.answer(&l.ctx) == Some(true))
}

pub(crate) fn panel_changed() {
    super::changed();
    crate::under::refresh();
    crate::native_ui::history_ops::reset();
    crate::native_ui::unread::reset();
    crate::native_ui::custom_status::reset();
    crate::native_ui::spotify::reset();
    discord_ops::reset();
    crate::stores::on_account_changed();
    history::cancel_all();
    crate::ui::dialogs::clear_all();
    invalidate_layout();
    native_menu::clear_all();
    review::cancel_confirms();
    crate::notices::clear_plugin_toasts();
    appearance::changed();
    let mut dropped_hotkeys = Vec::new();
    let loaded = snapshot();
    for plugin in &loaded {
        if let Some(binding) = account(plugin) { dropped_hotkeys.push(binding); }
    }
    notify_store_reset(&loaded);
    drop(dropped_hotkeys);
}

fn notify_store_reset(loaded: &[Arc<Loaded>]) {
    for l in loaded {
        let subs: Vec<(u32, evi_plugin::extensions::stores::StoreDomain)> = {
            let s = crate::lock(&l.ctx.people);
            s.registry
                .entries()
                .filter_map(|(_, tag, r)| match r {
                    Resource::StoreSubscribe { store, .. } => Some((tag, *store)),
                    _ => None,
                })
                .collect()
        };
        let Some((_call, vt)) = l.enter() else { continue };
        for (tag, store) in subs {
            unsafe { send(vt, &Event::StoreChanged { tag, store, ids: Vec::new(), reset: true }) };
        }
    }
}

pub(super) fn notify_stores(
    loaded: &[Arc<Loaded>],
    deltas: &[(evi_plugin::extensions::stores::StoreDomain, Vec<u64>, bool)],
    bytes: &[u8],
) {
    use evi_plugin::extensions::stores::{StoreDomain, StoreFilter};
    if deltas.is_empty() || loaded.is_empty() {
        return;
    }
    let mut parsed_ctx: Option<(Option<u64>, Option<u64>)> = None;
    let mut get_event_ctx = || -> (Option<u64>, Option<u64>) {
        *parsed_ctx.get_or_insert_with(|| {
            let Ok(v) = serde_json::from_slice::<Value>(bytes) else { return (None, None) };
            let d = &v["d"];
            let parse_id = |k: &str| {
                d.get(k)
                    .and_then(|x| x.as_str().and_then(|s| s.parse::<u64>().ok()).or_else(|| x.as_u64()))
            };
            (parse_id("guild_id"), parse_id("channel_id"))
        })
    };
    for l in loaded {
        let subs: Vec<(u32, StoreDomain, StoreFilter)> = {
            let s = crate::lock(&l.ctx.people);
            if !s.current() {
                continue;
            }
            s.registry
                .entries()
                .filter_map(|(_, tag, r)| match r {
                    Resource::StoreSubscribe { store, filter } => Some((tag, *store, *filter)),
                    _ => None,
                })
                .collect()
        };
        if subs.is_empty() {
            continue;
        }
        let Some((_call, vt)) = l.enter() else { continue };
        for (tag, store, filter) in subs {
            for (domain, ids, reset) in deltas {
                if *domain != store {
                    continue;
                }
                if *reset {
                    unsafe { send(vt, &Event::StoreChanged { tag, store, ids: Vec::new(), reset: true }) };
                    continue;
                }
                let matched_ids = if filter == StoreFilter::default() {
                    ids.clone()
                } else {
                    match domain {
                        StoreDomain::Guilds | StoreDomain::UserGuildSettings => ids
                            .iter()
                            .copied()
                            .filter(|&id| filter.matches(Some(id), None, None))
                            .collect(),
                        StoreDomain::Channels | StoreDomain::ReadStates | StoreDomain::Drafts => ids
                            .iter()
                            .copied()
                            .filter(|&id| filter.matches(crate::discord::known_guild(id), Some(id), None))
                            .collect(),
                        StoreDomain::Users
                        | StoreDomain::Relationships
                        | StoreDomain::Presences
                        | StoreDomain::Activities => ids
                            .iter()
                            .copied()
                            .filter(|&id| filter.matches(None, None, Some(id)))
                            .collect(),
                        StoreDomain::Members | StoreDomain::VoiceStates => {
                            let (eg, ec) = if filter.guild.is_some() || filter.channel.is_some() {
                                get_event_ctx()
                            } else {
                                (None, None)
                            };
                            ids.iter().copied().filter(|&id| filter.matches(eg, ec, Some(id))).collect()
                        }
                        _ => Vec::new(),
                    }
                };
                if !matched_ids.is_empty() || (filter == StoreFilter::default() && ids.is_empty()) {
                    unsafe { send(vt, &Event::StoreChanged { tag, store, ids: matched_ids, reset: false }) };
                }
            }
        }
    }
}

static LAYOUT: AtomicU64 = AtomicU64::new(1);
pub(crate) fn layout_generation() -> u64 { LAYOUT.load(Ordering::Acquire) }
pub(crate) fn invalidate_layout() { LAYOUT.fetch_add(1, Ordering::AcqRel); }

/// The first active provider's sections, in stable plugin/key order. The outer None: that can't be told
/// right now, as a plugin is busy
pub(crate) fn sidebar() -> Option<Option<(dms::Owner, DmList)>> {
    let Some(account) = crate::discord::confirmed() else { return Some(None) };
    let mut providers = try_snapshot()?;
    providers.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    for plugin in &providers {
        let state = crate::try_lock(&plugin.ctx.people)?;
        if !state.current() || state.current_user != Some(account) { continue; }
        let candidate = state.registry.entries().filter_map(|(k, _, r)| match r {
            Resource::DmList(list) if !list.sections.is_empty() => Some((k, list)),
            _ => None,
        }).min_by_key(|(k, _)| *k);
        if let Some((key, list)) = candidate { return Some(Some((dms::Owner::new(plugin.id.clone(), state.scope.0, key), list.clone()))); }
    }
    Some(None)
}

pub(crate) fn channel_pins() -> Option<Vec<evi_plugin::links::Destination>> {
    let account = crate::discord::confirmed()?;
    let mut pins = Vec::new();
    for_current_plugins(|_, state| {
        if state.current_user != Some(account) { return; }
        for (_, _, r) in state.registry.entries() {
            if let Resource::ChannelPins(list) = r { pins.extend_from_slice(list); }
        }
    })?;
    Some(pins)
}

fn is_cover(r: &Resource) -> bool {
    matches!(r, Resource::StreamCover { .. } | Resource::CaptureCover { .. })
}

/// Whether it covers something, and whether it follows what's on the screen
fn reads(r: &Resource) -> (bool, bool) {
    (is_cover(r), matches!(r, Resource::OnScreen { .. }))
}

/// The same for all a plugin has. Others start and stop without anyone being asked again
pub(super) fn reads_frames(ctx: &HostCtx) -> (bool, bool) {
    let s = crate::lock(&ctx.people);
    s.registry.entries().map(|e| reads(e.2)).fold((false, false), |all, r| (all.0 || r.0, all.1 || r.1))
}

pub(super) fn refresh_frames((covers, follows): (bool, bool)) {
    if covers {
        crate::cover::refresh();
    }
    if follows {
        crate::on_screen::refresh();
    }
}

/// What each plugin wants covered, if anything, whatever account is shown. None while one is busy
pub(crate) fn cover_areas() -> Option<std::collections::HashMap<String, crate::cover::Asked>> {
    let mut all = std::collections::HashMap::new();
    for plugin in &try_snapshot()? {
        let want = crate::cover::Asked::of(crate::try_lock(&plugin.ctx.people)?.registry.entries().map(|e| e.2));
        if !want.is_empty() { all.insert(plugin.id.clone(), want); }
    }
    Some(all)
}

pub(crate) fn cover_areas_of(id: &str) -> crate::cover::Asked {
    let Some(l) = by_id(id) else { return Default::default() };
    let state = crate::lock(&l.ctx.people);
    let asked = crate::cover::Asked::of(state.registry.entries().map(|e| e.2));
    asked
}

pub(crate) fn cover_changed(state: evi_plugin::extensions::cover::CoverState) {
    for l in &snapshot() {
        let tags: Vec<u32> = crate::lock(&l.ctx.people).registry.entries().filter_map(|(_, tag, r)| is_cover(r).then_some(tag)).collect();
        let Some((_call, vt)) = l.enter() else { continue };
        for tag in tags { unsafe { send(vt, &Event::StreamCover { tag, state }) }; }
    }
}

/// What each registration was told last, by plugin and key
pub(crate) type Told = std::collections::HashMap<(String, NonZeroU64), Vec<on_screen::Shown>>;

/// Tells each plugin what of its parts and chats is on the screen, if that's new to it. False when
/// one was busy or is changing accounts
pub(crate) fn tell_on_screen(shown: &[on_screen::Shown], told: &mut Told) -> bool {
    let mut all = true;
    let mut still = std::collections::HashSet::new();
    for l in &snapshot() {
        let Some(state) = crate::try_lock(&l.ctx.people) else {
            still.extend(told.keys().filter(|k| k.0 == l.id).cloned());
            all = false;
            continue;
        };
        let current = state.current();
        let asked: Vec<_> = state.registry.entries().filter_map(|(key, tag, r)| match r {
            Resource::OnScreen { parts, channels } => {
                let of = |s: &&on_screen::Shown| parts.contains(&s.part) && (channels.is_empty() || channels.contains(&s.channel));
                Some((key, tag, shown.iter().filter(of).copied().collect::<Vec<_>>()))
            }
            _ => None,
        }).collect();
        drop(state);
        let Some((_call, vt)) = l.enter() else { continue };
        for (key, tag, its) in asked {
            let key = (l.id.clone(), key);
            still.insert(key.clone());
            if !current {
                all = false;
            } else if told.get(&key) != Some(&its) {
                told.insert(key, its.clone());
                unsafe { send(vt, &Event::OnScreen { tag, shown: its }) };
            }
        }
    }
    told.retain(|k, _| still.contains(k));
    all
}

/// First active plugin's outbound `IDENTIFY` property overrides (`browser`, `os`, `device`).
/// Allows registrations before `READY` confirms an account (since initial `IDENTIFY` precedes `READY`),
/// and restricts to the confirmed account once one is active.
pub(crate) fn identify_properties() -> Option<(Option<String>, Option<String>, Option<String>)> {
    let confirmed = crate::discord::confirmed();
    let mut providers = try_snapshot()?;
    providers.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    for plugin in &providers {
        let Some(state) = crate::try_lock(&plugin.ctx.people) else { continue };
        if let Some(account) = confirmed {
            if !state.current() || state.current_user != Some(account) {
                continue;
            }
        } else if state.changing_account {
            continue;
        }
        let candidate = state
            .registry
            .entries()
            .filter_map(|(k, _, r)| match r {
                Resource::IdentifyProperties { browser, os, device } => {
                    Some((k, browser, os, device))
                }
                _ => None,
            })
            .min_by_key(|(k, _, _, _)| *k);
        if let Some((_, browser, os, device)) = candidate {
            return Some((browser.clone(), os.clone(), device.clone()));
        }
    }
    None
}

/// Whether a plugin hides your typing now. Asked on every key: while a plugin is busy it's what it
/// was last, so a request never slips out because something else held a lock.
pub(crate) fn hides_typing() -> bool {
    static LAST: AtomicBool = AtomicBool::new(false);
    let Some(loaded) = try_snapshot() else { return LAST.load(Ordering::Relaxed) };
    let (mut hides, mut unsure) = (false, false);
    for plugin in &loaded {
        match crate::try_lock(&plugin.ctx.people) {
            Some(state) => hides |= state.registry.entries().any(|(_, _, r)| matches!(r, Resource::HideTyping)),
            None => unsure = true,
        }
    }
    if !hides && unsure {
        return LAST.load(Ordering::Relaxed);
    }
    LAST.store(hides, Ordering::Relaxed);
    hides
}

/// Empties all a plugin has of its own beside `people`: for another account, or as it stops. With
/// `people` held, so nothing is put back for the account before. The hotkey is for dropping once
/// nothing is locked, as that waits for its thread.
pub(super) fn clear_leaves(ctx: &HostCtx) -> Option<hotkeys::Binding> {
    *crate::lock(&ctx.review) = None;
    *crate::lock(&ctx.choices) = None;
    *crate::lock(&ctx.viewer) = None;
    *crate::lock(&ctx.sound) = Default::default();
    *crate::lock(&ctx.tiles) = Default::default();
    let hotkeys = std::mem::take(&mut *crate::lock(&ctx.hotkeys));
    hotkeys.active
}

// Delivered by panel readers or on load. Returned hotkey binding must drop with nothing locked.
pub(super) fn account(l: &Loaded) -> Option<hotkeys::Binding> {
    let (_call, vt) = l.enter()?;
    let mut state = crate::lock(&l.ctx.people);
    if state.changing_account || state.current() { return None; }
    state.changing_account = true;
    let mut released_hotkey = None;
    let mut had_appearance = false;
    loop {
        let (revision, current) = crate::discord::panel_snapshot();
        state.scope = Default::default();
        state.menu_rev = state.menu_rev.wrapping_add(1);
        had_appearance |= appearance::has_sheet(&state);
        if let Some(binding) = clear_leaves(&l.ctx) {
            state.apply(Call::Release(binding.key));
            released_hotkey = Some(binding);
        }
        state.voice_channel = None;
        state.clear_cache();
        drop(state);
        unsafe { send(vt, &Event::AccountChanged(current.unwrap_or_default())) };
        state = crate::lock(&l.ctx.people);
        if revision == crate::discord::revision() {
            state.current_user = current;
            state.revision = revision;
            state.changing_account = false;
            invalidate_layout();
            break;
        }
    }
    // Asked as it starts, not over what you're typing
    let typing = state.current_user.is_some() && crate::host::has("drafts")
        && (l.events.iter().any(|e| chats::private(e)) || listening(&state, crate::composer::TYPED));
    drop(state);
    // What one account was asked says nothing about the next
    l.ctx.asked.store(0, Ordering::Release);
    if typing { chats::may_hear(&l.ctx, crate::composer::TYPED); }
    rest::started(&l.ctx, &l.events);
    if had_appearance { appearance::changed(); }
    crate::render::wake();
    released_hotkey
}

pub(super) fn listens(ctx: &HostCtx, name: &str) -> bool {
    listening(&crate::lock(&ctx.people), name)
}

pub(super) fn listening(s: &super::people::People, name: &str) -> bool {
    s.registry.entries().any(|(_, _, r)| match r {
        Resource::VoiceJoin => matches!(name, "VOICE_STATE_UPDATE" | "LOGOUT"),
        Resource::Subscribe { event, .. } => event == name,
        _ => false,
    })
}

fn voice_join(s: &mut super::people::People, payload: &Payload) -> Option<(u64, Vec<u32>)> {
    use evi_plugin::data::JsonExt;
    if payload.event == "LOGOUT" { s.voice_channel = None; return None; }
    if payload.event != "VOICE_STATE_UPDATE" || s.changing_account || payload.data["user_id"].snowflake()? != s.current_user? {
        return None;
    }
    let channel = payload.data.get("channel_id")?;
    if channel.is_null() { s.voice_channel = None; return None; }
    let channel = channel.snowflake()?;
    if s.voice_channel == Some(channel) { return None; }
    let tags: Vec<_> = s.registry.entries().filter_map(|(_, tag, r)| matches!(r, Resource::VoiceJoin).then_some(tag)).collect();
    if tags.is_empty() { return None; }
    s.voice_channel = Some(channel);
    Some((channel, tags))
}

pub(super) fn deliver(ctx: &HostCtx, vt: *const Vtable, name: &str, bytes: &[u8]) {
    if !listens(ctx, name) { return; }
    let Some(payload) = Payload::parse(bytes).filter(|p| p.event == name) else { return };
    let (tags, join) = {
        let mut s = crate::lock(&ctx.people);
        if !s.current() { return; }
        let join = voice_join(&mut s, &payload);
        (s.registry.subscriptions(&payload).collect::<Vec<_>>(), join)
    };
    if let Some((channel, listeners)) = join {
        for tag in listeners { unsafe { send(vt, &Event::VoiceJoin { tag, channel }) }; }
    }
    for tag in tags {
        unsafe { send(vt, &Event::Gateway { tag, payload: payload.clone() }) };
    }
}

fn target(line: &str) -> Option<(Menu, u64)> {
    let t = MenuTarget::parse(line);
    let (kind, id) = match t.kind {
        MenuKind::User => (Menu::User, t.user),
        MenuKind::Message => (Menu::Message, t.message),
        MenuKind::Guild => (Menu::Guild, t.guild),
        MenuKind::Channel => (Menu::Channel, t.channel),
        MenuKind::Attach => (Menu::Attach, t.channel),
        _ => return None,
    };
    Some((kind, id?.parse::<NonZeroU64>().ok()?.get()))
}

fn valid_choice(choice: &Choice) -> bool {
    choice.icon.is_none() && !choice.label.trim().is_empty() && choice.label.len() <= 128 && !choice.label.contains(char::is_control)
}

fn menu_event(vt: *const Vtable, tag: u32, target: &Menu, id: u64, event: MenuEvent, line: &str) -> Reply {
    let message = (*target == Menu::Message).then(|| message_ids(id, line));
    let dm = dms::destination(line).filter(|d| d.guild.is_none()).map(|d| d.channel.get());
    unsafe { send(vt, &Event::Menu { tag, target: target.clone(), id, event, message, dm }) }
}

fn message_ids(id: u64, line: &str) -> Value {
    let target = MenuTarget::parse(line);
    let mut ids = json!({ "id": id.to_string() });
    for (key, value) in [("channel_id", target.channel), ("guild_id", target.guild)] {
        if let Some(n) = value.and_then(|s| s.parse::<NonZeroU64>().ok()) { ids[key] = json!(n.to_string()); }
    }
    ids
}

pub(super) use native_menu::{clicked, menu};
pub(crate) use native_menu::write_clipboard;

#[cfg(test)]
mod tests;
