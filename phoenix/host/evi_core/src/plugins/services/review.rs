//! The host supplies the action labels. A plugin can ask, but it can't click Yes.
use super::*;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, LazyLock, Mutex, Weak,
    },
    time::{Duration, Instant},
};

static NEXT: AtomicU64 = AtomicU64::new(1);
static CONFIRMS: LazyLock<Mutex<HashMap<u64, mpsc::SyncSender<bool>>>> = LazyLock::new(Default::default);

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    Action(Action),
    Confirm,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Review {
    pub token: u64,
    pub title: String,
    pub body: String,
    pub choices: Vec<Choice>,
    tag: u32,
    kind: Kind,
}

pub(crate) fn plain(s: &str) -> bool {
    !s.chars().any(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200b}'..='\u{200f}') || (c.is_control() && c != '\n'))
}

impl Review {
    fn new(ctx: &HostCtx, tag: u32, action: Action) -> Result<Self, Error> {
        let single = |title: String, body: String, label: &str| {
            (title, body, vec![Choice { label: label.into(), icon: None, danger: false }])
        };
        let (title, body, choices) = match &action {
            Action::Choose { title, message, choices }
                if (1..=6).contains(&choices.len()) && choices.iter().all(|c| valid_choice(c) && plain(&c.label) && c.label.chars().count() <= 30) =>
            {
                (title.clone(), message.clone(), choices.clone())
            }
            Action::Copy(text) if !text.trim().is_empty() => single("Replace clipboard text?".into(), text.clone(), "Copy text"),
            Action::OpenUrl(url) | Action::OpenImage(url) => {
                let host = crate::host::url_host(url).map_err(|_| Error::Refused)?;
                if !url.starts_with("https://") || host.is_empty()
                    || !url.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'\\' | b'"' | b'<' | b'>'))
                    || !ctx.hosts.get().is_some_and(|sites| crate::host::allowed(sites, &host))
                {
                    return Err(Error::Refused);
                }
                if matches!(action, Action::OpenImage(_)) {
                    single(format!("Load image from {host}?"), url.clone(), "View image")
                } else {
                    single(format!("Open {host} in your browser?"), url.clone(), "Open link")
                }
            }
            Action::OpenThemesFolder => single("Open themes folder?".into(), crate::data::dir().join("themes").display().to_string(), "Open folder"),
            _ => return Err(Error::Unsupported),
        };
        if title.trim().is_empty() || title.len() > 256 || body.len() > 2048 || !plain(&title) || !plain(&body) {
            return Err(Error::Refused);
        }
        Ok(Self { token: NEXT.fetch_add(1, Ordering::Relaxed), title, body, choices, tag, kind: Kind::Action(action) })
    }

    fn answer(&self, choice: Option<usize>) -> Result<Value, Error> {
        let index = choice.filter(|&i| i < self.choices.len()).ok_or(Error::Refused)?;
        let Kind::Action(action) = &self.kind else { return Err(Error::Unsupported) };
        let ok = match action {
            Action::Choose { .. } => return Ok(json!(index)),
            Action::Copy(text) => cfg!(test) || crate::sys::set_clipboard(text),
            _ => return Err(Error::Unsupported),
        };
        ok.then_some(Value::Null).ok_or_else(|| Error::Failed("The system declined the request".into()))
    }
}

pub(crate) struct ConfirmGuard {
    ctx: Weak<HostCtx>,
    token: u64,
    rx: mpsc::Receiver<bool>,
}

impl ConfirmGuard {
    #[cfg(test)]
    pub(crate) fn wait(&self, timeout: Duration, valid: impl Fn() -> bool) -> bool {
        self.answer(timeout, valid) == Some(true)
    }

    /// None when nobody answered
    pub(crate) fn answer(&self, timeout: Duration, valid: impl Fn() -> bool) -> Option<bool> {
        let deadline = Instant::now() + timeout;
        loop {
            if !valid() {
                return None;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            match self.rx.recv_timeout(left.min(Duration::from_millis(100))) {
                Ok(yes) => return Some(yes),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            }
        }
    }
}

impl Drop for ConfirmGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = CONFIRMS.lock() {
            map.remove(&self.token);
        }
        if let Some(ctx) = self.ctx.upgrade() {
            if let Ok(mut state) = ctx.people.lock() {
                if state.review.as_ref().is_some_and(|r| r.token == self.token) {
                    state.review = None;
                }
            }
        }
        crate::render::close_chat_dialog();
    }
}

/// Shows an in-window Evi confirmation card for a Discord control action instead of a Win32 MessageBox.
pub(crate) fn confirm(ctx: &Arc<HostCtx>, title: String, body: String, label: &str, danger: bool) -> Result<ConfirmGuard, Error> {
    if title.trim().is_empty() || title.len() > 256 || body.len() > 2048 || !plain(&title) || !plain(&body) {
        return Err(Error::Refused);
    }
    let token = NEXT.fetch_add(1, Ordering::Relaxed);
    let review = Review {
        token,
        title,
        body,
        choices: vec![Choice { label: label.into(), icon: None, danger }],
        tag: 0,
        kind: Kind::Confirm,
    };
    let (tx, rx) = mpsc::sync_channel(1);
    {
        let mut state = ctx.people.lock().map_err(|_| Error::Refused)?;
        if !state.current() || state.review.is_some() {
            return Err(Error::Refused);
        }
        CONFIRMS.lock().map_err(|_| Error::Refused)?.insert(token, tx);
        state.review = Some(review);
    }
    if let Ok(mut cache) = crate::plugins::HAS_UI.lock() {
        cache.get_or_insert_with(Default::default).insert(ctx.id.clone(), true);
    }
    crate::render::open_plugin_dialog(ctx.id.clone());
    Ok(ConfirmGuard { ctx: Arc::downgrade(ctx), token, rx })
}

/// The question Evi has about a plugin now, None while that can't be told
pub(crate) fn pending(plugin: &str) -> Option<Option<u64>> {
    let loaded = LOADED.try_read().ok()?;
    let Some(l) = loaded.iter().find(|l| l.id == plugin) else { return Some(None) };
    let state = l.ctx.people.try_lock().ok()?;
    Some(state.review.as_ref().filter(|_| state.current()).map(|r| r.token))
}

#[cfg(test)]
pub(crate) fn reply(token: u64, yes: bool) {
    CONFIRMS.lock().unwrap().remove(&token).unwrap().try_send(yes).unwrap();
}

pub(crate) fn cancel_confirms() {
    if let Ok(mut map) = CONFIRMS.lock() {
        for (_, tx) in map.drain() {
            let _ = tx.try_send(false);
        }
    }
}

pub(super) fn queue(ctx: &HostCtx, tag: u32, action: Action) -> Result<(), Error> {
    let review = Review::new(ctx, tag, action)?;
    let mut state = ctx.people.lock().map_err(|_| Error::Refused)?;
    if !state.current() || state.review.is_some() || (state.viewer.is_some() && matches!(review.kind, Kind::Action(Action::OpenImage(_)))) {
        return Err(Error::Refused);
    }
    state.review = Some(review);
    drop(state);
    if let Ok(mut cache) = crate::plugins::HAS_UI.lock() {
        cache.get_or_insert_with(Default::default).insert(ctx.id.clone(), true);
    }
    crate::render::wake();
    Ok(())
}

/// At once after your click on something of the plugin's own, as a copy button does
pub(super) fn copy(ctx: &Arc<HostCtx>, tag: u32, action: Action) -> Result<(), Error> {
    let text = Review::new(ctx, tag, action.clone())?;
    let ticket = Ticket::capture(ctx)?;
    if !ctx.take_press() {
        return queue(ctx, tag, action);
    }
    let worker = ctx.clone();
    let copied = std::thread::Builder::new().name("evi copy".into()).spawn(move || complete(&worker, ticket, tag, text.answer(Some(0))));
    copied.map(drop).map_err(|e| Error::Failed(e.to_string()))
}

fn spawn_open(ctx: &Arc<HostCtx>, ticket: Ticket, tag: u32, target: PathBuf, err: &str) -> Option<Result<Value, Error>> {
    let worker = ctx.clone();
    std::thread::Builder::new().name("evi open".into()).spawn(move || {
        let result = if crate::data::try_open(&target) { Ok(Value::Null) } else { Err(Error::Failed("The system declined the request".into())) };
        complete(&worker, ticket, tag, result);
    }).err().map(|_| Err(Error::Failed(err.into())))
}

pub(crate) fn answer(id: &str, token: u64, choice: Option<usize>) {
    let (ctx, ticket, request) = {
        let Ok(g) = LOADED.try_read() else { return };
        let Some(l) = g.iter().find(|l| l.id == id) else { return };
        let Ok(mut s) = l.ctx.people.lock() else { return };
        if !s.current() { return; }
        let ticket = Ticket(s.scope);
        let Some(request) = s.review.take_if(|r| r.token == token) else { return };
        (l.ctx.clone(), ticket, request)
    };
    if matches!(request.kind, Kind::Confirm) {
        if let Ok(mut map) = CONFIRMS.lock() {
            if let Some(tx) = map.remove(&request.token) {
                let _ = tx.try_send(choice == Some(0));
            }
        }
        crate::render::close_chat_dialog();
        return;
    }
    let result = match (&request.kind, choice) {
        (Kind::Action(Action::OpenImage(url)), Some(0)) => match viewer::start(&ctx, request.tag, token, url.clone()) {
            Ok(()) => return,
            Err(e) => Err(e),
        },
        (Kind::Action(Action::OpenUrl(url)), Some(0)) => match spawn_open(&ctx, ticket, request.tag, PathBuf::from(url), "Couldn't open link") {
            None => return,
            Some(r) => r,
        },
        (Kind::Action(Action::OpenThemesFolder), Some(0)) => match spawn_open(&ctx, ticket, request.tag, crate::data::dir().join("themes"), "Couldn't open folder") {
            None => return,
            Some(r) => r,
        },
        _ => request.answer(choice),
    };
    complete(&ctx, ticket, request.tag, result);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_side_effects_before_approval() {
        let _alone = crate::discord::fixture_alone();
        let ctx = HostCtx::new("review");
        ctx.hosts.set(vec!["example.org".into()]).unwrap();
        for url in [
            "https://example.org.evil.invalid", "http://example.org",
            "https://example.org/a\nb", "https://example.org/a\\b", "https://name@example.org",
        ] {
            assert_eq!(queue(&ctx, 1, Action::OpenUrl(url.into())), Err(Error::Refused));
        }
        assert!(Review::new(&ctx, 1, Action::OpenImage("https://other.test/a.png".into())).is_err());
        let image = Review::new(&ctx, 1, Action::OpenImage("https://example.org/a.png".into())).unwrap();
        assert_eq!(image.answer(None), Err(Error::Refused));
        queue(&ctx, 2, Action::OpenUrl("https://example.org/test".into())).unwrap();
        assert_eq!(queue(&ctx, 3, Action::Copy("no".into())), Err(Error::Refused));
        let r = ctx.people.lock().unwrap().review.take().unwrap();
        assert_eq!(r.answer(None), Err(Error::Refused));
        assert_eq!(r.answer(Some(1)), Err(Error::Refused));
        assert!(Review::new(&ctx, 4, Action::Copy("a\0b".into())).is_err());
        let choice = Review::new(&ctx, 5, Action::Choose { title: "Choose".into(), message: "".into(), choices: r.choices }).unwrap();
        assert_eq!(choice.answer(Some(0)), Ok(json!(0)));
    }

    #[test]
    fn a_copy_button_copies_once_without_a_question() {
        let ctx = HostCtx::new("copy-test");
        let asks = |text: &str| (copy(&ctx, 1, Action::Copy(text.into())), ctx.people.lock().unwrap().review.take().is_some());
        ctx.pressed();
        assert_eq!(asks(" "), (Err(Error::Unsupported), false));
        assert_eq!(asks("123"), (Ok(()), false));
        assert_eq!(asks("456"), (Ok(()), true), "one press, one copy");
    }

    #[test]
    fn confirm_guard_resolves_and_cleans_up() {
        let _alone = crate::discord::fixture_alone();
        let ctx = HostCtx::new("confirm-test");
        let guard = confirm(&ctx, "Mute microphone?".into(), "Mute your microphone?".into(), "Mute", false).unwrap();
        let token = ctx.people.lock().unwrap().review.as_ref().unwrap().token;
        // Second concurrent confirm is refused while one is pending.
        assert!(confirm(&ctx, "Again?".into(), "Body".into(), "Ok", false).is_err());
        // Simulating invalidation cancels wait immediately and Drop clears state.review + CONFIRMS.
        assert!(!guard.wait(Duration::from_secs(5), || false));
        drop(guard);
        assert!(ctx.people.lock().unwrap().review.is_none());
        assert!(!CONFIRMS.lock().unwrap().contains_key(&token));
        // Simulating approval through CONFIRMS resolves to true.
        let guard = confirm(&ctx, "Disconnect?".into(), "Leave voice?".into(), "Disconnect", true).unwrap();
        let token = ctx.people.lock().unwrap().review.as_ref().unwrap().token;
        CONFIRMS.lock().unwrap().remove(&token).unwrap().try_send(true).unwrap();
        assert!(guard.wait(Duration::from_secs(5), || true));
        drop(guard);
        assert!(ctx.people.lock().unwrap().review.is_none());
    }
}
