use super::*;
use crate::plugins::{self, UiItem};
use evi_plugin::{extensions::{commands::Outcome, Input}, Request};

struct UnloadGuard(Vec<&'static str>);
impl UnloadGuard {
    fn new(ids: impl IntoIterator<Item = &'static str>) -> Self { Self(ids.into_iter().collect()) }
}
impl Drop for UnloadGuard {
    fn drop(&mut self) { for id in self.0.drain(..) { plugins::unload(id); } }
}

#[test]
fn list_only_keys_written_by_the_host() {
    assert_eq!(key("41c3a9").as_deref(), Some("Aé"));
    for s in ["", "00.tmp", "ff", "123", "aaBB", "é"] { assert_eq!(key(s), None); }
    assert!(crate::sys::offset_at(u64::MAX).is_none());
    assert!((-840..=840).contains(&crate::sys::offset_at(1_700_000_000_000).unwrap()));
}

#[test]
fn host_and_plugin_must_both_allow_the_site() {
    let _alone = crate::discord::fixture_alone();
    let ctx = HostCtx::new("sample");
    ctx.hosts.set(vec!["sample.invalid".into()]).unwrap();
    let denied = |dest: &str, site: &str| {
        crate::host::fetch_extension(&ctx, 1, Request::get(format!("https://{dest}/")), vec![site.into()])
    };
    assert_eq!(denied("sample.invalid", "other.invalid"), Err(Error::Refused));
    assert_eq!(denied("other.invalid", "other.invalid"), Err(Error::Refused));
}

#[test]
fn header_accepts_only_local_icons() {
    let accepts = |widget| supported(&Resource::View { at: Mount::HeaderActions, root: Node::new(1, widget) });
    assert!(accepts(Widget::Icon(Image::Named("Clock".into()))));
    assert!(!accepts(Widget::Icon(Image::Url("https://example.org/icon.png".into()))));
    assert!(!accepts(Widget::Icon(Image::Svg("x".repeat(8193)))));
    assert!(!accepts(Widget::Divider));
}

#[test]
fn an_icon_in_a_bar_can_have_a_look_of_its_own() {
    let icon = || Node::icon(1, Image::Named("Clock".into()));
    let accepts = |root: Node| [Mount::HeaderActions, Mount::ComposerActions].map(|at| supported(&Resource::View { at, root: root.clone() }));
    assert_eq!(bar_icon(&icon()).unwrap().1, Face::default());
    let green = Paint::from(0xff23_a55a);
    let own = icon().press().tip("Clean up").colour(green.clone()).background(1).hover(Change::fill(2)).radius(16.0).selected(true).badge(Badge::Count(3));
    assert_eq!(accepts(own.clone()), [true; 2]);
    let whole = Face {
        label: Some("Clean up".into()), back: [Some(1.into()), Some(2.into())], ink: [Some(green.clone()), Some(green)],
        radius: Some(16.0), selected: true, disabled: false, badge: Some(Badge::Count(3)),
    };
    assert_eq!(bar_icon(&own).unwrap().1, whole);
    assert_eq!(bar_icon(&icon().badge(Badge::Count(0))).unwrap().1.badge, None);
    assert_eq!(accepts(icon().child(icon())), [false; 2]);
    let in_a_dialog = |root| supported(&Resource::View { at: Mount::Dialog { id: "a".into() }, root });
    assert!(in_a_dialog(icon().tip("x")) && !in_a_dialog(icon().badge(Badge::Dot)) && !in_a_dialog(icon().selected(true)));
}

#[test]
fn an_icon_shows_without_what_it_cant_have_and_says_what_that_is() {
    let icon = || Node::icon(1, Image::Named("Clock".into()));
    let ctx = HostCtx::new("bar-icon-left-out");
    let ask = |call: Call| serde_json::from_str::<Answer>(&exchange(&ctx, &serde_json::to_string(&call).unwrap())).unwrap();
    let green = || Paint::from(0xff23_a55a);
    for (at, place) in [(Mount::HeaderActions, "toolbar"), (Mount::ComposerActions, "message box")] {
        for (odd, named) in [
            (icon().tip("two\nlines"), "tip (one short line)"), (icon().size(40.0, 40.0), "height, rigid, width"),
            (icon().font(12.0, 400, 16.0), "line, size, weight"), (icon().hover(Change::scaled(1.1)), "hover's scale"),
            (icon().radius((1.0, 2.0, 3.0, 4.0)), "radius (one for all corners)"), (icon().down(Change::fill(1)), "down"),
        ] {
            let view = |root| Resource::View { at: at.clone(), root };
            let Answer::Error(Error::Invalid(why)) = ask(Call::Probe(view(odd.clone()))) else { panic!("{odd:?}") };
            assert!(why.starts_with(&format!("an icon in the {place} can't set {named}. It takes tip, ")), "{why}");
            assert!(!ctx.said_icons.lock().unwrap().contains(&why), "asking isn't using it");

            assert_eq!(bar_icon(&odd).unwrap().1, Face::default(), "as Discord's own");
            assert_eq!(bar_icon(&odd.clone().colour(green())).unwrap().1.ink, [Some(green()), Some(green())], "but for what it may have");
            let Answer::Registered(id) = ask(Call::Register { tag: 3, resource: view(odd.clone()) }) else { panic!("{odd:?}") };
            assert!(ctx.said_icons.lock().unwrap().contains(&why));
            assert_eq!(ask(Call::Update { id, resource: view(odd) }), Answer::Ok);
            assert_eq!(ask(Call::Release(id)), Answer::Ok);
        }
        assert_eq!(ask(Call::Probe(Resource::View { at, root: icon().tip("Clean up").colour(green()) })), Answer::Ok);
    }
    assert_eq!(ctx.said_icons.lock().unwrap().len(), 12, "each once");
    let picture = Node::icon(1, Image::Url("https://example.org/icon.png".into())).size(40.0, 40.0);
    assert!(matches!(ask(Call::Register { tag: 3, resource: Resource::View { at: Mount::HeaderActions, root: picture } }), Answer::Error(_)), "there'd be nothing to draw");
}

#[test]
fn an_icon_with_a_look_takes_presses_unless_disabled() {
    let ctx = HostCtx::new("bar-icon-press");
    let image = Image::Named("Clock".into());
    let presses = |disabled| {
        let root = Node::icon(7, image.clone()).tip("Clean up").disabled(disabled);
        let call = Call::Register { tag: 3, resource: Resource::View { at: Mount::HeaderActions, root } };
        let Answer::Registered(key) = serde_json::from_str(&exchange(&ctx, &serde_json::to_string(&call).unwrap())).unwrap() else { panic!() };
        let state = ctx.people.lock().unwrap();
        let icon = HeaderIcon { id: ctx.id.clone(), image: image.clone(), face: Face::default(), scope: state.scope, key };
        icon.view(&Mount::HeaderActions, state.registry.entries())
    };
    assert_eq!((presses(false), presses(true)), (Some((3, 7)), None));
}

#[test]
fn only_a_button_that_changed_draws_phoenix_again() {
    let view = |at: Mount, icon: &str| Resource::View { at, root: Node::new(1, Widget::Icon(Image::Named(icon.into()))) };
    let mut now = crate::plugins::registry::Registry::default();
    for at in [Mount::HeaderActions, Mount::ComposerActions, Mount::AboveComposer, Mount::MemberList, Mount::UserPanel, Mount::ServerList] {
        assert!(redraws_phoenix(&now, &Call::Register { tag: 1, resource: view(at.clone(), "Eye") }));
        let Answer::Registered(id) = now.apply(Call::Register { tag: 1, resource: view(at.clone(), "Eye") }, |_| true) else { panic!("{at:?}") };
        assert!(redraws_phoenix(&now, &Call::Update { id, resource: view(at.clone(), "Star") }), "{at:?}");
        assert!(!redraws_phoenix(&now, &Call::Update { id, resource: view(at, "Eye") }), "the same again");
        assert!(redraws_phoenix(&now, &Call::Release(id)));
    }
    assert!(!redraws_phoenix(&now, &Call::Register { tag: 1, resource: view(Mount::SettingsPage, "Eye") }), "Evi draws that itself");
}

#[test]
fn a_bar_above_the_message_box_is_a_few_plain_buttons() {
    let button = |tag, label: &str| Node::new(tag, Widget::Button { label: label.into(), icon: None, style: ButtonStyle::Secondary, active: false, disabled: false, active_rgb: None });
    let row = |horizontal, children| Node { children, ..Node::new(1, Widget::Stack { horizontal, gap: 8, align: Align::Center, wrap: false }) };
    let accepts = |root: Node| supported(&Resource::View { at: Mount::AboveComposer, root });
    assert!(accepts(button(1, "17:30, short")) && accepts(row(true, vec![])));
    assert!(accepts(Node::new(1, Widget::Icon(Image::Named("Clock".into())))));
    let four = row(true, (2..6).map(|t| button(t, "x")).collect());
    assert_eq!(bar(&four).unwrap().1.iter().map(|b| b.node).collect::<Vec<_>>(), [2, 3, 4, 5]);
    assert!(accepts(four));
    assert!(!accepts(row(true, (2..7).map(|t| button(t, "x")).collect())));
    assert!(!accepts(row(false, vec![button(2, "x")])) && !accepts(Node::text(1, "text")));
    for label in ["", "two\nlines", "bidi\u{202e}", &"x".repeat(41)] { assert!(!accepts(button(1, label)), "{label:?}"); }
}

#[test]
fn a_button_in_the_server_list_is_an_icon_with_a_tooltip() {
    let accepts = |root: Node| supported(&Resource::View { at: Mount::ServerList, root });
    let icon = || Node::icon(1, Image::Named("Check".into())).press().tip("Mark 3 channels as read");
    let nothing = Node::new(1, Widget::Stack { horizontal: true, gap: 0, align: Align::Center, wrap: false });
    assert!(accepts(nothing.clone()) && accepts(Node::row(1)) && accepts(icon()));
    assert_eq!((drawn(&nothing), drawn(&icon())), (0, 1));

    let green = Paint::from(0xff23_a55a);
    let whole = icon().background(0xff01_0203).colour(green.clone()).hover(Change::fill(green.clone()).colour(0xffff_ffff));
    assert_eq!(list_button(&whole).unwrap().2, [0xff01_0203.into(), green.clone(), green, 0xffff_ffff.into()]);
    // Without a look under the mouse it stays as it is
    let [back, ink, back_hovered, ink_hovered] = list_button(&icon()).unwrap().2;
    assert!(back == back_hovered && ink == ink_hovered && back != ink);

    for bad in [
        Node::icon(1, Image::Named("Check".into())).press(),
        Node::icon(1, Image::Named("Check".into())).tip("It does nothing"),
        Node::icon(1, Image::Url("https://example.org/x.png".into())).press().tip("x"),
        icon().tip("two\nlines"),
        icon().tip("x".repeat(101)),
        icon().opacity(0.5),
        icon().hover(Change::new().scale(1.1)),
        Node::new(1, Widget::Icon(Image::Named("Check".into()))),
        Node::text(1, "text"),
    ] {
        assert!(!accepts(bad.clone()), "{bad:?}");
    }
}

#[test]
fn a_line_holds_short_text_local_pictures_and_buttons() {
    let text = |tag, value: &str| Node::text(tag, value);
    let button = |label: &str, icon| {
        Node::new(9, Widget::Button { label: label.into(), icon, style: ButtonStyle::Icon, active: false, disabled: false, active_rgb: None })
    };
    let row = |children| Node { children, ..Node::new(0, Widget::Stack { horizontal: true, gap: 0, align: Align::Center, wrap: false }) };
    let accepts = |root: Node| [Mount::MemberList, Mount::UserPanel].map(|at| supported(&Resource::View { at, root: root.clone() }));
    let clock = || Image::Named("Clock".into());

    for good in [
        text(1, "1,234 members"),
        row(vec![]),
        row(vec![Node::new(1, Widget::Icon(clock())), text(2, "56 online"), button("", Some(clock())), button("Mute", None)]),
    ] {
        assert_eq!(accepts(good.clone()), [true; 2], "{good:?}");
    }
    for bad in [
        text(1, "two\nlines"),
        text(1, &"x".repeat(121)),
        button(" ", None),
        row(vec![Node::new(1, Widget::Icon(Image::Url("https://example.org/x.png".into())))]),
        row(vec![row(vec![text(1, "nested")])]),
        row((0..9).map(|i| text(i, "x")).collect()),
        Node { children: vec![text(1, "down")], ..Node::new(0, Widget::Stack { horizontal: false, gap: 0, align: Align::Start, wrap: false }) },
    ] {
        assert_eq!(accepts(bad.clone()), [false; 2], "{bad:?}");
    }
}

#[test]
fn panels_and_dialogs_show_pictures_from_permitted_sites() {
    let ctx = HostCtx::new("pictures");
    ctx.hosts.set(vec!["img.example.org".into()]).unwrap();
    let ask = |at: Mount, url: &str| -> Answer {
        let root = Node::new(1, Widget::Image { image: Image::Url(url.into()), width: 40, height: 40 });
        serde_json::from_str(&exchange(&ctx, &serde_json::to_string(&Call::Probe(Resource::View { at, root })).unwrap())).unwrap()
    };
    for at in [Mount::SettingsPage, Mount::Dialog { id: "who".into() }] {
        assert_eq!(ask(at.clone(), "https://cdn.discordapp.com/avatars/1/a.png?size=64"), Answer::Ok);
        assert_eq!(ask(at.clone(), "https://img.example.org/a.png"), Answer::Ok);
        assert_eq!(ask(at, "https://example.com/a.png"), Answer::Error(Error::Refused));
    }
    assert_eq!(ask(Mount::HeaderActions, "https://cdn.discordapp.com/icons/1/a.png"), Answer::Error(Error::Unsupported));
}

#[test]
#[ignore = "set EVI_PLUGIN to a DLL with a channel toolbar icon and a panel"]
fn toolbar_through_plugin_dll() {
    let _guard = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
    let dll = std::env::var_os("EVI_PLUGIN").unwrap();
    let id = "toolbar-example";
    let _unload = UnloadGuard::new([id]);
    plugins::load(id, Path::new(&dll)).unwrap();
    let icons = header_icons().unwrap();
    assert_eq!(icons.len(), 1);
    assert_eq!(icons[0].id, id);
    let icon = Glyph { image: icons[0].image.clone(), argb: Some(0xffffffff), fallback: None };
    let mark = plugins::people::Mark::glyph(&icon, id).unwrap();
    assert!(mark.pixels.data().iter().any(|&b| b != 0));
    assert!(plugins::ui(id).iter().any(|item| matches!(item, UiItem::Row { button: Some(_), .. })));
    let anchor = evi_plugin::extensions::HeaderAnchor { window: 0, left: 20, top: 15, right: 60, bottom: 55 };
    assert!(header_pressed(&icons[0], anchor).is_some());
    plugins::unload(id);
    assert!(header_pressed(&icons[0], anchor).is_none());
    assert!(header_icons().unwrap().is_empty());
}

#[test]
fn message_menus_forward_only_target_ids() {
    let line = evi_plugin::ui_line(&["message", "12", "13", "14", "15"]);
    assert_eq!(message_ids(13, &line), json!({ "channel_id": "12", "id": "13", "guild_id": "15" }));
    let bad = evi_plugin::ui_line(&["message", "0", "13", "14", "unknown"]);
    assert_eq!(message_ids(13, &bad), json!({ "id": "13" }));
}

#[test]
fn resource_probes_do_not_mount_or_override_the_viewer() {
    // (tests that put those hooks in hold this)
    let _alone = crate::discord::fixture_alone();
    let ctx = HostCtx::new("test");
    let mut state = ctx.people.lock().unwrap();
    if !crate::native_ui::viewer::available() {
        let zoom = Resource::ViewerZoom(ViewerZoom::default());
        assert_eq!(state.apply(Call::Probe(zoom.clone())), Answer::Error(Error::Unsupported));
        assert_eq!(state.apply(Call::Register { tag: 1, resource: zoom }), Answer::Error(Error::Unsupported));
    }
    if !crate::native_ui::fonts::available() {
        let fonts = Resource::Look(evi_plugin::extensions::Look::PhoenixFonts { main: "Segoe UI".into(), mono: "Consolas".into() });
        assert_eq!(state.apply(Call::Probe(fonts)), Answer::Error(Error::Unsupported));
    }
    let unsupported = Resource::View { at: Mount::HeaderActions, root: Node::text(0, "probe") };
    assert_eq!(state.apply(Call::Probe(unsupported)), Answer::Error(Error::Unsupported));
    assert_eq!(state.registry.entries().count(), 0);
}

#[test]
fn exchange_rejects_non_release_when_unloading() {
    let _alone = crate::discord::fixture_alone();
    let ctx = HostCtx::new("unloading");
    let ask = |call: Call| -> Answer { serde_json::from_str(&exchange(&ctx, &serde_json::to_string(&call).unwrap())).unwrap() };
    let Answer::Registered(id) = ask(Call::Register { tag: 1, resource: Resource::VoiceJoin }) else { panic!() };
    ctx.stop_calls();
    assert_eq!(ask(Call::ProbeAction(Action::RecordShortcut)), Answer::Error(Error::Refused));
    assert_eq!(ask(Call::Register { tag: 2, resource: Resource::MessageClick }), Answer::Error(Error::Refused));
    assert_eq!(ask(Call::Release(id)), Answer::Ok);
}

#[test]
fn panel_items_are_scoped_and_hidden_during_account_switch() {
    let _alone = crate::discord::fixture_alone();
    let ctx = HostCtx::new("panel-scope");
    let expected_scope = {
        let mut s = ctx.people.lock().unwrap();
        s.current_user = crate::discord::confirmed();
        s.revision = crate::discord::revision();
        s.apply(Call::Register { tag: 1, resource: Resource::View { at: Mount::SettingsPage, root: Node::text(7, "hello") } });
        s.scope.0
    };
    assert!(panel::items(&ctx).iter().any(|i| matches!(i, UiItem::Widget { scope, node: 7, .. } if *scope == expected_scope)));
    ctx.people.lock().unwrap().changing_account = true;
    assert!(panel::items(&ctx).is_empty());
}

#[test]
fn voice_join_is_scoped_and_deduplicated() {
    let _alone = crate::discord::fixture_alone();
    let ctx = HostCtx::new("voice");
    let event = |user, channel: Option<u64>| {
        Payload::parse(&serde_json::to_vec(&json!({ "t": "VOICE_STATE_UPDATE", "d": { "user_id": user, "channel_id": channel } })).unwrap()).unwrap()
    };
    let mut s = ctx.people.lock().unwrap();
    let Answer::Registered(key) = s.apply(Call::Register { tag: 9, resource: Resource::VoiceJoin }) else { panic!() };
    assert!(voice_join(&mut s, &event(1, Some(3))).is_none());
    s.current_user = Some(1);
    assert!(voice_join(&mut s, &event(2, Some(3))).is_none());
    assert_eq!(voice_join(&mut s, &event(1, Some(3))), Some((3, vec![9])));
    assert!(voice_join(&mut s, &event(1, Some(3))).is_none());
    assert!(voice_join(&mut s, &event(1, None)).is_none());
    assert_eq!(voice_join(&mut s, &event(1, Some(3))), Some((3, vec![9])));
    s.apply(Call::Release(key));
    assert!(s.voice_channel.is_none());
}

#[test]
fn a_design_of_its_own_goes_where_windows_do() {
    use evi_plugin::extensions::ui::Corner;
    let ctx = HostCtx::new("designs");
    let ask = |call: Call| -> Answer { serde_json::from_str(&exchange(&ctx, &serde_json::to_string(&call).unwrap())).unwrap() };
    let probe = |at: Mount, root: Node| ask(Call::Probe(Resource::View { at, root }));
    let (dialog, popout) = (|| Mount::Dialog { id: "a".into() }, || Mount::Popout { id: "a".into() });
    let own = || Node::column(1).child(Node::row(2).press().tip("Go")).child(Node::check(3, "", true)).child(Node::button(4, "Done", ButtonStyle::Primary));
    let no = Answer::Error(Error::Unsupported);
    for at in [dialog(), popout(), Mount::SettingsPage, Mount::Card { id: "a".into(), corner: Corner::TopLeft, ms: 5000 }] {
        assert_eq!(probe(at.clone(), own()), Answer::Ok, "{at:?}");
    }
    assert_eq!(probe(dialog(), Node::column(1).child(Node::field(2, "", "")).child(Node::date(3, "", None, None, None))), Answer::Ok);
    assert_eq!(probe(popout(), Node::text(1, "no design")), no);
    assert_eq!(probe(Mount::HeaderActions, own()), no);
    assert_eq!(probe(dialog(), Node::column(1).child(Node::button(2, "", ButtonStyle::Primary))), no, "what dialogs don't draw isn't drawn in a design either");

    let long = Node::column(1).children((0..4000).map(|_| Node::text(0, "a".repeat(200)).pad(4.0)));
    assert!(serde_json::to_string(&long).unwrap().len() > 1 << 20);
    assert_eq!(probe(dialog(), long), Answer::Ok);
    assert!(parse_call(&serde_json::to_string(&Call::Perform { tag: 0, action: Action::Copy("a".repeat(MAX_EXCHANGE_BYTES)) }).unwrap()).is_none(), "only views and files are that long");
}

#[test]
fn a_command_asks_for_a_window_but_says_no_yes() {
    let ctx = HostCtx::new("asked");
    assert!(!ctx.just_asked());
    ctx.ran_command();
    assert!(ctx.just_asked() && !ctx.take_press());
    ctx.pressed();
    assert!(ctx.just_asked() && ctx.take_press());
}

#[test]
fn action_and_query_probes_never_queue_work() {
    let _alone = crate::discord::fixture_alone();
    use evi_plugin::extensions::Voice;
    let ctx = HostCtx::new("probe");
    let ask = |call: Call| -> Answer { serde_json::from_str(&exchange(&ctx, &serde_json::to_string(&call).unwrap())).unwrap() };
    for action in [
        Action::Copy("no write".into()), Action::RecordShortcut,
        Action::ImportSound("plugin-alert".into()),
    ] {
        assert_eq!(ask(Call::ProbeAction(action)), Answer::Ok);
    }
    for action in [Action::Voice(Voice::ToggleMute), Action::Voice(Voice::Leave), Action::OpenSharePicker, Action::InsertComposer("x".into())] {
        assert_eq!(ask(Call::ProbeAction(action.clone())), Answer::Error(Error::Unsupported));
        assert_eq!(ask(Call::Perform { tag: 1, action }), Answer::Error(Error::Unsupported));
    }
    assert_eq!(ask(Call::ProbeQuery(Query::KeysHeld)), Answer::Ok);
    assert_eq!(ask(Call::ProbeQuery(Query::FavoriteGifs)), Answer::Error(Error::Unsupported));
    assert_eq!(ask(Call::ProbeAction(Action::ImportSound("discord".into()))), Answer::Error(Error::Unsupported));
    assert_eq!(read(&ctx, Query::SoundNames), Ok(json!(["plugin-alert"])));
    assert!(ctx.review.lock().unwrap().is_none() && ctx.viewer.lock().unwrap().is_none());
    assert!(ctx.choices.lock().unwrap().is_none() && ctx.hotkeys.lock().unwrap().active.is_none());
}

#[test]
fn unknown_services_dont_claim_success() {
    let _alone = crate::discord::fixture_alone();
    let ctx = HostCtx::new("sample");
    assert_eq!(read(&ctx, Query::FavoriteGifs), Err(Error::Unsupported));
    assert_eq!(perform(&ctx, 2, Action::OpenSharePicker), Err(Error::Unsupported));
    assert_eq!(exchange(&ctx, "{"), serde_json::to_string(&Answer::Error(Error::Protocol)).unwrap());
    assert_eq!(exchange(&ctx, &" ".repeat(65537)), exchange(&ctx, "{"));
}

#[test]
#[ignore = "set EVI_PLUGIN to the counter example DLL"]
fn counter_through_sample_dll() {
    let _guard = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
    let dll = std::env::var_os("EVI_PLUGIN").unwrap();
    let id = "counter-example";
    let _unload = UnloadGuard::new([id]);
    plugins::load(id, Path::new(&dll)).unwrap();
    plugins::sync_preview(id, r#"{"limit":1}"#);
    let items = plugins::ui(id);
    assert_eq!(items.iter().filter(|i| matches!(i, UiItem::Field(_))).count(), 3);
    let selected = local_commands().unwrap().into_iter().find(|i| i.plugin == id).unwrap();
    let cmd = &selected.command;
    assert!(valid_arguments(cmd, "Count: ") && run_local(&selected, "Count: ", "42", 1).is_err());
    let count = || run(id, cmd, "Count: ").unwrap();
    let post = |channel: u64| {
        let mut msg = serde_json::to_vec(&json!({ "t": "MESSAGE_CREATE", "op": 0, "d": { "channel_id": channel.to_string(), "id": "52" } })).unwrap();
        assert!(plugins::gateway(&mut msg).is_none());
    };
    post(43);
    assert_eq!(count(), Outcome::Reply("Count: 0".into()));
    post(42);
    post(42);
    assert_eq!(count(), Outcome::Reply("Count: 1".into()));
    plugins::sync_preview(id, r#"{"limit":10}"#);
    assert_eq!(count(), Outcome::Reply("Count: 2".into()));
    let icons = header_icons().unwrap();
    let anchor = evi_plugin::extensions::HeaderAnchor { window: 7, left: 20, top: 15, right: 60, bottom: 55 };
    assert_eq!(header_pressed(&icons[0], anchor), Some(Reply::Handled));
    assert_eq!(count(), Outcome::Reply("Count: 0".into()));
    post(42);
    post(42);
    let reset = || gestures::queue(7, gestures::Gesture::Chord(0x78, true, false, true));
    assert!(reset());
    gestures::dispatch(None);
    assert_eq!(count(), Outcome::Reply("Count: 2".into()));
    assert!(reset());
    gestures::dispatch(Some(7));
    assert_eq!(count(), Outcome::Reply("Count: 0".into()));
    post(42);
    post(42);
    let channel = |s: &str| evi_plugin::ui_line(&["channel", s]);
    assert!(plugins::menu_items(&channel("43")).is_empty());
    let menu = plugins::menu_items(&channel("42"));
    assert_eq!(menu.len(), 1);
    plugins::menu_pressed(id, &menu[0].1.id, &channel("42"));
    assert_eq!(count(), Outcome::Reply("Count: 0".into()));
    post(42);
    let (scope, key, node) = items.iter().find_map(|i| match i {
        UiItem::Widget { scope, key, node, .. } => Some((*scope, *key, *node)),
        _ => None,
    }).unwrap();
    window_input(id, scope, key, node, Input::Press, true);
    assert_eq!(count(), Outcome::Reply("Count: 0".into()));
    assert!(reset());
    plugins::unload(id);
    assert!(!reset());
    gestures::dispatch(Some(7));
    assert!(run(id, cmd, "").is_err() && plugins::menu_items(&channel("42")).is_empty() && local_commands().unwrap().is_empty());
    plugins::load(id, Path::new(&dll)).unwrap();
    assert!(!local_commands().unwrap().contains(&selected) && panel::invoke(id, cmd, "Count: ", None, Some(&selected)).is_err());
    plugins::unload(id);
}

#[test]
fn save_keeps_other_plugins_and_never_replaces_a_broken_file() {
    let dir = std::env::temp_dir().join(format!("evi-settings-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    let changes = vec![("counter".to_string(), "limit".to_string(), json!(5))];
    let save = || crate::data::save_plugin_changes(&path, &changes);
    let old = json!({ "theme": "new", "plugins": { "logger": { "enabled": false }, "counter": { "enabled": true, "settings": { "notes": "test" } } } });
    std::fs::write(&path, old.to_string()).unwrap();
    let mut expected = old;
    expected["plugins"]["counter"]["settings"]["limit"] = json!(5);
    assert_eq!(save().unwrap(), expected);
    assert_eq!(serde_json::from_slice::<Value>(&std::fs::read(&path).unwrap()).unwrap(), expected);
    for bad in ["{", "null", r#"{"plugins":[]}"#, r#"{"plugins":{"counter":{"settings":"no"}}}"#] {
        std::fs::write(&path, bad).unwrap();
        assert!(save().is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), bad);
    }
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[test]
#[ignore = "set EVI_PLUGIN to people.dll with row.dll alongside it"]
fn rows_between_sample_dlls() {
    use evi_plugin::Place;
    let _guard = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
    let dll = std::path::PathBuf::from(std::env::var_os("EVI_PLUGIN").unwrap());
    let (id, provider) = ("row-inspector", "devices");
    let _unload = UnloadGuard::new([provider, id]);
    plugins::load(provider, &dll).unwrap();
    plugins::people::sample_presence();
    crate::discord::fixture_accounts();
    plugins::load(id, &dll.with_file_name("row.dll")).unwrap();
    let cmd = local_commands().unwrap().into_iter().find(|i| i.plugin == id).unwrap().command;
    let inspect = |args: &str| match run(id, &cmd, args).unwrap() { Outcome::Reply(s) => s, _ => panic!() };
    assert_eq!(inspect("width=44 user=42 place=\"friends\""), "AfterName: Desktop, AfterName: Mobile");
    for place in Place::ALL {
        let slot = match place { Place::ChatHeader => "BeforeTimestamp", Place::Profile | Place::ProfilePopout => "ProfileBadges", _ => "AfterName" };
        let row = |width| inspect(&format!("place={} user=42 width={width}", place.name()));
        assert_eq!(row(44), format!("{slot}: Desktop, {slot}: Mobile"));
        assert_eq!(row(43), format!("{slot}: Desktop"));
        assert_eq!(row(21), "No icons");
    }
    assert_eq!(inspect("place=friends user=43 width=44"), "No icons");
    let presence = |data: Value| {
        let mut msg = serde_json::to_vec(&json!({ "t": "PRESENCE_UPDATE", "d": data })).unwrap();
        assert!(plugins::gateway(&mut msg).is_none());
        inspect("place=friends user=43 width=44")
    };
    assert!(plugins::ui(id).iter().any(|i| matches!(i, UiItem::Widget { widget: Widget::Person(p), .. } if p.user == 43 && p.place == Place::FriendsList)));
    let user = json!({ "id": "43" });
    let web = json!({ "user": user, "client_status": { "web": "dnd" } });
    assert_eq!(presence(web.clone()), "AfterName: Web");
    assert_eq!(presence(json!({ "user": user, "status": "idle" })), "AfterName: Web");
    assert_eq!(presence(json!({ "user": user, "status": "offline" })), "No icons");
    assert_eq!(presence(web), "AfterName: Web");
    assert_eq!(presence(json!({ "user": user, "client_status": {} })), "No icons");
    assert!(inspect("place=friends user=42 width=44").contains("Desktop"));
    let batch = |event: &str, data: Value| {
        let mut msg = serde_json::to_vec(&json!({ "t": event, "d": data })).unwrap();
        assert!(plugins::gateway(&mut msg).is_none());
        inspect("place=members user=43 width=44")
    };
    let member = json!({ "user": user, "presence": { "client_status": { "mobile": "idle" } } });
    assert_eq!(batch("GUILD_MEMBER_LIST_UPDATE", json!({ "ops": [{ "op": "SYNC", "items": [{ "group": {} }, { "member": member }] }] })), "AfterName: Mobile");
    assert_eq!(batch("GUILD_MEMBER_LIST_UPDATE", json!({ "ops": [{ "op": "DELETE", "index": 1 }] })), "AfterName: Mobile");
    let changed = json!({ "user_id": "43", "presence": { "client_status": { "desktop": "online" } } });
    assert_eq!(batch("GUILD_MEMBER_LIST_UPDATE", json!({ "ops": [{ "op": "UPDATE", "item": { "member": changed } }] })), "AfterName: Desktop");
    assert_eq!(batch("GUILD_MEMBER_UPDATE", json!({ "user": user, "presence": { "user_id": "42", "status": "offline" } })), "AfterName: Desktop");
    assert_eq!(batch("GUILD_MEMBERS_CHUNK", json!({ "members": [member] })), "AfterName: Mobile");
    assert_eq!(batch("PRESENCES_REPLACE", json!([{ "user": user, "status": "offline" }])), "No icons");
    assert!(inspect("place=friends user=42 width=44").contains("Desktop"));
    crate::pages::fixture_panel(Some("second"), Some(("14", false)));
    assert_eq!(inspect("place=friends user=42 width=44"), "No icons");
    plugins::people::sample_presence();
    assert!(inspect("place=friends user=42 width=44").contains("Desktop"));
    plugins::unload(provider);
    assert_eq!(inspect("place=friends user=42 width=44"), "No icons");
}

#[test]
fn stage2c_features_probes_and_exchange_limits() {
    let _alone = crate::discord::fixture_alone();
    use evi_plugin::extensions::{discord::DiscordOp, history::*, stores::*};
    use std::num::NonZeroU64;

    // Feature flags distinguish live surfaces from still-stubbed discord_ops.
    for name in ["dialogs", "stores", "ext.stores", "history", "ext.history", "inter_plugin", "sounds"] {
        assert!(crate::host::has(name), "expected host::has({name:?}) == true");
    }
    for stubbed in ["discord_ops", "ext.discord_ops"] {
        assert!(!crate::host::has(stubbed), "expected host::has({stubbed:?}) == false");
    }

    let ctx = HostCtx::new("stage2c-test");
    let ask = |call: Call| -> Answer {
        serde_json::from_str(&exchange(&ctx, &serde_json::to_string(&call).unwrap())).unwrap()
    };
    let nz = |v| NonZeroU64::new(v).unwrap();

    // New probes: supported queries & actions succeed, stubbed ones return Unsupported.
    assert_eq!(ask(Call::ProbeQuery(Query::PluginEnabled("other".into()))), Answer::Ok);
    assert_eq!(ask(Call::ProbeQuery(Query::Entity(EntityLookup::new(EntityKind::User, nz(1))))), Answer::Ok);
    assert_eq!(
        ask(Call::ProbeQuery(Query::Entities(BatchEntityLookup {
            items: vec![EntityLookup::new(EntityKind::Guild, nz(2))],
        }))),
        Answer::Ok
    );
    assert_eq!(ask(Call::ProbeQuery(Query::StoreSnapshot(StoreKind::Guilds))), Answer::Ok);
    assert_eq!(
        ask(Call::ProbeQuery(Query::History(HistoryRequest::latest(nz(10), 20).policy(FetchPolicy::CacheOnly)))),
        Answer::Ok
    );
    assert_eq!(
        ask(Call::ProbeQuery(Query::HistorySearch(SearchQuery::new(SearchScope::AllLocal, 20)))),
        Answer::Ok
    );
    assert_eq!(
        ask(Call::ProbeAction(Action::SaveFile {
            default_name: "export".into(),
            extension: "json".into(),
            content: "{}".into(),
            reveal: false,
        })),
        Answer::Ok
    );
    assert_eq!(
        ask(Call::ProbeAction(Action::SaveFile {
            default_name: "bad".into(),
            extension: "exe".into(),
            content: "x".into(),
            reveal: false,
        })),
        Answer::Error(Error::Unsupported)
    );
    assert_eq!(ask(Call::ProbeAction(Action::HistoryFetch(HistoryRequest::latest(nz(10), 20)))), Answer::Ok);
    assert_eq!(ask(Call::ProbeAction(Action::HistorySearch(SearchQuery::new(SearchScope::AllLocal, 20)))), Answer::Ok);
    assert_eq!(ask(Call::ProbeAction(Action::HistoryCancel { tag: 1 })), Answer::Ok);
    let open = Action::Navigate(evi_plugin::links::Destination { guild: None, channel: nz(10), message: None });
    assert_eq!(ask(Call::ProbeAction(open.clone())), Answer::Ok);
    assert_eq!(ask(Call::Perform { tag: 1, action: open }), Answer::Error(Error::Refused), "it takes your click");
    assert_eq!(ask(Call::ProbeAction(Action::DiscordOp(DiscordOp::ClearCustomStatus))), Answer::Ok);

    // PluginEnabled reads live loaded state and validates IDs.
    assert_eq!(ask(Call::Read(Query::PluginEnabled("not-loaded".into()))), Answer::Data(json!(false)));
    assert!(matches!(ask(Call::Read(Query::PluginEnabled("../bad".into()))), Answer::Error(Error::Invalid(_))));

    // StoreSubscribe & Mount::Dialog registration, update, and release.
    let Answer::Registered(sub_id) = ask(Call::Register {
        tag: 7,
        resource: Resource::StoreSubscribe { store: StoreDomain::Presences, filter: StoreFilter::default() },
    }) else {
        panic!("StoreSubscribe should register");
    };
    assert_eq!(ask(Call::Release(sub_id)), Answer::Ok);

    let _dlg_lock = crate::ui::dialogs::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    crate::ui::dialogs::clear_all();
    let Answer::Registered(dlg_id) = ask(Call::Register {
        tag: 8,
        resource: Resource::View { at: Mount::Dialog { id: "demo".into() }, root: Node::text(1, "v1") },
    }) else {
        panic!("Mount::Dialog should register");
    };
    let scope = ctx.people.lock().unwrap().scope.0;
    crate::ui::dialogs::open_mount(&ctx.id, "demo", "Demo".into(), scope, dlg_id, Node::text(1, "v1")).unwrap();
    assert_eq!(
        ask(Call::Update {
            id: dlg_id,
            resource: Resource::View { at: Mount::Dialog { id: "demo".into() }, root: Node::text(1, "v2") },
        }),
        Answer::Ok
    );
    assert!(matches!(
        crate::ui::dialogs::active().unwrap().kind,
        crate::ui::dialogs::DialogKind::Node { ref root, .. } if *root == Node::text(1, "v2")
    ));
    assert_eq!(ask(Call::Release(dlg_id)), Answer::Ok);
    assert!(!crate::ui::dialogs::is_open());

    // Exchange size cap: >64 KiB SaveFile parses cleanly (rejected later by foreground/account check, NOT Protocol),
    // while >64 KiB non-SaveFile is rejected at parse time with Error::Protocol.
    let big_save = serde_json::to_string(&Call::Perform {
        tag: 9,
        action: Action::SaveFile {
            default_name: "big".into(),
            extension: "txt".into(),
            content: "a".repeat(80 * 1024),
            reveal: false,
        },
    })
    .unwrap();
    assert!(big_save.len() > 64 * 1024);
    let save_ans: Answer = serde_json::from_str(&exchange(&ctx, &big_save)).unwrap();
    assert_ne!(save_ans, Answer::Error(Error::Protocol));

    let big_copy = serde_json::to_string(&Call::Perform {
        tag: 10,
        action: Action::Copy("b".repeat(80 * 1024)),
    })
    .unwrap();
    assert!(big_copy.len() > 64 * 1024);
    let copy_ans: Answer = serde_json::from_str(&exchange(&ctx, &big_copy)).unwrap();
    assert_eq!(copy_ans, Answer::Error(Error::Protocol));
}

#[test]
fn wave3_composer_actions_and_mark_read_probes() {
    let _alone = crate::discord::fixture_alone();
    use evi_plugin::extensions::discord::{CustomStatusInput, DiscordOp};
    use std::num::NonZeroU64;

    // ComposerActions accepts only local named/SVG icons, matching HeaderActions.
    let accepts = |at, widget| supported(&Resource::View { at, root: Node::new(1, widget) });
    assert!(accepts(Mount::ComposerActions, Widget::Icon(Image::Named("Clock".into()))));
    assert!(accepts(Mount::ComposerActions, Widget::Icon(Image::Svg("<svg/>".into()))));
    assert!(!accepts(Mount::ComposerActions, Widget::Icon(Image::Url("https://example.org/x.png".into()))));
    assert!(!accepts(Mount::ComposerActions, Widget::Icon(Image::Svg("x".repeat(8193)))));
    assert!(!accepts(Mount::ComposerActions, Widget::Divider));
    // Unverified leyline mounts remain cleanly unsupported.
    assert!(!accepts(Mount::MessageActions, Widget::Icon(Image::Named("Clock".into()))));
    assert!(!accepts(Mount::ChatBanner, Widget::Text { value: "hi".into(), style: TextStyle::Body, rgb: None }));

    let ctx = HostCtx::new("wave3-test");
    let ask = |call: Call| -> Answer {
        serde_json::from_str(&exchange(&ctx, &serde_json::to_string(&call).unwrap())).unwrap()
    };
    let nz = |v| NonZeroU64::new(v).unwrap();

    // Mount::ComposerActions registers, updates, and releases cleanly.
    assert_eq!(
        ask(Call::Probe(Resource::View {
            at: Mount::ComposerActions,
            root: Node::new(3, Widget::Icon(Image::Named("Clock".into()))),
        })),
        Answer::Ok
    );
    let Answer::Registered(key) = ask(Call::Register {
        tag: 11,
        resource: Resource::View {
            at: Mount::ComposerActions,
            root: Node::new(3, Widget::Icon(Image::Named("Clock".into()))),
        },
    }) else {
        panic!("Mount::ComposerActions should register");
    };
    assert_eq!(ask(Call::Release(key)), Answer::Ok);

    // DiscordOp::MarkRead and custom statuses probe Ok (in test/native mode) while other variants stay Unsupported.
    assert_eq!(
        ask(Call::ProbeAction(Action::DiscordOp(DiscordOp::MarkRead { channel: nz(10), message: None }))),
        Answer::Ok
    );
    assert_eq!(
        ask(Call::ProbeAction(Action::DiscordOp(DiscordOp::MarkRead { channel: nz(10), message: Some(nz(99)) }))),
        Answer::Ok
    );
    assert_eq!(
        ask(Call::ProbeAction(Action::DiscordOp(DiscordOp::ClearCustomStatus))),
        Answer::Ok
    );
    assert_eq!(
        ask(Call::ProbeAction(Action::DiscordOp(DiscordOp::SetCustomStatus(CustomStatusInput {
            text: Some("busy".into()),
            ..Default::default()
        })))),
        Answer::Ok
    );
    assert_eq!(
        ask(Call::ProbeAction(Action::DiscordOp(DiscordOp::SendMessage {
            channel: nz(10),
            content: "hello".into(),
            reply_to: None,
            mention_replied_user: None,
        }))),
        Answer::Ok
    );
}

#[test]
fn wave4_identify_properties_and_quest_ops_probes() {
    let _alone = crate::discord::fixture_alone();
    use evi_plugin::extensions::discord::DiscordOp;
    use std::num::NonZeroU64;

    let ctx = HostCtx::new("wave4-test");
    let ask = |call: Call| -> Answer {
        serde_json::from_str(&exchange(&ctx, &serde_json::to_string(&call).unwrap())).unwrap()
    };
    let nz = |v| NonZeroU64::new(v).unwrap();

    let props = Resource::IdentifyProperties {
        browser: Some("Discord iOS".into()),
        os: None,
        device: None,
    };
    assert!(supported(&props));
    assert_eq!(ask(Call::Probe(props.clone())), Answer::Ok);
    let Answer::Registered(key) = ask(Call::Register { tag: 21, resource: props }) else {
        panic!("Resource::IdentifyProperties should register");
    };
    assert_eq!(
        ask(Call::Update {
            id: key,
            resource: Resource::IdentifyProperties {
                browser: Some("Discord VR".into()),
                os: None,
                device: None,
            },
        }),
        Answer::Ok
    );
    assert_eq!(
        ask(Call::Probe(Resource::IdentifyProperties { browser: None, os: None, device: None })),
        Answer::Error(Error::Invalid("identify properties require at least one field".into()))
    );
    assert_eq!(ask(Call::Release(key)), Answer::Ok);

    // All five native quest ops probe Ok cleanly.
    assert_eq!(ask(Call::ProbeAction(Action::DiscordOp(DiscordOp::RefreshQuests))), Answer::Ok);
    assert_eq!(
        ask(Call::ProbeAction(Action::DiscordOp(DiscordOp::QuestVideoProgress {
            quest_id: nz(77),
            timestamp_secs: 30.0,
        }))),
        Answer::Ok
    );
    assert_eq!(
        ask(Call::ProbeAction(Action::DiscordOp(DiscordOp::QuestHeartbeat {
            quest_id: nz(77),
            application_id: Some(nz(88)),
            stream_key: None,
            terminal: false,
            executable_path: None,
        }))),
        Answer::Ok
    );
    assert!(matches!(
        ask(Call::ProbeAction(Action::DiscordOp(DiscordOp::QuestVideoProgress {
            quest_id: nz(77),
            timestamp_secs: -1.0,
        }))),
        Answer::Error(Error::Invalid(_))
    ));
    assert_eq!(
        ask(Call::ProbeAction(Action::DiscordOp(DiscordOp::EnrollQuest {
            quest_id: nz(77),
            location: Some(11),
        }))),
        Answer::Ok
    );
    assert_eq!(
        ask(Call::ProbeAction(Action::DiscordOp(DiscordOp::ClaimQuestReward {
            quest_id: nz(77),
            platform: Some(0),
            location: Some(11),
        }))),
        Answer::Ok
    );
}

#[cfg(windows)]
#[test]
fn formats_and_the_region_are_answered() {
    use evi_plugin::extensions::intl::{Format, Unit};
    let ctx = HostCtx::new("formats");
    let ask = |call: Call| -> Answer { serde_json::from_str(&exchange(&ctx, &serde_json::to_string(&call).unwrap())).unwrap() };
    let format = |language: Option<&str>| Query::Format { language: language.map(Into::into), formats: vec![Format::ago(-1, Unit::Day)] };
    for query in [Query::Region, format(None), format(Some("de"))] {
        assert_eq!(ask(Call::ProbeQuery(query)), Answer::Ok);
    }
    assert_eq!(ask(Call::Read(format(Some("de")))), Answer::Data(json!(["gestern"])));
    let sort = |language: &str, texts: usize| Query::SortKeys { language: Some(language.into()), texts: vec!["a".into(); texts] };
    assert_eq!(ask(Call::ProbeQuery(sort("de", 1))), Answer::Ok);
    assert!(matches!(ask(Call::Read(sort("de", 2))), Answer::Data(keys) if keys[0] == keys[1] && keys[0].is_string()));
    assert!(matches!(ask(Call::Read(sort("de", 257))), Answer::Error(Error::Invalid(_))) && matches!(ask(Call::Read(sort("../de", 1))), Answer::Error(Error::Invalid(_))));
    for call in [Call::ProbeQuery, Call::Read] {
        assert!(matches!(ask(call(format(Some("../de")))), Answer::Error(Error::Invalid(_))));
    }
    let region = crate::sys::region().unwrap();
    assert!(region.len() >= 2 && region.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)), "{region}");
    assert_eq!(ask(Call::Read(Query::Region)), Answer::Data(json!(region)));
}

#[test]
fn only_store_calls_keep_the_store() {
    use evi_plugin::extensions::stores::*;
    assert!(!uses_stores(&Call::Read(Query::Version)));
    assert!(!uses_stores(&Call::Read(Query::OnlineFriends)));
    assert!(!uses_stores(&Call::Probe(Resource::VoiceJoin)));
    assert!(uses_stores(&Call::Read(Query::StoreSnapshot(StoreKind::Guilds))));
    let unread = [
        Call::Read(Query::StoreSnapshot(StoreKind::Unread)),
        Call::Register { tag: 1, resource: Resource::StoreSubscribe { store: StoreDomain::Unread, filter: StoreFilter::default() } },
    ];
    assert!(unread.iter().all(|c| uses_unread(c) && !uses_stores(c)), "Evi counts that itself");
    assert!(uses_stores(&Call::Register {
        tag: 1,
        resource: Resource::StoreSubscribe { store: StoreDomain::Presences, filter: StoreFilter::default() },
    }));
}

/// Its data is written by Evi's timer, not while a row or an event waits, and once more when it stops
#[test]
#[ignore = "set EVI_PLUGIN to Last Seen's DLL"]
fn last_seen_saves_through_its_dll() {
    let _guard = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
    let before = std::env::var_os(crate::sys::EVI_DIR_VAR);
    let tmp = std::env::temp_dir().join(format!("evi-last-seen-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::env::set_var(crate::sys::EVI_DIR_VAR, &tmp);
    let dll = std::env::var_os("EVI_PLUGIN").unwrap();
    let id = "last-seen";
    let _unload = UnloadGuard::new([id]);
    plugins::load(id, Path::new(&dll)).unwrap();
    let typing = |user: &str| {
        plugins::gateway(&mut format!(r#"{{"t":"TYPING_START","d":{{"user_id":"{user}","channel_id":"9"}}}}"#).into_bytes());
    };
    let saved = |user: &str| crate::host::load(id, "tracker").is_some_and(|s| s.contains(&format!("\"{user}\"")));
    typing("4001");
    assert!(!saved("4001"), "not from the event");
    let since = std::time::Instant::now();
    while !saved("4001") {
        assert!(since.elapsed().as_secs() < 5, "never saved");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    typing("4002");
    assert!(!saved("4002"));
    plugins::unload(id);
    assert!(saved("4001") && saved("4002"), "stopping saves the rest");
    if let Some(v) = before { std::env::set_var(crate::sys::EVI_DIR_VAR, v); }
    let _ = std::fs::remove_dir_all(tmp);
}

#[test]
#[ignore = "set EVI_PLUGIN to Silent Typing's DLL"]
fn silent_typing_through_its_dll() {
    let _guard = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
    let dll = std::env::var_os("EVI_PLUGIN").unwrap();
    let id = "silent-typing";
    let _unload = UnloadGuard::new([id]);
    assert!(!hides_typing());
    plugins::load(id, Path::new(&dll)).unwrap();
    plugins::sync_preview(id, "{}");
    assert!(hides_typing(), "on by default");
    plugins::sync_preview(id, r#"{"enabled":false}"#);
    assert!(!hides_typing(), "switched off");
    plugins::sync_preview(id, r#"{"enabled":true}"#);
    assert!(hides_typing());
    // Busy (its state locked): still hidden, not a request slipping out
    {
        let plugin = by_id(id).unwrap();
        let _busy = plugin.ctx.people.lock().unwrap();
        assert!(hides_typing());
    }
    plugins::unload(id);
    assert!(!hides_typing(), "a plugin that's off hides nothing");
}

/// The six ported from desktop, together: each loads, shows its panel, and does its own thing
#[test]
#[ignore = "set EVI_PLUGINS to a folder with their DLLs"]
fn ported_plugins_through_their_dlls() {
    use evi_plugin::Place;
    let _guard = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
    let before = std::env::var_os("APPDATA");
    let tmp = std::env::temp_dir().join(format!("evi-ports-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::env::set_var("APPDATA", &tmp);
    let dir = std::path::PathBuf::from(std::env::var_os("EVI_PLUGINS").unwrap());
    let ids = ["read-all", "platform-indicators", "timezones", "friend-online-alerts", "relationship-notifier", "dm-categories"];
    let _unload = UnloadGuard::new(ids);
    // Nothing is turned on: plugins start before some of Evi's hooks are in
    crate::discord::fixture_accounts();
    for id in ids {
        plugins::load(id, &dir.join(format!("{}.dll", id.replace('-', "_")))).unwrap_or_else(|e| panic!("{id}: {e:?}"));
        plugins::sync_preview(id, "{}");
    }
    plugins::gateway(&mut br#"{"t":"READY_SUPPLEMENTAL","d":{"merged_presences":{"guilds":[],"friends":[{"user_id":"42","status":"online","client_status":{"desktop":"online"},"activities":[]}]}}}"#.to_vec());
    // (read-all has only its settings, as on desktop)
    for id in ids.into_iter().filter(|id| *id != "read-all") {
        let ui = plugins::ui(id);
        assert!(!ui.is_empty(), "{id} has a panel");
    }

    let commands = local_commands().unwrap();
    let mut names: Vec<&str> = commands.iter().map(|c| c.command.name.as_str()).collect();
    names.sort();
    assert_eq!(names, ["readall", "relationships"]);

    // Whether they're a bot is asked first, off the drawing thread
    for place in [Place::ChatHeader, Place::MemberList, Place::Profile] {
        let since = std::time::Instant::now();
        while crate::native_rows::count(42, place) != 1 {
            assert!(since.elapsed().as_secs() < 5, "no device icon in {place:?}");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(crate::native_rows::count(43, place), 0, "offline");
    }
    let menu = |line: &[&str]| -> Vec<String> { plugins::menu_items(&evi_plugin::ui_line(line)).into_iter().map(|(id, i)| format!("{id}:{}", i.id)).collect() };
    assert_eq!(menu(&["user", "", "", "42"]), ["timezones:set", "friend-online-alerts:toggle"]);
    assert_eq!(menu(&["guild", "", "", "", "12"]), [""; 0], "nothing is known to be unread");

    ids.iter().for_each(|id| plugins::unload(id));
    assert!(local_commands().unwrap().is_empty());
    if let Some(v) = before { std::env::set_var("APPDATA", v); }
    let _ = std::fs::remove_dir_all(tmp);
}

#[cfg(windows)]
#[test]
#[ignore = "set EVI_PLUGIN to the read-all DLL"]
fn read_all_shows_only_while_something_is_unread() {
    use crate::native_ui::unread::pretend;
    use evi_plugin::extensions::stores::UnreadCounts;
    // (The test above loads it too)
    let _guard = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
    let dll = std::env::var_os("EVI_PLUGIN").unwrap();
    let id = "read-all";
    let _unload = UnloadGuard::new([id]);
    crate::discord::fixture_accounts();
    // Events reach a plugin from their own thread
    let button = |want: Option<&str>| {
        let since = std::time::Instant::now();
        loop {
            let there = server_list().map(|all| all.into_iter().map(|b| b.label).collect::<Vec<_>>());
            if there.as_deref().is_some_and(|all| all.iter().map(|l| &**l).eq(want)) {
                return;
            }
            assert!(since.elapsed().as_secs() < 5, "{want:?} wanted, {there:?} there");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    };
    let in_menu = || plugins::menu_items(&evi_plugin::ui_line(&["guild", "", "", "", "12"])).len();

    let unread = |channels, servers, dms| pretend(Some(UnreadCounts { channels, servers, dms }));
    unread(3, 2, 4);
    plugins::load(id, Path::new(&dll)).unwrap();
    plugins::sync_preview(id, "{}");
    button(Some("Mark 3 channels as read"));
    assert_eq!(in_menu(), 1);
    let icon = server_list().unwrap().remove(0).image;
    let picture = |argb| crate::native_rows::glyph_url(&evi_plugin::extensions::ui::Glyph { image: icon.clone(), argb: Some(argb), fallback: None }, 20.0);
    assert!(picture(0xff23_a55a).is_some() && picture(0xffff_ffff).is_some(), "drawn in both colours");
    unread(1, 1, 4);
    button(Some("Mark 1 channel as read"));
    plugins::sync_preview(id, r#"{"includeDms":true,"contextMenu":false}"#);
    button(Some("Mark 5 channels as read"));
    assert_eq!(in_menu(), 0, "switched off");
    plugins::sync_preview(id, r#"{"showButton":false}"#);
    button(None);
    assert_eq!(in_menu(), 1);
    plugins::sync_preview(id, "{}");
    button(Some("Mark 1 channel as read"));
    unread(0, 0, 4);
    button(None);
    assert_eq!(in_menu(), 0);

    unread(2, 1, 0);
    button(Some("Mark 2 channels as read"));
    plugins::unload(id);
    button(None);
    pretend(None);
}

#[test]
fn a_button_that_just_appeared_takes_no_press() {
    let ctx = HostCtx::new("steady");
    let ask = |call: Call| -> Answer { serde_json::from_str(&exchange(&ctx, &serde_json::to_string(&call).unwrap())).unwrap() };
    let button = |label: &str| Node::new(9, Widget::Button { label: label.into(), icon: None, style: ButtonStyle::Secondary, active: false, disabled: false, active_rgb: None });
    let hidden = Node::new(0, Widget::Stack { horizontal: true, gap: 0, align: Align::Center, wrap: false });
    let view = |root| Resource::View { at: Mount::MemberList, root };
    assert!(ctx.steady());
    let Answer::Registered(id) = ask(Call::Register { tag: 1, resource: view(hidden) }) else { panic!("not registered") };
    assert!(!ctx.steady());
    ctx.settle_for_tests();
    ask(Call::Update { id, resource: view(button("Go")) });
    assert!(!ctx.steady(), "an empty line became a button");
    ctx.settle_for_tests();
    ask(Call::Update { id, resource: view(button("Stop")) });
    assert!(ctx.steady(), "nothing moved");
    ask(Call::Release(id));
    assert!(!ctx.steady());
}

#[test]
fn a_long_dm_list_fits_and_nothing_else_does() {
    let list = |channels| evi_plugin::extensions::ui::DmList {
        sections: vec![evi_plugin::extensions::ui::DmSection { id: "a".into(), name: "a".into(), channels, ..Default::default() }],
        ..Default::default()
    };
    let call = |channels: Vec<u64>| serde_json::to_string(&Call::Probe(Resource::DmList(list(channels)))).unwrap();
    let long = call((0..5000).map(|n| 1_000_000_000_000_000_000 + n).collect());
    assert!(long.len() > MAX_EXCHANGE_BYTES && parse_call(&long).is_some());
    assert!(parse_call(&call((0..60_000).map(|n| 1_000_000_000_000_000_000 + n).collect())).is_none());
}

#[test]
fn an_icon_hears_its_clicks_wherever_it_is() {
    use std::{sync::Mutex, time::{Duration, Instant}};
    static HEARD: Mutex<Vec<(u32, u32)>> = Mutex::new(Vec::new());
    struct Icons;
    impl evi_plugin::Plugin for Icons {
        fn new(_: evi_plugin::Evi) -> Self { Self }
        fn extension(&self, event: Event) -> Reply {
            let Event::Input { tag, node, input: Input::Press | Input::Header(_), .. } = event else { return Reply::Pass };
            HEARD.lock().unwrap().push((tag, node));
            Reply::Handled
        }
    }
    let heard = |tag: u32| {
        let until = Instant::now() + Duration::from_secs(5);
        while HEARD.lock().unwrap().is_empty() && Instant::now() < until { std::thread::sleep(Duration::from_millis(1)); }
        assert_eq!(std::mem::take(&mut *HEARD.lock().unwrap()), [(tag, 7)], "view {tag}");
    };
    let _alone = crate::discord::fixture_alone();
    let id = "icon-clicks-test";
    let clock = || Image::Named("Clock".into());
    let anchor = evi_plugin::extensions::HeaderAnchor { window: 0, left: 20, top: 15, right: 60, bottom: 55 };
    let own = |icons: Option<Vec<HeaderIcon>>| icons.unwrap().into_iter().find(|i| i.id == id).unwrap();
    let test = |ctx: &Arc<HostCtx>| {
        let ask = |call: Call| -> Answer { serde_json::from_str(&exchange(ctx, &serde_json::to_string(&call).unwrap())).unwrap() };
        let show = |tag: u32, at: Mount, root: Node| match ask(Call::Register { tag, resource: Resource::View { at, root } }) {
            Answer::Registered(key) => key,
            other => panic!("view {tag}: {other:?}"),
        };
        for (n, icon) in [Node::new(7, Widget::Icon(clock())), Node::icon(7, clock())].into_iter().enumerate() {
            let n = 10 * n as u32;
            for (tag, at) in [(n + 1, Mount::HeaderActions), (n + 2, Mount::ComposerActions)] {
                let key = show(tag, at.clone(), icon.clone());
                let shown = own(mount_icons(at.clone()));
                press_icon(at.clone(), shown.clone(), anchor);
                heard(tag);

                let busy = crate::lock(&ctx.people);
                press_icon(at.clone(), shown.clone(), anchor);
                std::thread::sleep(Duration::from_millis(20));
                drop(busy);
                heard(tag);

                let changed = Resource::View { at: at.clone(), root: Node::icon(7, Image::Named("Eye".into())) };
                assert_eq!(ask(Call::Update { id: key, resource: changed }), Answer::Ok);
                press_icon(at.clone(), shown.clone(), anchor);
                heard(tag);

                ask(Call::Release(key));
                assert_eq!(mount_icon_pressed(at, &shown, anchor), None, "it's gone");
            }
            for (tag, root) in [(n + 3, icon.clone()), (n + 4, Node::row(1).child(icon.clone()))] {
                let key = show(tag, Mount::AboveComposer, root);
                above_composer().unwrap().iter().flat_map(|b| &b.buttons).find(|b| b.plugin == id).unwrap().press();
                heard(tag);
                ask(Call::Release(key));
            }
        }
        let button = || Node::new(7, Widget::Button { label: String::new(), icon: Some(clock()), style: ButtonStyle::Icon, active: false, disabled: false, active_rgb: None });
        for (tag, at) in [(31, Mount::MemberList), (32, Mount::UserPanel)] {
            show(tag, at.clone(), Node::row(1).child(button()));
            let line = lines::at(&at).into_iter().find(|l| l.plugin == id).unwrap();
            press(line.plugin, line.scope, line.key, line.pieces[0].tag);
            heard(tag);
        }
        show(33, Mount::ServerList, Node::icon(7, clock()).press().tip("Go"));
        server_list().unwrap().iter().find(|b| b.plugin == id).unwrap().press();
        heard(33);

        let scope = crate::lock(&ctx.people).scope.0;
        let corner = evi_plugin::extensions::ui::Corner::TopLeft;
        for (tag, at) in [
            (34, Mount::Dialog { id: "a".into() }), (35, Mount::Popout { id: "b".into() }),
            (36, Mount::Card { id: "c".into(), corner, ms: 5000 }), (37, Mount::SettingsPage),
        ] {
            let key = show(tag, at, Node::column(1).child(Node::icon(7, clock()).press()));
            window_input(id, scope, key, 7, Input::Press, true);
            heard(tag);
        }
    };
    unsafe { crate::plugins::tests::with_plugin::<Icons>(id, "", test) };
}
