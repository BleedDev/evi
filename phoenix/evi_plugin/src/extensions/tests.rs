use super::*;
use crate::{__export, push_string, InlineRow, Place, Slot, Vtable, ABI};
use commands::{Argument, Branch, Children, Kind, Parameter, Shape, Subcommand};
use serde_json::json;
use settings::{Control, Field};
use std::{collections::BTreeMap, mem::{offset_of, size_of}, sync::Mutex};

#[derive(Default)]
struct MockHost {
    last: u64,
    entries: BTreeMap<NonZeroU64, (u32, Resource)>,
}

impl MockHost {
    fn check(&self, id: Option<NonZeroU64>, resource: &Resource) -> Result<(), Error> {
        resource.validate()?;
        if let Resource::Command(cmd) = resource {
            if self.entries.iter().any(|(&k, (_, r))| Some(k) != id && matches!(r, Resource::Command(c) if c.name == cmd.name)) {
                return Err(Error::Taken);
            }
        }
        Ok(())
    }

    fn apply(&mut self, call: Call, granted: impl FnOnce(Capability) -> bool) -> Answer {
        if call.capability().is_some_and(|cap| !granted(cap)) {
            return Answer::Error(Error::Refused);
        }
        match call {
            Call::Probe(r) => self.check(None, &r).map_or_else(Answer::Error, |_| Answer::Ok),
            Call::Register { tag, resource } => match self.check(None, &resource) {
                Err(e) => Answer::Error(e),
                Ok(()) => {
                    self.last += 1;
                    let id = NonZeroU64::new(self.last).unwrap();
                    self.entries.insert(id, (tag, resource));
                    Answer::Registered(id)
                }
            },
            Call::Update { id, resource } => {
                if let Err(e) = self.check(Some(id), &resource) { return Answer::Error(e); }
                let Some((_, old)) = self.entries.get_mut(&id) else { return Answer::Error(Error::Missing) };
                if old.capability() != resource.capability() || std::mem::discriminant(old) != std::mem::discriminant(&resource) {
                    return Answer::Error(Error::Refused);
                }
                *old = resource;
                Answer::Ok
            }
            Call::Invalidate { id, .. } => match self.entries.get(&id) {
                Some((_, Resource::Decorator { .. })) => Answer::Ok,
                _ => Answer::Error(Error::Missing),
            },
            Call::Release(id) => if self.entries.remove(&id).is_some() { Answer::Ok } else { Answer::Error(Error::Missing) },
            _ => Answer::Error(Error::Unsupported),
        }
    }
}

unsafe extern "C" fn mock_has(_: *mut c_void, name: Str) -> bool {
    matches!(name.get(), "extensions_v1" | "fields_v1" | "ext.commands" | "ext.decorations" | "ext.system" | "ext.views")
}

unsafe extern "C" fn mock_exchange(ctx: *mut c_void, request: Str, sink: *mut c_void, push: Sink) {
    let Ok(call) = serde_json::from_str::<Call>(request.get()) else { return };
    let answer = match call {
        Call::ProbeQuery(Query::Version) | Call::ProbeAction(Action::Copy(_)) => Answer::Ok,
        Call::Read(Query::Version) => Answer::Data(json!("test")),
        Call::Read(Query::KeysHeld) => return,
        Call::Read(Query::LocalOffset(_)) => { push(sink, Str::new("\"ok\"")); Answer::Ok }
        Call::Perform { action: Action::Copy(_), .. } => Answer::Error(Error::Refused),
        other => (*ctx.cast::<Mutex<MockHost>>()).lock().unwrap().apply(other, |c| mock_has(ctx, Str::new(c.name()))),
    };
    push(sink, Str::new(&serde_json::to_string(&answer).unwrap()));
}

struct TestHost {
    reg: Box<Mutex<MockHost>>,
    host: Box<Host>,
}

impl TestHost {
    fn new() -> Self {
        let reg = Box::new(Mutex::new(MockHost::default()));
        let mut h = unsafe { Evi::for_tests().host.read() };
        h.ctx = std::ptr::from_ref(&*reg).cast_mut().cast();
        h.has = mock_has;
        h.extension = Some(mock_exchange);
        Self { reg, host: Box::new(h) }
    }
    fn evi(&self) -> Evi { Evi { host: &*self.host } }
    fn count(&self) -> usize { self.reg.lock().unwrap().entries.len() }
    fn load<P: Plugin>(&self) -> LoadedPlugin { LoadedPlugin::from_host::<P>(&*self.host) }
}

struct LoadedPlugin(*mut Vtable);

impl LoadedPlugin {
    fn from_host<P: Plugin>(host: *const Host) -> Self { Self(unsafe { __export::<P>(host).cast_mut() }) }
    fn vtable(&self) -> &Vtable { unsafe { &*self.0 } }
    fn request(&self, json: &str) -> Vec<String> {
        let mut out = Vec::new();
        let v = self.vtable();
        unsafe { (v.extension)(v.state, Str::new(json), std::ptr::from_mut(&mut out).cast(), push_string) };
        out
    }
    fn panel(&self) -> Vec<String> {
        let mut out = Vec::new();
        let v = self.vtable();
        unsafe { (v.ui)(v.state, std::ptr::from_mut(&mut out).cast(), push_string) };
        out
    }
}

impl Drop for LoadedPlugin {
    fn drop(&mut self) {
        unsafe {
            let table = Box::from_raw(self.0);
            (table.stop)(table.state);
        }
    }
}

fn clock() -> Resource {
    Resource::Command(Command { name: "time".into(), description: "Show the time".into(), icon: None, shape: Shape::Raw })
}

struct Clock { _handle: Option<Handle> }

impl Plugin for Clock {
    fn new(evi: Evi) -> Self { Self { _handle: evi.register(3, clock()).ok() } }
    fn fields(&self) -> Vec<Field> {
        vec![
            Field::new("enabled", "Enabled", Control::Switch { default: true }),
            Field::new("formats", "Formats", Control::MultiSelect { choices: vec![("24h".into(), "24 hours".into())], default: vec![] }),
        ]
    }
    fn extension(&self, event: Event) -> Reply {
        match event {
            Event::Run { tag: 3, .. } => Reply::Command(Outcome::Reply("12:00".into())),
            Event::Render { tag: 7, .. } => Reply::Render(Rendered::svg_piece("Clock", "<svg/>", None)),
            _ => Reply::Pass,
        }
    }
}

#[test]
fn command_through_both_tables_and_unload() {
    let host = TestHost::new();
    let plugin = host.load::<Clock>();
    assert_eq!(plugin.vtable().abi, ABI);
    assert_eq!(plugin.vtable().size as usize, size_of::<Vtable>());
    let event = Event::Run { tag: 3, call: Invocation { raw: Some(String::new()), ..Default::default() }, here: None };
    assert_eq!(plugin.request(&serde_json::to_string(&event).unwrap()), [r#"{"command":{"reply":"12:00"}}"#]);
    assert!(plugin.request(r#"{"future_event":34}"#).is_empty());
    assert_eq!(plugin.request(r#"{"account_changed":1}"#), ["\"pass\""]);
    let fields = plugin.panel();
    assert_eq!(fields.len(), 2);
    let (kind, body) = fields[1].split_once(crate::LABEL_SEP).unwrap();
    assert_eq!(kind, "field_v1");
    let field: Field = serde_json::from_str(body).unwrap();
    assert!(field.accepts(&json!(["24h"])));
    assert!(!field.accepts(&json!(["other"])));
    assert!(!field.accepts(&json!(["24h", "24h"])));
    drop(plugin);
    assert_eq!(host.count(), 0);
}

#[test]
fn operation_probes_are_not_permissions() {
    let host = TestHost::new();
    let evi = host.evi();
    let action = Action::Copy("abc".into());
    assert_eq!(evi.probe_action(&action), Ok(()));
    assert_eq!(evi.perform(1, action), Err(Error::Refused));
    assert_eq!(evi.probe_query(&Query::Version), Ok(()));
    assert_eq!(evi.probe_query(&Query::FavoriteGifs), Err(Error::Unsupported));
    assert_eq!(host.count(), 0);
}

#[test]
fn older_tables_never_call_the_extension() {
    let mut host = TestHost::new();
    for size in [offset_of!(Host, replace), offset_of!(Host, timer), offset_of!(Host, lookup), offset_of!(Host, extension), size_of::<Host>() - 1] {
        host.host.size = size as u32;
        let _plugin = host.load::<Clock>();
        assert_eq!(host.count(), 0);
    }
    let evi = Evi::for_tests();
    assert!(matches!(evi.register(3, clock()), Err(Error::Unsupported)));
    let plugin = LoadedPlugin::from_host::<Clock>(evi.host);
    let rows = plugin.panel();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].starts_with("opt"));
}

#[test]
fn probing_and_handle_mount_checks() {
    let host = TestHost::new();
    let evi = host.evi();
    assert_eq!(evi.probe(&clock()), Ok(()));
    assert_eq!(host.count(), 0);
    let handle = evi.register(1, clock()).unwrap();
    assert_eq!(evi.probe(&clock()), Err(Error::Taken));
    assert_eq!(evi.probe(&Resource::MessageClick), Err(Error::Unsupported));
    drop(handle);
    assert_eq!(evi.probe(&clock()), Ok(()));
    assert_eq!(Evi::for_tests().probe(&clock()), Err(Error::Unsupported));

    let view = evi.register(2, Resource::View { at: Mount::SettingsPage, root: Node::text(1, "hi") }).unwrap();
    assert!(view.update(Resource::View { at: Mount::HeaderActions, root: Node::new(1, Widget::Icon(crate::Icon::CLOCK.into())) }).is_err());
}

#[test]
fn malformed_replies_and_disabled_services_fail_closed() {
    let mut host = TestHost::new();
    let evi = host.evi();
    assert_eq!(evi.query::<String>(Query::Version), Ok("test".into()));
    assert_eq!(evi.query::<String>(Query::StorageKeys), Err(Error::Unsupported));
    assert_eq!(evi.query::<String>(Query::KeysHeld), Err(Error::Protocol));
    assert_eq!(evi.query::<String>(Query::LocalOffset(1)), Err(Error::Protocol));
    assert_eq!(evi.perform(1, Action::Copy("abc".into())), Err(Error::Refused));
    host.host.extension = None;
    assert!(!host.evi().supports(Capability::Views));
}

#[test]
fn rich_marks_share_the_width_budget() {
    let host = TestHost::new();
    let evi = host.evi();
    let plugin = host.load::<Clock>();
    let decorator = |slot| Resource::Decorator { target: Decorate::Person { place: Place::FriendsList, slot }, priority: 0 };
    let handle = evi.register(7, decorator(Slot::AfterName)).unwrap();
    handle.invalidate(Some(77)).unwrap();
    handle.update(decorator(Slot::AfterBadges)).unwrap();
    assert!(handle.update(decorator(Slot::BeforeTimestamp)).is_err());
    assert!(handle.update(clock()).is_err());
    let Reply::Render(rendered) = serde_json::from_str(&plugin.request(r#"{"render":{"tag":7,"id":77}}"#)[0]).unwrap() else { panic!() };
    let mut row = InlineRow::new(Place::FriendsList);
    assert!(row.push_resolved(Slot::AfterName, "existing"));
    assert_eq!(rendered.add_to(&mut row, Slot::AfterBadges, |_, _| None), 0);
    assert_eq!(rendered.add_to(&mut row, Slot::AfterBadges, |_, _| Some("svg")), 1);
    for width in 0..=45 {
        let (mut room, mut icons) = (width as f32, vec![]);
        for slot in [Slot::AfterName, Slot::AfterBadges] {
            row.insert(slot, &mut room, 16., 4., |x| icons.push(*x));
        }
        assert_eq!(icons, ["existing", "svg"][..width / 20]);
        assert!(room >= 0.);
    }
    drop((handle, plugin));
    assert_eq!(host.count(), 0);
}

#[test]
fn resource_and_image_validation_enforces_invariants() {
    let bad_resources = [
        Resource::Shortcut { keys: Shortcut { key: "A".into(), ctrl: false, alt: false, shift: false }, global: true },
        Resource::Look(Look::PhoenixFonts { main: "A".repeat(24), mono: "Consolas".into() }),
        Resource::Sound { name: " ".into(), mode: SoundMode::Mute },
        Resource::Subscribe { event: "bad event".into(), filter: Filter::default() },
    ];
    for r in bad_resources { assert!(r.validate().is_err(), "{r:?}"); }
    assert!(Image::Url("https://cdn.example.com/a.png".into()).valid());
    assert!(Image::Url("data:image/png;base64,iVBOR".into()).valid());
    assert!(Image::Url("http://127.0.0.1:50123/evi/sample/face_1.png".into()).valid());
    for bad in [
        "https://", "https://example.com/a b", "data:image/svg+xml,<svg/>", "http://127.0.0.1/evi/sample/a.png",
        "http://127.0.0.1:50123/other/sample/a.png", "http://127.0.0.1:50123/evi/sample", "http://127.0.0.1:50123/evi/a/b/c",
    ] {
        assert!(!Image::Url(bad.into()).valid(), "{bad}");
    }
}

#[test]
fn nested_commands_require_valid_arguments_and_number_choices() {
    let p = Parameter { name: "city".into(), description: "Choose city".into(), kind: Kind::Text { min: Some(1), max: Some(2), autocomplete: true }, required: true, choices: vec![] };
    let mut cmd = Command {
        name: "clock".into(),
        description: "World clock".into(),
        icon: None,
        shape: Shape::Branches(vec![Branch {
            name: "zone".into(),
            description: "Time zone".into(),
            children: Children::Group(vec![Subcommand { name: "add".into(), description: "Add zone".into(), options: vec![p.clone()] }]),
        }]),
    };
    cmd.validate().unwrap();
    let mut call = Invocation { path: vec!["zone".into(), "add".into()], ..Default::default() };
    assert!(!cmd.accepts(&call));
    for (arg, ok) in [(Argument::Boolean(true), false), (Argument::Text("東京".into()), true), (Argument::Text("Paris".into()), false)] {
        call.arguments.insert("city".into(), arg);
        assert_eq!(cmd.accepts(&call), ok);
    }
    call.path.pop();
    assert!(!cmd.accepts(&call));

    let mut titlecase = cmd.clone();
    titlecase.name = "ǅtest".into();
    assert!(titlecase.validate().is_err());

    let num_cmd = Command {
        name: "scale".into(),
        description: "Set scale".into(),
        icon: None,
        shape: Shape::Options(vec![Parameter {
            name: "factor".into(),
            description: "Factor".into(),
            required: true,
            kind: Kind::Number { min: Some(1.0), max: Some(2.0) },
            choices: vec![("One".into(), Argument::Number(1.0))],
        }]),
    };
    num_cmd.validate().unwrap();
    let mut num_call = Invocation::default();
    num_call.arguments.insert("factor".into(), Argument::Integer(1));
    assert!(num_cmd.accepts(&num_call));

    let mut choice = p.clone();
    choice.choices.push(("A".into(), Argument::Text("a".into())));
    cmd.shape = Shape::Options(vec![choice]);
    assert!(cmd.validate().is_err());
    cmd.shape = Shape::Options(vec![p.clone(), p]);
    assert!(cmd.validate().is_err());
}

#[test]
fn stale_dm_drags_leave_the_channel_in_place() {
    let section = |name: &str, channels| DmSection { id: name.into(), name: name.into(), channels, ..Default::default() };
    let mut list = DmList { sections: vec![section("a", vec![1, 2]), section("b", vec![3])], collapsible: true, collapsed: false };
    let drag = |id, target| DmEvent::MoveChannel { id, section: Some("b".into()), target: Some(target), after: true };
    assert!(!list.apply(&drag(1, 4)));
    assert_eq!(list.sections[0].channels, [1, 2]);
    assert!(list.apply(&drag(1, 3)));
    assert_eq!(list.sections[1].channels, [3, 1]);
    assert!(list.apply(&drag(3, 1)));
    assert_eq!(list.sections[1].channels, [1, 3]);
    assert!(list.apply(&DmEvent::MoveSection { id: "a".into(), target: "b".into(), after: true }));
    assert_eq!(list.sections[0].id, "b");
    assert!(list.valid());
}

#[test]
fn dm_headers_are_new_and_the_old_lists_still_read() {
    let old = r#"{"id":"a","name":"A","rgb":null,"channels":[1],"collapsed":false,"recent_first":true}"#;
    let section: DmSection = serde_json::from_str(old).unwrap();
    assert!(section.header.is_none());
    assert_eq!(serde_json::to_string(&section).unwrap(), old, "an older Evi reads it too");
    let mut row = menus::Row::disabled("Move Up");
    assert_eq!(serde_json::to_string(&menus::Row::Separator).unwrap(), r#""separator""#);
    row = row.detail("First");
    let section = DmSection { header: Some(ui::DmHeader { count: true, menu: vec![row, menus::Row::Separator] }), ..section };
    assert_eq!(serde_json::from_str::<DmSection>(&serde_json::to_string(&section).unwrap()).unwrap(), section);
    let mut list = DmList { sections: vec![section], ..Default::default() };
    let chosen = DmEvent::Chosen { section: "a".into(), key: "rename".into() };
    assert!(!list.apply(&chosen), "a choice is the plugin's to act on");
    let menu = r#"{"menu":{"tag":1,"target":"user","event":"visible","id":2,"message":null}}"#;
    assert!(matches!(serde_json::from_str(menu), Ok(Event::Menu { dm: None, .. })));
}

#[test]
fn rich_marks_respect_the_same_reserved_names_as_plain_marks() {
    let mut row = InlineRow::<String>::new(Place::MemberList);
    for name in ["Staff", "NitroBadge", "Crown", "Boost", "Moderator", "not a name", "Clock"] {
        let image = Image::Named(name.into());
        let allowed = crate::Icon::named(name).is_some();
        assert_eq!(image.valid(), allowed);
        let view = Rendered { pieces: vec![Piece { icons: vec![Glyph { image, argb: None, fallback: None }], ..Default::default() }], ..Default::default() };
        assert_eq!(view.add_to(&mut row, Slot::AfterName, |_, _| Some(name.to_owned())), usize::from(allowed));
    }
    let (mut room, mut visible) = (100., vec![]);
    row.insert(Slot::AfterName, &mut room, 16., 4., |x| visible.push(x.clone()));
    assert_eq!(visible, ["Clock"]);
    assert_eq!(room, 80.);
}

#[test]
fn a_popup_is_small_and_takes_no_typing() {
    let popup = |node: Node| Rendered { popup: Some(node), ..Default::default() }.validate();
    let list = |n: usize| Node::column(0).children((0..n).map(|_| Node::text(0, "Robin")));
    assert!(popup(list(MAX_POPUP_NODES - 1)).is_ok() && popup(list(MAX_POPUP_NODES)).is_err());
    assert!(popup(Node::row(1).beside(Side::Right, list(MAX_POPUP_NODES - 1))).is_err(), "its cards count");
    let day = Node::date(1, "From", None, None, None);
    for field in [Node::field(1, "", ""), day] {
        assert!(popup(Node::row(0).child(field.clone())).is_err());
        assert!(popup(Node::row(0).beside(Side::Right, field)).is_err());
    }
    assert!(popup(Node::row(1).child(Node::text(1, "").press())).is_err(), "as any other tree");
    let old: Rendered = serde_json::from_str(r#"{"pieces":[],"tint":null}"#).unwrap();
    assert_eq!(old, Rendered::default());
}

#[test]
fn account_store_and_panicking_drop_are_safe() {
    let evi = Evi::for_tests();
    let store = AccountStore::<Vec<u32>>::new();
    assert_eq!(store.try_with(|_, v| v.len()), None);
    assert_eq!(store.account_changed(evi, 1, |_, _| vec![10]), NonZeroU64::new(1));
    assert_eq!(store.try_with(|a, v| (a.get(), v.clone())), Some((1, vec![10])));
    assert!(store.save_with(
        evi,
        |_, v| Some([v.as_slice(), &[20]].concat()),
        |a, next| a.get() == 1 && next == &[10, 20],
        |cur, next| *cur = next,
    ));
    assert_eq!(store.try_with(|_, v| v.clone()), Some(vec![10, 20]));
    store.account_changed(evi, 2, |_, _| vec![99]);
    assert!(!store.save_with(evi, |_, _| Some(vec![1]), |_, _| true, |c, n| *c = n));
    store.account_changed(evi, 0, |_, _| unreachable!());
    assert_eq!(store.try_with(|_, v| v.len()), None);

    struct PanicDrop;
    impl Drop for PanicDrop { fn drop(&mut self) { panic!("drop panic"); } }
    impl Plugin for PanicDrop { fn new(_: Evi) -> Self { Self } }
    drop(LoadedPlugin::from_host::<PanicDrop>(evi.host));
}

fn nz(v: u64) -> NonZeroU64 {
    NonZeroU64::new(v).unwrap()
}

#[test]
fn stores_models_round_trip_and_validate() {
    use stores::*;
    assert!(EntityLookup::new(EntityKind::Member, nz(2)).validate().is_err());
    let member_lookup = EntityLookup::member(nz(1), nz(2));
    member_lookup.validate().unwrap();
    let rt: EntityLookup = serde_json::from_str(&serde_json::to_string(&member_lookup).unwrap()).unwrap();
    assert_eq!(rt, member_lookup);

    assert!(BatchEntityLookup { items: vec![] }.validate().is_err());
    assert!(BatchEntityLookup { items: vec![EntityLookup::new(EntityKind::User, nz(1)); MAX_BATCH_IDS + 1] }.validate().is_err());
    BatchEntityLookup { items: vec![EntityLookup::new(EntityKind::User, nz(5)), member_lookup] }.validate().unwrap();

    assert!(StoreKind::Users { user_ids: vec![] }.validate().is_err());
    assert!(StoreKind::Users { user_ids: vec![nz(1); MAX_BATCH_IDS + 1] }.validate().is_err());
    assert!(StoreKind::Members { guild: nz(1), user_ids: vec![nz(2); MAX_BATCH_IDS + 1] }.validate().is_err());
    assert!(StoreKind::Presences { user_ids: vec![nz(2); MAX_PRESENCE_IDS + 1] }.validate().is_err());
    StoreKind::Channels { guild: Some(nz(1)), include_threads: true }.validate().unwrap();

    let filter = StoreFilter { guild: Some(nz(10)), channel: None, user: Some(nz(20)) };
    assert!(filter.matches(Some(10), Some(99), Some(20)));
    assert!(!filter.matches(Some(11), Some(99), Some(20)));
    assert!(!filter.matches(Some(10), Some(99), None));

    let user = UserSummary { id: 42, username: "ada".into(), global_name: Some("Ada".into()), ..Default::default() };
    assert_eq!(user.display_name(), "Ada");
    let ch = ChannelSummary { id: 9, kind: 11, guild_id: Some(1), ..Default::default() };
    assert!(!ch.is_dm() && ch.is_thread());
    let dm = ChannelSummary { id: 8, kind: 1, ..Default::default() };
    assert!(dm.is_dm() && !dm.is_thread());
    let rel = Relationship { user_id: 7, kind: 1, ..Default::default() };
    assert!(rel.is_friend() && !rel.is_blocked());
    let cs = ClientStatus { desktop: Some("online".into()), ..Default::default() };
    assert!(cs.is_online());
    assert!(CustomStatus::default().is_empty());
    let quest = QuestSummary { id: "q1".into(), target_seconds: 900, progress_seconds: 450, ..Default::default() };
    assert_eq!(quest.progress_percent(), 50);
    let done_quest = QuestSummary { completed_at: Some("2026-01-01T00:00:00Z".into()), ..quest.clone() };
    assert_eq!(done_quest.progress_percent(), 100);

    // Round-trip key store snapshots & events
    let settings = UserSettings {
        status: Some("dnd".into()),
        custom_status: Some(CustomStatus { text: Some("Coding".into()), ..Default::default() }),
        suppress_notifications: true,
        ..Default::default()
    };
    assert_eq!(serde_json::from_str::<UserSettings>(&serde_json::to_string(&settings).unwrap()).unwrap(), settings);
    let gs = UserGuildSetting {
        guild_id: Some(10),
        muted: true,
        suppress_everyone: true,
        channel_overrides: vec![ChannelOverride { channel_id: 11, muted: true, ..Default::default() }],
        ..Default::default()
    };
    assert_eq!(serde_json::from_str::<UserGuildSetting>(&serde_json::to_string(&gs).unwrap()).unwrap(), gs);
    let ev = Event::StoreChanged { tag: 5, store: StoreDomain::ReadStates, ids: vec![1, 2], reset: false };
    assert_eq!(serde_json::from_str::<Event>(&serde_json::to_string(&ev).unwrap()).unwrap(), ev);
    let sub = Resource::StoreSubscribe { store: StoreDomain::Presences, filter };
    assert_eq!(sub.capability(), Capability::Stores);
    sub.validate().unwrap();
}

#[test]
fn history_search_validation_dedup_and_merge() {
    use history::*;
    let req = HistoryRequest::range(nz(100), nz(10), nz(50), 500).policy(FetchPolicy::CacheOnly);
    req.validate().unwrap();
    assert_eq!(serde_json::from_str::<HistoryRequest>(&serde_json::to_string(&req).unwrap()).unwrap(), req);
    assert!(HistoryRequest::latest(nz(100), 0).validate().is_err());
    assert!(HistoryRequest::latest(nz(100), MAX_PAGE_LIMIT + 1).validate().is_err());
    assert!(HistoryRequest::range(nz(100), nz(1), nz(2), MAX_RANGE_LIMIT + 1).validate().is_err());
    assert!(Query::History(HistoryRequest::latest(nz(100), 50)).validate().is_err());
    assert!(Query::History(HistoryRequest::latest(nz(100), 50).policy(FetchPolicy::CacheOnly)).validate().is_ok());

    let mut q = SearchQuery::new(SearchScope::Guild(nz(7)), 100);
    q.query = Some("hello".into());
    q.has = vec![SearchHas::File, SearchHas::Link];
    q.min_id = Some(nz(10));
    q.max_id = Some(nz(20));
    q.validate().unwrap();
    assert_eq!(serde_json::from_str::<SearchQuery>(&serde_json::to_string(&q).unwrap()).unwrap(), q);

    let mut bad_q = q.clone();
    bad_q.min_id = Some(nz(30));
    assert!(bad_q.validate().is_err());
    let mut bad_local = SearchQuery::new(SearchScope::AllLocal, 50);
    bad_local.policy = FetchPolicy::NetworkOnly;
    assert!(bad_local.validate().is_err());
    assert!(Query::HistorySearch(q.clone()).validate().is_err());
    assert!(Query::HistorySearch(SearchQuery::new(SearchScope::AllLocal, 50)).validate().is_ok());

    // Deduplication: keeps latest copy, drops invalid IDs, deterministic ordering
    let msgs = vec![
        json!({"id": "30", "content": "c"}),
        json!({"id": "10", "content": "old"}),
        json!({"id": "0", "content": "bad"}),
        json!({"id": "20", "content": "b"}),
        json!({"id": "10", "content": "new"}),
    ];
    let asc = dedup_messages(msgs.clone(), true);
    assert_eq!(asc.iter().map(|m| m["id"].as_str().unwrap()).collect::<Vec<_>>(), ["10", "20", "30"]);
    assert_eq!(asc[0]["content"], "new");
    let desc = dedup_messages(msgs, false);
    assert_eq!(desc.iter().map(|m| m["id"].as_str().unwrap()).collect::<Vec<_>>(), ["30", "20", "10"]);

    let mut p1 = HistoryPage {
        messages: vec![json!({"id": "20", "content": "v1"}), json!({"id": "10", "content": "a"})],
        complete: true,
        source: HistorySource::LocalCache,
        ..Default::default()
    };
    p1.normalize(true);
    assert_eq!((p1.oldest_id, p1.newest_id), (Some(10), Some(20)));
    let p2 = HistoryPage {
        messages: vec![json!({"id": "20", "content": "v2"}), json!({"id": "30", "content": "c"})],
        complete: false,
        partial_reason: Some(PartialReason::GapDetected),
        has_more_after: true,
        source: HistorySource::Network,
        ..Default::default()
    };
    p1.merge(p2, true);
    assert_eq!(p1.messages.len(), 3);
    assert_eq!(p1.messages[1]["content"], "v2");
    assert_eq!((p1.oldest_id, p1.newest_id), (Some(10), Some(30)));
    assert!(!p1.complete);
    assert_eq!(p1.partial_reason, Some(PartialReason::GapDetected));
    assert_eq!(p1.source, HistorySource::Merged);

    // Told only when Discord said it, and an older Evi never does
    assert!(!serde_json::to_string(&p1).unwrap().contains("retry_after_ms"));
    assert_eq!(serde_json::from_str::<HistoryPage>(r#"{"partial_reason":"rate_limited"}"#).unwrap().retry_after_ms, None);
    p1.merge(HistoryPage { retry_after_ms: Some(2_500), ..Default::default() }, true);
    assert_eq!(p1.retry_after_ms, Some(2_500));

    let done = Event::HistoryDone {
        tag: 9,
        result: Ok(HistoryResult { page: p1, pages_fetched: 2, cancelled: false }),
    };
    assert_eq!(serde_json::from_str::<Event>(&serde_json::to_string(&done).unwrap()).unwrap(), done);
}

#[test]
fn discord_ops_mounts_outcomes_and_validation() {
    use discord::*;
    let ops = [
        DiscordOp::SendMessage { channel: nz(1), content: "hi".into(), reply_to: Some(nz(2)), mention_replied_user: Some(false) },
        DiscordOp::EditMessage { channel: nz(1), message: nz(2), content: "edited".into() },
        DiscordOp::DeleteMessage { channel: nz(1), message: nz(2) },
        DiscordOp::AddReaction { channel: nz(1), message: nz(2), emoji: "👍".into() },
        DiscordOp::RemoveReaction { channel: nz(1), message: nz(2), emoji: "evi:123".into() },
        DiscordOp::PinMessage { channel: nz(1), message: nz(2) },
        DiscordOp::UnpinMessage { channel: nz(1), message: nz(2) },
        DiscordOp::MarkRead { channel: nz(1), message: Some(nz(2)) },
        DiscordOp::SetCustomStatus(CustomStatusInput { text: Some("Listening".into()), emoji_name: Some("🎵".into()), ..Default::default() }),
        DiscordOp::ClearCustomStatus,
        DiscordOp::SetStatus { status: Status::Dnd, expires_at_ms: Some(1_800_000_000_000) },
        DiscordOp::RestoreCustomStatus,
        DiscordOp::MarkAllRead { dms: true },
        DiscordOp::SpotifyPlayer,
    ];
    for op in &ops {
        op.validate().unwrap();
        let rt: DiscordOp = serde_json::from_str(&serde_json::to_string(op).unwrap()).unwrap();
        assert_eq!(&rt, op);
    }
    assert!(ops[0].requires_confirmation());
    assert!(!ops[7].requires_confirmation());

    let bad_ops = [
        DiscordOp::SendMessage { channel: nz(1), content: "   ".into(), reply_to: None, mention_replied_user: None },
        DiscordOp::EditMessage { channel: nz(1), message: nz(2), content: "a".repeat(MAX_MESSAGE_CHARS + 1) },
        DiscordOp::AddReaction { channel: nz(1), message: nz(2), emoji: "../bad".into() },
        DiscordOp::SetCustomStatus(CustomStatusInput::default()),
        DiscordOp::SetCustomStatus(CustomStatusInput { text: Some("x".repeat(MAX_STATUS_CHARS + 1)), ..Default::default() }),
    ];
    for bad in bad_ops {
        assert!(bad.validate().is_err(), "{bad:?}");
    }

    // Extended mounts & outcomes
    for mount in [
        Mount::ChatBanner,
        Mount::ComposerActions,
        Mount::AboveComposer,
        Mount::MessageActions,
        Mount::Dialog { id: "review".into() },
        Mount::Popout { id: "quick".into() },
        Mount::MemberList,
        Mount::UserPanel,
        Mount::ServerList,
    ] {
        Resource::View { at: mount, root: Node::text(1, "ok") }.validate().unwrap();
    }
    assert!(Resource::View { at: Mount::Dialog { id: String::new() }, root: Node::text(1, "bad") }.validate().is_err());
    assert!(Resource::View { at: Mount::Popout { id: "a\nb".into() }, root: Node::text(1, "bad") }.validate().is_err());

    let view_outcome = Outcome::View { title: "Result".into(), root: Node::text(1, "done") };
    assert_eq!(serde_json::from_str::<Outcome>(&serde_json::to_string(&view_outcome).unwrap()).unwrap(), view_outcome);
    assert_eq!(serde_json::from_str::<Outcome>(&serde_json::to_string(&Outcome::Silent).unwrap()).unwrap(), Outcome::Silent);

    // SaveFile, PluginEnabled, and fail-closed on unsupported host
    assert!(Action::SaveFile { default_name: "export".into(), extension: "txt".into(), content: "hi".into(), reveal: true }.validate().is_ok());
    assert!(Action::SaveFile { default_name: "../evil".into(), extension: "txt".into(), content: "hi".into(), reveal: false }.validate().is_err());
    assert!(Action::SaveFile { default_name: ".".into(), extension: "txt".into(), content: "hi".into(), reveal: false }.validate().is_err());
    assert!(Action::SaveFile { default_name: "..".into(), extension: "txt".into(), content: "hi".into(), reveal: false }.validate().is_err());
    assert!(Action::SaveFile { default_name: "ok".into(), extension: "txt;exe".into(), content: "hi".into(), reveal: false }.validate().is_err());
    assert!(Query::PluginEnabled("message-logger-plus".into()).validate().is_ok());
    assert!(Query::PluginEnabled("../bad".into()).validate().is_err());

    let evi = Evi::for_tests();
    assert_eq!(evi.plugin_enabled("foo"), Err(Error::Unsupported));
    assert_eq!(evi.discord_op(1, DiscordOp::ClearCustomStatus), Err(Error::Unsupported));
    assert_eq!(evi.history_cancel(1), Err(Error::Unsupported));
    assert_eq!(evi.store_snapshot::<Vec<stores::GuildSummary>>(stores::StoreKind::Guilds), Err(Error::Unsupported));
}

#[test]
fn a_button_in_the_server_list_and_how_much_is_unread() {
    use stores::*;

    let icon = Node::icon(1, Image::Svg("<svg/>".into()))
        .press()
        .background(Paint::token("background-surface-high", 0xff24_2429))
        .colour(0xff23_a55a)
        .hover(Change::fill(0xff23_a55a).colour(0xffff_ffff))
        .tip("Mark 3 channels as read");
    let button = Resource::View { at: Mount::ServerList, root: icon };
    button.validate().unwrap();
    assert_eq!(serde_json::from_str::<Resource>(&serde_json::to_string(&button).unwrap()).unwrap(), button);

    let changes = Resource::StoreSubscribe { store: StoreDomain::Unread, filter: StoreFilter::default() };
    changes.validate().unwrap();
    assert_eq!(serde_json::to_value(&changes).unwrap()["store_subscribe"]["store"], "unread");
    assert_eq!(serde_json::to_value(StoreKind::Unread).unwrap(), "unread");
    // One from a later Evi may say more
    let counts: UnreadCounts = serde_json::from_str(r#"{"channels":3,"servers":2,"later":1}"#).unwrap();
    assert_eq!(counts, UnreadCounts { channels: 3, servers: 2, dms: 0 });
    assert_eq!(serde_json::from_str::<Option<UnreadCounts>>("null").unwrap(), None);
}

#[test]
fn identify_properties_and_quest_discord_ops_round_trip_and_validate() {
    use discord::*;

    assert_eq!(Feature::IdentifyProperties.name(), "identify_properties");
    assert!(Feature::ALL.contains(&Feature::IdentifyProperties));
    let names: std::collections::HashSet<_> = Feature::ALL.into_iter().map(Feature::name).collect();
    assert_eq!(names.len(), Feature::ALL.len());

    let valid_identify = [
        Resource::IdentifyProperties { browser: Some("Discord iOS".into()), os: None, device: None },
        Resource::IdentifyProperties {
            browser: Some("Discord Embedded".into()),
            os: Some("Windows".into()),
            device: Some("Xbox".into()),
        },
        Resource::IdentifyProperties { browser: None, os: Some("a".repeat(64)), device: None },
    ];
    for res in &valid_identify {
        assert_eq!(res.capability(), Capability::Gateway);
        res.validate().unwrap();
        let rt: Resource = serde_json::from_str(&serde_json::to_string(res).unwrap()).unwrap();
        assert_eq!(&rt, res);
    }

    let invalid_identify = [
        Resource::IdentifyProperties { browser: None, os: None, device: None },
        Resource::IdentifyProperties { browser: Some(String::new()), os: None, device: None },
        Resource::IdentifyProperties { browser: Some("a".repeat(65)), os: None, device: None },
        Resource::IdentifyProperties { browser: Some("Discord\nClient".into()), os: None, device: None },
        Resource::IdentifyProperties { browser: Some("Discord\u{7f}".into()), os: None, device: None },
        Resource::IdentifyProperties { browser: None, os: Some("Wíndows".into()), device: None },
        Resource::IdentifyProperties { browser: None, os: None, device: Some("bad\0dev".into()) },
    ];
    for bad in invalid_identify {
        assert!(bad.validate().is_err(), "{bad:?}");
    }

    let quest_ops = [
        (DiscordOp::RefreshQuests, false),
        (DiscordOp::QuestVideoProgress { quest_id: nz(100), timestamp_secs: 0.0 }, false),
        (DiscordOp::QuestVideoProgress { quest_id: nz(100), timestamp_secs: 42.5 }, false),
        (DiscordOp::QuestVideoProgress { quest_id: nz(100), timestamp_secs: 86_400.0 }, false),
        (
            DiscordOp::QuestHeartbeat {
                quest_id: nz(101),
                application_id: Some(nz(202)),
                stream_key: None,
                terminal: false,
                executable_path: Some("game.exe".into()),
            },
            false,
        ),
        (
            DiscordOp::QuestHeartbeat {
                quest_id: nz(101),
                application_id: None,
                stream_key: None,
                terminal: true,
                executable_path: None,
            },
            false,
        ),
        (DiscordOp::EnrollQuest { quest_id: nz(102), location: Some(11) }, false),
        (DiscordOp::EnrollQuest { quest_id: nz(102), location: None }, false),
        (DiscordOp::ClaimQuestReward { quest_id: nz(103), platform: Some(0), location: Some(11) }, false),
        (DiscordOp::ClaimQuestReward { quest_id: nz(103), platform: None, location: None }, false),
    ];
    for (op, confirm) in &quest_ops {
        op.validate().unwrap();
        assert_eq!(op.requires_confirmation(), *confirm, "{op:?}");
        let rt: DiscordOp = serde_json::from_str(&serde_json::to_string(op).unwrap()).unwrap();
        assert_eq!(&rt, op);
    }

    // Integer JSON timestamp accepted by QuestVideoProgress; optional fields default cleanly.
    let vp_int: DiscordOp =
        serde_json::from_str(r#"{"quest_video_progress":{"quest_id":100,"timestamp_secs":15}}"#).unwrap();
    assert_eq!(vp_int, DiscordOp::QuestVideoProgress { quest_id: nz(100), timestamp_secs: 15.0 });
    let hb_min: DiscordOp =
        serde_json::from_str(r#"{"quest_heartbeat":{"quest_id":101}}"#).unwrap();
    assert_eq!(
        hb_min,
        DiscordOp::QuestHeartbeat {
            quest_id: nz(101),
            application_id: None,
            stream_key: None,
            terminal: false,
            executable_path: None,
        }
    );

    for bad_ts in [-0.01, -1.0, 86_400.1, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let op = DiscordOp::QuestVideoProgress { quest_id: nz(100), timestamp_secs: bad_ts };
        assert!(op.validate().is_err(), "expected invalid timestamp {bad_ts}");
    }
}

#[test]
fn hide_typing_wire_name() {
    // The host reads this name: an Evi without it answers with an error, and nothing is hidden
    assert_eq!(serde_json::to_string(&Resource::HideTyping).unwrap(), r#""hide_typing""#);
    assert_eq!(serde_json::from_str::<Resource>(r#""hide_typing""#).unwrap(), Resource::HideTyping);
    assert_eq!(Resource::HideTyping.capability(), Capability::Gateway);
    Resource::HideTyping.validate().unwrap();
}

#[test]
fn a_cover_of_some_chats_takes_what_belongs_to_a_chat() {
    use cover::*;

    let of = |channels: std::ops::RangeInclusive<u64>, areas: &[Area]| Resource::StreamCover { areas: areas.to_vec(), channels: channels.map(nz).collect() };
    let one = of(80..=81, &[Area::Chat, Area::SidePanel]);
    one.validate().unwrap();
    assert_eq!(one.capability(), Capability::StreamCover);
    assert_eq!(serde_json::to_string(&one).unwrap(), r#"{"stream_cover":{"areas":["chat","side_panel"],"channels":[80,81]}}"#);
    of(1..=MAX_CHATS as u64, &[Area::MessageBox]).validate().unwrap();
    let rows = of(80..=81, &[Area::Chat, Area::SidePanel, Area::Entry]);
    rows.validate().unwrap();
    assert_eq!(serde_json::to_string(&rows).unwrap(), r#"{"stream_cover":{"areas":["chat","side_panel","entry"],"channels":[80,81]}}"#);
    of(1..=1, &[Area::Entry]).validate().unwrap();
    assert!(Resource::StreamCover { areas: vec![Area::Entry], channels: vec![] }.validate().is_err(), "whose rows?");
    let twice = Resource::StreamCover { areas: vec![Area::Chat], channels: vec![nz(80), nz(80)] };
    for bad in [of(1..=MAX_CHATS as u64 + 1, &[Area::Chat]), of(1..=1, &[]), of(1..=1, &[Area::DmList]), of(1..=1, &[Area::Chat, Area::Window]), twice] {
        assert!(bad.validate().is_err());
    }
}

#[test]
fn stream_cover_takes_distinct_areas() {
    use cover::*;

    let always = |areas: Vec<Area>| Resource::StreamCover { areas, channels: vec![] };
    let areas = always(vec![Area::Chat, Area::DmList, Area::SidePanel, Area::MessageBox, Area::ServerBar, Area::Window]);
    areas.validate().unwrap();
    assert_eq!(areas.capability(), Capability::StreamCover);
    assert_eq!(serde_json::to_string(&areas).unwrap(), r#"{"stream_cover":{"areas":["chat","dm_list","side_panel","message_box","server_bar","window"]}}"#);
    assert!(Resource::StreamCover { areas: vec![Area::ServerBar], channels: vec![std::num::NonZeroU64::MIN] }.validate().is_err(), "it isn't one chat's");
    for bad in [vec![], vec![Area::Chat, Area::DmList, Area::Chat]] {
        assert!(always(bad).validate().is_err());
    }
    let told: Event = serde_json::from_str(r#"{"stream_cover":{"tag":3,"state":{"sharing":"discord_window","covered":"window"}}}"#).unwrap();
    assert_eq!(told, Event::StreamCover { tag: 3, state: CoverState { sharing: Sharing::DiscordWindow, covered: Covered::Window } });
}

#[test]
fn a_cover_for_any_capture_is_a_resource_an_older_evi_refuses() {
    use cover::*;

    // A field it doesn't know, an older Evi would drop, and cover on streams alone
    let always = Resource::CaptureCover { areas: vec![Area::Chat, Area::Entry], channels: vec![nz(80)] };
    always.validate().unwrap();
    assert_eq!(always.capability(), Capability::StreamCover);
    assert_eq!(serde_json::to_string(&always).unwrap(), r#"{"capture_cover":{"areas":["chat","entry"],"channels":[80]}}"#);
    for (areas, channels) in [(vec![], vec![]), (vec![Area::Entry], vec![]), (vec![Area::Window], vec![nz(80)])] {
        assert!(Resource::CaptureCover { areas, channels }.validate().is_err());
    }
}

#[test]
fn parts_on_the_screen_are_asked_for_and_told() {
    use on_screen::*;

    let of = |parts: &[Part], channels: std::ops::Range<u64>| Resource::OnScreen { parts: parts.to_vec(), channels: channels.map(nz).collect() };
    let rows = of(&[Part::DmRow, Part::DmPicture], 80..82);
    rows.validate().unwrap();
    assert_eq!(rows.capability().name(), "ext.on_screen");
    assert_eq!(serde_json::to_string(&rows).unwrap(), r#"{"on_screen":{"parts":["dm_row","dm_picture"],"channels":[80,81]}}"#);
    assert_eq!(serde_json::to_string(&of(&[Part::DmCall], 0..0)).unwrap(), r#"{"on_screen":{"parts":["dm_call"]}}"#);
    of(&[Part::ChatHeader], 1..MAX_CHATS as u64 + 1).validate().unwrap();
    for bad in [of(&[], 0..0), of(&[Part::DmRow, Part::DmRow], 0..0), of(&[Part::DmRow], 1..MAX_CHATS as u64 + 2), Resource::OnScreen { parts: vec![Part::DmRow], channels: vec![nz(80); 2] }] {
        assert!(bad.validate().is_err());
    }
    let told: Event = serde_json::from_str(r#"{"on_screen":{"tag":3,"shown":[{"channel":80,"part":"dm_row","rect":{"x":72.0,"y":300.5,"w":352.0,"h":44.0}}]}}"#).unwrap();
    assert_eq!(told, Event::OnScreen { tag: 3, shown: vec![Shown { channel: nz(80), part: Part::DmRow, rect: crate::Rect::new(72.0, 300.5, 352.0, 44.0) }] });
}

#[test]
fn formats_are_asked_for_within_limits() {
    use intl::*;

    let ok = |language: Option<&str>, formats: Vec<Format>| Query::Format { language: language.map(Into::into), formats }.validate().is_ok();
    let day = || Format::date(0, Width::Medium).time(Width::Short);
    assert!(ok(None, vec![day(); MAX_FORMATS]) && ok(Some("es-419"), vec![Format::ago(-1, Unit::Day), Format::number(1.5)]));
    assert!(!ok(None, vec![day(); MAX_FORMATS + 1]) && !ok(Some("../de"), vec![]) && !ok(Some(""), vec![]));
    let fields = |skeleton: &str| Format::Fields { at_ms: 0, skeleton: skeleton.into() };
    assert!(ok(None, vec![fields("MMMdjm")]) && !ok(None, vec![fields("d 'x'")]));
    for bad in [Format::Date { at_ms: 0, date: None, time: None }, Format::ago(1, Unit::Megabyte), Format::number(f64::NAN)] {
        assert!(!ok(None, vec![bad]));
    }
}

#[test]
fn a_time_zone_has_its_offset_at_each_moment() {
    let zone = intl::TimeZone::new("Europe/Berlin", vec![(100, 60), (200, 120), (300, 60)]);
    assert_eq!([0, 100, 199, 200, 299, 300, 900].map(|at| zone.offset(at)), [60, 60, 60, 120, 120, 60, 60]);
    let ok = |id: Option<&str>| Query::TimeZone { id: id.map(Into::into), since_ms: 0 }.validate().is_ok();
    assert!(ok(None) && ok(Some("America/Argentina/Buenos_Aires")) && ok(Some("Etc/GMT+3")) && !ok(Some("")) && !ok(Some("Europe/Berlin?")));
    let json = serde_json::to_string(&Query::TimeZone { id: None, since_ms: 5 }).unwrap();
    assert_eq!(json, r#"{"time_zone":{"id":null,"since_ms":5}}"#);
}

#[test]
fn spotify_card_and_text_style_wire_names() {
    use discord::DiscordOp;

    fn same<T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug>(value: T, wire: &str) {
        assert_eq!(serde_json::to_string(&value).unwrap(), wire);
        assert_eq!(serde_json::from_str::<T>(wire).unwrap(), value);
    }
    same(DiscordOp::SpotifyPlayer, r#""spotify_player""#);
    same(Action::DiscordOp(DiscordOp::SpotifyPlayer), r#"{"discord_op":"spotify_player"}"#);
    same(Widget::Card { gap: 8 }, r#"{"card":{"gap":8}}"#);
    same(TextStyle::Title, r#""title""#);
    same(TextStyle::Caption, r#""caption""#);

    DiscordOp::SpotifyPlayer.validate().unwrap();
    assert!(!DiscordOp::SpotifyPlayer.requires_confirmation());
}

#[test]
fn unknown_variants_are_refused() {
    use discord::DiscordOp;

    for bad in [r#""spotify_players""#, r#""SpotifyPlayer""#, r#"{"spotify_pause":{}}"#] {
        assert!(serde_json::from_str::<DiscordOp>(bad).is_err(), "{bad}");
    }
    for bad in [r#"{"cards":{"gap":8}}"#, r#"{"Card":{"gap":8}}"#, r#""card""#, r#"{"card":{}}"#, r#"{"card":{"gap":-1}}"#] {
        assert!(serde_json::from_str::<Widget>(bad).is_err(), "{bad}");
    }
    for bad in [r#""subtitle""#, r#""Title""#, r#""CAPTION""#] {
        assert!(serde_json::from_str::<TextStyle>(bad).is_err(), "{bad}");
    }
}

#[test]
fn cards_hold_children_and_other_widgets_do_not() {
    let text = |style| Node::new(0, Widget::Text { value: "Song".into(), style, rgb: None });
    let button = |tag| Node::button(tag, "Play", ButtonStyle::Primary);
    let card = |tag| Node::new(tag, Widget::Card { gap: 8 }).child(text(TextStyle::Title)).child(text(TextStyle::Caption));
    let list = |children: Vec<Node>| Node::new(1, Widget::Stack { horizontal: false, gap: 8, align: Align::Stretch, wrap: false }).children(children);

    card(1).child(button(2)).validate().unwrap();
    card(0).child(card(0)).validate().unwrap();
    let cards = list(vec![card(0).child(button(2)), card(0).child(button(3)), card(0)]);
    cards.validate().unwrap();
    assert_eq!(serde_json::from_str::<Node>(&serde_json::to_string(&cards).unwrap()).unwrap(), cards);
    Resource::View { at: Mount::SettingsPage, root: cards }.validate().unwrap();

    // What's in a card is checked as anything else
    assert!(list(vec![card(2), card(2)]).validate().is_err(), "a tag twice");
    assert!(list(vec![card(0).child(button(2)), card(0).child(button(2))]).validate().is_err(), "a tag twice, in two cards");
    assert!(card(1).child(Node::new(2, Widget::Progress { value: 2.0, label: String::new() })).validate().is_err());

    for widget in [text(TextStyle::Title).widget, Widget::Divider, button(0).widget, Widget::Badge { text: "New".into(), rgb: None }] {
        let parent = Node::new(2, widget);
        parent.validate().unwrap();
        let holding = parent.child(Node::text(3, "in it"));
        assert_eq!(holding.validate(), Err("2 cannot contain children".into()), "{:?}", holding.widget);
        assert!(card(1).child(holding).validate().is_err(), "in a card too");
    }
}

#[test]
fn cards_take_no_style() {
    let card = || Node::new(2, Widget::Card { gap: 8 });
    let styled = || Node::new(2, Widget::Styled { style: Box::default(), widget: Box::new(Widget::Card { gap: 8 }) });
    for refused in [styled(), styled().child(Node::text(3, "Song"))] {
        assert_eq!(refused.validate(), Err("invalid widget 2".into()));
        assert_eq!(Node::column(1).child(refused.clone()).validate(), Err("invalid widget 2".into()), "in a box");
        assert_eq!(Node::new(1, Widget::Card { gap: 8 }).child(refused).validate(), Err("invalid widget 2".into()), "in a card");
    }

    card().child(Node::text(3, "Song")).validate().unwrap();
    let boxed = Node::column(1).child(card().child(Node::text(3, "Song")));
    assert!(boxed.widget.style().is_some());
    boxed.validate().unwrap();
}
