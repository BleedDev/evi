//! Platform Indicators for Evi on Phoenix: which device someone is on, as one small icon with a
//! status dot, after names in chat and the member list and next to the badges on profiles.
//!
//! - Where from: Discord sends each person's status per device (`client_status`) with every presence:
//!   at sign-in, in a server's member list and as it changes. Your own come from your sessions.
//! - Drawn by Phoenix: Evi asks for a person's icon once and keeps it until it's invalidated, so only
//!   people whose icon was asked for are, and only when their device changes.

mod device;
mod events;
mod strings;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use device::{device_of, Device};
use evi_plugin::extensions::ui::{Decorate, Rendered};
use evi_plugin::extensions::stores::{StoreDomain, StoreFilter};
use evi_plugin::extensions::{Event, Handle, Reply, Resource};
use evi_plugin::*;
use serde::Deserialize;
use strings::t;

/// Where icons go: a registration's tag, its setting, the row and the place in it
const PLACES: [(u32, &str, Place, Slot); 3] = [
    (1, "showInChat", Place::ChatHeader, Slot::AfterBadges),
    (2, "showInMemberList", Place::MemberList, Slot::AfterBadges),
    (PROFILES, "showOnProfiles", Place::Profile, Slot::ProfileBadges),
];
const PROFILES: u32 = 3;
const LANGUAGE: u32 = 4;
/// Before Timezones' time, as on the desktop
const PRIORITY: i32 = 1;
/// People whose icon Evi keeps; past this they're all asked for again
const ASKED: usize = 4_000;
/// The timer that finds out who's a bot: reading that takes longer than a row may
const WHO: &str = "who";

/// Someone online: their device, and who says so (0 for Discord's own word, else a server's id). A
/// server says "offline" when they leave its view, not Discord, so that only counts once no one
/// else says they're online
struct Person {
    device: Option<Device>,
    from: Vec<u64>,
}

#[derive(Default)]
struct State {
    people: HashMap<u64, Person>,
    own: Option<Device>,
    /// Whose icon Evi was given
    asked: HashSet<u64>,
    /// Bots and people, as far as is known: bots get no icon in rows
    bots: HashMap<u64, bool>,
    /// Still to find out
    who: Vec<u64>,
}

impl State {
    /// A presence from `from`. Whether their icon changed
    fn presence(&mut self, p: &events::Presence, from: u64) -> bool {
        let Some(id) = p.id() else { return false };
        if p.bot() {
            self.bots.insert(id, true);
        }
        let before = self.people.get(&id).and_then(|p| p.device);
        if p.online() {
            let person = self.people.entry(id).or_insert(Person { device: None, from: Vec::new() });
            person.device = device_of(&p.client_status);
            if !person.from.contains(&from) {
                person.from.push(from);
            }
        } else if let Some(person) = self.people.get_mut(&id) {
            person.from.retain(|f| from != 0 && *f != from);
            if person.from.is_empty() {
                self.people.remove(&id);
            }
        }
        before != self.people.get(&id).and_then(|p| p.device)
    }
}

pub struct PlatformIndicators {
    evi: Evi,
    state: Mutex<State>,
    /// Held while that place shows icons: dropping one takes them away
    shown: Mutex<HashMap<u32, Handle>>,
    show_own: AtomicBool,
    _language: Option<Handle>,
}

impl PlatformIndicators {
    /// Evi asks for these people's icons again
    fn redraw(&self, ids: &[u64]) {
        if ids.is_empty() {
            return;
        }
        for handle in self.shown.lock().unwrap_or_else(|e| e.into_inner()).values() {
            for id in ids {
                let _ = handle.invalidate(Some(*id));
            }
        }
    }

    fn redraw_all(&self) {
        for handle in self.shown.lock().unwrap_or_else(|e| e.into_inner()).values() {
            let _ = handle.invalidate(None);
        }
    }

    /// Takes in presences, then asks for the icons that changed again
    fn apply<'a>(&self, presences: impl Iterator<Item = (u64, &'a events::Presence)>) {
        let changed: Vec<u64> = {
            let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let changed: Vec<u64> = presences.filter(|(from, p)| g.presence(p, *from)).filter_map(|(_, p)| p.id()).collect();
            changed.into_iter().filter(|id| g.asked.contains(id)).collect()
        };
        self.redraw(&changed);
    }

    fn sessions(&self, list: &[events::Session]) {
        let own = events::own_device(list);
        {
            let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if g.own == own {
                return;
            }
            g.own = own;
        }
        if let Some(me) = self.evi.account_id() {
            self.redraw(&[me.get()]);
        }
    }

    /// The icon after `id`'s name, empty for none. Asked while a row is drawn: never waits. Evi asks
    /// again after `Pass`
    fn icon(&self, tag: u32, id: u64) -> Reply {
        let me = self.evi.account_id().is_some_and(|me| me.get() == id);
        let Ok(mut g) = self.state.try_lock() else { return Reply::Pass };
        if g.asked.len() >= ASKED {
            g.asked.clear();
        }
        g.asked.insert(id);
        let device = if me {
            g.own.filter(|_| self.show_own.load(Ordering::Relaxed))
        } else {
            g.people.get(&id).and_then(|p| p.device)
        };
        let Some(device) = device else { return Reply::Render(Rendered::default()) };
        if !me && tag != PROFILES {
            match g.bots.get(&id) {
                Some(true) => return Reply::Render(Rendered::default()),
                Some(false) => {}
                None => {
                    if g.who.contains(&id) || self.evi.timer(WHO, 0) {
                        if !g.who.contains(&id) {
                            g.who.push(id);
                        }
                        return Reply::Pass;
                    }
                }
            }
        }
        // On profiles it's a picture among the badges
        let colour = if tag == PROFILES { "#949ba4" } else { "var(--icon-muted)" };
        Reply::Render(Rendered::svg_piece(device.words(), device.svg(colour), None))
    }

    fn is_bot(&self, id: u64) -> bool {
        #[derive(Deserialize)]
        struct User {
            #[serde(default)]
            bot: bool,
        }
        self.evi.user(&id.to_string()).and_then(|u| serde_json::from_str::<User>(&u).ok()).is_some_and(|u| u.bot)
    }
}

impl Plugin for PlatformIndicators {
    const EVENTS: &'static str = "READY,READY_SUPPLEMENTAL,PRESENCE_UPDATE,GUILD_MEMBER_LIST_UPDATE,GUILD_MEMBERS_CHUNK,SESSIONS_REPLACE";

    fn new(evi: Evi) -> Self {
        strings::follow(evi);
        let language = Resource::StoreSubscribe { store: StoreDomain::UserSettings, filter: StoreFilter::default() };
        PlatformIndicators { evi, state: Mutex::default(), shown: Mutex::default(), show_own: true.into(), _language: evi.register(LANGUAGE, language).ok() }
    }

    fn gateway(&self, event: &str, payload: &mut [u8]) {
        match event {
            "READY" => {
                let Some(d) = events::read::<events::Ready>(payload) else { return };
                self.apply(d.presences.iter().map(|p| (0, p)));
                self.sessions(&d.sessions);
            }
            "READY_SUPPLEMENTAL" => {
                let Some(d) = events::read::<events::Supplemental>(payload) else { return };
                self.apply(d.presences());
            }
            "PRESENCE_UPDATE" => {
                let Some(p) = events::read::<events::Presence>(payload) else { return };
                self.apply(std::iter::once((p.guild(), &p)));
            }
            "GUILD_MEMBER_LIST_UPDATE" => {
                let Some(d) = events::read::<events::MemberList>(payload) else { return };
                self.apply(d.presences());
            }
            "GUILD_MEMBERS_CHUNK" => {
                let Some(d) = events::read::<events::Chunk>(payload) else { return };
                self.apply(d.presences());
            }
            "SESSIONS_REPLACE" => {
                if let Some(list) = events::read::<Vec<events::Session>>(payload) {
                    self.sessions(&list);
                }
            }
            _ => {}
        }
    }

    fn timer(&self, id: &str) {
        if id != WHO {
            return;
        }
        let ids = std::mem::take(&mut self.state.lock().unwrap_or_else(|e| e.into_inner()).who);
        let known: Vec<(u64, bool)> = ids.iter().map(|id| (*id, self.is_bot(*id))).collect();
        self.state.lock().unwrap_or_else(|e| e.into_inner()).bots.extend(known);
        self.redraw(&ids);
    }

    fn settings(&self, json: &str) {
        let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
        let on = |key: &str| v.get(key).and_then(serde_json::Value::as_bool).unwrap_or(true);
        self.show_own.store(on("showOwn"), Ordering::Relaxed);
        {
            let mut shown = self.shown.lock().unwrap_or_else(|e| e.into_inner());
            for (tag, key, place, slot) in PLACES {
                if !on(key) {
                    shown.remove(&tag);
                } else if let std::collections::hash_map::Entry::Vacant(e) = shown.entry(tag) {
                    // Without asking whether Evi has the place: the one on profiles is ready after plugins start
                    match self.evi.register(tag, Resource::Decorator { target: Decorate::Person { place, slot }, priority: PRIORITY }) {
                        Ok(handle) => drop(e.insert(handle)),
                        Err(why) => self.evi.log(&format!("no icons in {}: {why:?}", place.name())),
                    }
                }
            }
        }
        self.redraw_all();
    }

    fn options(&self) -> Vec<Opt> {
        let switch = |key: &str, label, about| Opt::switch(key, t(label), t(about), true);
        vec![
            switch("showOnProfiles", "settings.showOnProfiles", "settings.showOnProfiles.description"),
            switch("showInChat", "settings.showInChat", "settings.showInChat.description"),
            switch("showInMemberList", "settings.showInMemberList", "settings.showInMemberList.description"),
            switch("showOwn", "settings.showOwn", "settings.showOwn.description"),
        ]
    }

    fn extension(&self, event: Event) -> Reply {
        match event {
            Event::Render { tag, id } => self.icon(tag, id),
            Event::StoreChanged { tag: LANGUAGE, .. } => {
                if strings::follow(self.evi) {
                    self.redraw_all();
                }
                Reply::Handled
            }
            // Another account's friends and servers
            Event::AccountChanged(_) => {
                strings::follow(self.evi);
                self.redraw_all();
                Reply::Handled
            }
            _ => Reply::Pass,
        }
    }
}

export!(PlatformIndicators);

#[cfg(test)]
mod tests {
    use super::device::{Kind, Status};
    use super::*;

    fn send(p: &PlatformIndicators, event: &str, d: &str) {
        p.gateway(event, &mut format!(r#"{{"t":"{event}","s":1,"op":0,"d":{d}}}"#).into_bytes());
    }

    fn device(p: &PlatformIndicators, id: u64) -> Option<(Kind, Status)> {
        p.state.lock().unwrap().people.get(&id).and_then(|p| p.device).map(|d| (d.kind, d.status))
    }

    /// The icon's words, asked as Evi does: again once it's known who's a bot
    fn icon(p: &PlatformIndicators, id: u64) -> Option<String> {
        let mut reply = p.extension(Event::Render { tag: 1, id });
        if reply == Reply::Pass {
            assert_eq!(Evi::timers_for_tests(), [(WHO.to_string(), 0)]);
            p.timer(WHO);
            reply = p.extension(Event::Render { tag: 1, id });
        }
        match reply {
            Reply::Render(r) => r.pieces.first().map(|p| p.text.clone()),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn follows_presences() {
        let p = PlatformIndicators::new(Evi::for_tests());
        send(&p, "READY_SUPPLEMENTAL", r#"{"guilds":[{"id":"50"}],"merged_presences":{
            "friends":[{"user_id":"7","status":"online","client_status":{"mobile":"online"}}],
            "guilds":[[{"user_id":"8","status":"idle","client_status":{"web":"idle"}}]]}}"#);
        assert_eq!(device(&p, 7), Some((Kind::Mobile, Status::Online)));
        assert_eq!(device(&p, 8), Some((Kind::Web, Status::Idle)));
        assert_eq!(icon(&p, 7).as_deref(), Some("Online on mobile"));
        assert_eq!(icon(&p, 9), None, "never heard of");
        send(&p, "PRESENCE_UPDATE", r#"{"user":{"id":"7"},"status":"dnd","client_status":{"desktop":"dnd","mobile":"idle"}}"#);
        assert_eq!(icon(&p, 7).as_deref(), Some("Do Not Disturb on desktop"));
        send(&p, "PRESENCE_UPDATE", r#"{"user":{"id":"7"},"status":"offline","client_status":{}}"#);
        assert_eq!(icon(&p, 7), None);
    }

    #[test]
    fn leaving_one_servers_view_isnt_going_offline() {
        let p = PlatformIndicators::new(Evi::for_tests());
        for guild in ["50", "51"] {
            send(&p, "PRESENCE_UPDATE", &format!(r#"{{"guild_id":"{guild}","user":{{"id":"7"}},"status":"online","client_status":{{"web":"online"}}}}"#));
        }
        send(&p, "PRESENCE_UPDATE", r#"{"guild_id":"50","user":{"id":"7"},"status":"offline","client_status":{}}"#);
        assert!(device(&p, 7).is_some(), "still online in 51");
        send(&p, "PRESENCE_UPDATE", r#"{"guild_id":"51","user":{"id":"7"},"status":"offline","client_status":{}}"#);
        assert_eq!(device(&p, 7), None);
        send(&p, "PRESENCE_UPDATE", r#"{"guild_id":"51","user":{"id":"7"},"status":"online","client_status":{"web":"online"}}"#);
        send(&p, "PRESENCE_UPDATE", r#"{"user":{"id":"7"},"status":"offline"}"#);
        assert_eq!(device(&p, 7), None, "Discord's own word is the person's");
    }

    #[test]
    fn member_lists_and_bots() {
        let p = PlatformIndicators::new(Evi::for_tests());
        send(&p, "GUILD_MEMBER_LIST_UPDATE", r#"{"guild_id":"50","ops":[
            {"op":"SYNC","range":[0,99],"items":[{"group":{"id":"online","count":1}},
                {"member":{"user":{"id":"7"},"presence":{"status":"online","client_status":{"embedded":"online"}}}},
                {"member":{"user":{"id":"9","bot":true},"presence":{"status":"online","client_status":{"web":"online"}}}}]},
            {"op":"UPDATE","index":3,"item":{"member":{"user":{"id":"8"},"presence":{"status":"idle","client_status":{"desktop":"idle"}}}}},
            {"op":"DELETE","index":4},{"op":"INVALIDATE","range":[100,199]}]}"#);
        assert_eq!(icon(&p, 7).as_deref(), Some("Online on a console"));
        assert_eq!(icon(&p, 8).as_deref(), Some("Idle on desktop"));
        assert_eq!(icon(&p, 9), None, "a bot");
        assert!(matches!(p.extension(Event::Render { tag: PROFILES, id: 9 }), Reply::Render(r) if r.pieces[0].text == "Online on the web"), "but on its profile");
        Evi::put_for_tests("user", "7070", r#"{"id":"7070","bot":true}"#);
        send(&p, "PRESENCE_UPDATE", r#"{"user":{"id":"7070"},"status":"online","client_status":{"web":"online"}}"#);
        assert_eq!(icon(&p, 7070), None, "a bot Discord doesn't say is one here");
    }

    /// `Evi::for_tests` has you as user 1
    #[test]
    fn your_own_devices() {
        let p = PlatformIndicators::new(Evi::for_tests());
        send(&p, "SESSIONS_REPLACE", r#"[{"session_id":"all","status":"dnd","active":true,"client_info":{"client":"unknown","os":"unknown"}},
            {"session_id":"a","status":"dnd","active":true,"client_info":{"client":"desktop","os":"windows"}},
            {"session_id":"b","status":"idle","active":false,"client_info":{"client":"mobile"}}]"#);
        assert_eq!(icon(&p, 1).as_deref(), Some("Do Not Disturb on desktop"));
        p.settings(r#"{"showOwn":false}"#);
        assert_eq!(icon(&p, 1), None);
        p.settings("{}");
        send(&p, "SESSIONS_REPLACE", r#"[{"session_id":"a","status":"invisible","client_info":{"client":"desktop"}}]"#);
        assert_eq!(icon(&p, 1), None, "invisible");
    }

    #[test]
    fn odd_events_change_nothing() {
        let p = PlatformIndicators::new(Evi::for_tests());
        for (event, d) in [("PRESENCE_UPDATE", "{}"), ("PRESENCE_UPDATE", r#"{"user":{"id":"x"},"status":"online"}"#), ("READY_SUPPLEMENTAL", "null"), ("SESSIONS_REPLACE", "{}"), ("GUILD_MEMBER_LIST_UPDATE", r#"{"ops":[{"op":"SYNC"}]}"#)] {
            send(&p, event, d);
        }
        assert!(p.state.lock().unwrap().people.is_empty());
    }
}
