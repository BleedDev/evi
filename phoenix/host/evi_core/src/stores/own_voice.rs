//! Where each signed-in account is in voice, and whether you chose to be there.
//!
//! Phoenix asks Discord for a channel with gateway op 4 (native_ui/voice_sent.rs), and Discord
//! answers with a `VOICE_STATE_UPDATE` for this session. An answer to something Phoenix asked for is
//! your own join or leave. One it didn't ask for is somebody moving you, and one for another session
//! is your phone. Mutes and reconnects ask for the channel you're already in, so nothing changes.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use evi_plugin::extensions::stores::VoiceState;
use serde_json::{json, Value};

const ANSWERED_WITHIN: Duration = Duration::from_secs(15);
/// After a new `READY`, Phoenix asks for the call it was in again
const RESTORED_WITHIN: Duration = Duration::from_secs(30);
const JUST_IN: Duration = Duration::from_secs(5 * 60);

/// The channels Phoenix asked for lately, None to leave voice. Apart from the accounts, so the
/// thread that asks never waits for an event being read.
static ASKED: Mutex<Asked> = Mutex::new(Asked { channels: Vec::new(), heard: false });

pub(super) struct Asked {
    channels: Vec<(Option<u64>, Instant)>,
    /// Evi hears what Phoenix asks for. Until then, leaving yourself looks like being taken out.
    heard: bool,
}

impl Asked {
    fn note(&mut self, channel: Option<u64>, at: Instant) {
        self.channels.retain(|(c, t)| *c != channel && at.duration_since(*t) < ANSWERED_WITHIN);
        self.channels.push((channel, at));
    }

    /// Whether Discord's `channel` answers one, which is then done
    fn answered(&mut self, channel: Option<u64>, at: Instant) -> bool {
        let asked = self.channels.iter().any(|(c, t)| *c == channel && at.duration_since(*t) < ANSWERED_WITHIN);
        self.channels.retain(|(c, _)| !asked || *c != channel);
        asked
    }
}

pub(super) fn asked<R>(f: impl FnOnce(&mut Asked) -> R) -> R {
    f(&mut ASKED.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Phoenix is sending an op 4 for this channel, None to leave voice
pub(crate) fn asks(channel: Option<u64>) {
    asked(|a| a.note(channel, Instant::now()));
}

pub(crate) fn hears_asks() {
    asked(|a| a.heard = true);
}

#[derive(Default)]
struct Account {
    session: Option<String>,
    now: Option<VoiceState>,
    /// `now` is from this Phoenix, not from another device
    here: bool,
    before_ready: Option<(u64, Instant)>,
}

impl Account {
    fn channel(&self) -> Option<u64> {
        self.now.as_ref().filter(|_| self.here)?.channel_id
    }
}

/// A voice channel you joined or left yourself (`channel` None)
#[derive(Debug, PartialEq)]
pub(super) struct Choice {
    pub(super) account: u64,
    guild: Option<u64>,
    channel: Option<u64>,
}

impl Choice {
    pub(super) fn data(&self) -> Value {
        let id = |id: Option<u64>| id.map(|id| id.to_string());
        json!({ "guild_id": id(self.guild), "channel_id": id(self.channel) })
    }
}

#[derive(Default)]
pub(super) struct Own {
    accounts: HashMap<u64, Account>,
    left: Left,
}

/// Where each account was taken out of, and when
#[derive(Default)]
struct Left(Vec<(u64, u64, Instant)>);

impl Left {
    fn note(&mut self, account: u64, channel: u64, at: Instant) {
        self.0.retain(|(a, c, t)| (*a, *c) != (account, channel) && at.duration_since(*t) < JUST_IN);
        self.0.push((account, channel, at));
    }

    fn forget(&mut self, account: u64) {
        self.0.retain(|(a, ..)| *a != account);
    }
}

impl Own {
    pub(super) fn signed_in(&mut self, account: u64, session: Option<String>, asked: &Asked, at: Instant) {
        let before = self.accounts.remove(&account).and_then(|a| a.channel());
        let hung_up = asked.channels.iter().any(|(c, t)| c.is_none() && at.duration_since(*t) < RESTORED_WITHIN);
        if let Some(channel) = before.filter(|_| asked.heard && !hung_up) {
            self.left.note(account, channel, at);
        }
        self.accounts.insert(account, Account { session, before_ready: before.map(|c| (c, at)), ..Default::default() });
    }

    pub(super) fn retain(&mut self, keep: impl Fn(u64) -> bool) {
        self.accounts.retain(|a, _| keep(*a));
    }

    pub(super) fn with_session(&self, session: &str) -> Option<u64> {
        self.accounts.iter().find(|(_, a)| a.session.as_deref() == Some(session)).map(|(id, _)| *id)
    }

    pub(super) fn channel(&self, account: u64) -> Option<u64> {
        self.accounts.get(&account)?.channel()
    }

    pub(super) fn just_in(&self, account: u64, channel: u64, at: Instant) -> bool {
        self.left.0.iter().any(|(a, c, t)| (*a, *c) == (account, channel) && at.duration_since(*t) < JUST_IN)
    }

    /// On whichever device you are
    pub(super) fn state(&self, account: u64) -> Option<&VoiceState> {
        self.accounts.get(&account)?.now.as_ref()
    }

    pub(super) fn update(&mut self, state: VoiceState, session: Option<&str>, asked: &mut Asked, at: Instant) -> Option<Choice> {
        let (id, guild) = (state.user_id, state.guild_id);
        let account = self.accounts.get_mut(&id)?;
        let ours = session == account.session.as_deref();
        if !ours && state.channel_id.is_none() {
            account.now = account.now.take().filter(|_| account.here);
            return None;
        }
        let was = account.channel();
        account.here = ours;
        account.now = state.channel_id.is_some().then_some(state);
        let channel = account.channel();
        let restored = channel.is_some()
            && account.before_ready.is_some_and(|(c, t)| Some(c) == channel && at.duration_since(t) < RESTORED_WITHIN);
        let chosen = ours && asked.answered(channel, at);
        if !ours || (chosen && was != channel) {
            // Wherever you were taken out of before, you've chosen since, here or on another device
            self.left.forget(id);
        } else if let Some(was) = was.filter(|&was| asked.heard && Some(was) != channel) {
            self.left.note(id, was, at);
        }
        (chosen && was != channel && !restored).then_some(Choice { account: id, guild, channel })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: u64 = 7;

    struct Phoenix {
        own: Own,
        asked: Asked,
    }

    impl Phoenix {
        fn new(session: &str, at: Instant) -> Self {
            let mut p = Self { own: Own::default(), asked: Asked { channels: Vec::new(), heard: true } };
            p.signs_in(session, at);
            p
        }

        fn signs_in(&mut self, session: &str, at: Instant) {
            self.own.signed_in(ME, Some(session.into()), &self.asked, at);
        }

        /// The channel of the choice plugins are told of
        fn hears(&mut self, session: &str, channel: Option<u64>, at: Instant) -> Option<Option<u64>> {
            let state = VoiceState { user_id: ME, guild_id: Some(10), channel_id: channel, ..Default::default() };
            self.own.update(state, Some(session), &mut self.asked, at).map(|c| {
                assert_eq!((c.account, c.guild), (ME, Some(10)));
                c.channel
            })
        }

        /// Here, and on any device
        fn channels(&self) -> [Option<u64>; 2] {
            [self.own.channel(ME), self.own.state(ME).and_then(|s| s.channel_id)]
        }
    }

    #[test]
    fn only_your_own_joins_and_leaves_count() {
        let t = Instant::now();
        let s = |n| t + Duration::from_secs(n);
        let mut p = Phoenix::new("pc", t);
        p.asked.note(Some(20), t);
        assert_eq!(p.hears("pc", Some(20), s(1)), Some(Some(20)), "you joined");
        p.asked.note(Some(20), s(2));
        assert_eq!(p.hears("pc", Some(20), s(3)), None, "you muted");
        assert_eq!(p.hears("pc", Some(30), s(4)), None, "a moderator moved you");
        p.asked.note(Some(30), s(5));
        assert_eq!(p.hears("pc", Some(30), s(6)), None, "you muted where you were moved");
        p.asked.note(Some(20), s(7));
        assert_eq!(p.hears("pc", Some(20), s(8)), Some(Some(20)), "you went back");
        assert_eq!(p.hears("pc", None, s(9)), None, "a moderator disconnected you");
        assert_eq!(p.channels(), [None, None]);
        assert!(p.own.just_in(ME, 20, s(10)) && !p.own.just_in(ME, 30, s(10)), "you left 30 yourself");
        assert!(!p.own.just_in(ME, 20, s(9) + JUST_IN) && !p.own.just_in(8, 20, s(10)));

        p.asked.note(Some(50), s(20));
        assert_eq!(p.hears("pc", Some(50), s(36)), None, "Discord never answered that one");
        assert_eq!(p.hears("pc", Some(60), s(38)), None, "moved again");
        assert!(p.own.just_in(ME, 50, s(39)));
        p.asked.note(None, s(40));
        assert_eq!(p.hears("pc", None, s(41)), Some(None), "you left");
        assert!(!p.own.just_in(ME, 50, s(42)) && !p.own.just_in(ME, 60, s(42)), "nothing brings you back after that");
    }

    #[test]
    fn your_phone_isnt_this_phoenix() {
        let t = Instant::now();
        let mut p = Phoenix::new("pc", t);
        p.asked.note(Some(20), t);
        p.hears("pc", Some(20), t);
        assert_eq!(p.hears("phone", None, t), None);
        assert_eq!(p.channels(), [Some(20), Some(20)], "another session leaving isn't this one");
        p.asked.note(Some(40), t);
        assert_eq!(p.hears("phone", Some(40), t), None, "your phone took over");
        assert_eq!(p.channels(), [None, Some(40)]);
        p.hears("phone", None, t);
        assert_eq!(p.channels(), [None, None]);
    }

    #[test]
    fn joining_on_your_phone_after_being_thrown_out_is_choosing() {
        let t = Instant::now();
        let mut p = Phoenix::new("pc", t);
        p.asked.note(Some(20), t);
        p.hears("pc", Some(20), t);
        p.hears("pc", None, t);
        assert!(p.own.just_in(ME, 20, t));
        p.hears("phone", Some(20), t);
        assert!(!p.own.just_in(ME, 20, t));
    }

    #[test]
    fn nothing_brings_you_back_while_leaving_cant_be_told_from_being_taken_out() {
        let t = Instant::now();
        let mut p = Phoenix::new("pc", t);
        p.asked.heard = false;
        p.hears("pc", Some(20), t);
        p.hears("pc", None, t);
        assert!(!p.own.just_in(ME, 20, t));
        p.hears("pc", Some(20), t);
        p.signs_in("next", t);
        assert!(!p.own.just_in(ME, 20, t));
    }

    #[test]
    fn hanging_up_during_a_reconnect_is_leaving() {
        let t = Instant::now();
        let mut p = Phoenix::new("one", t);
        p.asked.note(Some(20), t);
        p.hears("one", Some(20), t);
        p.signs_in("two", t);
        assert!(p.own.just_in(ME, 20, t), "the connection was lost");
        p.asked.note(Some(20), t);
        p.hears("two", Some(20), t);
        p.asked.note(None, t);
        p.signs_in("three", t);
        assert!(!p.own.just_in(ME, 20, t));
    }

    #[test]
    fn a_reconnect_restores_the_call_without_joining_it() {
        let t = Instant::now();
        let mut p = Phoenix::new("one", t);
        p.asked.note(Some(20), t);
        assert_eq!(p.hears("one", Some(20), t), Some(Some(20)));
        p.signs_in("two", t);
        assert_eq!(p.channels(), [None, None]);
        p.asked.note(Some(20), t);
        assert_eq!(p.hears("two", Some(20), t), None);
        assert_eq!(p.channels(), [Some(20), Some(20)]);
        p.asked.note(Some(30), t);
        assert_eq!(p.hears("two", Some(30), t), Some(Some(30)));
    }

    #[test]
    fn ids_are_text_as_discord_writes_them() {
        let left_a_call = Choice { account: ME, guild: None, channel: None };
        assert_eq!(left_a_call.data(), json!({ "guild_id": null, "channel_id": null }));
        assert_eq!(Choice { guild: Some(10), channel: Some(20), ..left_a_call }.data(), json!({ "guild_id": "10", "channel_id": "20" }));
    }
}
