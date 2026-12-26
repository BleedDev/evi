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

/// The channels Phoenix asked for lately, None to leave voice. Apart from the accounts, so the
/// thread that asks never waits for an event being read.
static ASKED: Mutex<Asked> = Mutex::new(Asked(Vec::new()));

pub(super) struct Asked(Vec<(Option<u64>, Instant)>);

impl Asked {
    fn note(&mut self, channel: Option<u64>, at: Instant) {
        self.0.retain(|(c, t)| *c != channel && at.duration_since(*t) < ANSWERED_WITHIN);
        self.0.push((channel, at));
    }

    /// Whether Discord's `channel` answers one, which is then done
    fn answered(&mut self, channel: Option<u64>, at: Instant) -> bool {
        let asked = self.0.iter().any(|(c, t)| *c == channel && at.duration_since(*t) < ANSWERED_WITHIN);
        self.0.retain(|(c, _)| !asked || *c != channel);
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
pub(super) struct Own(HashMap<u64, Account>);

impl Own {
    pub(super) fn signed_in(&mut self, account: u64, session: Option<String>, at: Instant) {
        let before = self.0.remove(&account).and_then(|a| a.channel());
        self.0.insert(account, Account { session, before_ready: before.map(|c| (c, at)), ..Default::default() });
    }

    pub(super) fn retain(&mut self, keep: impl Fn(u64) -> bool) {
        self.0.retain(|a, _| keep(*a));
    }

    /// On whichever device you are
    pub(super) fn state(&self, account: u64) -> Option<&VoiceState> {
        self.0.get(&account)?.now.as_ref()
    }

    pub(super) fn update(&mut self, state: VoiceState, session: Option<&str>, asked: &mut Asked, at: Instant) -> Option<Choice> {
        let (id, guild) = (state.user_id, state.guild_id);
        let account = self.0.get_mut(&id)?;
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
            let mut p = Self { own: Own::default(), asked: Asked(Vec::new()) };
            p.signs_in(session, at);
            p
        }

        fn signs_in(&mut self, session: &str, at: Instant) {
            self.own.signed_in(ME, Some(session.into()), at);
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
            [self.own.0[&ME].channel(), self.own.state(ME).and_then(|s| s.channel_id)]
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

        p.asked.note(Some(50), s(20));
        assert_eq!(p.hears("pc", Some(50), s(36)), None, "Discord never answered that one");
        p.asked.note(None, s(40));
        assert_eq!(p.hears("pc", None, s(41)), Some(None), "you left");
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
