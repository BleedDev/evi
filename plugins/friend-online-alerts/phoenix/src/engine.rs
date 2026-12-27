//! What counts as an alert, with the rules that keep it from being spam. No Discord here.
//!
//! - The first snapshot of someone is only a baseline: nobody "comes online" because this started.
//! - After Discord starts or reconnects, snapshots are taken in silently for a while, so the burst of
//!   presences it sends then isn't a wall of alerts.
//! - Coming back online soon after going offline isn't announced, and neither is the end of that
//!   session: a bad connection stays quiet until it settles.
//! - At most one alert of each kind per person in the cooldown.

use std::collections::HashMap;

use crate::strings::tv;

/// How long after a start or reconnect nothing is announced
pub const GRACE_MS: u64 = 15_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Online,
    Offline,
    Game,
    Stream,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Online => "online",
            Kind::Offline => "offline",
            Kind::Game => "game",
            Kind::Stream => "stream",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub online: bool,
    pub game: Option<String>,
    pub streaming: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Rules {
    pub offline: bool,
    pub game: bool,
    pub stream: bool,
    /// Online again within this long after going offline isn't announced; 0 announces it
    pub flap_ms: u64,
    pub cooldown_ms: u64,
}

impl Default for Rules {
    fn default() -> Self {
        Rules { offline: false, game: false, stream: false, flap_ms: 5 * 60_000, cooldown_ms: 2 * 60_000 }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Alert {
    pub kind: Kind,
    pub user: u64,
    pub game: Option<String>,
}

impl Alert {
    /// What it says, in Discord's language: the rest of the sentence after the name, and all of it
    pub fn say(&self, name: &str) -> (String, String) {
        let game = self.game.as_deref();
        let (body, text) = match (self.kind, game) {
            (Kind::Online, None) => ("alert.online", "alert.online.text"),
            (Kind::Online, Some(_)) => ("alert.onlineGame", "alert.onlineGame.text"),
            (Kind::Offline, _) => ("alert.offline", "alert.offline.text"),
            (Kind::Game, None) => ("alert.gameUnknown", "alert.gameUnknown.text"),
            (Kind::Game, Some(_)) => ("alert.game", "alert.game.text"),
            (Kind::Stream, None) => ("alert.stream", "alert.stream.text"),
            (Kind::Stream, Some(_)) => ("alert.streamGame", "alert.streamGame.text"),
        };
        let vars = [("name", name), ("game", game.unwrap_or_default())];
        (tv(body, &vars), tv(text, &vars))
    }
}

struct Person {
    now: Snapshot,
    offline_at: Option<u64>,
    /// This session came back from a short drop and wasn't announced
    silent: bool,
}

#[derive(Default)]
pub struct Engine {
    people: HashMap<u64, Person>,
    last: HashMap<(u64, Kind), u64>,
    quiet_until: u64,
}

impl Engine {
    pub fn grace(&mut self, at: u64) {
        self.quiet_until = self.quiet_until.max(at + GRACE_MS);
    }

    #[cfg(test)]
    pub fn without_grace(self) -> Self {
        Engine { quiet_until: 0, ..self }
    }

    pub fn forget(&mut self, user: u64) {
        self.people.remove(&user);
        self.last.retain(|(id, _), _| *id != user);
    }

    pub fn has(&self, user: u64) -> bool {
        self.people.contains_key(&user)
    }

    /// How someone is now, without an alert. When they left and what was said stay as they were
    pub fn seed(&mut self, user: u64, now: Snapshot, at: u64) {
        self.take(user, now, at, &Rules::default(), true);
    }

    /// Takes in how someone is now: the alerts it causes, usually none
    pub fn observe(&mut self, user: u64, next: Snapshot, at: u64, rules: &Rules) -> Vec<Alert> {
        self.take(user, next, at, rules, at < self.quiet_until)
    }

    fn take(&mut self, user: u64, next: Snapshot, at: u64, rules: &Rules, quiet: bool) -> Vec<Alert> {
        let next = if next.online { next } else { Snapshot::default() };
        let Some(person) = self.people.get_mut(&user) else {
            self.people.insert(user, Person { now: next, offline_at: None, silent: false });
            return Vec::new();
        };
        let before = std::mem::replace(&mut person.now, next.clone());
        let kinds = match (before.online, next.online) {
            (false, true) => {
                person.silent = person.offline_at.is_some_and(|gone| at.saturating_sub(gone) < rules.flap_ms);
                // What they're doing as they come online is part of that alert
                [(!person.silent).then_some(Kind::Online), None]
            }
            (true, false) => {
                person.offline_at = Some(at);
                [(!std::mem::take(&mut person.silent) && rules.offline).then_some(Kind::Offline), None]
            }
            (true, true) => [
                (rules.game && next.game.is_some() && next.game != before.game).then_some(Kind::Game),
                (rules.stream && next.streaming && !before.streaming).then_some(Kind::Stream),
            ],
            (false, false) => return Vec::new(),
        };
        let mut alerts = Vec::new();
        for kind in kinds.into_iter().flatten().filter(|_| !quiet) {
            if self.last.get(&(user, kind)).is_some_and(|last| at.saturating_sub(*last) < rules.cooldown_ms) {
                continue;
            }
            self.last.insert((user, kind), at);
            alerts.push(Alert { kind, user, game: next.game.clone() });
        }
        alerts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: u64 = 60_000;

    fn on() -> Snapshot {
        Snapshot { online: true, ..Default::default() }
    }
    fn playing(game: &str) -> Snapshot {
        Snapshot { online: true, game: Some(game.into()), streaming: false }
    }
    fn off() -> Snapshot {
        Snapshot::default()
    }
    fn all() -> Rules {
        Rules { offline: true, game: true, stream: true, ..Default::default() }
    }

    /// What `observe` says, with "Ada" for whoever it is
    fn see(e: &mut Engine, id: u64, now: Snapshot, at: u64, rules: &Rules) -> Vec<String> {
        e.observe(id, now, at, rules).iter().map(|a| a.say("Ada").1).collect()
    }

    const NOTHING: [String; 0] = [];

    #[test]
    fn the_first_look_is_only_a_baseline() {
        let mut e = Engine::default();
        assert_eq!(see(&mut e, 7, on(), 0, &all()), NOTHING);
        assert_eq!(see(&mut e, 7, off(), MIN, &all()), ["Ada went offline"]);
        assert_eq!(see(&mut e, 7, on(), 10 * MIN, &all()), ["Ada is online"]);
    }

    #[test]
    fn a_short_drop_is_quiet_to_its_end() {
        let mut e = Engine::default();
        e.seed(7, on(), 0);
        assert_eq!(see(&mut e, 7, off(), 0, &all()).len(), 1);
        assert_eq!(see(&mut e, 7, on(), MIN, &all()), NOTHING, "back within five minutes");
        assert_eq!(see(&mut e, 7, off(), 20 * MIN, &all()), NOTHING, "the end of that session");
        assert_eq!(see(&mut e, 7, on(), 40 * MIN, &all()).len(), 1);
        let mut e = Engine::default();
        e.seed(7, on(), 0);
        let rules = Rules { flap_ms: 0, cooldown_ms: 0, ..all() };
        assert_eq!(see(&mut e, 7, off(), 0, &rules).len(), 1);
        assert_eq!(see(&mut e, 7, on(), 1, &rules).len(), 1, "0 announces every time");
    }

    #[test]
    fn quiet_after_a_start() {
        let mut e = Engine::default();
        e.seed(7, off(), 0);
        e.grace(0);
        assert_eq!(see(&mut e, 7, on(), GRACE_MS - 1, &all()), NOTHING);
        assert_eq!(see(&mut e, 7, playing("Celeste"), GRACE_MS, &all()), ["Ada started playing Celeste"]);
    }

    #[test]
    fn a_look_without_alerts_keeps_when_they_left() {
        let mut e = Engine::default();
        e.seed(7, on(), 0);
        e.seed(7, off(), MIN);
        assert_eq!(see(&mut e, 7, on(), 2 * MIN, &all()), NOTHING, "gone for a minute");
        assert_eq!(see(&mut e, 7, playing("A"), 3 * MIN, &all()).len(), 1);
        e.seed(7, on(), 3 * MIN);
        assert_eq!(see(&mut e, 7, playing("B"), 4 * MIN, &all()), NOTHING, "the cooldown goes on");
        e.forget(7);
        assert!(!e.has(7));
        e.seed(7, on(), 4 * MIN);
        assert_eq!(see(&mut e, 7, playing("B"), 4 * MIN, &all()).len(), 1);
    }

    #[test]
    fn cooldown_is_per_person_and_kind() {
        let mut e = Engine::default();
        e.seed(7, on(), 0);
        e.seed(8, on(), 0);
        assert_eq!(see(&mut e, 7, playing("A"), 0, &all()).len(), 1);
        assert_eq!(see(&mut e, 7, playing("B"), MIN, &all()), NOTHING);
        assert_eq!(see(&mut e, 8, playing("A"), MIN, &all()).len(), 1);
        assert_eq!(see(&mut e, 7, Snapshot { streaming: true, ..playing("B") }, MIN, &all()), ["Ada started streaming B"]);
        assert_eq!(see(&mut e, 7, playing("C"), 3 * MIN, &all()).len(), 1);
    }

    #[test]
    fn a_game_and_a_stream_at_once_are_two_alerts() {
        let mut e = Engine::default();
        e.seed(7, on(), 0);
        assert_eq!(see(&mut e, 7, Snapshot { streaming: true, ..playing("A") }, 0, &all()), ["Ada started playing A", "Ada started streaming A"]);
    }

    #[test]
    fn only_what_was_asked_for() {
        let mut e = Engine::default();
        e.seed(7, off(), 0);
        let rules = Rules::default();
        assert_eq!(see(&mut e, 7, playing("Celeste"), 0, &rules), ["Ada is online, playing Celeste"]);
        assert_eq!(see(&mut e, 7, playing("Hades"), 9 * MIN, &rules), NOTHING);
        assert_eq!(see(&mut e, 7, off(), 10 * MIN, &rules), NOTHING);
    }
}
