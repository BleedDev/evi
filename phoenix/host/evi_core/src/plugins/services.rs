//! Shared services use the same lifetime and callback table as a person's decorations.
use super::{people::send, Loaded, LOADED};
use crate::host::HostCtx;
use evi_plugin::{
    data::Payload,
    extensions::{ui::*, Action, Answer, Call, Error, Event, MenuEvent, Query, Reply, Resource},
    MenuItem, MenuKind, MenuTarget, Str, Vtable,
};
use serde_json::{json, Value};
use std::{num::NonZeroU64, path::Path, sync::Arc};

pub(crate) mod appearance;
pub(super) mod choices;
mod dms;
mod native_menu;
pub(crate) mod gifs;
pub(crate) mod gestures;
pub(crate) mod hotkeys;
mod panel;
pub(crate) mod review;
pub(crate) mod sounds;
pub(crate) mod viewer;
pub(super) use panel::items;
pub(crate) use panel::{flush, header_pressed, input, run, run_local, suggest, valid_arguments};

pub(super) fn supported(resource: &Resource) -> bool {
    match resource {
        Resource::Sound { name, mode } => sounds::accepts(name, mode),
        Resource::Look(evi_plugin::extensions::Look::PhoenixFonts{..}) => crate::native_ui::fonts::available(),
        Resource::Look(_) => true,
        Resource::Subscribe { event, .. } => {
            event.len() <= 96
                && event
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b == b'_' || b.is_ascii_digit())
        }
        Resource::Menu(m) if m.menu==Menu::Gif => crate::native_ui::gifs::available() && !m.conditional && m.children.is_empty() && m.placement.is_none() && valid_choice(&m.row) && !m.row.danger && review::plain(&m.row.label),
        Resource::Menu(m) => {
            matches!(
                m.menu,
                Menu::Message | Menu::User | Menu::Channel | Menu::Guild | Menu::Attach
            ) && m.placement.is_none()
                && m.children.len() <= 8
                && valid_choice(&m.row)
                && m.children.iter().all(valid_choice)
        }
        Resource::View {
            at: Mount::HeaderActions,
            root,
        } => {
            matches!(&root.widget, Widget::Icon(Image::Named(_) | Image::Svg(_)))
                && panel::supported(root)
        }
        Resource::View {
            at: Mount::SettingsPage,
            root,
        } => panel::supported(root),
        Resource::DmList(list) => crate::native_ui::sidebar::available() && dms::supported(list),
        Resource::ChannelPins(_) => crate::native_ui::channels::available(),
        Resource::ViewerZoom(_) => crate::native_ui::viewer::available(),
        Resource::VoiceJoin | Resource::MessageClick | Resource::DoubleTap(_) => true,
        Resource::Shortcut {
            keys,
            global: false,
        } => gestures::supported(keys),
        Resource::Shortcut { keys, global: true } => hotkeys::supported(keys),
        Resource::Command(c) => c.icon.is_none(),
        _ => false,
    }
}

/// Describes active registrations, not a security boundary: these are native DLLs.
pub(crate) fn summary(id: &str) -> Option<String> {
    let loaded = LOADED.try_read().ok()?;
    let plugin = loaded.iter().find(|p| p.id == id)?;
    let state = plugin.ctx.people.try_lock().ok()?;
    let mut groups = std::collections::BTreeSet::new();
    if !plugin.events.is_empty() {
        groups.insert("gateway");
    }
    for (_, _, resource) in state.registry.entries() {
        groups.insert(resource.capability().name().trim_start_matches("ext."));
    }
    let mut parts = vec![format!("Native plugin · SDK ABI {}", evi_plugin::ABI)];
    if !groups.is_empty() {
        parts.push(format!(
            "Active services: {}",
            groups.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    if let Some(hosts) = plugin.ctx.hosts.get().filter(|h| !h.is_empty()) {
        parts.push(format!(
            "Declared web hosts: {}{}",
            hosts.iter().take(6).cloned().collect::<Vec<_>>().join(", "),
            if hosts.len() > 6 {
                format!(" (+{} more)", hosts.len() - 6)
            } else {
                String::new()
            }
        ));
    }
    Some(parts.join("\n"))
}

/// One launcher per plugin, even if it registers more than one view.
#[derive(PartialEq)]
pub(crate) struct HeaderIcon {
    pub id: String,
    pub image: Image,
    scope: super::people::Scope,
    key: NonZeroU64,
}

pub(crate) fn header_icons() -> Option<Vec<HeaderIcon>> {
    let loaded = LOADED.try_read().ok()?;
    let mut icons = Vec::new();
    for plugin in loaded.iter() {
        let state = plugin.ctx.people.try_lock().ok()?;
        for (key, _, resource) in state.registry.entries() {
            if let Resource::View {
                at: Mount::HeaderActions,
                root:
                    Node {
                        widget: Widget::Icon(image),
                        ..
                    },
            } = resource
            {
                icons.push(HeaderIcon {
                    id: plugin.id.clone(),
                    image: image.clone(),
                    scope: state.scope,
                    key,
                });
                break;
            }
        }
    }
    Some(icons)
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
        self.owner.ptr_eq(&other.owner)
            && self.scope == other.scope
            && self.key == other.key
            && self.command == other.command
    }
}
impl LocalCommand {
    // The DLL may finish its callback after the user has switched accounts.
    pub(crate) fn current(&self) -> bool {
        self.owner
            .upgrade()
            .is_some_and(|ctx| Ticket(self.scope).valid(&ctx))
    }
}

#[cfg(test)]
pub(crate) fn test_command(command: evi_plugin::extensions::commands::Command) -> LocalCommand {
    LocalCommand {
        plugin: "test".into(),
        command,
        key: NonZeroU64::MIN,
        scope: Default::default(),
        owner: std::sync::Weak::new(),
    }
}

pub(crate) fn local_commands() -> Option<Vec<LocalCommand>> {
    let loaded = LOADED.try_read().ok()?;
    let mut out = Vec::new();
    for l in loaded.iter() {
        let state = l.ctx.people.try_lock().ok()?;
        if !state.current() {
            continue;
        }
        for (key, _, r) in state.registry.entries() {
            if let Resource::Command(command) = r {
                out.push(LocalCommand {
                    plugin: l.id.clone(),
                    command: command.clone(),
                    scope: state.scope,
                    key,
                    owner: Arc::downgrade(&l.ctx),
                });
            }
        }
    }
    Some(out)
}

fn operation(available: bool) -> Answer {
    if available {
        Answer::Ok
    } else {
        Answer::Error(Error::Unsupported)
    }
}
fn supports_action(action: &Action) -> bool {
    match action {
        Action::ImportSound(name) => choices::enabled() && sounds::supported(name),
        Action::RecordShortcut => choices::enabled(),
        Action::Voice(_) | Action::OpenSharePicker | Action::InsertComposer(_)
        | Action::Choose { .. }
        | Action::Copy(_)
        | Action::Notify { picture: None, .. }
        | Action::Fetch { .. }
        | Action::OpenUrl(_)
        | Action::OpenImage(_)
        | Action::OpenThemesFolder
        | Action::SetSetting { .. } => true,
        _ => false,
    }
}

pub(crate) fn exchange(ctx: &Arc<HostCtx>, request: &str) -> String {
    let call = (request.len() <= 64 * 1024)
        .then(|| serde_json::from_str(request).ok())
        .flatten();
    let answer = match call {
        Some(Call::ProbeAction(action)) => operation(supports_action(&action)),
        Some(Call::ProbeQuery(Query::FavoriteGifs))=>operation(crate::native_ui::gifs::available()),
        Some(Call::ProbeQuery(query)) => operation(matches!(
            query,
            Query::Version
                | Query::LocalOffset(_)
                | Query::KeysHeld
                | Query::StorageKeys
                | Query::Setting(_)
                | Query::Themes
                | Query::Fonts
                | Query::SoundNames
                | Query::OnlineFriends
                | Query::DrawnMessage(_)
                | Query::InlineMarks { .. }
        )),
        Some(Call::Read(query)) => read(ctx, query).map_or_else(Answer::Error, Answer::Data),
        Some(Call::Perform { tag, action }) => {
            perform(ctx, tag, action).map_or_else(Answer::Error, |_| Answer::Ok)
        }
        Some(mut call) => match appearance::prepare(&mut call) {
            Err(e) => Answer::Error(e),
            Ok(()) => ctx
                .people
                .lock()
                .map_or(Answer::Error(Error::Refused), |mut state| {
                    hotkeys::apply(ctx, &mut state, call)
                }),
        },
        None => Answer::Error(Error::Protocol),
    };
    serde_json::to_string(&answer).expect("extension answer")
}

fn read(ctx: &HostCtx, query: Query) -> Result<Value, Error> {
    Ok(match query {
        Query::SoundNames => json!(sounds::names()),
        Query::FavoriteGifs if crate::native_ui::gifs::available()=>json!(gifs::favorites(ctx)?),
        Query::KeysHeld => gestures::modifiers()?,
        Query::OnlineFriends => json!(crate::discord::friends::online()),
        Query::Version => json!(env!("CARGO_PKG_VERSION")),
        Query::LocalOffset(ms) => {
            json!(offset(ms)
                .ok_or_else(|| Error::Invalid("timestamp outside Windows range".into()))?)
        }
        Query::StorageKeys => json!(files(
            &crate::host::data_dir(&ctx.id).ok_or(Error::Refused)?,
            key
        )?),
        Query::Fonts => json!(appearance::fonts()?),
        Query::Themes => json!(files(&crate::data::dir().join("themes"), |f| f
            .ends_with(".css")
            .then(|| f.to_owned()))?),
        Query::Setting(key) => ctx
            .people
            .lock()
            .map_err(|_| Error::Refused)?
            .settings
            .get(&key)
            .cloned()
            .unwrap_or(Value::Null),
        Query::InlineMarks { user, place } => json!(super::people::icons(ctx, user, place)?),
        Query::DrawnMessage(id) => {
            let id = id.to_string();
            let marks = crate::uia::MARKS.lock().map_err(|_| Error::Refused)?;
            let Some((_, rows, clip)) = marks.as_ref() else {
                return Ok(Value::Null);
            };
            let Some(row) = rows.iter().find(|row| row.id == id) else {
                return Ok(Value::Null);
            };
            let r = row.row;
            let (left, top, right, bottom) = (
                r.left.max(clip.left),
                r.top.max(clip.top),
                r.right.min(clip.right),
                r.bottom.min(clip.bottom),
            );
            if left >= right || top >= bottom {
                Value::Null
            } else {
                json!({"left":left,"top":top,"right":right,"bottom":bottom})
            }
        }
        _ => return Err(Error::Unsupported),
    })
}

fn perform(ctx: &Arc<HostCtx>, tag: u32, action: Action) -> Result<(), Error> {
    match action {
        Action::InsertComposer(_) | Action::Voice(_) | Action::OpenSharePicker => {
            use crate::uia::controls::{request, Control};
            request(ctx, Some(tag), Control::extension(action)?)
        }
        Action::Notify {
            title,
            body,
            sticky,
            picture: None,
        } => crate::notices::plugin(&ctx.id, &title, &body, "info", sticky)
            .then_some(())
            .ok_or(Error::Refused),
        Action::ImportSound(_) | Action::RecordShortcut => choices::queue(ctx, tag, action),
        Action::Choose { .. }
        | Action::Copy(_)
        | Action::OpenUrl(_)
        | Action::OpenImage(_)
        | Action::OpenThemesFolder => review::queue(ctx, tag, action),
        Action::Fetch { request, hosts } => crate::host::fetch_extension(ctx, tag, request, hosts),
        Action::SetSetting { key, value } => panel::queue(ctx, tag, key, value),
        _ => Err(Error::Unsupported),
    }
}

// No response is delivered to a replacement DLL or to another account,
// including when the same account returns while a worker is in flight.
#[derive(Clone, Copy)]
pub(crate) struct Ticket(super::people::Scope);
impl Ticket {
    pub(crate) fn capture(ctx: &HostCtx) -> Result<Self, Error> {
        let state = ctx.people.lock().map_err(|_| Error::Refused)?;
        state.current().then_some(Self(state.scope)).ok_or(Error::Refused)
    }
    pub(crate) fn valid(self, ctx: &HostCtx) -> bool {
        ctx.people.lock().is_ok_and(|s| s.current() && self.0 == s.scope)
    }
}

pub(crate) fn complete(ctx: &HostCtx, ticket: Ticket, tag: u32, result: Result<Value, Error>) {
    let Ok(g) = LOADED.read() else { return };
    // A new instance with the same plugin id didn't ask for this answer.
    if let Some(l) = g.iter().find(|l| std::ptr::eq(ctx, &*l.ctx)) {
        if ticket.valid(ctx) { unsafe { send(l.vt, &Event::Completed { tag, result }) }; }
    }
}

fn files(dir: &Path, decode: impl Fn(&str) -> Option<String>) -> Result<Vec<String>, Error> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(_) => return Err(Error::Failed("can't list files".into())),
    };
    let mut names = Vec::new();
    for entry in entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
    {
        if let Some(name) = entry.file_name().to_str().and_then(&decode) {
            if names.len() >= 8192 {
                return Err(Error::Failed("too many keys".into()));
            }
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

fn key(s: &str) -> Option<String> {
    if !(2..=128).contains(&s.len())
        || !s.len().is_multiple_of(2)
        || !s
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return None;
    }
    let bytes = (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16))
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    String::from_utf8(bytes).ok()
}

fn offset(ms: u64) -> Option<i64> {
    use windows::Win32::{
        Foundation::{FILETIME, SYSTEMTIME},
        System::Time::{
            FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTimeEx,
        },
    };
    let ticks = ms.checked_add(11_644_473_600_000)?.checked_mul(10_000)?;
    let mut file = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        FileTimeToSystemTime(&file, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTimeEx(None, &utc, &mut local).ok()?;
        SystemTimeToFileTime(&local, &mut file).ok()?;
    }
    let here = ((file.dwHighDateTime as i64) << 32) | file.dwLowDateTime as i64;
    Some(here.checked_sub(i64::try_from(ticks).ok()?)? / 600_000_000)
}

pub(super) fn configure(ctx: &HostCtx, vt: *const Vtable, json: &str) {
    let settings = serde_json::from_str::<Value>(json).unwrap_or(Value::Null);
    let previous = {
        let Ok(mut state) = ctx.people.lock() else {
            return;
        };
        state.clear_cache();
        std::mem::replace(&mut state.settings, settings.clone())
    };
    unsafe { ((*vt).settings)((*vt).state, Str::new(json)) };
    // First delivery is a snapshot, not a change to every single setting.
    if let (Some(old), Some(new)) = (previous.as_object(), settings.as_object()) {
        for key in old
            .keys()
            .chain(new.keys().filter(|k| !old.contains_key(*k)))
        {
            if old.get(key) != new.get(key) {
                unsafe {
                    send(
                        vt,
                        &Event::Setting {
                            key: key.clone(),
                            value: new.get(key).cloned().unwrap_or(Value::Null),
                        },
                    )
                };
            }
        }
    }
}

pub(crate) fn panel_changed() {
    crate::under::refresh();
    crate::native_ui::voice::reset();
    invalidate_layout();
    // Called by the account readers, outside the panel and Discord locks.
    if let Ok(loaded) = LOADED.read() {
        for plugin in loaded.iter() {
            account(plugin);
        }
    }
}

static LAYOUT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
pub(crate) fn layout_generation() -> u64 {
    LAYOUT.load(std::sync::atomic::Ordering::Acquire)
}
pub(crate) fn invalidate_layout() {
    LAYOUT.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
}

/// Snapshot the first active provider in stable plugin/key order. The UI
/// thread never waits for a DLL, calls into one or reads the filesystem here.
pub(crate) fn sidebar() -> Option<DmList> {
    let account = crate::discord::confirmed()?;
    let loaded = LOADED.try_read().ok()?;
    let mut providers: Vec<_> = loaded.iter().collect();
    providers.sort_unstable_by_key(|p| &p.id);
    for plugin in providers {
        let state = plugin.ctx.people.try_lock().ok()?;
        if !state.current() || state.current_user != Some(account) { continue; }
        let candidate = state.registry.entries().filter_map(|(key, _, resource)| match resource {
            Resource::DmList(list) if !list.sections.is_empty() => Some((key, list)),
            _ => None,
        }).min_by_key(|(key, _)| *key);
        if let Some((_, list)) = candidate { return Some(list.clone()); }
    }
    None
}

pub(crate) fn channel_pins()->Option<Vec<evi_plugin::links::Destination>> {
    let account=crate::discord::confirmed()?;
    let loaded=LOADED.try_read().ok()?;
    let mut pins=Vec::new();
    for plugin in loaded.iter(){
        let state=plugin.ctx.people.try_lock().ok()?;
        if !state.current() || state.current_user!=Some(account){continue;}
        for (_,_,r) in state.registry.entries(){
            if let Resource::ChannelPins(list)=r{pins.extend_from_slice(list);}
        }
    }
    Some(pins)
}

// Called only by the panel readers or on load. Exactly one caller delivers
// for each DLL. A change during a callback is picked up by that same caller
// before it releases ownership, even if the user has switched back already.
pub(super) fn account(l: &Loaded) {
    let Ok(mut state) = l.ctx.people.lock() else { return };
    if state.changing_account || state.current() { return; }
    state.changing_account = true;
    loop {
        let (revision, current) = crate::discord::panel_snapshot();
        state.scope = Default::default();
        state.review = None;
        state.request = None;
        state.viewer = None;
        if let Some(binding) = state.hotkeys.active.take() {
            state.apply(Call::Release(binding.key));
        }
        state.hotkeys.approval = None;
        state.sound_picker = None;
        state.voice_channel = None;
        state.tiles = Default::default();
        state.sound = None;
        state.clear_cache();
        drop(state);
        unsafe { send(l.vt, &Event::AccountChanged(current.unwrap_or_default())) };
        state = match l.ctx.people.lock() { Ok(s) => s, Err(_) => return };
        if revision == crate::discord::revision() {
            state.current_user = current;
            state.revision = revision;
            state.changing_account = false;
            invalidate_layout();
            break;
        }
    }
    drop(state);
    crate::render::wake();
}

pub(super) fn listens(ctx: &HostCtx, name: &str) -> bool {
    ctx.people.lock().is_ok_and(|s| {
        s.registry.entries().any(|(_, _, r)| match r {
            Resource::VoiceJoin => matches!(name, "VOICE_STATE_UPDATE" | "LOGOUT"),
            Resource::Subscribe { event, .. } => event == name,
            _ => false,
        })
    })
}

// Derive a narrow join notification only for the confirmed panel account.
// A mute, stream or camera update in the same channel isn't another join.
fn voice_join(s: &mut super::people::People, payload: &Payload) -> Option<(u64, Vec<u32>)> {
    use evi_plugin::data::JsonExt;
    if payload.event == "LOGOUT" {
        s.voice_channel = None;
        return None;
    }
    if payload.event != "VOICE_STATE_UPDATE"
        || s.changing_account
        || payload.data["user_id"].snowflake()? != s.current_user?
    {
        return None;
    }
    let channel = payload.data.get("channel_id")?;
    if channel.is_null() {
        s.voice_channel = None;
        return None;
    }
    let channel = channel.snowflake().filter(|id| *id != 0)?;
    if s.voice_channel == Some(channel) {
        return None;
    }
    let tags: Vec<_> = s
        .registry
        .entries()
        .filter_map(|(_, tag, r)| matches!(r, Resource::VoiceJoin).then_some(tag))
        .collect();
    if tags.is_empty() {
        return None;
    }
    s.voice_channel = Some(channel);
    Some((channel, tags))
}

pub(super) fn deliver(ctx: &HostCtx, vt: *const Vtable, name: &str, bytes: &[u8]) {
    if !listens(ctx, name) {
        return;
    }
    let Some(payload) = Payload::parse(bytes).filter(|p| p.event == name) else {
        return;
    };
    let (tags, join) = {
        let Ok(mut s) = ctx.people.lock() else { return };
        if !s.current() { return; }
        let join = voice_join(&mut s, &payload);
        (s.registry.subscriptions(&payload).collect::<Vec<_>>(), join)
    };
    if let Some((channel, listeners)) = join {
        for tag in listeners {
            unsafe { send(vt, &Event::VoiceJoin { tag, channel }) };
        }
    }
    for tag in tags {
        unsafe {
            send(
                vt,
                &Event::Gateway {
                    tag,
                    payload: payload.clone(),
                },
            )
        };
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
    choice.icon.is_none()
        && !choice.label.trim().is_empty()
        && choice.label.len() <= 128
        && !choice.label.contains(char::is_control)
}
fn menu_event(
    vt: *const Vtable,
    tag: u32,
    target: &Menu,
    id: u64,
    event: MenuEvent,
    line: &str,
) -> Reply {
    let message = (*target == Menu::Message).then(|| message_ids(id, line));
    unsafe {
        send(
            vt,
            &Event::Menu {
                tag,
                target: target.clone(),
                id,
                event,
                message,
            },
        )
    }
}
fn message_ids(id: u64, line: &str) -> Value {
    let target = MenuTarget::parse(line);
    let mut ids = json!({"id":id.to_string()});
    for (key, value) in [("channel_id", target.channel), ("guild_id", target.guild)] {
        if let Some(n) = value.and_then(|s| s.parse::<NonZeroU64>().ok()) {
            ids[key] = json!(n.to_string());
        }
    }
    ids
}
pub(super) use native_menu::{menu,clicked};
pub(crate) use native_menu::navigation;

#[cfg(test)]
mod tests;
