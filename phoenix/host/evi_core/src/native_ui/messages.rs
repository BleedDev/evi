//! Reading, searching, editing and deleting messages through Discord's API.
//!
//! Nothing here asks Discord by itself: each call is for a plugin, and its `ask` is the plugin's
//! `Permit::ask`, which holds every request to the plugin's rules and sees every answer before it
//! becomes an error. Each call waits for Discord, so only worker threads make them.
use super::rest::{self, HttpError};
use crate::plugins::services::rest::{Answer, Request};
use serde_json::{json, Value};
use std::{sync::atomic::{AtomicU64, Ordering}, time::Duration};

const ANSWER_WITHIN: Duration = Duration::from_secs(20);
/// As many as Discord gives at once
const LONGEST_PAGE: u16 = 100;
/// With Nitro
const LONGEST_MESSAGE: usize = 4_000;
/// How often a search is asked again while Discord is still indexing (202)
const INDEXING_RETRIES: u32 = 3;

pub(crate) fn available() -> bool {
    rest::available()
}

/// Which messages of a channel
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Page {
    Latest,
    Before(u64),
    After(u64),
    Around(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SearchIn {
    Channel(u64),
    Guild(u64),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SearchResponse {
    /// The hits, without the messages around them
    pub(crate) messages: Vec<Value>,
    pub(crate) total_results: Option<u64>,
    /// Discord was still indexing at the last try, so there are no messages yet
    pub(crate) indexing_retry_after_ms: Option<u64>,
}

/// Asks Discord as `account`: its answer whatever the status, for `Permit::ask` to look at
pub(crate) fn send(account: u64, request: Request) -> Result<Answer, HttpError> {
    rest::ask_raw(Some(account), request, ANSWER_WITHIN)
}

/// Deletes a message. One that's gone already is deleted too.
pub(crate) fn delete(channel: u64, message: u64, ask: impl FnOnce(Request) -> Result<Answer, HttpError>) -> Result<(), HttpError> {
    gone(ask(delete_request(channel, message)?))
}

/// The message as Discord has it
pub(crate) fn post(channel: u64, content: &str, reply_to: Option<u64>, mention: Option<bool>, ask: impl FnOnce(Request) -> Result<Answer, HttpError>) -> Result<Value, HttpError> {
    rest::json(&ask(send_request(channel, content, reply_to, mention)?)?)
}

/// Changes a message's text: the message as it is now
pub(crate) fn edit(channel: u64, message: u64, content: &str, ask: impl FnOnce(Request) -> Result<Answer, HttpError>) -> Result<Value, HttpError> {
    rest::json(&ask(edit_request(channel, message, content)?)?)
}

/// Up to `limit` (1 to 100) messages of a channel, newest first
pub(crate) fn fetch(channel: u64, page: Page, limit: u16, ask: impl FnOnce(Request) -> Result<Answer, HttpError>) -> Result<Vec<Value>, HttpError> {
    match rest::json(&ask(page_request(channel, page, limit)?)?)? {
        Value::Array(messages) => Ok(messages),
        _ => Err(HttpError::new("Discord's answer couldn't be read")),
    }
}

fn get(path: String) -> Request {
    Request { method: "GET", path, query: Vec::new(), body: None, reason: None }
}

fn id(id: u64, what: &str) -> Result<u64, HttpError> {
    if id == 0 { Err(HttpError::new(&format!("invalid {what} id"))) } else { Ok(id) }
}

fn message_path(channel: u64, message: u64) -> Result<String, HttpError> {
    Ok(format!("/channels/{}/messages/{}", id(channel, "channel")?, id(message, "message")?))
}

/// Discord's code for a message that isn't there. A 404 with another one is about something else, such
/// as the channel (10003).
const UNKNOWN_MESSAGE: i64 = 10_008;

fn gone(answer: Result<Answer, HttpError>) -> Result<(), HttpError> {
    match answer {
        Err(e) if e.status == Some(404) && e.code.is_none_or(|code| code == UNKNOWN_MESSAGE) => Ok(()),
        answer => answer.map(drop),
    }
}

pub(crate) fn delete_request(channel: u64, message: u64) -> Result<Request, HttpError> {
    Ok(Request { method: "DELETE", ..get(message_path(channel, message)?) })
}

/// Discord takes a nonce once, so a message sent again after a lost connection isn't there twice
fn nonce() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64) << 22;
    let next = |last: u64| now.max(last + 1);
    LAST.fetch_update(Ordering::AcqRel, Ordering::Acquire, |last| Some(next(last))).map_or(now, next)
}

pub(crate) fn send_request(channel: u64, content: &str, reply_to: Option<u64>, mention: Option<bool>) -> Result<Request, HttpError> {
    let path = format!("/channels/{}/messages", id(channel, "channel")?);
    let mut body = json!({ "content": text(content)?, "nonce": nonce().to_string(), "enforce_nonce": true });
    if let Some(to) = reply_to {
        body["message_reference"] = json!({ "channel_id": channel.to_string(), "message_id": id(to, "message")?.to_string() });
        if let Some(mention) = mention {
            body["allowed_mentions"] = json!({ "parse": ["users", "roles", "everyone"], "replied_user": mention });
        }
    }
    Ok(Request { method: "POST", body: Some(body.to_string().into_bytes()), ..get(path) })
}

fn text(content: &str) -> Result<&str, HttpError> {
    if content.trim().is_empty() || content.contains('\0') || content.chars().count() > LONGEST_MESSAGE {
        return Err(HttpError::new("invalid message content"));
    }
    Ok(content)
}

pub(crate) fn edit_request(channel: u64, message: u64, content: &str) -> Result<Request, HttpError> {
    let path = message_path(channel, message)?;
    Ok(Request { method: "PATCH", body: Some(json!({ "content": text(content)? }).to_string().into_bytes()), ..get(path) })
}

pub(crate) fn page_request(channel: u64, page: Page, limit: u16) -> Result<Request, HttpError> {
    let path = format!("/channels/{}/messages", id(channel, "channel")?);
    if !(1..=LONGEST_PAGE).contains(&limit) {
        return Err(HttpError::new("a page has 1 to 100 messages"));
    }
    let mut query = vec![("limit".to_string(), limit.to_string())];
    let anchor = match page {
        Page::Latest => None,
        Page::Before(m) => Some(("before", m)),
        Page::After(m) => Some(("after", m)),
        Page::Around(m) => Some(("around", m)),
    };
    if let Some((name, message)) = anchor {
        query.push((name.into(), id(message, "message")?.to_string()));
    }
    Ok(Request { query, ..get(path) })
}

pub(crate) fn search_request(place: SearchIn, query: &[(String, String)]) -> Result<Request, HttpError> {
    let path = match place {
        SearchIn::Channel(c) => format!("/channels/{}/messages/search", id(c, "channel")?),
        SearchIn::Guild(g) => format!("/guilds/{}/messages/search", id(g, "server")?),
    };
    if query.iter().any(|(name, value)| name.is_empty() || value.contains('\0')) {
        return Err(HttpError::new("invalid search"));
    }
    Ok(Request { query: query.to_vec(), ..get(path) })
}

/// Searches messages. `query` has its names and values as they are: Phoenix encodes them. Waits
/// (`sleep`) and asks again while Discord is indexing.
pub(crate) fn search(place: SearchIn, query: &[(String, String)], mut ask: impl FnMut(Request) -> Result<Answer, HttpError>, mut sleep: impl FnMut(Duration)) -> Result<SearchResponse, HttpError> {
    let mut retries = 0;
    loop {
        let answer = ask(search_request(place, query)?)?;
        if answer.status != 202 {
            return Ok(hits(&rest::json(&answer)?));
        }
        let wait = rest::retry_after_ms(&answer).unwrap_or(2_000).clamp(250, 10_000);
        if retries == INDEXING_RETRIES {
            return Ok(SearchResponse { messages: Vec::new(), total_results: None, indexing_retry_after_ms: Some(wait) });
        }
        retries += 1;
        sleep(Duration::from_millis(wait));
    }
}

/// Each result is a list: the hit, and maybe the messages around it
fn hits(body: &Value) -> SearchResponse {
    let hit = |group: &Value| {
        let group = group.as_array()?;
        group.iter().find(|m| m["hit"] == true).or(group.first()).cloned()
    };
    SearchResponse {
        messages: body["messages"].as_array().map(|groups| groups.iter().filter_map(hit).collect()).unwrap_or_default(),
        total_results: body["total_results"].as_u64(),
        indexing_retry_after_ms: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(q: &[(&str, &str)]) -> Vec<(String, String)> {
        q.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn answer(status: u16, body: &str) -> Answer {
        Answer { status, headers: Vec::new(), body: body.into() }
    }

    fn status(status: u16) -> HttpError {
        HttpError { status: Some(status), ..HttpError::new("x") }
    }

    #[test]
    fn a_deleted_message_stays_deleted() {
        assert_eq!(gone(Ok(answer(204, ""))), Ok(()));
        assert_eq!(gone(Err(status(404))), Ok(()));
        let unknown = |code| HttpError { code: Some(code), ..status(404) };
        assert_eq!(gone(Err(unknown(10_008))), Ok(()));
        assert_eq!(gone(Err(unknown(10_003))), Err(unknown(10_003)), "no such channel: nothing was deleted");
        assert_eq!(gone(Err(status(403))), Err(status(403)));
        assert!(gone(Err(HttpError::new("Discord didn't answer in time"))).is_err());
        assert_eq!(message_path(1, 2).unwrap(), "/channels/1/messages/2");
        assert!(message_path(0, 2).is_err() && message_path(1, 0).is_err());
    }

    #[test]
    fn an_edit_sends_only_the_text() {
        let r = edit_request(1, 2, "a \"b\"\n").unwrap();
        assert_eq!((r.method, r.path.as_str(), r.query.len()), ("PATCH", "/channels/1/messages/2", 0));
        assert_eq!(serde_json::from_slice::<Value>(&r.body.unwrap()).unwrap(), json!({ "content": "a \"b\"\n" }));
        assert!(edit_request(1, 2, &"é".repeat(LONGEST_MESSAGE)).is_ok());
        for bad in ["", " \n", "a\0b", &"a".repeat(LONGEST_MESSAGE + 1)] {
            assert!(edit_request(1, 2, bad).is_err());
        }
        assert!(edit_request(0, 2, "a").is_err() && edit_request(1, 0, "a").is_err());
    }

    #[test]
    fn a_page_is_asked_for_by_one_message() {
        let query = |page, limit| page_request(5, page, limit).map(|r| r.query);
        assert_eq!(page_request(5, Page::Latest, 50).unwrap().path, "/channels/5/messages");
        assert_eq!(query(Page::Latest, 50), Ok(pairs(&[("limit", "50")])));
        assert_eq!(query(Page::Before(7), 1), Ok(pairs(&[("limit", "1"), ("before", "7")])));
        assert_eq!(query(Page::After(7), 100), Ok(pairs(&[("limit", "100"), ("after", "7")])));
        assert_eq!(query(Page::Around(7), 9), Ok(pairs(&[("limit", "9"), ("around", "7")])));
        assert!(query(Page::Latest, 0).is_err() && query(Page::Latest, 101).is_err());
        assert!(query(Page::Before(0), 50).is_err() && page_request(0, Page::Latest, 50).is_err());
    }

    #[test]
    fn a_search_goes_out_as_it_was_written() {
        let q = pairs(&[("content", "a&b=c d#é"), ("channel_id", "1"), ("channel_id", "2")]);
        let r = search_request(SearchIn::Guild(3), &q).unwrap();
        assert_eq!((r.method, r.path.as_str(), &r.query), ("GET", "/guilds/3/messages/search", &q));
        assert_eq!(search_request(SearchIn::Channel(4), &[]).unwrap().path, "/channels/4/messages/search");
        assert!(search_request(SearchIn::Guild(0), &q).is_err() && search_request(SearchIn::Channel(0), &q).is_err());
        assert!(search_request(SearchIn::Guild(3), &pairs(&[("", "x")])).is_err());
        assert!(search_request(SearchIn::Guild(3), &pairs(&[("content", "\0")])).is_err());
    }

    #[test]
    fn a_search_waits_for_the_index() {
        let run = |answers: &[Result<Answer, HttpError>]| {
            let (mut asked, mut slept) = (0, Vec::new());
            let found = search(
                SearchIn::Guild(3),
                &[],
                |_| {
                    asked += 1;
                    answers[asked - 1].clone()
                },
                |d| slept.push(d.as_millis()),
            );
            (found, asked, slept)
        };
        let busy = |wait: &str| Ok(answer(202, &format!(r#"{{"retry_after": {wait}}}"#)));
        let found = Ok(answer(200, r#"{"total_results": 9, "messages": [[{"id": "1"}, {"id": "2", "hit": true}], [{"id": "3"}], []]}"#));

        let (r, asked, slept) = run(&[busy("0.01"), busy("0"), busy("60"), found]);
        assert_eq!(r.unwrap(), SearchResponse { messages: vec![json!({ "id": "2", "hit": true }), json!({ "id": "3" })], total_results: Some(9), indexing_retry_after_ms: None });
        assert_eq!((asked, slept), (4, vec![250, 2_000, 10_000]));

        let (r, asked, slept) = run(&[busy("1"), busy("1"), busy("1"), busy("1.5")]);
        assert_eq!(r.unwrap().indexing_retry_after_ms, Some(1_500));
        assert_eq!((asked, slept.len()), (4, 3));

        assert_eq!(run(&[busy("1"), Err(status(403))]).0, Err(status(403)));
        assert!(run(&[Ok(answer(200, "<html>"))]).0.is_err());
    }

    #[test]
    fn nothing_is_asked_without_phoenix() {
        assert!(!available());
        assert!(delete(1, 2, |r| send(9, r)).is_err());
        assert!(edit(1, 2, "a", |r| send(9, r)).is_err());
        assert!(fetch(1, Page::Latest, 50, |r| send(9, r)).is_err());
        assert!(search(SearchIn::Channel(1), &[], |r| send(9, r), |_| ()).is_err());
    }
}
