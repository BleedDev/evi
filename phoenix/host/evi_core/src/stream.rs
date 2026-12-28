//! Evi for Phoenix's line to evi.rest: the badges event stream (GET /v1/badges/events), held open
//! while Phoenix runs, as Evi on Discord's desktop app holds it. evi.rest counts the open streams
//! as who's online (server/src/usage.ts); this one says X-Evi-Client: phoenix, so it's counted
//! as Evi for Phoenix, apart from the desktop app. A `badges` event means the badges changed
//! (badges.rs fetches them again).

use std::io::BufRead;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

/// Bumped on each `badges` event (and on each connect, as changes may have been missed)
pub static BADGES_CHANGED: AtomicU64 = AtomicU64::new(0);
/// The stream is open now
pub static OPEN: AtomicBool = AtomicBool::new(false);
static STARTED: AtomicBool = AtomicBool::new(false);

/// Opens the stream on a thread of its own, once; it reconnects by itself
pub fn start() {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(run);
}

fn run() {
    let mut wait = 15u64;
    loop {
        let t = std::time::Instant::now();
        let r = once();
        OPEN.store(false, Ordering::SeqCst);
        // A stream that stayed up a while starts the backoff over
        if t.elapsed() > Duration::from_secs(120) {
            wait = 15;
        }
        if let Err(e) = r {
            crate::log(&format!("stream: evi.rest's event stream closed ({e}); again in {wait} s"));
        }
        std::thread::sleep(Duration::from_secs(wait));
        wait = (wait * 2).min(600);
    }
}

/// The stream's own agent: it stays open for hours, so it has no timeout over the whole request.
/// evi.rest pings every 25 s: a minute and a half with nothing means the line is gone
fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(20))
            .timeout_read(Duration::from_secs(90))
            // No socket is used twice: on a reused one ureq 2 drops timeout_read until the response's
            // headers are in, so a dead line would be waited on without the 90 s limit
            .max_idle_connections(0)
            .user_agent("Evi-Phoenix")
            .build()
    })
}

fn once() -> Result<(), String> {
    let mut r = agent()
        .get(&format!("{}/badges/events", crate::net::api_base()))
        .set("Accept", "text/event-stream")
        .set("X-Evi-Version", env!("CARGO_PKG_VERSION"))
        .set("X-Evi-Client", "phoenix");
    if let Some(id) = crate::net::install_id() {
        r = r.set("X-Evi-Install", &id);
    }
    let resp = r.call().map_err(|e| match e {
        ureq::Error::Status(code, _) => format!("the server answered {code}"),
        ureq::Error::Transport(t) => t.to_string(),
    })?;
    OPEN.store(true, Ordering::SeqCst);
    BADGES_CHANGED.fetch_add(1, Ordering::SeqCst);
    crate::pulls::CHANGED.fetch_add(1, Ordering::SeqCst);
    // Something may have been sent while it was closed
    crate::notices::ANNOUNCEMENTS_CHANGED.fetch_add(1, Ordering::SeqCst);
    crate::notices::INBOX_CHANGED.fetch_add(1, Ordering::SeqCst);
    crate::log("stream: evi.rest's event stream is open (counted as Evi for Phoenix)");
    let mut event = String::new();
    for line in std::io::BufReader::new(resp.into_reader()).lines() {
        let line = line.map_err(|e| e.to_string())?;
        if let Some(name) = line.strip_prefix("event:") {
            event = name.trim().to_string();
        } else if line.is_empty() {
            if event == "badges" {
                BADGES_CHANGED.fetch_add(1, Ordering::SeqCst);
            }
            // An admin pulled or let back a plugin on Phoenix (pulls.rs asks again)
            if event == "phoenix-pulls" {
                crate::pulls::CHANGED.fetch_add(1, Ordering::SeqCst);
            }
            // An announcement from Evi's team was sent or withdrawn; this account's inbox changed
            if event == "announcements" {
                crate::notices::ANNOUNCEMENTS_CHANGED.fetch_add(1, Ordering::SeqCst);
            }
            if event == "notifications" {
                crate::notices::INBOX_CHANGED.fetch_add(1, Ordering::SeqCst);
            }
            event.clear();
        }
    }
    Err("the server ended it".into())
}
