//! What counts as an alert, with the rules that keep it from being spam. No Discord here.
//!
//! - The first snapshot of someone is only a baseline: nobody "comes online" because this started.
//! - After Discord starts or reconnects, snapshots are taken in silently for a while, so the burst of
//!   presences it sends then isn't a wall of alerts.
//! - Coming back online soon after going offline isn't announced, and neither is the end of that
//!   session: a bad connection stays quiet until it settles.
//! - At most one alert of each kind per person in the cooldown.

use std::collections::HashMap;

/// How long after a start or reconnect nothing is announced
pub const GRACE_MS: u64 = 15_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Online,
    Offline,
    Game,
    Stream,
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
    /// "Ada is online, playing Celeste"
    pub fn text(&self, name: &str) -> String {
        let game = self.game.as_deref();
        match (self.kind, game) {
            (Kind::Online, None) => format!("{name} is online"),
            (Kind::Online, Some(g)) => format!("{name} is online, playing {g}"),
            (Kind::Offline, _) => format!("{name} went offline"),
            (Kind::Game, g) => format!("{name} started playing {}", g.unwrap_or("a game")),
            (Kind::Stream, None) => format!("{name} started streaming"),
            (Kind::Stream, Some(g)) => format!("{name} started streaming {g}"),
        }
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

    pub fn forget(&mut self, user: u64) {
        self.people.remove(&user);
        self.last.retain(|(id, _), _| *id != user);
    }

    /// How someone is now, without an alert
    pub fn baseline(&mut self, user: u64, now: Snapshot) {
        self.people.insert(user, Person { now, offline_at: None, silent: false });
    }

    /// Takes in how someone is now: the alert it causes, if any
    pub fn observe(&mut self, user: u64, next: Snapshot, at: u64, rules: &Rules) -> Option<Alert> {
        let next = if next.online { next } else { Snapshot::default() };
        let Some(person) = self.people.get_mut(&user) else {
            self.baseline(user, next);
            return None;
        };
        let quiet = at < self.quiet_until;
        let before = std::mem::replace(&mut person.now, next.clone());
        let kind = match (before.online, next.online) {
            (false, true) => {
                person.silent = person.offline_at.is_some_and(|gone| at.saturating_sub(gone) < rules.flap_ms);
                // What they're doing as they come online is part of that alert
                (!person.silent).then_some(Kind::Online)
            }
            (true, false) => {
                person.offline_at = Some(at);
                (!std::mem::take(&mut person.silent) && rules.offline).then_some(Kind::Offline)
            }
            (true, true) if rules.stream && next.streaming && !before.streaming => Some(Kind::Stream),
            (true, true) if rules.game && next.game.is_some() && next.game != before.game => Some(Kind::Game),
            _ => None,
        }?;
        if quiet || self.last.get(&(user, kind)).is_some_and(|last| at.saturating_sub(*last) < rules.cooldown_ms) {
            return None;
        }
        self.last.insert((user, kind), at);
        Some(Alert { kind, user, game: next.game })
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

    #[test]
    fn the_first_look_is_only_a_baseline() {
        let mut e = Engine::default();
        assert_eq!(e.observe(7, on(), 0, &all()), None);
        assert_eq!(e.observe(7, off(), MIN, &all()).map(|a| a.kind), Some(Kind::Offline));
        assert_eq!(e.observe(7, on(), 10 * MIN, &all()).map(|a| a.text("Ada")), Some("Ada is online".into()));
    }

    #[test]
    fn a_short_drop_is_quiet_to_its_end() {
        let mut e = Engine::default();
        e.baseline(7, on());
        assert!(e.observe(7, off(), 0, &all()).is_some());
        assert_eq!(e.observe(7, on(), MIN, &all()), None, "back within five minutes");
        assert_eq!(e.observe(7, off(), 20 * MIN, &all()), None, "the end of that session");
        assert!(e.observe(7, on(), 40 * MIN, &all()).is_some());
        let mut e = Engine::default();
        e.baseline(7, on());
        let rules = Rules { flap_ms: 0, cooldown_ms: 0, ..all() };
        assert!(e.observe(7, off(), 0, &rules).is_some());
        assert!(e.observe(7, on(), 1, &rules).is_some(), "0 announces every time");
    }

    #[test]
    fn quiet_after_a_start() {
        let mut e = Engine::default();
        e.baseline(7, off());
        e.grace(0);
        assert_eq!(e.observe(7, on(), GRACE_MS - 1, &all()), None);
        assert_eq!(e.observe(7, playing("Celeste"), GRACE_MS, &all()).map(|a| a.text("Ada")), Some("Ada started playing Celeste".into()));
    }

    #[test]
    fn cooldown_is_per_person_and_kind() {
        let mut e = Engine::default();
        e.baseline(7, on());
        e.baseline(8, on());
        assert!(e.observe(7, playing("A"), 0, &all()).is_some());
        assert_eq!(e.observe(7, playing("B"), MIN, &all()), None);
        assert!(e.observe(8, playing("A"), MIN, &all()).is_some());
        assert!(e.observe(7, Snapshot { streaming: true, ..playing("B") }, MIN, &all()).is_some_and(|a| a.text("Ada") == "Ada started streaming B"));
        assert!(e.observe(7, playing("C"), 3 * MIN, &all()).is_some());
    }

    #[test]
    fn only_what_was_asked_for() {
        let mut e = Engine::default();
        e.baseline(7, off());
        let rules = Rules::default();
        assert_eq!(e.observe(7, playing("Celeste"), 0, &rules).map(|a| a.text("Ada")), Some("Ada is online, playing Celeste".into()));
        assert_eq!(e.observe(7, playing("Hades"), 9 * MIN, &rules), None);
        assert_eq!(e.observe(7, off(), 10 * MIN, &rules), None);
    }
}
