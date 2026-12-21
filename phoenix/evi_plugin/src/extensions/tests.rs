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
    for bad in ["https://", "https://example.com/a b", "data:image/svg+xml,<svg/>"] {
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
    let section = |name: &str, channels| DmSection { id: name.into(), name: name.into(), rgb: None, channels, collapsed: false, recent_first: false };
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
