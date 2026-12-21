//! The host supplies the action labels. A plugin can ask, but it can't click Yes.
use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq)]
pub struct Review {
    pub token: u64,
    pub title: String,
    pub body: String,
    pub choices: Vec<Choice>,
    tag: u32,
    action: Action,
}

pub(crate) fn plain(s: &str) -> bool {
    !s.chars().any(|c| {
        matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200b}'..='\u{200f}')
            || c.is_control() && c != '\n'
    })
}

impl Review {
    fn new(ctx: &HostCtx, tag: u32, action: Action) -> Result<Self, Error> {
        let single = |title: String, body: String, label: &str| {
            (
                title,
                body,
                vec![Choice {
                    label: label.into(),
                    icon: None,
                    danger: false,
                }],
            )
        };
        let (title, body, choices) = match &action {
            Action::Choose {
                title,
                message,
                choices,
            } if (1..=6).contains(&choices.len())
                && choices.iter().all(|c| {
                    valid_choice(c) && plain(&c.label) && c.label.chars().count() <= 30
                }) =>
            {
                (title.clone(), message.clone(), choices.clone())
            }
            Action::Copy(text) if !text.trim().is_empty() => {
                single("Replace clipboard text?".into(), text.clone(), "Copy text")
            }
            Action::OpenUrl(url) | Action::OpenImage(url) => {
                let host = crate::host::url_host(url).map_err(|_| Error::Refused)?;
                if !url.starts_with("https://")
                    || host.is_empty()
                    || !url
                        .bytes()
                        .all(|b| b.is_ascii_graphic() && !matches!(b, b'\\' | b'"' | b'<' | b'>'))
                    || !ctx
                        .hosts
                        .get()
                        .is_some_and(|sites| crate::host::allowed(sites, &host))
                {
                    return Err(Error::Refused);
                }
                if matches!(action, Action::OpenImage(_)) {
                    single(
                        format!("Load image from {host}?"),
                        url.clone(),
                        "View image",
                    )
                } else {
                    single(
                        format!("Open {host} in your browser?"),
                        url.clone(),
                        "Open link",
                    )
                }
            }
            Action::OpenThemesFolder => single(
                "Open themes folder?".into(),
                crate::data::dir().join("themes").display().to_string(),
                "Open folder",
            ),
            _ => return Err(Error::Unsupported),
        };
        if title.trim().is_empty()
            || title.len() > 256
            || body.len() > 2048
            || !plain(&title)
            || !plain(&body)
        {
            return Err(Error::Refused);
        }
        Ok(Self {
            token: NEXT.fetch_add(1, Ordering::Relaxed),
            title,
            body,
            choices,
            tag,
            action,
        })
    }

    fn answer(&self, choice: Option<usize>) -> Result<Value, Error> {
        let index = choice
            .filter(|&i| i < self.choices.len())
            .ok_or(Error::Refused)?;
        let ok = match &self.action {
            Action::Choose { .. } => return Ok(json!(index)),
            Action::Copy(text) => crate::tabs::advanced::set_clipboard(text),
            Action::OpenUrl(url) => crate::data::try_open(Path::new(url)),
            Action::OpenThemesFolder => crate::data::try_open(&crate::data::dir().join("themes")),
            _ => return Err(Error::Unsupported),
        };
        ok.then_some(Value::Null)
            .ok_or_else(|| Error::Failed("Windows declined the request".into()))
    }
}

pub(super) fn queue(ctx: &HostCtx, tag: u32, action: Action) -> Result<(), Error> {
    let review = Review::new(ctx, tag, action)?;
    let mut state = ctx.people.lock().map_err(|_| Error::Refused)?;
    if !state.current() || state.review.is_some()
        || (state.viewer.is_some() && matches!(review.action, Action::OpenImage(_)))
    {
        return Err(Error::Refused);
    }
    state.review = Some(review);
    drop(state);
    if let Ok(mut cache) = crate::plugins::HAS_UI.lock() {
        cache
            .get_or_insert_with(Default::default)
            .insert(ctx.id.clone(), true);
    }
    crate::render::wake();
    Ok(())
}

pub(crate) fn answer(id: &str, token: u64, choice: Option<usize>) {
    let Ok(g) = LOADED.try_read() else { return };
    let Some(l) = g.iter().find(|l| l.id == id) else {
        return;
    };
    let request = {
        let Ok(mut s) = l.ctx.people.lock() else {
            return;
        };
        // Tags can repeat after reload. The old button doesn't get a vote.
        if !s.current() { return; }
        s.review.take_if(|r| r.token == token)
    };
    if let Some(r) = request {
        let result = match (&r.action, choice) {
            (Action::OpenImage(url), Some(0)) => {
                match viewer::start(&l.ctx, r.tag, token, url.clone()) {
                    Ok(()) => return,
                    Err(e) => Err(e),
                }
            }
            _ => r.answer(choice),
        };
        unsafe { send(l.vt, &Event::Completed { tag: r.tag, result }) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_side_effects_before_approval() {
        let ctx = HostCtx::new("review");
        ctx.hosts.set(vec!["example.org".into()]).unwrap();
        for url in [
            "https://example.org.evil.invalid",
            "http://example.org",
            "https://example.org/a\nb",
            "https://example.org/a\\b",
            "https://name@example.org",
        ] {
            assert_eq!(
                queue(&ctx, 1, Action::OpenUrl(url.into())),
                Err(Error::Refused)
            );
        }
        assert!(Review::new(
            &ctx,
            1,
            Action::OpenImage("https://other.test/a.png".into())
        )
        .is_err());
        let image = Review::new(
            &ctx,
            1,
            Action::OpenImage("https://example.org/a.png".into()),
        )
        .unwrap();
        assert_eq!(image.answer(None), Err(Error::Refused));
        queue(&ctx, 2, Action::OpenUrl("https://example.org/test".into())).unwrap();
        assert_eq!(
            queue(&ctx, 3, Action::Copy("no".into())),
            Err(Error::Refused)
        );
        let r = ctx.people.lock().unwrap().review.take().unwrap();
        assert_eq!(r.answer(None), Err(Error::Refused));
        assert_eq!(r.answer(Some(1)), Err(Error::Refused));
        assert!(Review::new(&ctx, 4, Action::Copy("a\0b".into())).is_err());
        let choice = Review::new(
            &ctx,
            5,
            Action::Choose {
                title: "Choose".into(),
                message: "".into(),
                choices: r.choices,
            },
        )
        .unwrap();
        assert_eq!(choice.answer(Some(0)), Ok(json!(0)));
    }
}
