use super::*;
use crate::{__export, push_string, InlineRow, Place, Slot, Vtable, ABI};
use commands::{Argument, Branch, Children, Kind, Parameter, Shape, Subcommand};
use registry::Registry;
use serde_json::json;
use settings::{Control, Field};
use std::{
    mem::{offset_of, size_of},
    sync::Mutex,
};

fn clock() -> Resource {
    Resource::Command(Command {
        name: "time".into(),
        description: "Show the time".into(),
        icon: None,
        shape: Shape::Raw,
    })
}

struct Clock {
    _handle: Option<Handle>,
}
impl Plugin for Clock {
    fn new(evi: Evi) -> Self {
        Self {
            _handle: evi.register(3, clock()).ok(),
        }
    }
    fn fields(&self) -> Vec<Field> {
        vec![
            Field::new(
                "enabled",
                "Enabled",
                Control::Switch {
                    default: true,
                    hold: None,
                },
            ),
            Field::new(
                "formats",
                "Formats",
                Control::MultiSelect {
                    choices: vec![("24h".into(), "24 hours".into())],
                    default: vec![],
                },
            ),
        ]
    }
    fn extension(&self, event: Event) -> Reply {
        match event {
            Event::Run { tag: 3, .. } => Reply::Command(Outcome::Reply("12:00".into())),
            Event::Render { tag: 7, .. } => Reply::Render(Rendered {
                pieces: vec![Piece {
                    text: "Clock".into(),
                    icons: vec![Glyph {
                        image: Image::Svg("<svg/>".into()),
                        argb: None,
                        fallback: None,
                    }],
                    argb: None,
                }],
                tint: None,
            }),
            _ => Reply::Pass,
        }
    }
}

unsafe extern "C" fn has(_: *mut c_void, name: Str) -> bool {
    matches!(
        name.get(),
        "extensions_v1"
            | "fields_v1"
            | "ext.commands"
            | "ext.decorations"
            | "ext.system"
            | "ext.views"
    )
}
unsafe extern "C" fn exchange(ctx: *mut c_void, request: Str, sink: *mut c_void, push: Sink) {
    let Ok(call) = serde_json::from_str::<Call>(request.get()) else {
        return;
    };
    let answer = match call {
        Call::ProbeQuery(Query::Version) | Call::ProbeAction(Action::Copy(_)) => Answer::Ok,
        Call::Read(Query::Version) => Answer::Data(json!("test")),
        Call::Read(Query::KeysHeld) => return,
        Call::Read(Query::LocalOffset(_)) => {
            push(sink, Str::new("\"ok\""));
            Answer::Ok
        }
        Call::Perform {
            action: Action::Copy(_),
            ..
        } => Answer::Error(Error::Refused),
        other => (*ctx.cast::<Mutex<Registry>>())
            .lock()
            .unwrap()
            .apply(other, |cap| has(ctx, Str::new(cap.name()))),
    };
    push(sink, Str::new(&serde_json::to_string(&answer).unwrap()));
}

fn host(reg: &Mutex<Registry>) -> Host {
    // The test table contains only function pointers and a null context.
    let mut h = unsafe { Evi::for_tests().host.read() };
    h.ctx = std::ptr::from_ref(reg).cast_mut().cast();
    h.has = has;
    h.extension = Some(exchange);
    h
}

unsafe fn request(v: &Vtable, json: &str) -> Vec<String> {
    let mut out = Vec::new();
    (v.extension)(
        v.state,
        Str::new(json),
        std::ptr::from_mut(&mut out).cast(),
        push_string,
    );
    out
}
unsafe fn panel(v: &Vtable) -> Vec<String> {
    let mut out = Vec::new();
    (v.ui)(v.state, std::ptr::from_mut(&mut out).cast(), push_string);
    out
}

#[test]
fn command_through_both_tables_and_unload() {
    let reg = Mutex::new(Registry::default());
    let h = host(&reg);
    let v = unsafe { &*__export::<Clock>(&h) };
    assert_eq!(v.abi, ABI);
    assert_eq!(v.size as usize, size_of::<Vtable>());
    let event = reg
        .lock()
        .unwrap()
        .invoke(
            "time",
            Invocation {
                raw: Some(String::new()),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    let response = unsafe { request(v, &serde_json::to_string(&event).unwrap()) };
    assert_eq!(response, [r#"{"command":{"reply":"12:00"}}"#]);
    assert!(unsafe { request(v, r#"{"future_event":34}"#) }.is_empty());
    assert_eq!(
        unsafe { request(v, r#"{"account_changed":1}"#) },
        ["\"pass\""]
    );
    let fields = unsafe { panel(v) };
    assert_eq!(fields.len(), 2);
    let encoded = fields[1].split_once(crate::LABEL_SEP).unwrap();
    assert_eq!(encoded.0, "field_v1");
    let field: Field = serde_json::from_str(encoded.1).unwrap();
    assert!(field.accepts(&json!(["24h"])));
    assert!(!field.accepts(&json!(["other"])));
    assert!(!field.accepts(&json!(["24h", "24h"])));
    unsafe { (v.stop)(v.state) };
    assert_eq!(reg.lock().unwrap().entries().count(), 0);
}

#[test]
fn operation_probes_are_not_permissions() {
    let reg = Mutex::new(Registry::default());
    let h = host(&reg);
    let evi = Evi { host: &h };
    let action = Action::Copy("abc".into());
    assert_eq!(evi.probe_action(&action), Ok(()));
    assert_eq!(evi.perform(1, action), Err(Error::Refused));
    assert_eq!(evi.probe_query(&Query::Version), Ok(()));
    assert_eq!(
        evi.probe_query(&Query::FavoriteGifs),
        Err(Error::Unsupported)
    );
    assert!(reg.lock().unwrap().entries().next().is_none());
}

#[test]
fn older_tables_never_call_the_extension() {
    let reg = Mutex::new(Registry::default());
    for size in [
        offset_of!(Host, replace),
        offset_of!(Host, timer),
        offset_of!(Host, lookup),
        offset_of!(Host, extension),
        size_of::<Host>() - 1,
    ] {
        let mut h = host(&reg);
        h.size = size as u32;
        let v = unsafe { &*__export::<Clock>(&h) };
        assert_eq!(reg.lock().unwrap().entries().count(), 0);
        unsafe { (v.stop)(v.state) };
    }
    let evi = Evi::for_tests();
    assert!(matches!(evi.register(3, clock()), Err(Error::Unsupported)));
    let v = unsafe { &*__export::<Clock>(evi.host) };
    let rows = unsafe { panel(v) };
    assert_eq!(rows.len(), 1);
    assert!(rows[0].starts_with("opt"));
    unsafe { (v.stop)(v.state) };
}

#[test]
fn probing_uses_the_host_without_allocating_or_releasing_a_handle() {
    let reg = Mutex::new(Registry::default());
    let h = host(&reg);
    let evi = Evi { host: &h };
    assert_eq!(evi.probe(&clock()), Ok(()));
    assert_eq!(reg.lock().unwrap().entries().count(), 0);
    let handle = evi.register(1, clock()).unwrap();
    assert_eq!(evi.probe(&clock()), Err(Error::Taken));
    assert_eq!(evi.probe(&Resource::MessageClick), Err(Error::Unsupported));
    drop(handle);
    assert_eq!(evi.probe(&clock()), Ok(()));
    assert_eq!(Evi::for_tests().probe(&clock()), Err(Error::Unsupported));
}

#[test]
fn malformed_replies_and_disabled_services_fail_closed() {
    let reg = Mutex::new(Registry::default());
    let mut h = host(&reg);
    let evi = Evi { host: &h };
    assert_eq!(evi.query::<String>(Query::Version), Ok("test".into()));
    assert_eq!(
        evi.query::<String>(Query::StorageKeys),
        Err(Error::Unsupported)
    );
    assert_eq!(evi.query::<String>(Query::KeysHeld), Err(Error::Protocol));
    assert_eq!(
        evi.query::<String>(Query::LocalOffset(1)),
        Err(Error::Protocol)
    );
    assert_eq!(
        evi.perform(1, Action::Copy("abc".into())),
        Err(Error::Refused)
    );
    h.extension = None;
    assert!(!Evi { host: &h }.supports(Capability::Views));
}

#[test]
fn rich_marks_share_the_width_budget() {
    let reg = Mutex::new(Registry::default());
    let h = host(&reg);
    let evi = Evi { host: &h };
    let v = unsafe { &*__export::<Clock>(&h) };
    let decorator = |slot| Resource::Decorator {
        target: Decorate::Person {
            place: Place::FriendsList,
            slot,
        },
        priority: 0,
    };
    let handle = evi.register(7, decorator(Slot::AfterName)).unwrap();
    handle.invalidate(Some(77)).unwrap();
    handle.update(decorator(Slot::AfterBadges)).unwrap();
    assert!(handle.update(decorator(Slot::BeforeTimestamp)).is_err());
    assert!(handle.update(clock()).is_err());
    let reply = unsafe { request(v, r#"{"render":{"tag":7,"id":77}}"#) };
    let Reply::Render(rendered) = serde_json::from_str(&reply[0]).unwrap() else {
        panic!()
    };
    let mut row = InlineRow::new(Place::FriendsList);
    assert!(row.push_resolved(Slot::AfterName, "existing"));
    assert_eq!(rendered.add_to(&mut row, Slot::AfterBadges, |_, _| None), 0);
    assert_eq!(
        rendered.add_to(&mut row, Slot::AfterBadges, |_, _| Some("svg")),
        1
    );
    for width in 0..=45 {
        let mut room = width as f32;
        let mut icons = vec![];
        for slot in [Slot::AfterName, Slot::AfterBadges] {
            row.insert(slot, &mut room, 16., 4., |x| icons.push(*x));
        }
        assert_eq!(icons, ["existing", "svg"][..width / 20]);
        assert!(room >= 0.);
    }
    drop(handle);
    unsafe { (v.stop)(v.state) };
    assert_eq!(reg.lock().unwrap().entries().count(), 0);
}

#[test]
fn registry_rejects_duplicate_commands_and_stale_handles() {
    let mut reg = Registry::default();
    let create = || Call::Register {
        tag: 1,
        resource: clock(),
    };
    let Answer::Registered(id) = reg.apply_allowed(create()) else {
        panic!()
    };
    assert_eq!(reg.apply_allowed(create()), Answer::Error(Error::Taken));
    assert_eq!(
        reg.apply_allowed(Call::Update {
            id,
            resource: Resource::MessageClick
        }),
        Answer::Error(Error::Refused)
    );
    assert!(reg.invoke("time", Invocation::default(), None).is_err());
    assert_eq!(reg.apply_allowed(Call::Release(id)), Answer::Ok);
    assert_ne!(reg.apply_allowed(create()), Answer::Registered(id));
    assert_eq!(
        reg.apply_allowed(Call::Release(id)),
        Answer::Error(Error::Missing)
    );
}

#[test]
fn filtered_events_reach_only_matching_subscriptions() {
    let mut reg = Registry::default();
    for tag in [1, 2, 3] {
        let resource = Resource::Subscribe {
            event: "MESSAGE_CREATE".into(),
            filter: Filter {
                channel: Some(tag as u64),
                ..Default::default()
            },
        };
        reg.apply_allowed(Call::Register { tag, resource });
    }
    let mut event =
        crate::data::Payload::parse(br#"{"t":"MESSAGE_CREATE","d":{"channel_id":"2"}}"#).unwrap();
    assert_eq!(reg.subscriptions(&event).collect::<Vec<_>>(), [2]);
    event.event = "MESSAGE_UPDATE".into();
    assert_eq!(reg.subscriptions(&event).count(), 0);
}

#[test]
fn nested_commands_require_valid_arguments() {
    let p = Parameter {
        name: "city".into(),
        description: "Choose city".into(),
        kind: Kind::Text {
            min: Some(1),
            max: Some(2),
            autocomplete: true,
        },
        required: true,
        choices: vec![],
    };
    let mut cmd = Command {
        name: "clock".into(),
        description: "World clock".into(),
        icon: None,
        shape: Shape::Branches(vec![Branch {
            name: "zone".into(),
            description: "Time zone".into(),
            children: Children::Group(vec![Subcommand {
                name: "add".into(),
                description: "Add zone".into(),
                options: vec![p.clone()],
            }]),
        }]),
    };
    cmd.validate().unwrap();
    let mut call = Invocation {
        path: vec!["zone".into(), "add".into()],
        ..Default::default()
    };
    assert!(!cmd.accepts(&call));
    for (arg, ok) in [
        (Argument::Boolean(true), false),
        (Argument::Text("東京".into()), true),
        (Argument::Text("Paris".into()), false),
    ] {
        call.arguments.insert("city".into(), arg);
        assert_eq!(cmd.accepts(&call), ok);
    }
    call.path.pop();
    assert!(!cmd.accepts(&call));
    let mut choice = p.clone();
    choice
        .choices
        .push(("A".into(), Argument::Text("a".into())));
    cmd.shape = Shape::Options(vec![choice]);
    assert!(cmd.validate().is_err());
    cmd.shape = Shape::Options(vec![p.clone(), p]);
    assert!(cmd.validate().is_err());
}

#[test]
fn rejected_tree_edits_leave_previous_view_intact() {
    let mut root = Node::new(
        0,
        Widget::Stack {
            horizontal: true,
            gap: 2,
            align: Align::Center,
            wrap: false,
        },
    );
    assert!(root.insert(Node::new(1, Widget::Divider), None));
    let old = root.clone();
    assert!(!root.insert(Node::new(1, Widget::Divider), None));
    assert!(!root.insert(Node::new(2, Widget::Divider), Some(9)));
    assert!(!root.insert(
        Node::new(
            2,
            Widget::Progress {
                value: f32::NAN,
                label: String::new()
            }
        ),
        None
    ));
    assert_eq!(root, old);
    assert!(root.insert(
        Node::new(2, Widget::Icon(crate::Icon::CLOCK.into())),
        Some(1)
    ));
    assert_eq!(root.children[0].tag, 2);
    assert!(root.remove(2).is_some());
    assert_eq!(root, old);
}

#[test]
fn stale_dm_drags_leave_the_channel_in_place() {
    let section = |name: &str, channels| DmSection {
        id: name.into(),
        name: name.into(),
        rgb: None,
        channels,
        collapsed: false,
        recent_first: false,
    };
    let mut list = DmList {
        sections: vec![section("a", vec![1, 2]), section("b", vec![3])],
        collapsible: true,
        collapsed: false,
    };
    let drag = |id, target| DmEvent::MoveChannel {
        id,
        section: Some("b".into()),
        target: Some(target),
        after: true,
    };
    assert!(!list.apply(&drag(1, 4)));
    assert_eq!(list.sections[0].channels, [1, 2]);
    assert!(list.apply(&drag(1, 3)));
    assert_eq!(list.sections[1].channels, [3, 1]);
    assert!(list.apply(&drag(3, 1)));
    assert_eq!(list.sections[1].channels, [1, 3]);
    assert!(list.apply(&DmEvent::MoveSection {
        id: "a".into(),
        target: "b".into(),
        after: true
    }));
    assert_eq!(list.sections[0].id, "b");
    assert!(list.valid());
}

impl Registry {
    fn apply_allowed(&mut self, call: Call) -> Answer {
        self.apply(call, |_| true)
    }
}

#[test]
fn only_autocomplete_parameters_ask_for_suggestions() {
    let mut reg = Registry::default();
    let Resource::Command(mut cmd) = clock() else {
        unreachable!()
    };
    cmd.shape = Shape::Options(vec![Parameter {
        name: "zone".into(),
        description: "Time zone".into(),
        required: true,
        kind: Kind::Text {
            min: None,
            max: None,
            autocomplete: true,
        },
        choices: vec![],
    }]);
    let create = Call::Register {
        tag: 9,
        resource: Resource::Command(cmd),
    };
    assert_eq!(
        reg.apply(create.clone(), |_| false),
        Answer::Error(Error::Refused)
    );
    assert_eq!(reg.entries().count(), 0);
    let Answer::Registered(id) = reg.apply(create, |c| c == Capability::Commands) else {
        panic!()
    };
    assert!(matches!(
        reg.suggest("time", Invocation::default(), "zone", "Lon".into(), None),
        Ok(Event::Suggest { tag: 9, .. })
    ));
    assert!(reg
        .suggest("time", Invocation::default(), "other", String::new(), None)
        .is_err());
    assert_eq!(reg.apply(Call::Release(id), |_| false), Answer::Ok);
}

#[test]
fn render_cache_rejects_late_answers_and_preserves_other_rows() {
    use registry::Render;
    let mut reg = Registry::default();
    let resource = Resource::Decorator {
        target: Decorate::MessageHeader,
        priority: 0,
    };
    let Answer::Registered(id) = reg.apply_allowed(Call::Register { tag: 4, resource }) else {
        panic!()
    };
    for item in [1, 2] {
        let Render::Request(pending) = reg.render(id, item).unwrap() else {
            panic!()
        };
        assert_eq!(pending.event(), Event::Render { tag: 4, id: item });
        assert!(reg.remember(pending, Rendered::default()));
    }
    let Render::Request(stale) = reg.render(id, 3).unwrap() else {
        panic!()
    };
    reg.apply_allowed(Call::Invalidate { id, item: Some(2) });
    assert!(matches!(reg.render(id, 1), Ok(Render::Cached(_))));
    assert!(matches!(reg.render(id, 2), Ok(Render::Request(_))));
    assert!(!reg.remember(stale, Rendered::default()));
    reg.apply_allowed(Call::Invalidate { id, item: None });
    assert!(matches!(reg.render(id, 1), Ok(Render::Request(_))));
    reg.apply_allowed(Call::Release(id));
    assert!(reg.render(id, 1).is_err());
}

#[test]
fn rich_marks_respect_the_same_reserved_names_as_plain_marks() {
    let mut row = InlineRow::<String>::new(Place::MemberList);
    for name in [
        "Staff",
        "NitroBadge",
        "Crown",
        "Boost",
        "Moderator",
        "not a name",
        "Clock",
    ] {
        let image = Image::Named(name.into());
        let allowed = crate::Icon::named(name).is_some();
        assert_eq!(image.valid(), allowed);
        let view = Rendered {
            pieces: vec![Piece {
                icons: vec![Glyph {
                    image,
                    argb: None,
                    fallback: None,
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(
            view.add_to(&mut row, Slot::AfterName, |_, _| Some(name.to_owned())),
            usize::from(allowed)
        );
    }
    let mut room = 100.;
    let mut visible = vec![];
    row.insert(Slot::AfterName, &mut room, 16., 4., |x| {
        visible.push(x.clone())
    });
    assert_eq!(visible, ["Clock"]);
    assert_eq!(room, 80.);
}
