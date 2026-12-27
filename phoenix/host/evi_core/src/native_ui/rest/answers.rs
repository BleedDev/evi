//! What Discord answers a request and why one got nothing, the same on every system.

use std::cell::RefCell;
use std::fmt;
use std::sync::{mpsc, Arc};

use serde_json::Value;

use crate::plugins::services::rest::{Answer, Done};

pub(in crate::native_ui) fn json(answer: &Answer) -> Result<Value, HttpError> {
    // Without the parser's words: they can quote the answer
    serde_json::from_slice(&answer.body).map_err(|_| HttpError::new("Discord's answer couldn't be read"))
}

/// Hears Discord's answer, also one that comes when nobody waits for it any more, and is kept until the
/// request is over
pub(crate) type Hears = Arc<dyn Fn(&Answer) + Send + Sync>;

thread_local!(static HEARS: RefCell<Option<Hears>> = const { RefCell::new(None) });

/// Runs `ask`: `hears` gets the answers to the requests it makes and waits for on this thread
pub(crate) fn heard_by<T>(hears: Hears, ask: impl FnOnce() -> T) -> T {
    struct Before(Option<Hears>);
    impl Drop for Before {
        fn drop(&mut self) {
            HEARS.set(self.0.take());
        }
    }
    let _before = Before(HEARS.replace(Some(hears)));
    ask()
}

/// What takes a request's answer, and where it's waited for
pub(crate) fn waited_for() -> (Done, mpsc::Receiver<Result<Answer, String>>) {
    let (tx, rx) = mpsc::sync_channel(1);
    let hears = HEARS.with_borrow(Clone::clone);
    let done = move |answer: Result<Answer, String>| {
        if let (Some(hears), Ok(answer)) = (&hears, &answer) {
            hears(answer);
        }
        // The request is over before anyone goes on
        drop(hears);
        let _ = tx.send(answer);
    };
    (Box::new(done), rx)
}

/// Why a request got nothing: Discord's answer (`status`), or what kept it from one
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HttpError {
    pub(crate) status: Option<u16>,
    /// Discord's own number for it
    pub(crate) code: Option<i64>,
    pub(crate) retry_after_ms: Option<u64>,
    pub(crate) message: String,
}

impl HttpError {
    pub(crate) fn new(message: &str) -> Self {
        Self { status: None, code: None, retry_after_ms: None, message: message.into() }
    }

    /// What Discord says in an answer that isn't a 2xx
    pub(in crate::native_ui) fn said(answer: &Answer) -> Self {
        let body: Value = serde_json::from_slice(&answer.body).unwrap_or_default();
        let message: String = body["message"].as_str().unwrap_or("").chars().filter(|c| !c.is_control()).take(256).collect();
        let message = match (message.trim(), answer.status) {
            ("", 429) => "rate limited".into(),
            ("", status) => format!("HTTP {status}"),
            (said, _) => said.into(),
        };
        Self { status: Some(answer.status), code: body["code"].as_i64().filter(|c| *c != 0), retry_after_ms: retry_after_ms(answer), message }
    }
}

/// As plugins are told: they look for `HTTP <status>`, `code=` and `retry_after_ms=` in it
impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        if let Some(status) = self.status.map(|s| format!("HTTP {s}")).filter(|s| !self.message.starts_with(s)) {
            write!(f, "{status}: ")?;
        }
        f.write_str(&self.message)?;
        if let Some(code) = self.code {
            write!(f, " (code={code})")?;
        }
        if let Some(ms) = self.retry_after_ms {
            write!(f, " (retry_after_ms={ms})")?;
        }
        Ok(())
    }
}

pub(in crate::native_ui) fn fine(answer: &Answer) -> bool {
    (200..300).contains(&answer.status)
}

/// Any status but a 2xx is an error
pub(crate) fn accepted(answer: Answer) -> Result<Answer, HttpError> {
    if fine(&answer) { Ok(answer) } else { Err(HttpError::said(&answer)) }
}

/// A wait in seconds as whole milliseconds, rounded up. `None` for what's no wait, or over a day.
pub(in crate::native_ui) fn wait_ms(seconds: f64) -> Option<u64> {
    (seconds > 0.0 && seconds <= 86_400.0).then(|| (seconds * 1_000.0).ceil() as u64)
}

/// How long Discord asks to wait: in the body, which is exact, else in the header
pub(in crate::native_ui) fn retry_after_ms(answer: &Answer) -> Option<u64> {
    let body = || serde_json::from_slice::<Value>(&answer.body).ok()?["retry_after"].as_f64();
    let header = || answer.headers.iter().find(|(name, _)| name.eq_ignore_ascii_case("retry-after"))?.1.trim().parse().ok();
    body().and_then(wait_ms).or_else(|| header().and_then(wait_ms))
}
