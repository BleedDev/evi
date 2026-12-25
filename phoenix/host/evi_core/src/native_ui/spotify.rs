//! What Spotify is playing, on any of your devices, through the Spotify account connected to Discord.
//!
//! Discord hands its own client a short-lived Spotify token for a connected account. The core asks
//! for it, keeps it in memory and asks Spotify's player with it; plugins only get the answer.
use super::messages_http::{self, HttpOpError};
use serde_json::{json, Value};
use std::{
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

/// Spotify's tokens last an hour
const TOKEN_FOR: Duration = Duration::from_secs(50 * 60);
/// How long "no Spotify account connected" is believed
const NONE_FOR: Duration = Duration::from_secs(60);

struct Access {
    account: u64,
    at: Instant,
    /// `None`: no Spotify account is connected
    token: Option<String>,
}

static ACCESS: Mutex<Option<Access>> = Mutex::new(None);

fn error(status: Option<u16>, retry_after_ms: Option<u64>, message: impl Into<String>) -> HttpOpError {
    HttpOpError { status, code: None, retry_after_ms, message: message.into() }
}

pub(crate) fn reset() {
    *ACCESS.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// The connected Spotify account's id, first one that's still allowed
fn connection(list: &Value) -> Option<String> {
    list.as_array()?
        .iter()
        .find(|c| c["type"] == "spotify" && c["revoked"].as_bool() != Some(true))
        .and_then(|c| c["id"].as_str())
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

fn token(account: u64, renew: bool) -> Result<Option<String>, HttpOpError> {
    let mut access = ACCESS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(a) = access.as_ref().filter(|a| !renew && a.account == account) {
        if a.at.elapsed() < if a.token.is_some() { TOKEN_FOR } else { NONE_FOR } {
            return Ok(a.token.clone());
        }
    }
    *access = None;
    let list = messages_http::get_json("/users/@me/connections".into())?;
    let token = match connection(&list) {
        None => None,
        Some(id) => {
            let path = format!("/users/@me/connections/spotify/{}/access-token", messages_http::encode_query_value(&id));
            let answer = messages_http::get_json(path)?;
            Some(answer["access_token"].as_str().filter(|t| !t.is_empty()).ok_or_else(|| error(None, None, "Discord gave no Spotify access"))?.to_owned())
        }
    };
    *access = Some(Access { account, at: Instant::now(), token: token.clone() });
    Ok(token)
}

fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| ureq::AgentBuilder::new().timeout(Duration::from_secs(10)).redirects(0).build())
}

/// Only what's needed of Spotify's answer: no device names, no context
fn playing(answer: &Value) -> Value {
    let item = &answer["item"];
    let track = answer["currently_playing_type"].as_str().unwrap_or("track") == "track" && item["name"].is_string();
    json!({
        "connected": true,
        "is_playing": answer["is_playing"].as_bool().unwrap_or(false),
        "progress_ms": answer["progress_ms"].as_u64().unwrap_or(0),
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

pub(crate) fn player(account: u64) -> Result<Value, HttpOpError> {
    for renew in [false, true] {
        let Some(token) = token(account, renew)? else {
            return Ok(json!({ "connected": false, "is_playing": false, "progress_ms": 0, "track": null }));
        };
        let asked = Instant::now();
        let answer = agent().get("https://api.spotify.com/v1/me/player").set("Authorization", &format!("Bearer {token}")).call();
        match answer {
            Ok(r) if r.status() == 204 => return Ok(playing(&Value::Null)),
            Ok(r) => {
                let v: Value = r.into_json().map_err(|_| error(None, None, "Spotify's answer couldn't be read"))?;
                let mut out = playing(&v);
                // Spotify measured while the answer was on its way, about halfway
                out["age_ms"] = json!(asked.elapsed().as_millis() as u64 / 2);
                return Ok(out);
            }
            Err(ureq::Error::Status(401, _)) if !renew => continue,
            Err(ureq::Error::Status(429, r)) => {
                let wait = r.header("Retry-After").and_then(|s| s.parse::<u64>().ok()).unwrap_or(30).min(3_600);
                return Err(error(Some(429), Some(wait * 1_000), "Spotify asks to wait"));
            }
            Err(ureq::Error::Status(status, _)) => return Err(error(Some(status), None, "Spotify didn't answer")),
            // Without the request's details: an error's text could hold them
            Err(ureq::Error::Transport(_)) => return Err(error(None, None, "Spotify couldn't be reached")),
        }
    }
    Err(error(Some(401), None, "Spotify didn't accept Discord's access"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_connected_account() {
        let list = json!([
            { "type": "steam", "id": "1" },
            { "type": "spotify", "id": "gone", "revoked": true },
            { "type": "spotify", "id": "here", "revoked": false },
        ]);
        assert_eq!(connection(&list).as_deref(), Some("here"));
        assert_eq!(connection(&json!([{ "type": "steam", "id": "1" }])), None);
        assert_eq!(connection(&Value::Null), None);
    }

    #[test]
    fn a_plugin_gets_the_song_and_nothing_else() {
        let v = playing(&json!({
            "is_playing": true, "progress_ms": 1234, "currently_playing_type": "track",
            "device": { "name": "Someone's phone" },
            "item": { "id": "abc", "name": "Song", "duration_ms": 200000, "album": { "name": "LP" }, "artists": [{ "name": "A" }, { "name": "B" }] },
        }));
        assert_eq!(v["track"]["artists"], json!(["A", "B"]));
        assert_eq!((v["is_playing"].as_bool(), v["progress_ms"].as_u64()), (Some(true), Some(1234)));
        assert!(!v.to_string().contains("phone"));
        assert!(playing(&json!({ "is_playing": true, "currently_playing_type": "episode", "item": { "name": "Talk" } }))["track"].is_null());
        assert!(playing(&Value::Null)["track"].is_null());
    }
}
