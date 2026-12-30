//! `Evi::voice`'s joins and leaves, run by Phoenix itself for the account it shows, in front or
//! not: you can be moved while you're in a game.
//!
//! Joining turns a microphone on. With your yes, given once, a plugin may bring you back to a channel
//! you were taken out of within the last few minutes, never one you left yourself, or take you where
//! your press was about (`host::Subject`): the channel of the person whose icon or menu it was, or the
//! channel whose menu it was. Any other channel it may only ask for right after a press on something
//! of its, and Evi asks you about it by name each time. Phoenix keeps you muted if you were.
use super::{consent::{self, Consent}, review, Ticket};
use crate::{host::{HostCtx, Subject}, native_ui::client_ops, stores};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub(crate) static VOICE: Consent = Consent {
    file: "voice-access.json",
    row: "evi.voice-access",
    title: "Joining voice",
    icon: "mic",
    short: "Joins voice for you",
    can: |_| vec!["Join and leave voice channels, where people can hear you".into()],
    refused: "It can't bring you into a voice channel or disconnect you.",
    scope: |_| "",
    bit: 4,
    answers: Mutex::new(None),
};

pub(crate) static RETURN: Consent = Consent {
    file: "voice-return-access.json",
    row: "evi.voice-return-access",
    title: "Putting you back in voice",
    icon: "mic",
    short: "Puts you back in voice",
    can: |_| vec!["Rejoin the channel you were just moved out of or disconnected from".into()],
    refused: "It can't put you back in a voice channel.",
    scope: |_| "",
    bit: 256,
    answers: Mutex::new(None),
};

/// Plugins hear of a move before Phoenix does. A join before that would be for the channel Phoenix
/// still thinks it's in.
const PHOENIX_CATCHES_UP: Duration = Duration::from_millis(500);
const GAP: Duration = Duration::from_secs(3);
const WINDOW: Duration = Duration::from_secs(5 * 60);
const MOST: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    Join { channel: u64 },
    Leave,
}

impl Change {
    /// `Voice::line`'s "join" and "leave". Muting needed Phoenix's accessibility tree (pages.rs).
    pub(crate) fn parse(line: &str) -> Option<Self> {
        let parts: Vec<&str> = line.split(evi_plugin::LABEL_SEP).collect();
        match parts[..] {
            ["join", guild, channel] if guild.is_empty() || crate::discord::id(guild).is_some() => {
                Some(Self::Join { channel: crate::discord::id(channel)? })
            }
            ["leave"] => Some(Self::Leave),
            _ => None,
        }
    }
}

/// When each plugin last changed something
#[derive(Default)]
struct Limits(HashMap<String, VecDeque<Instant>>);

impl Limits {
    fn admit(&mut self, plugin: &str, now: Instant) -> bool {
        let changes = self.0.entry(plugin.into()).or_default();
        changes.retain(|t| now.duration_since(*t) < WINDOW);
        let free = changes.len() < MOST && changes.back().is_none_or(|t| now.duration_since(*t) >= GAP);
        if free {
            changes.push_back(now);
        }
        free
    }
}

static LIMITS: Mutex<Option<Limits>> = Mutex::new(None);

/// Whether a plugin may have this change now, whatever you allowed it in general. True when Evi has
/// to ask you about the channel itself.
fn admit(ctx: &HostCtx, just_in: bool, change: Change, channel_of: impl Fn(u64) -> Option<u64>) -> Result<bool, &'static str> {
    let mut unknown = false;
    if let (Change::Join { channel }, false) = (change, just_in) {
        let about = ctx.take_press_about().ok_or("you weren't just taken out of that channel, and pressed nothing in the plugin")?;
        let meant = about.and_then(|about| match about {
            Subject::Person(user) => channel_of(user),
            Subject::Channel(its) => Some(its),
        });
        unknown = meant != Some(channel);
    }
    let mut limits = LIMITS.lock().unwrap_or_else(|e| e.into_inner());
    limits.get_or_insert_with(Limits::default).admit(&ctx.id, Instant::now()).then_some(unknown).ok_or("too many voice changes in a short time")
}

/// False when it won't happen. True is also given while Evi asks you, the first time.
pub(crate) fn request(ctx: &Arc<HostCtx>, change: Change) -> bool {
    match start(ctx, change) {
        Ok(()) => true,
        Err(why) => {
            crate::log(&format!("{}: no voice change: {why}", ctx.id));
            false
        }
    }
}

fn needed(ctx: &HostCtx, just_in: bool) -> &'static Consent {
    if just_in && RETURN.listed(ctx) { &RETURN } else { &VOICE }
}

fn start(ctx: &Arc<HostCtx>, change: Change) -> Result<(), &'static str> {
    if !client_ops::available() {
        return Err("it doesn't work on this Phoenix");
    }
    let account = crate::discord::confirmed().ok_or("no account is shown")?;
    let current = stores::own_channel(account);
    let just_in = match change {
        Change::Join { channel } if current == Some(channel) => return Ok(()),
        Change::Leave if current.is_none() => return Ok(()),
        Change::Join { channel } => stores::just_in(account, channel),
        Change::Leave => false,
    };
    let consent = needed(ctx, just_in);
    let answer = consent.answer(ctx);
    if answer == Some(false) {
        return Err("you didn't allow it");
    }
    let unknown = admit(ctx, just_in, change, stores::voice_channel)?;
    if let (Change::Join { channel }, true) = (change, unknown) {
        return ask_about(ctx, account, current, channel);
    }
    let wait = if just_in { PHOENIX_CATCHES_UP } else { Duration::ZERO };
    if answer == Some(true) {
        let ticket = Ticket::capture(ctx).map_err(|_| "the account is changing")?;
        let ctx = ctx.clone();
        // Phoenix's operation takes its own locks, which a plugin's callback may be under
        return std::thread::Builder::new()
            .name("evi voice".into())
            .spawn(move || {
                std::thread::sleep(wait);
                run(&ctx, ticket, account, current, change)
            })
            .map(|_| ())
            .map_err(|_| "no thread");
    }
    consent
        .ask(ctx, move |ctx, ticket, yes| {
            if yes {
                run(ctx, ticket, account, current, change);
            }
        })
        .map_err(|_| "Evi can't ask you now")
}

fn ask_about(ctx: &Arc<HostCtx>, account: u64, current: Option<u64>, channel: u64) -> Result<(), &'static str> {
    let ticket = Ticket::capture(ctx).map_err(|_| "the account is changing")?;
    let ctx = ctx.clone();
    std::thread::Builder::new()
        .name("evi voice".into())
        .spawn(move || {
            let valid = || ticket.valid(&ctx) && ctx.is_alive();
            let body = format!("{} wants to take you to {}. People there hear you unless you're muted.", consent::name(&ctx.id), place(channel));
            let Ok(question) = review::confirm(&ctx, "Join a voice channel?".into(), body, "Join", false) else {
                crate::log(&format!("{}: Evi couldn't ask about joining a voice channel", ctx.id));
                return;
            };
            if question.answer(consent::ASK_FOR, valid) == Some(true) {
                run(&ctx, ticket, account, current, Change::Join { channel });
            }
        })
        .map(|_| ())
        .map_err(|_| "no thread")
}

/// A channel as a question may name it, by what Phoenix knows of it
fn place(channel: u64) -> String {
    let name = |kind: &str, id: &str| {
        let known: serde_json::Value = serde_json::from_str(&stores::legacy_lookup(kind, id)?).ok()?;
        let name: String = known["name"].as_str()?.chars().take(60).collect();
        let shown = !name.trim().is_empty() && review::plain(&name);
        shown.then(|| (name, known["guild_id"].as_str().map(str::to_owned)))
    };
    match name("channel", &channel.to_string()) {
        Some((channel, Some(guild))) => match name("guild", &guild) {
            Some((guild, _)) => format!("{channel} in {guild}"),
            None => channel,
        },
        Some((channel, None)) => channel,
        None => "a voice channel Evi doesn't know the name of".into(),
    }
}

/// `was`: where you were when the plugin asked. If you've gone somewhere since, that stands.
fn run(ctx: &Arc<HostCtx>, ticket: Ticket, account: u64, was: Option<u64>, change: Change) {
    if stores::own_channel(account) != was || !ticket.valid(ctx) || crate::discord::confirmed() != Some(account) || !ctx.is_alive() {
        return;
    }
    let (what, done) = match change {
        Change::Join { channel } => ("join the voice channel", client_ops::join_voice(channel)),
        Change::Leave => ("leave voice", client_ops::leave_voice()),
    };
    match done {
        Ok(()) => crate::log(&format!("{}: asked Phoenix to {what}", ctx.id)),
        Err(e) => {
            crate::log(&format!("{}: Phoenix didn't {what}: {e}", ctx.id));
            crate::notices::plugin(&ctx.id, &format!("Couldn't {what}"), "", "info", false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use evi_plugin::Voice;

    #[test]
    fn reads_the_lines_the_sdk_writes() {
        assert_eq!(Change::parse(&Voice::join(Some("10"), "20").line()), Some(Change::Join { channel: 20 }));
        assert_eq!(Change::parse(&Voice::join(None, "30").line()), Some(Change::Join { channel: 30 }));
        assert_eq!(Change::parse(&Voice::Leave.line()), Some(Change::Leave));
        assert_eq!(Change::parse(&Voice::Mute(true).line()), None);
        for bad in [Voice::join(Some("x"), "20"), Voice::join(None, ""), Voice::join(None, "0"), Voice::join(None, "2/../3")] {
            assert_eq!(Change::parse(&bad.line()), None);
        }
    }

    #[test]
    fn putting_you_back_allows_nothing_else() {
        let plugin = |listed: &[&str]| {
            let ctx = HostCtx::new("voice-return-test");
            let _ = ctx.consent.set(listed.iter().map(|p| (p.to_string(), String::new())).collect());
            ctx
        };
        let returns = plugin(&["voice-return"]);
        assert!(std::ptr::eq(needed(&returns, true), &RETURN));
        assert_eq!(needed(&returns, false).answer(&returns), Some(false), "any other channel, and leaving");
        for joins in [plugin(&["voice"]), HostCtx::new("voice-legacy-test")] {
            assert!(std::ptr::eq(needed(&joins, true), &VOICE) && std::ptr::eq(needed(&joins, false), &VOICE));
        }
    }

    #[test]
    fn joins_need_a_channel_you_were_in_or_a_press() {
        let plugin = |id: &str| HostCtx::new(&format!("voice-policy-{id}"));
        let join = Change::Join { channel: 5 };
        let admit = |ctx: &HostCtx, just_in, change| super::admit(ctx, just_in, change, |user| (user == 42).then_some(5));
        assert_eq!(admit(&plugin("back"), true, join), Ok(false), "back where you were");
        assert_eq!(admit(&plugin("leave"), false, Change::Leave), Ok(false));
        assert!(admit(&plugin("made-up"), false, join).is_err());
        let pressed = plugin("pressed");
        pressed.pressed();
        assert!(admit(&plugin("other"), false, join).is_err(), "another plugin's button");
        assert_eq!(admit(&pressed, false, join), Ok(true), "Evi asks about that channel");
        assert!(admit(&pressed, false, join).unwrap_err().contains("pressed nothing"), "one press, one channel");
        let (other, person, its) = (Change::Join { channel: 6 }, Subject::Person, Subject::Channel);
        for (id, about, change, asks) in [
            ("theirs", person(42), join, false), ("not-theirs", person(42), other, true), ("nowhere", person(43), join, true),
            ("this-one", its(5), join, false), ("another", its(5), other, true),
        ] {
            let clicked = plugin(id);
            clicked.pressed_about(Some(about));
            assert_eq!(admit(&clicked, false, change), Ok(asks), "{id}");
        }
        let late = plugin("late");
        late.pressed();
        late.age_press(Duration::from_secs(60));
        assert!(admit(&late, false, join).is_err());
    }

    #[test]
    fn changes_are_spaced_and_counted_for_each_plugin() {
        let t = Instant::now();
        let mut l = Limits::default();
        assert!(l.admit("a", t));
        assert!(!l.admit("a", t + Duration::from_secs(1)));
        assert!(l.admit("b", t + Duration::from_secs(1)));
        for n in 1..MOST {
            assert!(l.admit("a", t + GAP * n as u32));
        }
        assert!(!l.admit("a", t + GAP * MOST as u32));
        assert!(l.admit("a", t + WINDOW), "the first one is forgotten");
    }

    #[test]
    fn nothing_starts_without_phoenix() {
        let ctx = HostCtx::new("voice-request-test");
        assert!(!request(&ctx, Change::Leave) && !request(&ctx, Change::Join { channel: 5 }));
    }
}
