use super::*;
use crate::plugins::{self, UiItem};
use evi_plugin::{
    extensions::{commands::Outcome, Input},
    Request,
};

#[test]
fn list_only_keys_written_by_the_host() {
    assert_eq!(key("41c3a9").as_deref(), Some("Aé"));
    for s in ["", "00.tmp", "ff", "123", "aaBB", "é"] {
        assert_eq!(key(s), None);
    }
    assert!(offset(u64::MAX).is_none());
    assert!((-840..=840).contains(&offset(1_700_000_000_000).unwrap()));
}

#[test]
fn host_and_plugin_must_both_allow_the_site() {
    let ctx = HostCtx::new("sample");
    ctx.hosts.set(vec!["sample.invalid".into()]).unwrap();
    let denied = |dest: &str, site: &str| {
        crate::host::fetch_extension(
            &ctx,
            1,
            Request::get(format!("https://{dest}/")),
            vec![site.into()],
        )
    };
    assert_eq!(
        denied("sample.invalid", "other.invalid"),
        Err(Error::Refused)
    );
    assert_eq!(
        denied("other.invalid", "other.invalid"),
        Err(Error::Refused)
    );
}

#[test]
fn header_accepts_only_local_icons() {
    let accepts = |widget| {
        supported(&Resource::View {
            at: Mount::HeaderActions,
            root: Node::new(1, widget),
        })
    };
    assert!(accepts(Widget::Icon(Image::Named("Clock".into()))));
    assert!(!accepts(Widget::Icon(Image::Url(
        "https://example.org/icon.png".into()
    ))));
    assert!(!accepts(Widget::Icon(Image::Svg("x".repeat(8193)))));
    assert!(!accepts(Widget::Divider));
}

#[test]
#[ignore = "set EVI_PLUGIN to a DLL with a channel toolbar icon and a panel"]
fn toolbar_through_plugin_dll() {
    let _guard = crate::data::TEST_APPDATA.lock().unwrap();
    let dll = std::env::var_os("EVI_PLUGIN").unwrap();
    let id = "toolbar-example";
    plugins::load(id, Path::new(&dll)).unwrap();
    let icons = header_icons().unwrap();
    assert_eq!(icons.len(), 1);
    assert_eq!(icons[0].id, id);
    let icon = Glyph {
        image: icons[0].image.clone(),
        argb: Some(0xffffffff),
        fallback: None,
    };
    let mark = plugins::people::Mark::glyph(&icon, id).unwrap();
    assert!(mark.pixels.data().iter().any(|&b| b != 0));
    assert!(plugins::ui(id).iter().any(|item| matches!(
        item,
        UiItem::Row {
            button: Some(_),
            ..
        }
    )));
    let anchor = evi_plugin::extensions::HeaderAnchor {
        window: 0,
        left: 20,
        top: 15,
        right: 60,
        bottom: 55,
    };
    assert!(header_pressed(&icons[0], anchor).is_some());
    plugins::unload(id);
    assert!(header_pressed(&icons[0], anchor).is_none());
    assert!(header_icons().unwrap().is_empty());
}

#[test]
fn message_menus_forward_only_target_ids() {
    let line = evi_plugin::ui_line(&["message", "12", "13", "14", "15"]);
    assert_eq!(
        message_ids(13, &line),
        json!({"channel_id":"12", "id":"13", "guild_id":"15"})
    );
    let bad = evi_plugin::ui_line(&["message", "0", "13", "14", "unknown"]);
    assert_eq!(message_ids(13, &bad), json!({"id":"13"}));
}

#[test]
fn resource_probes_do_not_mount_or_override_the_viewer() {
    let ctx = HostCtx::new("test");
    let mut state = ctx.people.lock().unwrap();
    let lens = Lens {
        zoom: 2.,
        size: 120.,
        speed: 0.5,
        square: true,
        nearest: false,
        inverted: false,
    };
    for square in [true, false] {
        let r=Resource::ImageLens(Lens { square, ..lens });
        assert_eq!(state.apply(Call::Probe(r.clone())),Answer::Error(Error::Unsupported));
        assert_eq!(state.apply(Call::Register{tag:1,resource:r}),Answer::Error(Error::Unsupported));
    }
    if !crate::native_ui::viewer::available() {
        assert_eq!(state.apply(Call::Probe(Resource::ViewerZoom(ViewerZoom::default()))),Answer::Error(Error::Unsupported));
    }
    assert_eq!(state.registry.entries().count(), 0);
    let unsupported = Resource::View {
        at: Mount::AccountActions,
        root: Node::text(0, "probe"),
    };
    assert_eq!(
        state.apply(Call::Probe(unsupported)),
        Answer::Error(Error::Unsupported)
    );
}

#[test]
#[ignore = "set EVI_PORT_DLLS to the build directory for phoenix/plugins; use disposable APPDATA"]
fn native_plugins_through_dlls() {
    let _guard = crate::data::TEST_APPDATA.lock().unwrap();
    let dir = std::path::PathBuf::from(std::env::var_os("EVI_PORT_DLLS").unwrap());
    for name in ["fixture_dm_list", "fixture_channel_pins", "fixture_gif_picker", "fixture_viewer_zoom", "fixture_notification", "fixture_phoenix_fonts"] {
        crate::host::able(name, true);
    }
    crate::discord::fixture_accounts();
    assert_eq!(crate::discord::confirmed(), Some(101));
    let ids = [
        "server-card",
        "bookmarks",
        "voice-indicator",
        "quick-look",
        "platform-indicators",
        "profile-tools",
        "pinboard",
        "call-deck",
        "gif-shelf",
        "message-tools",
    ];
    for id in ids {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../plugins")
            .join(id)
            .join("manifest.json");
        let m: Value = serde_json::from_slice(&std::fs::read(manifest).unwrap()).unwrap();
        assert_eq!(m["id"], id);
        assert_eq!(m["enabledByDefault"], false);
        plugins::load(id, &dir.join(m["dll"].as_str().unwrap())).unwrap();
    }
    use evi_plugin::{ui_line, Place, Slot, extensions::Gif};
    use crate::{menus::Entry, uia::fixture_panel};
    fn find(item: &Entry, name: &str) -> Option<Entry> {
        if item.label == name { return Some(item.clone()); }
        item.children.iter().find_map(|e| find(e, name))
    }
    fn entry(plugin: &str, target: &str, name: &str) -> Option<Entry> {
        plugins::menu_items(target).iter().filter(|(p, _)| p == plugin).find_map(|(_,e)| find(e,name))
    }
    fn get(plugin: &str, target: &str, name: &str) -> Entry {
        entry(plugin,target,name).unwrap_or_else(|| panic!("No {name:?} in {plugin}: {:?}",plugins::menu_items(target)))
    }
    fn click(plugin: &str, target: &str, name: &str) {
        plugins::menu_pressed(plugin, &get(plugin,target,name).id, target);
    }
    let guild=ui_line(&["guild", "", "", "", "12"]);
    let user=ui_line(&["user", "", "", "42"]);
    let me=ui_line(&["user", "", "", "101"]);
    let plus=ui_line(&["attach", "14", "", "", "12"]);
    let message=ui_line(&["message", "14", "15", "42", "12"]);
    let dm=ui_line(&["user","19","","42"]);
    let channel=|id:&str|ui_line(&["channel",id,"","","12"]);
    assert!(header_icons().unwrap().is_empty());
    for id in ids {
        assert!(!plugins::ui(id).iter().any(|i|matches!(i,UiItem::Review(_)|UiItem::Widget{..})), "unexpected panel in {id}");
    }
    // No activation of network, clipboard, voice, file or global hotkey actions.
    assert!(get("server-card", &guild, "Load public online count").subtext.as_deref().unwrap().contains("discord.com"));
    assert_eq!(get("profile-tools", &user, "Copy profile link").subtext.as_deref(),Some("https://discord.com/users/42"));
    let inspector = HostCtx::new("test-inspector");
    let icons=plugins::people::icons(&inspector,42,Place::Profile).unwrap();
    assert!(icons.iter().any(|i|i.slot==Slot::ProfileBadges && i.tooltip.contains("Discord member since")));
    assert!(entry("call-deck", &user, "Call tools").is_none());
    assert!(get("call-deck", &me, "Disconnect…").danger);
    assert!(entry("call-deck",&plus,"Choose WAV for this session…").is_some());
    let chords=get("call-deck",&plus,"Set Windows shortcut");
    assert!(chords.children.iter().all(|r|r.subtext.as_deref().unwrap().starts_with("call-deck")));
    for n in [6,7,8,9,10,12]{assert!(find(&chords,&format!("Allow Ctrl+Shift+F{n} globally")).is_none());}
    assert!(find(&chords,"Allow Ctrl+Shift+F5 globally").is_some());
    let deck=LOADED.read().unwrap().iter().find(|l|l.id=="call-deck").unwrap().ctx.clone();
    assert_eq!(perform(&deck,235,Action::RecordShortcut),Ok(()));
    assert_eq!(perform(&deck,236,Action::RecordShortcut),Err(Error::Refused));
    let choice=get("call-deck",&plus,"Request from call-deck");
    assert!(find(&choice,"Decline request").is_some());
    // The fixture has no foreground Phoenix window. A simulated selection is inert.
    plugins::menu_pressed("call-deck",&find(&choice,"Allow Ctrl+Shift+F5 globally").unwrap().id,&plus);
    assert!(deck.people.lock().unwrap().hotkeys.active.is_none());
    click("call-deck", &plus, "Mute reminder");
    assert!(summary("call-deck").unwrap().contains("sounds"));
    click("call-deck", &plus, "Use Windows chime");
    assert!(!summary("call-deck").unwrap().contains("sounds"));
    let previous=get("call-deck",&plus,"Remind me after joining voice");
    assert_eq!(previous.checked,Some(false));
    plugins::sync_preview("call-deck", r#"{"onJoin":true}"#);
    assert_eq!(get("call-deck",&plus,"Remind me after joining voice").checked,Some(true));
    assert_ne!(get("call-deck",&plus,"Remind me after joining voice").id,previous.id);
    assert_eq!(get("pinboard",&plus,"Recent first").checked,Some(false));
    assert!(summary("call-deck").unwrap().contains("voice"));
    plugins::sync_preview("call-deck", r#"{"onJoin":false}"#);
    assert!(!summary("call-deck").unwrap().contains("voice"));
    assert!(gestures::queue(7, gestures::Gesture::Chord(0x77,true,false,true)));
    assert!(gestures::dispatch(Some(7), |_,_|unreachable!()));
    click("bookmarks",&message,"Bookmark message");
    assert!(entry("bookmarks",&plus,"Channel 14").is_some());
    crate::native_ui::labels::fixture();
    let label=get("bookmarks",&plus,"#main");
    assert!(label.subtext.as_deref().unwrap().starts_with("Workshop · "));
    let lookup=crate::native_ui::labels::lookup;
    assert_eq!(serde_json::from_str::<serde_json::Value>(&lookup("user","42").unwrap()).unwrap(),json!({"id":"42","display_name":"Casey"}));
    assert_eq!(serde_json::from_str::<serde_json::Value>(&lookup("channel","19").unwrap()).unwrap(),json!({"id":"19","name":"River","dm":true}));
    for (kind,id) in [("member","12/42"),("channel","16"),("voice_state","42"),("user","042")] {assert_eq!(lookup(kind,id),None);}
    let jump=get("bookmarks",&plus,"Jump to message");
    assert!(jump.navigation);
    assert_eq!(navigation("bookmarks",&jump.id,&plus).unwrap().link(),"https://discord.com/channels/12/14/15");
    assert!(navigation("bookmarks",&jump.id,&message).is_none());
    assert!(gestures::queue(7, gestures::Gesture::Double(10,20,false,true)));
    assert!(!gestures::dispatch(Some(7),|_,_|Some((14,15))));
    assert!(entry("message-tools", &plus, "Dismiss reminder").is_some());
    click("message-tools",&message,"Dismiss reminder");
    assert!(entry("message-tools", &plus, "Dismiss reminder").is_none());
    click("message-tools",&message,"Remind me in an hour");
    click("pinboard",&dm,"Pin to Pinned");
    let stale=get("pinboard",&dm,"Unpin from Pinned");
    click("pinboard",&dm,"Move to Later");
    plugins::menu_pressed("pinboard",&stale.id,&dm);
    assert_eq!(sidebar().unwrap().sections[2].channels,[19]);
    click("pinboard",&dm,"Collapse Later (1)");
    assert!(sidebar().unwrap().sections[2].collapsed);
    for id in ["14","16"] { click("pinboard",&channel(id),"Pin channel"); }
    let old=get("pinboard",&guild,"Go to channel");
    assert_eq!(navigation("pinboard",&old.id,&guild).unwrap().channel.get(),16);
    click("pinboard",&plus,"Move down");
    assert!(navigation("pinboard",&old.id,&guild).is_none());
    assert_eq!(channel_pins().unwrap()[0].channel.get(),14);
    let gif=Gif{url:"https://tenor.com/view/test-123".to_owned(),src:None,width:140,height:80};
    assert!(gifs::menu("https://media.tenor.com/example.gif?signature=test").is_empty());
    gifs::observe_with(true,||Some(gif.clone()));
    assert!(entry("gif-shelf",&plus,"Recently shown favorites").is_some());
    let pick=gifs::menu(&gif.url).pop().unwrap();
    assert_eq!(pick.label(),"Save to GIF shelf");
    pick.clone().dispatch();
    assert!(entry("gif-shelf",&plus,"Remove from shelf").is_some());
    let old_remove=get("bookmarks",&plus,"Remove bookmark");
    let (ctx,ticket)={
        let loaded=LOADED.read().unwrap();
        let ctx=loaded.iter().find(|l|l.id=="pinboard").unwrap().ctx.clone();
        let ticket=Ticket::capture(&ctx).unwrap();
        (ctx,ticket)
    };
    fixture_panel(Some("unconfirmed"),None);
    assert_eq!(lookup("user","42"),None);
    assert!(crate::discord::confirmed().is_none());
    assert!(sidebar().is_none());
    assert!(!ticket.valid(&ctx));
    assert!(deck.people.lock().unwrap().request.is_none());
    fixture_panel(Some("second"),Some(("14",false)));
    assert_eq!(lookup("channel","14"),None);
    assert!(channel_pins().unwrap().is_empty());
    assert!(sidebar().unwrap().sections.iter().all(|s|s.channels.is_empty()));
    assert!(entry("bookmarks",&plus,"Remove bookmark").is_none());
    pick.clone().dispatch();
    assert!(entry("gif-shelf",&plus,"GIF shelf").is_none());
    fixture_panel(Some("first"),Some(("14",false)));
    assert_eq!(lookup("guild","12"),None);
    assert!(!ticket.valid(&ctx));
    plugins::menu_pressed("bookmarks",&old_remove.id,&plus);
    assert!(entry("bookmarks",&plus,"Remove bookmark").is_some());
    assert!(entry("gif-shelf",&plus,"Remove from shelf").is_some());
    assert!(entry("message-tools",&plus,"Dismiss reminder").is_none());
    assert!(sidebar().unwrap().sections[2].collapsed);
    assert_eq!(channel_pins().unwrap().len(),2);
    let stale=get("bookmarks",&plus,"Remove bookmark");
    plugins::unload("bookmarks");
    plugins::load("bookmarks",&dir.join("bookmarks.dll")).unwrap();
    plugins::menu_pressed("bookmarks",&stale.id,&plus);
    click("bookmarks",&plus,"Remove bookmark");
    assert!(entry("bookmarks",&plus,"Remove bookmark").is_none());
    let installed=appearance::fonts().unwrap();
    if ["Segoe UI","Consolas"].iter().all(|name|installed.iter().any(|s|s==name)) {
        assert_eq!(get("quick-look",&plus,"Segoe UI and Consolas").checked,Some(false));
        plugins::sync_preview("quick-look",r#"{"type":"windows"}"#);
        assert_eq!(get("quick-look",&plus,"Segoe UI and Consolas").checked,Some(true));
        let loaded=LOADED.read().unwrap();
        let quick=loaded.iter().find(|p|p.id=="quick-look").unwrap();
        assert!(quick.ctx.people.lock().unwrap().registry.entries().any(|(_,_,r)|matches!(r,Resource::Look(evi_plugin::extensions::Look::PhoenixFonts{main,mono}) if main=="Segoe UI" && mono=="Consolas")));
    }
    assert_eq!(get("quick-look",&plus,"250% (default)").checked,Some(true));
    plugins::sync_preview("quick-look", r#"{"palette":"berry","zoom":"400","wheel":"50","invert":true}"#);
    assert_eq!(get("quick-look",&plus,"400%").checked,Some(true));
    assert_eq!(get("quick-look",&plus,"Accent").subtext.as_deref(),Some("Berry"));
    assert_eq!(get("quick-look",&plus,"Wheel sensitivity").subtext.as_deref(),Some("Half speed"));
    assert_eq!(get("quick-look",&plus,"Reverse wheel zoom").checked,Some(true));
    assert!(summary("quick-look").unwrap().contains("media"));
    {
        let loaded=LOADED.read().unwrap();
        let quick=loaded.iter().find(|p| p.id=="quick-look").unwrap();
        assert!(appearance::has_sheet(&quick.ctx.people.lock().unwrap()));
    }
    assert_eq!(read(&deck,Query::SoundNames),Ok(json!(["plugin-alert","message1"])));
    assert_eq!(sounds::notification(),None);
    plugins::sync_preview("quick-look",r#"{"tone":"message3","volume":"25"}"#);
    assert_eq!(get("quick-look",&plus,"Message sound").subtext.as_deref(),Some("Message 3"));
    assert_eq!(sounds::notification(),Some((evi_plugin::extensions::MessageTone::Message3,25)));
    assert_eq!(perform(&deck,261,Action::ImportSound("message1".into())),Err(Error::Unsupported));
    assert!(summary("platform-indicators").unwrap().contains("decorations"));
    assert!(summary("server-card").unwrap().contains("discord.com"));
    for id in ids { plugins::unload(id); }
    assert_eq!(sounds::notification(),None);
    pick.dispatch();
    gifs::observe_with(true,||unreachable!());
    assert!(plugins::menu_items(&guild).is_empty());
    assert!(plugins::menu_items(&plus).is_empty());
    assert!(header_icons().unwrap().is_empty());
    assert!(!gestures::dispatch(Some(7),|_,_|unreachable!()));
}

#[test]
fn voice_join_is_scoped_and_deduplicated() {
    let ctx = HostCtx::new("voice");
    let event = |user, channel: Option<u64>| {
        Payload::parse(
            &serde_json::to_vec(
                &json!({"t":"VOICE_STATE_UPDATE","d":{"user_id":user,"channel_id":channel}}),
            )
            .unwrap(),
        )
        .unwrap()
    };
    let mut s = ctx.people.lock().unwrap();
    let Answer::Registered(key) = s.apply(Call::Register {
        tag: 9,
        resource: Resource::VoiceJoin,
    }) else {
        panic!()
    };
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
    let ask = |call: Call| -> Answer {
        serde_json::from_str(&exchange(&ctx, &serde_json::to_string(&call).unwrap())).unwrap()
    };
    for action in [
        Action::Copy("no write".into()),
        Action::RecordShortcut,
        Action::Voice(Voice::ToggleMute),
        Action::ImportSound("plugin-alert".into()),
    ] {
        assert_eq!(ask(Call::ProbeAction(action)), Answer::Ok);
    }
    assert_eq!(ask(Call::ProbeQuery(Query::KeysHeld)), Answer::Ok);
    assert_eq!(
        ask(Call::ProbeQuery(Query::FavoriteGifs)),
        Answer::Error(Error::Unsupported)
    );
    assert_eq!(
        ask(Call::ProbeAction(Action::Voice(Voice::Leave))),
        Answer::Ok
    );
    assert_eq!(
        ask(Call::ProbeAction(Action::ImportSound("discord".into()))),
        Answer::Error(Error::Unsupported)
    );
    assert_eq!(read(&ctx, Query::SoundNames), Ok(json!(["plugin-alert"])));
    let s = ctx.people.lock().unwrap();
    assert!(s.review.is_none() && s.viewer.is_none() && s.hotkeys.active.is_none());
}

#[test]
fn unknown_services_dont_claim_success() {
    let ctx = HostCtx::new("sample");
    assert_eq!(read(&ctx, Query::FavoriteGifs), Err(Error::Unsupported));
    assert_eq!(
        perform(&ctx, 2, Action::OpenSharePicker),
        Err(Error::Refused)
    );
    assert_eq!(
        exchange(&ctx, "{"),
        serde_json::to_string(&Answer::Error(Error::Protocol)).unwrap()
    );
    assert_eq!(exchange(&ctx, &" ".repeat(65537)), exchange(&ctx, "{"));
}

#[test]
#[ignore = "set EVI_PLUGIN to the counter example DLL"]
fn counter_through_sample_dll() {
    let _guard = crate::data::TEST_APPDATA.lock().unwrap();
    let dll = std::env::var_os("EVI_PLUGIN").unwrap();
    let id = "counter-example";
    plugins::load(id, Path::new(&dll)).unwrap();
    plugins::sync_preview(id, r#"{"limit":1}"#);
    let items = plugins::ui(id);
    assert_eq!(
        items
            .iter()
            .filter(|item| matches!(item, UiItem::Field(_)))
            .count(),
        3
    );
    let cmd = items
        .iter()
        .find_map(|item| match item {
            UiItem::Command(c) => Some(c),
            _ => None,
        })
        .unwrap();
    let selected = local_commands()
        .unwrap()
        .into_iter()
        .find(|item| item.plugin == id && item.command == *cmd)
        .unwrap();
    assert!(valid_arguments(cmd, "Count: "));
    assert!(run_local(&selected, "Count: ", "42", "1").is_err());
    let count = || run(id, cmd, "Count: ").unwrap();
    let post = |channel: u64| {
        let mut msg = serde_json::to_vec(
            &json!({"t":"MESSAGE_CREATE","op":0,"d":{"channel_id":channel.to_string(),"id":"52"}}),
        )
        .unwrap();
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
    let anchor = evi_plugin::extensions::HeaderAnchor {
        window: 7,
        left: 20,
        top: 15,
        right: 60,
        bottom: 55,
    };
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
        assert!(gestures::queue(
            7,
            gestures::Gesture::Double(20, 30, true, false)
        ));
        gestures::dispatch(Some(7), |x, y| {
            assert_eq!((x, y), (20, 30));
            Some((channel, 52))
        });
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
    let (key, node) = items
        .iter()
        .find_map(|item| match item {
            UiItem::Widget { key, node, .. } => Some((*key, *node)),
            _ => None,
        })
        .unwrap();
    input(id, key, node, Input::Press);
    assert_eq!(count(), Outcome::Reply("Count: 0".into()));
    assert!(reset());
    plugins::unload(id);
    assert!(!reset());
    gestures::dispatch(Some(7), |_, _| unreachable!());
    assert!(run(id, cmd, "").is_err());
    assert!(plugins::menu_items(&channel("42")).is_empty());
    assert!(local_commands().unwrap().is_empty());
    plugins::load(id, Path::new(&dll)).unwrap();
    assert!(!local_commands().unwrap().contains(&selected));
    assert!(panel::invoke(id, cmd, "Count: ", None, Some(&selected)).is_err());
    plugins::unload(id);
}

#[test]
fn save_keeps_other_plugins_and_never_replaces_a_broken_file() {
    let dir = std::env::temp_dir().join(format!("evi-settings-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    let changes = vec![("counter".to_string(), "limit".to_string(), json!(5))];
    let save = || crate::data::save_plugin_changes(&path, &changes);
    let old = json!({"theme":"new", "plugins":{"logger":{"enabled":false},"counter":{"enabled":true,"settings":{"notes":"test"}}}});
    std::fs::write(&path, old.to_string()).unwrap();
    let mut expected = old;
    expected["plugins"]["counter"]["settings"]["limit"] = json!(5);
    assert_eq!(save().unwrap(), expected);
    assert_eq!(
        serde_json::from_slice::<Value>(&std::fs::read(&path).unwrap()).unwrap(),
        expected
    );
    for bad in [
        "{",
        "null",
        r#"{"plugins":[]}"#,
        r#"{"plugins":{"counter":{"settings":"no"}}}"#,
    ] {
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
    let _guard = crate::data::TEST_APPDATA.lock().unwrap();
    let dll = std::path::PathBuf::from(std::env::var_os("EVI_PLUGIN").unwrap());
    let id = "row-inspector";
    let provider = "devices";
    plugins::load(provider, &dll).unwrap();
    plugins::people::sample_presence();
    // READY is parsed on a worker. Its ID can show up after READY_SUPPLEMENTAL.
    crate::discord::fixture_accounts();
    plugins::load(id, &dll.with_file_name("row.dll")).unwrap();
    let items = plugins::ui(id);
    let cmd = items
        .iter()
        .find_map(|item| match item {
            UiItem::Command(c) => Some(c),
            _ => None,
        })
        .unwrap();
    let hints = suggest(id, cmd, "width=44 user=42 place=fri");
    assert_eq!(
        hints,
        vec![(
            "friends".to_string(),
            "width=44 user=42 place=\"friends\" ".to_string()
        )]
    );
    assert!(suggest(id, cmd, "user=42 user=43 place=fri").is_empty());
    assert!(suggest(id, cmd, "width=4").is_empty());
    let inspect = |args: &str| match run(id, cmd, args).unwrap() {
        Outcome::Reply(s) => s,
        _ => panic!(),
    };
    assert_eq!(
        inspect(&hints[0].1),
        "AfterName: Desktop, AfterName: Mobile"
    );
    for place in Place::ALL {
        let slot = match place {
            Place::ChatHeader => "BeforeTimestamp",
            Place::Profile | Place::ProfilePopout => "ProfileBadges",
            _ => "AfterName",
        };
        let row = |width| inspect(&format!("place={} user=42 width={width}", place.name()));
        assert_eq!(row(44), format!("{slot}: Desktop, {slot}: Mobile"));
        assert_eq!(row(43), format!("{slot}: Desktop"));
        assert_eq!(row(21), "No icons");
    }
    assert_eq!(inspect("place=friends user=43 width=44"), "No icons");
    let presence = |data: Value| {
        let mut msg = serde_json::to_vec(&json!({"t":"PRESENCE_UPDATE","d":data})).unwrap();
        assert!(plugins::gateway(&mut msg).is_none());
        inspect("place=friends user=43 width=44")
    };
    assert!(plugins::ui(id).iter().any(|item| matches!(item,UiItem::Widget{widget:Widget::Person(p),..} if p.user==43 && p.place==Place::FriendsList)));
    let user = json!({"id":"43"});
    let web = json!({"user":user,"client_status":{"web":"dnd"}});
    assert_eq!(presence(web.clone()), "AfterName: Web");
    assert_eq!(
        presence(json!({"user":user,"status":"idle"})),
        "AfterName: Web"
    );
    assert_eq!(
        presence(json!({"user":user,"status":"offline"})),
        "No icons"
    );
    assert_eq!(presence(web), "AfterName: Web");
    assert_eq!(
        presence(json!({"user":user,"client_status":{}})),
        "No icons"
    );
    assert!(inspect("place=friends user=42 width=44").contains("Desktop"));
    let batch = |event: &str, data: Value| {
        let mut msg = serde_json::to_vec(&json!({"t":event,"d":data})).unwrap();
        assert!(plugins::gateway(&mut msg).is_none());
        inspect("place=members user=43 width=44")
    };
    let member = json!({"user":user, "presence":{"client_status":{"mobile":"idle"}}});
    let sync = json!({"ops":[{"op":"SYNC","items":[{"group":{}},{"member":member}]}]});
    assert_eq!(batch("GUILD_MEMBER_LIST_UPDATE", sync), "AfterName: Mobile");
    assert_eq!(
        batch(
            "GUILD_MEMBER_LIST_UPDATE",
            json!({"ops":[{"op":"DELETE","index":1}]})
        ),
        "AfterName: Mobile"
    );
    let changed = json!({"user_id":"43","presence":{"client_status":{"desktop":"online"}}});
    assert_eq!(
        batch(
            "GUILD_MEMBER_LIST_UPDATE",
            json!({"ops":[{"op":"UPDATE","item":{"member":changed}}]})
        ),
        "AfterName: Desktop"
    );
    assert_eq!(
        batch(
            "GUILD_MEMBER_UPDATE",
            json!({"user":user,"presence":{"user_id":"42","status":"offline"}})
        ),
        "AfterName: Desktop"
    );
    assert_eq!(
        batch("GUILD_MEMBERS_CHUNK", json!({"members":[member]})),
        "AfterName: Mobile"
    );
    assert_eq!(
        batch(
            "PRESENCES_REPLACE",
            json!([{"user":user,"status":"offline"}])
        ),
        "No icons"
    );
    assert!(inspect("place=friends user=42 width=44").contains("Desktop"));
    crate::uia::fixture_panel(Some("second"), Some(("14", false)));
    assert_eq!(inspect("place=friends user=42 width=44"), "No icons");
    plugins::people::sample_presence();
    assert!(inspect("place=friends user=42 width=44").contains("Desktop"));
    plugins::unload(provider);
    assert_eq!(inspect("place=friends user=42 width=44"), "No icons");
    plugins::unload(id);
}
