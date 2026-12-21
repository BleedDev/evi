//! Server information in the existing server menu. Only an explicit click
//! may load the public widget. Keep one reduced result for this session.
use evi_plugin::{
    extensions::{
        menus::{Clip, Row},
        ui::{Menu, MenuEntry},
        Action, Event, Handle, MenuEvent, Reply, Resource,
    },
    links::{created_utc, menu_name},
    serde_json::{self, Value},
    Evi, Plugin, Request,
};
use std::{
    num::NonZeroU64,
    sync::Mutex,
    time::{Duration, Instant},
};
const MENU: u32 = 1;
const HOST: &str = "discord.com";
#[derive(Default)]
struct State {
    seq: u32,
    pending: Option<(u32, NonZeroU64)>,
    last: Option<(NonZeroU64, String, Instant)>,
}
fn widget(id: NonZeroU64, mut response: Value) -> Option<String> {
    if response["status"] != 200 {
        return None;
    }
    let body: Vec<u8> = serde_json::from_value(response.get_mut("body")?.take()).ok()?;
    let widget: Value = serde_json::from_slice(&body).ok()?;
    if widget["id"].as_str()?.parse::<NonZeroU64>().ok()? != id {
        return None;
    }
    let name = menu_name(widget["name"].as_str()?)?;
    let online = u32::try_from(widget["presence_count"].as_u64()?).ok()?;
    Some(format!("{name} · {online} online"))
}
fn request(id: NonZeroU64) -> Action {
    Action::Fetch {
        request: Request::get(format!("https://discord.com/api/v10/guilds/{id}/widget.json")),
        hosts: vec![HOST.to_owned()],
    }
}
pub struct ServerCard {
    evi: Evi,
    _menu: Option<Handle>,
    state: Mutex<State>,
}
impl Plugin for ServerCard {
    const HOSTS: &'static str = HOST;
    fn new(evi: Evi) -> Self {
        Self {
            evi,
            _menu: evi
                .register(MENU, Resource::Menu(MenuEntry::dynamic(Menu::Guild, "Server info")))
                .ok(),
            state: Mutex::default(),
        }
    }
    fn extension(&self, event: Event) -> Reply {
        let mut s = if matches!(event, Event::Menu { .. }) {
            let Ok(s) = self.state.try_lock() else { return Reply::Hidden };
            s
        } else {
            self.state.lock().unwrap()
        };
        match event {
            Event::Menu {
                tag: MENU,
                id,
                event: MenuEvent::Children,
                ..
            } => {
                let Some(id) = NonZeroU64::new(id) else { return Reply::Hidden };
                let mut rows = vec![
                    Row::group(format!("Created {}", created_utc(id)), Row::timestamps(id).into()),
                    Row::Copy(Clip::Id(id)),
                    Row::Copy(Clip::GuildWidget(id)),
                ];
                let result = s
                    .last
                    .as_ref()
                    .filter(|(last, _, at)| *last == id && at.elapsed() < Duration::from_secs(300));
                if s.pending.is_none() {
                    let text = result.map_or("Load public online count", |(_, summary, _)| summary.as_str());
                    rows.push(Row::command("widget", text).detail(if result.is_none() {
                        "discord.com · Reopen this menu for the result"
                    } else {
                        "Refresh from discord.com"
                    }));
                }
                return Reply::MenuTree(rows);
            }
            Event::MenuCommand {
                tag: MENU, id, command, ..
            } if command == "widget" && s.pending.is_none() => {
                let Some(id) = NonZeroU64::new(id) else { return Reply::Pass };
                s.seq = s.seq.wrapping_add(1);
                let tag = s.seq;
                s.pending = Some((tag, id));
                drop(s);
                if self.evi.perform(tag, request(id)).is_err() {
                    let mut s = self.state.lock().unwrap();
                    if s.pending == Some((tag, id)) {
                        s.pending = None;
                        s.last = Some((id, "Widget unavailable".into(), Instant::now()));
                    }
                }
            }
            Event::Completed { tag, result } => {
                let Some((expected, id)) = s.pending else { return Reply::Pass };
                if tag != expected {
                    return Reply::Pass;
                }
                s.pending = None;
                let summary = result
                    .ok()
                    .and_then(|v| widget(id, v))
                    .unwrap_or_else(|| "Widget unavailable".into());
                s.last = Some((id, summary, Instant::now()));
            }
            Event::AccountChanged(_) => {
                s.pending = None;
                s.last = None;
            }
            _ => return Reply::Pass,
        }
        Reply::Handled
    }
}
evi_plugin::export!(ServerCard);
#[test]
fn widget_summary_checks_subject_and_drops_member_data() {
    let body = br#"{"id":"78","name":"Example","presence_count":45,"members":[{"username":"not for display"}]}"#;
    let response = serde_json::json!({"status":200,"body":body.as_slice()});
    assert_eq!(
        widget(NonZeroU64::new(78).unwrap(), response.clone()).unwrap(),
        "Example · 45 online"
    );
    assert!(widget(NonZeroU64::MIN, response).is_none());
    assert!(widget(NonZeroU64::MIN, serde_json::json!({"status":403})).is_none());
    let Action::Fetch { request, .. } = request(NonZeroU64::MIN) else {
        panic!()
    };
    assert_eq!(request.url, "https://discord.com/api/v10/guilds/1/widget.json");
    assert!(request.headers.is_empty());
}
