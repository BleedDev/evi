//! What Spotify is playing, on any of your devices, through the Spotify account connected to Discord.
//!
//! Discord hands its own client a short-lived Spotify token for a connected account. The core asks
//! for it, keeps it in memory and asks Spotify's player with it; plugins only get the answer.
use super::rest::{self, HttpError};
use crate::plugins::services::rest::Request;
use serde_json::{json, Value};
use std::{
    io::Read,
    sync::{Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant},
};

/// Spotify's tokens last an hour
const TOKEN_FOR: Duration = Duration::from_secs(50 * 60);
/// How long "no Spotify account connected" is believed
const NONE_FOR: Duration = Duration::from_secs(60);
const DISCORD_WITHIN: Duration = Duration::from_secs(15);
const SPOTIFY_WITHIN: Duration = Duration::from_secs(10);
const LONGEST_ANSWER: u64 = 1 << 20;

struct CachedToken {
    account: u64,
    at: Instant,
    /// `None`: no Spotify account is connected
    token: Option<String>,
}

impl CachedToken {
    /// `refused`: the token Spotify no longer took
    fn usable(&self, account: u64, refused: Option<&str>, now: Instant) -> bool {
        let lasts = if self.token.is_some() { TOKEN_FOR } else { NONE_FOR };
        self.account == account && now.saturating_duration_since(self.at) < lasts && (refused.is_none() || self.token.as_deref() != refused)
    }
}

/// The last answer was an error: nobody is asked again before `until`
struct Failed {
    error: HttpError,
    until: Instant,
    in_a_row: u32,
}

const FIRST_WAIT: Duration = Duration::from_secs(5);
const LONGEST_WAIT: Duration = Duration::from_secs(300);
/// Of a wait Discord or Spotify asked for
const MOST_ASKED: Duration = Duration::from_secs(86_400);

struct Access {
    /// Goes up with every `reset`: what was asked for before one isn't kept after it
    gen: u64,
    cached: Option<CachedToken>,
    failed: Option<Failed>,
}

/// Held for moments only, never while something is asked for
static ACCESS: Mutex<Access> = Mutex::new(Access { gen: 0, cached: None, failed: None });

fn lock(access: &Mutex<Access>) -> MutexGuard<'_, Access> {
    access.lock().unwrap_or_else(|e| e.into_inner())
}

fn forget(access: &Mutex<Access>) {
    let mut a = lock(access);
    a.gen += 1;
    a.cached = None;
    a.failed = None;
}

/// Another account, or none
pub(crate) fn reset() {
    forget(&ACCESS);
}

pub(crate) fn available() -> bool {
    rest::available()
}

fn error(status: Option<u16>, retry_after_ms: Option<u64>, message: &str) -> HttpError {
    HttpError { status, code: None, retry_after_ms, message: message.into() }
}

/// The connected Spotify account's id, first one that's still allowed
fn connection(list: &Value) -> Option<&str> {
    list.as_array()?
        .iter()
        .filter(|c| c["type"] == "spotify" && c["revoked"].as_bool() != Some(true))
        .filter_map(|c| c["id"].as_str())
        // Dots alone would name another path, encoded or not
        .find(|id| !matches!(*id, "" | "." | ".."))
}

/// `s` as one part of a path
fn encoded(s: &str) -> String {
    s.bytes().fold(String::with_capacity(s.len()), |mut out, b| {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
        out
    })
}

fn token_path(connection: &str) -> String {
    format!("/users/@me/connections/spotify/{}/access-token", encoded(connection))
}

/// Asks Discord for the token, `None` when no Spotify account is connected
fn fetch(account: u64) -> Result<Option<String>, HttpError> {
    let get = |path: String| rest::ask_json(Some(account), Request { method: "GET", path, query: Vec::new(), body: None, reason: None }, DISCORD_WITHIN);
    let list = get("/users/@me/connections".into())?;
    let Some(id) = connection(&list) else { return Ok(None) };
    let answer = get(token_path(id))?;
    let token = answer["access_token"].as_str().filter(|t| !t.is_empty());
    token.map(|t| Some(t.to_owned())).ok_or_else(|| error(None, None, "Discord gave no Spotify access"))
}

/// The kept token, or a new one, which is kept only while nothing was reset meanwhile and `shown`
/// says the account is still the one on screen
fn token(
    access: &Mutex<Access>,
    account: u64,
    refused: Option<&str>,
    fetch: impl FnOnce(u64) -> Result<Option<String>, HttpError>,
    shown: impl FnOnce() -> bool,
) -> Result<Option<String>, HttpError> {
    let gen = {
        let mut a = lock(access);
        if let Some(c) = a.cached.as_ref().filter(|c| c.usable(account, refused, Instant::now())) {
            return Ok(c.token.clone());
        }
        a.cached = None;
        a.gen
    };
    let token = fetch(account)?;
    let shown = shown();
    let mut a = lock(access);
    if a.gen != gen || !shown {
        return Err(error(None, None, "you switched accounts"));
    }
    a.cached = Some(CachedToken { account, at: Instant::now(), token: token.clone() });
    Ok(token)
}

fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| ureq::AgentBuilder::new().timeout(SPOTIFY_WITHIN).redirects(0).build())
}

fn not_connected() -> Value {
    json!({ "connected": false, "is_playing": false, "progress_ms": 0, "age_ms": 0, "track": null })
}

/// Only what's needed of Spotify's answer: no device names, no context
fn playing(answer: &Value, age_ms: u64) -> Value {
    let item = &answer["item"];
    let is_track = |kind: &Value| kind.as_str().unwrap_or("track") == "track";
    let track = is_track(&answer["currently_playing_type"]) && is_track(&item["type"]) && item["name"].is_string();
    json!({
        "connected": true,
        "is_playing": answer["is_playing"].as_bool().unwrap_or(false),
        "progress_ms": answer["progress_ms"].as_u64().unwrap_or(0),
        "age_ms": age_ms,
        "track": track.then(|| json!({
            "id": item["id"].as_str(),
            "name": item["name"],
            "artists": item["artists"].as_array().map(|a| a.iter().filter_map(|a| a["name"].as_str()).collect::<Vec<_>>()).unwrap_or_default(),
            "album": item["album"]["name"].as_str().unwrap_or(""),
            "duration_ms": item["duration_ms"].as_u64().unwrap_or(0),
            "explicit": item["explicit"].as_bool().unwrap_or(false),
        })),
    })
}

/// What Spotify's answer comes to. `body` reads it, and says how old it is by then.
fn heard(status: u16, retry_after: Option<&str>, body: impl FnOnce() -> Option<(Value, u64)>) -> Result<Value, HttpError> {
    match status {
        200 => body().map(|(answer, age_ms)| playing(&answer, age_ms)).ok_or_else(|| error(None, None, "Spotify's answer couldn't be read")),
        // Nothing is on
        204 => Ok(playing(&Value::Null, 0)),
        401 => Err(error(Some(401), None, "Spotify didn't accept Discord's access")),
        429 => {
            let secs = retry_after.and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(30).clamp(1, 3_600);
            Err(error(Some(429), Some(secs * 1_000), "Spotify asks to wait"))
        }
        _ => Err(error(Some(status), None, "Spotify didn't say what's playing")),
    }
}

fn ask_spotify(token: &str) -> Result<Value, HttpError> {
    let asked = Instant::now();
    let answer = match agent().get("https://api.spotify.com/v1/me/player").set("Authorization", &format!("Bearer {token}")).call() {
        Ok(r) | Err(ureq::Error::Status(_, r)) => r,
        // Without the request's details: an error's text could hold them
        Err(ureq::Error::Transport(_)) => return Err(error(None, None, "Spotify couldn't be reached")),
    };
    let (status, wait) = (answer.status(), answer.header("Retry-After").map(str::to_owned));
    heard(status, wait.as_deref(), || {
        let body = serde_json::from_reader(answer.into_reader().take(LONGEST_ANSWER)).ok()?;
        // Spotify measured while the answer was on its way, about halfway
        Some((body, asked.elapsed().as_millis() as u64 / 2))
    })
}

/// Asks with a token, and once more with a new one when Spotify no longer takes it
fn with_renewal(
    mut token: impl FnMut(Option<&str>) -> Result<Option<String>, HttpError>,
    mut ask: impl FnMut(&str) -> Result<Value, HttpError>,
) -> Result<Value, HttpError> {
    let Some(first) = token(None)? else { return Ok(not_connected()) };
    match ask(&first) {
        Err(e) if e.status == Some(401) => {}
        done => return done,
    }
    match token(Some(&first))? {
        Some(new) => ask(&new),
        None => Ok(not_connected()),
    }
}

fn waits(mut error: HttpError, wait: Duration) -> HttpError {
    error.retry_after_ms = Some((wait.as_millis() as u64).max(1));
    error
}

/// `ask`, but not before the wait an error asked for is over, whichever plugin it was for: until then
/// that error is the answer. Without one, the waits get longer with every error in a row.
fn paced(access: &Mutex<Access>, now: impl Fn() -> Instant, ask: impl FnOnce() -> Result<Value, HttpError>) -> Result<Value, HttpError> {
    let gen = {
        let a = lock(access);
        if let Some(f) = &a.failed {
            let left = f.until.saturating_duration_since(now());
            if !left.is_zero() {
                return Err(waits(f.error.clone(), left));
            }
        }
        a.gen
    };
    let said = ask();
    let mut a = lock(access);
    if a.gen != gen {
        return said;
    }
    match said {
        Ok(playing) => {
            a.failed = None;
            Ok(playing)
        }
        Err(error) => {
            let in_a_row = a.failed.as_ref().map_or(0, |f| f.in_a_row);
            let wait = error.retry_after_ms.map_or_else(|| FIRST_WAIT.saturating_mul(1 << in_a_row.min(16)).min(LONGEST_WAIT), |ms| Duration::from_millis(ms).min(MOST_ASKED));
            a.failed = Some(Failed { error: error.clone(), until: now() + wait, in_a_row: in_a_row.saturating_add(1) });
            Err(waits(error, wait))
        }
    }
}

/// What `account`'s Spotify is playing, as the SDK's `DiscordOp::SpotifyPlayer` describes it. Only for
/// a worker thread.
pub(crate) fn player(account: u64) -> Result<Value, HttpError> {
    let shown = || crate::discord::confirmed() == Some(account);
    paced(&ACCESS, Instant::now, || with_renewal(|refused| token(&ACCESS, account, refused, fetch, shown), ask_spotify))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn empty() -> Mutex<Access> {
        Mutex::new(Access { gen: 0, cached: None, failed: None })
    }

    fn new(name: &str) -> Result<Option<String>, HttpError> {
        Ok(Some(name.into()))
    }

    #[test]
    fn a_token_from_before_reset_is_not_kept() {
        let access = empty();
        let old = token(&access, 1, None, |_| {
            // Would hang if the lock were held while Discord is asked
            forget(&access);
            new("old")
        }, || true);
        assert!(old.is_err(), "nor used");
        assert!(lock(&access).cached.is_none());
        assert_eq!(token(&access, 1, None, |_| new("new"), || true).unwrap().as_deref(), Some("new"));
        // The account changed, and its reset is still to come
        forget(&access);
        assert!(token(&access, 1, None, |_| new("old"), || false).is_err());
        assert!(lock(&access).cached.is_none());
    }

    #[test]
    fn a_token_is_kept_until_it_runs_out_or_is_refused() {
        let access = empty();
        let get = |account, refused, name| token(&access, account, refused, |_| new(name), || true).unwrap().unwrap();
        assert_eq!(get(1, None, "a"), "a");
        assert_eq!(get(1, None, "b"), "a");
        assert_eq!(get(1, Some("a"), "b"), "b", "Spotify no longer took it");
        assert_eq!(get(1, Some("a"), "c"), "b", "renewed already");
        assert_eq!(get(2, None, "d"), "d", "another account's");
        // A failed renewal leaves none
        assert!(token(&access, 2, Some("d"), |_| Err(error(Some(500), None, "")), || true).is_err());
        assert!(lock(&access).cached.is_none());

        let at = Instant::now();
        let kept = |token: Option<&str>| CachedToken { account: 1, at, token: token.map(str::to_owned) };
        assert!(kept(Some("a")).usable(1, None, at + TOKEN_FOR - Duration::from_secs(1)));
        assert!(!kept(Some("a")).usable(1, None, at + TOKEN_FOR));
        assert!(kept(None).usable(1, None, at + NONE_FOR - Duration::from_secs(1)));
        assert!(!kept(None).usable(1, None, at + NONE_FOR));
    }

    #[test]
    fn a_refused_token_is_renewed_once() {
        let run = |good: &str| {
            let asked = Cell::new(0);
            let out = with_renewal(
                |refused| new(if refused == Some("first") { "second" } else { "first" }),
                |t| {
                    asked.set(asked.get() + 1);
                    heard(if t == good { 204 } else { 401 }, None, || None)
                },
            );
            (out.map_err(|e| e.status), asked.get())
        };
        assert_eq!(run("first"), (Ok(playing(&Value::Null, 0)), 1));
        assert_eq!(run("second"), (Ok(playing(&Value::Null, 0)), 2));
        assert_eq!(run("none"), (Err(Some(401)), 2));
        // Any other error isn't the token's
        let mut asked = 0;
        assert!(with_renewal(|_| new("first"), |_| { asked += 1; heard(500, None, || None) }).is_err());
        assert_eq!(asked, 1);
        // Disconnected since
        assert_eq!(with_renewal(|refused| Ok(refused.is_none().then(|| "first".into())), |_| heard(401, None, || None)), Ok(not_connected()));
    }

    #[test]
    fn nobody_is_asked_again_before_the_wait_is_over() {
        let (access, now) = (empty(), Cell::new(Instant::now()));
        let ask = |said: Result<Value, HttpError>| {
            let asked = Cell::new(false);
            let out = paced(&access, || now.get(), || {
                asked.set(true);
                said
            });
            (asked.get(), out.map_err(|e| (e.status, e.retry_after_ms)))
        };
        let later = |ms| now.set(now.get() + Duration::from_millis(ms));
        let fails = |status, wait| Err(error(Some(status), wait, "no"));
        let on = playing(&Value::Null, 0);

        // Discord's or Spotify's own wait
        assert_eq!(ask(fails(429, Some(7_000))), (true, Err((Some(429), Some(7_000)))));
        later(3_000);
        assert_eq!(ask(Ok(on.clone())), (false, Err((Some(429), Some(4_000)))), "another plugin's turn, too soon");
        later(4_000);
        assert_eq!(ask(Ok(on.clone())), (true, Ok(on.clone())));
        // An error that names none: longer each time
        for wait in [5_000, 10_000, 20_000, 40_000, 80_000, 160_000, 300_000, 300_000] {
            assert_eq!(ask(fails(401, None)), (true, Err((Some(401), Some(wait)))));
            later(wait - 1);
            assert!(!ask(Ok(on.clone())).0);
            later(1);
        }
        assert!(ask(Ok(on.clone())).1.is_ok());
        assert_eq!(ask(fails(500, None)).1, Err((Some(500), Some(5_000))), "it starts over");
        // Another account has none of it, nor of what was asked for before
        forget(&access);
        assert_eq!(ask(Ok(on.clone())), (true, Ok(on.clone())));
        let old = paced(&access, || now.get(), || {
            forget(&access);
            fails(429, Some(9_000))
        });
        assert!(old.is_err());
        assert_eq!(ask(Ok(on.clone())), (true, Ok(on)));
    }

    #[test]
    fn spotifys_wait_is_passed_on() {
        let wait = |header| heard(429, header, || None).unwrap_err();
        assert_eq!((wait(Some("7")).status, wait(Some("7")).retry_after_ms), (Some(429), Some(7_000)));
        assert_eq!([None, Some("soon"), Some("0"), Some("90000")].map(|h| wait(h).retry_after_ms), [Some(30_000), Some(30_000), Some(1_000), Some(3_600_000)]);
        assert_eq!(heard(302, None, || None).unwrap_err().status, Some(302), "no redirect is followed");
        assert_eq!(heard(200, None, || None).unwrap_err().status, None);
    }

    #[test]
    fn finds_the_connected_account() {
        let list = json!([
            { "type": "steam", "id": "1" },
            { "type": "spotify", "id": "gone", "revoked": true },
            { "type": "spotify", "id": ".." },
            { "type": "spotify", "id": "here", "revoked": false },
        ]);
        assert_eq!(connection(&list), Some("here"));
        assert_eq!(connection(&json!([{ "type": "steam", "id": "1" }])), None);
        assert_eq!(connection(&Value::Null), None);
    }

    #[test]
    fn an_id_stays_one_part_of_the_path() {
        assert_eq!(encoded("Az09-._~"), "Az09-._~");
        assert_eq!(token_path("a/b?c#d %é"), "/users/@me/connections/spotify/a%2Fb%3Fc%23d%20%25%C3%A9/access-token");
    }

    fn song(is_playing: bool) -> Value {
        json!({
            "is_playing": is_playing, "progress_ms": 1234, "currently_playing_type": "track",
            "device": { "name": "Someone's phone" },
            "item": { "id": "abc", "type": "track", "name": "Song", "duration_ms": 200000, "explicit": true, "album": { "name": "LP" }, "artists": [{ "name": "A" }, { "name": "B" }] },
        })
    }

    #[test]
    fn a_plugin_gets_the_song_and_nothing_else() {
        for on in [true, false] {
            assert_eq!(heard(200, None, || Some((song(on), 40))).unwrap(), json!({
                "connected": true, "is_playing": on, "progress_ms": 1234, "age_ms": 40,
                "track": { "id": "abc", "name": "Song", "artists": ["A", "B"], "album": "LP", "duration_ms": 200000, "explicit": true },
            }));
        }
        // A file of your own has no id
        let mut local = song(true);
        local["item"]["id"] = Value::Null;
        let track = &playing(&local, 0)["track"];
        assert!(track["id"].is_null() && track["name"] == "Song");
    }

    #[test]
    fn what_isnt_a_track_has_none() {
        let episode = json!({ "is_playing": true, "progress_ms": 5, "currently_playing_type": "episode", "item": { "name": "Talk", "type": "episode" } });
        let ad = json!({ "is_playing": true, "progress_ms": 5, "currently_playing_type": "ad", "item": null });
        let untold = json!({ "is_playing": true, "progress_ms": 5, "item": { "name": "Talk", "type": "episode" } });
        for other in [episode, ad, untold] {
            assert_eq!(playing(&other, 9), json!({ "connected": true, "is_playing": true, "progress_ms": 5, "age_ms": 9, "track": null }));
        }
    }

    #[test]
    fn with_nothing_on_every_field_is_there() {
        assert_eq!(heard(204, None, || None).unwrap(), json!({ "connected": true, "is_playing": false, "progress_ms": 0, "age_ms": 0, "track": null }));
        let none = with_renewal(|_| Ok(None), |_| panic!("Spotify was asked")).unwrap();
        assert_eq!(none, json!({ "connected": false, "is_playing": false, "progress_ms": 0, "age_ms": 0, "track": null }));
    }
}
