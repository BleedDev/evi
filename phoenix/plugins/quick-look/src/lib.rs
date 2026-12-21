//! Reversible color and font layers. The host applies Quick CSS last.
use evi_plugin::{
    extensions::{
        menus::Row,
        ui::{Menu, MenuEntry, ViewerZoom},
        Event, Handle, Look, MenuEvent, MessageTone, Query, Reply, Resource, SoundMode,
    },
    serde_json::{self, Value},
    Evi, Notice, Opt, Plugin, Tone,
};
use std::sync::Mutex;

pub struct QuickLook {
    evi: Evi,
    handles: Mutex<Vec<Handle>>,
    _menu: Option<Handle>,
    viewer: bool,
    notifications: bool,
    pairs: Vec<(&'static str, &'static str)>,
}
const PAIRS: [(&str, &str, &str, &str); 5] = [
    ("windows", "Segoe UI and Consolas", "Segoe UI", "Consolas"),
    (
        "classic",
        "Verdana and Courier New",
        "Verdana",
        "Courier New",
    ),
    (
        "modern",
        "Segoe UI Variable and Cascadia Mono",
        "Segoe UI Variable",
        "Cascadia Mono",
    ),
    ("serif", "Georgia and Consolas", "Georgia", "Consolas"),
    (
        "compact",
        "Tahoma and Lucida Console",
        "Tahoma",
        "Lucida Console",
    ),
];
fn installed_pairs(evi: Evi) -> Vec<(&'static str, &'static str)> {
    let Ok(names) = evi.query::<Vec<String>>(Query::Fonts) else {
        return vec![];
    };
    let mut options = vec![];
    for (key, label, main, mono) in PAIRS {
        if !names.iter().any(|n| n == main) || !names.iter().any(|n| n == mono) {
            continue;
        }
        if options.is_empty()
            && evi
                .probe(&Resource::Look(Look::PhoenixFonts {
                    main: main.into(),
                    mono: mono.into(),
                }))
                .is_err()
        {
            return vec![];
        }
        options.push((key, label));
    }
    options
}
fn layers(settings: &Value) -> Vec<Resource> {
    let mut resources = vec![];
    let colors = match settings["palette"].as_str() {
        Some("lagoon") => Some(("#00685e", "#008679")),
        Some("iris") => Some(("#6240bf", "#7952df")),
        Some("berry") => Some(("#9f305d", "#c04576")),
        _ => None,
    };
    if let Some((brand, focus)) = colors {
        resources.push(Resource::Look(Look::Css(format!(
            ":root {{ --background-brand: {brand}; --control-brand-foreground: {brand}; --focus-primary: {focus}; }}"
        ))));
    }
    if let Some((_, _, main, mono)) = PAIRS.iter().find(|(key, ..)| settings["type"] == *key) {
        resources.push(Resource::Look(Look::PhoenixFonts {
            main: (*main).into(),
            mono: (*mono).into(),
        }));
    }
    let default_zoom = ViewerZoom::default();
    let zoom = ViewerZoom {
        first: match settings["zoom"].as_str() {
            Some("150") => 150,
            Some("200") => 200,
            Some("300") => 300,
            Some("400") => 400,
            _ => default_zoom.first,
        },
        wheel: match settings["wheel"].as_str() {
            Some("50") => 50,
            Some("200") => 200,
            _ => default_zoom.wheel,
        },
        inverted: settings["invert"] == true,
    };
    if zoom != default_zoom {
        resources.push(Resource::ViewerZoom(zoom));
    }
    let tone = match settings["tone"].as_str() {
        Some("message2") => MessageTone::Message2,
        Some("message3") => MessageTone::Message3,
        Some("mention2") => MessageTone::Mention2,
        Some("mention3") => MessageTone::Mention3,
        Some("success") => MessageTone::Success,
        _ => MessageTone::Current,
    };
    let volume = match settings["volume"].as_str() {
        Some("0") => 0,
        Some("25") => 25,
        Some("50") => 50,
        Some("75") => 75,
        _ => 100,
    };
    if tone != MessageTone::Current || volume != 100 {
        resources.push(Resource::Sound {
            name: "message1".into(),
            mode: SoundMode::Notification { tone, volume },
        });
    }
    resources
}
impl Plugin for QuickLook {
    fn new(evi: Evi) -> Self {
        Self {
            evi,
            handles: Mutex::default(),
            pairs: installed_pairs(evi),
            _menu: evi
                .register(
                    1,
                    Resource::Menu(MenuEntry::dynamic(Menu::Attach, "Quick Look")),
                )
                .ok(),
            viewer: evi
                .probe(&Resource::ViewerZoom(ViewerZoom::default()))
                .is_ok(),
            notifications: evi
                .probe(&Resource::Sound {
                    name: "message1".into(),
                    mode: SoundMode::Notification {
                        tone: MessageTone::Current,
                        volume: 100,
                    },
                })
                .is_ok(),
        }
    }
    fn options(&self) -> Vec<Opt> {
        let mut options = vec![Opt::select(
            "palette",
            "Accent",
            "Your Quick CSS can override this palette.",
            "default",
            &[
                ("default", "Follow theme"),
                ("lagoon", "Lagoon"),
                ("iris", "Iris"),
                ("berry", "Berry"),
            ],
        )];
        if !self.pairs.is_empty() {
            let mut choices = vec![("default", "Follow Phoenix")];
            choices.extend_from_slice(&self.pairs);
            options.push(Opt::select(
                "type",
                "Text and code fonts",
                "Use installed font families in Phoenix.",
                "default",
                &choices,
            ));
        }
        if self.viewer {
            options.extend([
                Opt::select(
                    "zoom",
                    "Image zoom",
                    "First click, toolbar button or keyboard zoom in.",
                    "250",
                    &[
                        ("150", "150%"),
                        ("200", "200%"),
                        ("250", "250% (default)"),
                        ("300", "300%"),
                        ("400", "400%"),
                    ],
                ),
                Opt::select(
                    "wheel",
                    "Wheel sensitivity",
                    "Scale zoom on the image viewer's wheel gesture.",
                    "100",
                    &[
                        ("50", "Half speed"),
                        ("100", "Normal"),
                        ("200", "Double speed"),
                    ],
                ),
                Opt::switch(
                    "invert",
                    "Reverse wheel zoom",
                    "Only affects zoom, leaving normal scrolling alone.",
                    false,
                ),
            ]);
        }
        if self.notifications {
            options.extend([
                Opt::select(
                    "tone",
                    "Message sound",
                    "Phoenix's standard in-app message notification.",
                    "current",
                    &[
                        ("current", "Follow Phoenix"),
                        ("message2", "Message 2"),
                        ("message3", "Message 3"),
                        ("mention2", "Mention 2"),
                        ("mention3", "Mention 3"),
                        ("success", "Success"),
                    ],
                ),
                Opt::select(
                    "volume",
                    "Message volume",
                    "A percentage of your Phoenix volume. Muted messages stay muted.",
                    "100",
                    &[
                        ("100", "Follow Phoenix"),
                        ("75", "75%"),
                        ("50", "50%"),
                        ("25", "25%"),
                        ("0", "Silent"),
                    ],
                ),
            ]);
        }
        options
    }
    fn extension(&self, event: Event) -> Reply {
        match event {
            Event::Menu {
                tag: 1,
                event: MenuEvent::Children,
                ..
            } => Reply::MenuTree(
                self.options()
                    .into_iter()
                    .map(|o| Row::setting(2, o.key))
                    .collect(),
            ),
            Event::Completed {
                tag: 2,
                result: Err(_),
            } => {
                self.evi.notice(Notice::toast(
                    "Couldn't save the selected preference.",
                    Tone::Failure,
                ));
                Reply::Handled
            }
            _ => Reply::Pass,
        }
    }
    fn settings(&self, json: &str) {
        let Ok(settings) = serde_json::from_str(json) else {
            return;
        };
        let mut handles = self.handles.lock().unwrap();
        handles.clear();
        for layer in layers(&settings) {
            if matches!(&layer, Resource::Look(Look::PhoenixFonts { .. }))
                && !self.pairs.iter().any(|(k, _)| settings["type"] == *k)
            {
                continue;
            }
            if matches!(&layer, Resource::ViewerZoom(_)) && !self.viewer {
                continue;
            }
            if matches!(&layer, Resource::Sound { .. }) && !self.notifications {
                continue;
            }
            match self.evi.register(0, layer) {
                Ok(handle) => handles.push(handle),
                Err(_) => {
                    self.evi.notice(Notice::toast(
                        "This appearance option isn't available here.",
                        Tone::Failure,
                    ));
                }
            }
        }
    }
}
evi_plugin::export!(QuickLook);

#[test]
fn only_named_presets_can_create_a_layer() {
    use serde_json::json;
    assert!(layers(&json!({"palette":"var(--x)","type":"no","zoom":"800","wheel":0})).is_empty());
    assert_eq!(
        layers(&json!({"volume":"25","tone":"mention2"})),
        [Resource::Sound {
            name: "message1".into(),
            mode: SoundMode::Notification {
                tone: MessageTone::Mention2,
                volume: 25
            }
        }]
    );
    assert!(layers(&json!({"tone":"path.wav","volume":"110"})).is_empty());
    assert_eq!(
        layers(&json!({"zoom":"300","wheel":"50","invert":true})),
        [Resource::ViewerZoom(ViewerZoom {
            first: 300,
            wheel: 50,
            inverted: true
        })]
    );
    assert_eq!(
        layers(&json!({"palette":"berry","type":"windows"})).len(),
        2
    );
}
