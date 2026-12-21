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
    assert!(offset(u64::MAX).is_none());
    assert!((-840..=840).contains(&offset(1_700_000_000_000).unwrap()));
}

#[test]
fn host_and_plugin_must_both_allow_the_site() {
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
    let ctx = HostCtx::new("unloading");
    let ask = |call: Call| -> Answer { serde_json::from_str(&exchange(&ctx, &serde_json::to_string(&call).unwrap())).unwrap() };
    let Answer::Registered(id) = ask(Call::Register { tag: 1, resource: Resource::VoiceJoin }) else { panic!() };
    *ctx.alive.write().unwrap() = false;
    assert_eq!(ask(Call::ProbeAction(Action::RecordShortcut)), Answer::Error(Error::Refused));
    assert_eq!(ask(Call::Register { tag: 2, resource: Resource::MessageClick }), Answer::Error(Error::Refused));
    assert_eq!(ask(Call::Release(id)), Answer::Ok);
}

#[test]
fn panel_items_are_scoped_and_hidden_during_account_switch() {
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
fn action_and_query_probes_never_queue_work() {
    use evi_plugin::extensions::Voice;
    let ctx = HostCtx::new("probe");
    let ask = |call: Call| -> Answer { serde_json::from_str(&exchange(&ctx, &serde_json::to_string(&call).unwrap())).unwrap() };
    for action in [
        Action::Copy("no write".into()), Action::RecordShortcut,
        Action::Voice(Voice::ToggleMute), Action::Voice(Voice::Leave), Action::ImportSound("plugin-alert".into()),
    ] {
        assert_eq!(ask(Call::ProbeAction(action)), Answer::Ok);
    }
    assert_eq!(ask(Call::ProbeQuery(Query::KeysHeld)), Answer::Ok);
    assert_eq!(ask(Call::ProbeQuery(Query::FavoriteGifs)), Answer::Error(Error::Unsupported));
    assert_eq!(ask(Call::ProbeAction(Action::ImportSound("discord".into()))), Answer::Error(Error::Unsupported));
    assert_eq!(read(&ctx, Query::SoundNames), Ok(json!(["plugin-alert"])));
    let s = ctx.people.lock().unwrap();
    assert!(s.review.is_none() && s.viewer.is_none() && s.hotkeys.active.is_none());
}

#[test]
fn unknown_services_dont_claim_success() {
    let ctx = HostCtx::new("sample");
    assert_eq!(read(&ctx, Query::FavoriteGifs), Err(Error::Unsupported));
    assert_eq!(perform(&ctx, 2, Action::OpenSharePicker), Err(Error::Refused));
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
    let cmd = items.iter().find_map(|i| match i { UiItem::Command(c) => Some(c), _ => None }).unwrap();
    let selected = local_commands().unwrap().into_iter().find(|i| i.plugin == id && i.command == *cmd).unwrap();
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
    gestures::dispatch(None, |_, _| unreachable!());
    assert_eq!(count(), Outcome::Reply("Count: 2".into()));
    assert!(reset());
    gestures::dispatch(Some(7), |_, _| unreachable!());
    assert_eq!(count(), Outcome::Reply("Count: 0".into()));
    post(42);
    for (channel, n) in [(43, 1), (42, 0)] {
        assert!(gestures::queue(7, gestures::Gesture::Double(20, 30, true, false)));
        gestures::dispatch(Some(7), |x, y| { assert_eq!((x, y), (20, 30)); Some((channel, 52)) });
        assert_eq!(count(), Outcome::Reply(format!("Count: {n}")));
    }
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
    input(id, scope, key, node, Input::Press);
    assert_eq!(count(), Outcome::Reply("Count: 0".into()));
    assert!(reset());
    plugins::unload(id);
    assert!(!reset());
    gestures::dispatch(Some(7), |_, _| unreachable!());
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
    let cmd = plugins::ui(id).into_iter().find_map(|i| match i { UiItem::Command(c) => Some(c), _ => None }).unwrap();
    let hints = suggest(id, &cmd, "width=44 user=42 place=fri");
    assert_eq!(hints, vec![("friends".to_string(), "width=44 user=42 place=\"friends\" ".to_string())]);
    assert!(suggest(id, &cmd, "user=42 user=43 place=fri").is_empty() && suggest(id, &cmd, "width=4").is_empty());
    let inspect = |args: &str| match run(id, &cmd, args).unwrap() { Outcome::Reply(s) => s, _ => panic!() };
    assert_eq!(inspect(&hints[0].1), "AfterName: Desktop, AfterName: Mobile");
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
    crate::uia::fixture_panel(Some("second"), Some(("14", false)));
    assert_eq!(inspect("place=friends user=42 width=44"), "No icons");
    plugins::people::sample_presence();
    assert!(inspect("place=friends user=42 width=44").contains("Desktop"));
    plugins::unload(provider);
    assert_eq!(inspect("place=friends user=42 width=44"), "No icons");
}
