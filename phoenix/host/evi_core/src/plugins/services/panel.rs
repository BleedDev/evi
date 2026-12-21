use super::*;
use crate::plugins::UiItem;
use evi_plugin::{
    extensions::{
        commands::{Argument, Command, Invocation, Kind, Outcome, Shape},
        Input,
    },
    Here,
};
use std::sync::{Mutex, Weak};

pub(super) fn supported(node: &Node) -> bool {
    match &node.widget {
        Widget::Stack {
            horizontal: false, ..
        } => node.children.iter().all(supported),
        Widget::Icon(image) | Widget::Image { image, .. } => match image {
            Image::Frames { svgs, .. } => image.valid() && svgs.iter().all(|svg| svg.len() <= 8192),
            Image::Svg(svg) => svg.len() <= 8192,
            Image::Named(_) => true,
            Image::Url(_) => false,
        },
        Widget::Person(_)
        | Widget::Text { .. }
        | Widget::Badge { .. }
        | Widget::Toggle { .. }
        | Widget::Checkbox { .. }
        | Widget::Picker { .. }
        | Widget::Divider
        | Widget::Progress { .. }
        | Widget::Slider { .. }
        | Widget::Range { .. }
        | Widget::Input { .. } => true,
        Widget::Button {
            icon: None, label, ..
        } => !label.is_empty() && label.chars().count() <= 32,
        _ => false,
    }
}
fn append(out: &mut Vec<UiItem>, key: NonZeroU64, node: &Node) {
    if matches!(node.widget, Widget::Stack { .. }) {
        for child in &node.children {
            append(out, key, child);
        }
    } else {
        out.push(UiItem::Widget {
            key,
            node: node.tag,
            widget: node.widget.clone(),
        });
    }
}
pub(in crate::plugins) fn items(ctx: &HostCtx) -> Vec<UiItem> {
    let mut items = vec![];
    if let Ok(s) = ctx.people.lock() {
        if let Some(v) = &s.viewer {
            items.push(UiItem::Viewer(v.clone()));
        }
        if let Some(review) = &s.review {
            items.push(UiItem::Review(Box::new(review.clone())));
        }
        for (key, _, r) in s.registry.entries() {
            match r {
                Resource::View {
                    at: Mount::SettingsPage,
                    root,
                } => append(&mut items, key, root),
                Resource::Command(command) => items.push(UiItem::Command(command.clone())),
                _ => (),
            }
        }
    }
    items
}
fn here() -> Option<Here> {
    let (channel, home) = crate::uia::here()?;
    let guild = crate::discord::guild_of(&channel);
    Some(Here {
        channel,
        dm: guild.is_none() && home == Some(true),
        guild,
    })
}
/// Only a pass from a still-mounted action opens the default panel. A stale
/// frame must not route its click to a different view after an update.
pub(crate) fn header_pressed(
    icon: &HeaderIcon,
    anchor: evi_plugin::extensions::HeaderAnchor,
) -> Option<Reply> {
    let loaded = LOADED.try_read().ok()?;
    let plugin = loaded.iter().find(|p| p.id == icon.id)?;
    let (tag, node) = {
        let state = plugin.ctx.people.try_lock().ok()?;
        if state.scope != icon.scope || !state.current() {
            return None;
        }
        let found = state
            .registry
            .entries()
            .find_map(|(key, tag, resource)| match resource {
                Resource::View {
                    at: Mount::HeaderActions,
                    root,
                } if key == icon.key
                    && matches!(&root.widget, Widget::Icon(image) if *image == icon.image) =>
                {
                    Some((tag, root.tag))
                }
                _ => None,
            });
        found?
    };
    let event = Event::Input {
        tag,
        node,
        input: Input::Header(anchor),
        here: here(),
    };
    Some(unsafe { send(plugin.vt, &event) })
}

pub(crate) fn input(id: &str, key: NonZeroU64, node: u32, input: Input) {
    let Ok(g) = LOADED.try_read() else { return };
    let Some(l) = g.iter().find(|l| l.id == id) else {
        return;
    };
    let tag = {
        let Ok(s) = l.ctx.people.lock() else { return };
        let found = s.registry.entries().find_map(|(k, tag, r)| {
            (k == key && matches!(r, Resource::View { root, .. } if root.find(node).is_some())).then_some(tag)
        });
        found
    };
    if let Some(tag) = tag {
        unsafe {
            send(
                l.vt,
                &Event::Input {
                    tag,
                    node,
                    input,
                    here: here(),
                },
            )
        };
    }
}

// Both entry points validate arguments against the plugin's registered schema.
fn parse(cmd: &Command, text: &str, partial: bool) -> Result<Invocation, String> {
    if cmd.shape == Shape::Raw {
        return Ok(Invocation {
            raw: Some(text.into()),
            ..Default::default()
        });
    }
    let mut call = Invocation::default();
    let mut fields = text.split_whitespace();
    if let Shape::Branches(branches) = &cmd.shape {
        let branch = fields.next().ok_or("Choose a subcommand")?;
        call.path.push(branch.into());
        if branches.iter().any(|b| {
            b.name == branch
                && matches!(
                    b.children,
                    evi_plugin::extensions::commands::Children::Group(_)
                )
        }) {
            call.path
                .push(fields.next().ok_or("Choose a subcommand")?.into());
        }
    }
    let params = cmd.parameters(&call.path).ok_or("Unknown subcommand")?;
    while let Some(field) = fields.next() {
        let (key, value) = field
            .split_once('=')
            .ok_or("Use name=value for each argument")?;
        let mut quoted = None;
        if value.starts_with('"') {
            // A suggestion may contain spaces or even another name=value.
            let tail = &text[value.as_ptr() as usize - text.as_ptr() as usize..];
            let mut stream = serde_json::Deserializer::from_str(tail).into_iter::<String>();
            quoted = Some(
                stream
                    .next()
                    .ok_or("Missing text")?
                    .map_err(|_| "Invalid quoted text")?,
            );
            let rest = &tail[stream.byte_offset()..];
            if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
                return Err("Expected a space after the quote".into());
            }
            fields = rest.split_whitespace();
        }
        let value = quoted.as_deref().unwrap_or(value);
        let param = params
            .iter()
            .find(|p| p.name == key)
            .ok_or_else(|| format!("Unknown argument: {key}"))?;
        let invalid = || format!("Invalid value for {key}");
        let arg = if let Some((_, choice)) = param.choices.iter().find(|(name, _)| name == value) {
            choice.clone()
        } else {
            match &param.kind {
                Kind::Text { .. } => Argument::Text(value.into()),
                Kind::Boolean => Argument::Boolean(value.parse().map_err(|_| invalid())?),
                Kind::Integer { .. } => Argument::Integer(value.parse().map_err(|_| invalid())?),
                Kind::Number { .. } => Argument::Number(value.parse().map_err(|_| invalid())?),
                Kind::User => Argument::User(value.parse().map_err(|_| invalid())?),
                Kind::Role => Argument::Role(value.parse().map_err(|_| invalid())?),
                Kind::Mentionable => Argument::Mentionable(value.parse().map_err(|_| invalid())?),
                Kind::Channel(_) => {
                    let (id, kind) = value.split_once(':').ok_or("Use id:type for a channel")?;
                    Argument::Channel {
                        id: id.parse().map_err(|_| invalid())?,
                        kind: kind.parse().map_err(|_| invalid())?,
                    }
                }
                Kind::Attachment => return Err("File inputs aren't available here".into()),
            }
        };
        if !param.kind.accepts(&arg)
            || (!param.choices.is_empty() && !param.choices.iter().any(|(_, v)| *v == arg))
        {
            return Err(invalid());
        }
        if call.arguments.insert(key.into(), arg).is_some() {
            return Err(format!("Duplicate argument: {key}"));
        }
    }
    if !partial && !cmd.accepts(&call) {
        return Err("Check the required arguments and their limits".into());
    }
    Ok(call)
}

pub(crate) fn suggest(id: &str, cmd: &Command, text: &str) -> Vec<(String, String)> {
    let start = text
        .rfind(char::is_whitespace)
        .map_or(0, |i| i + text[i..].chars().next().unwrap().len_utf8());
    let (prefix, last) = text.split_at(start);
    let Some((name, typed)) = last.split_once('=') else {
        return vec![];
    };
    let Ok(call) = parse(cmd, prefix, true) else {
        return vec![];
    };
    if call.arguments.contains_key(name) {
        return vec![];
    }
    let Some(param) = cmd
        .parameters(&call.path)
        .and_then(|p| p.iter().find(|p| p.name == name))
    else {
        return vec![];
    };
    let here = here();
    let Ok(g) = LOADED.try_read() else {
        return vec![];
    };
    let Some(l) = g.iter().find(|l| l.id == id) else {
        return vec![];
    };
    let event = {
        let Ok(s) = l.ctx.people.lock() else {
            return vec![];
        };
        let Ok(event) = s
            .registry
            .suggest(&cmd.name, call, name, typed.into(), here)
        else {
            return vec![];
        };
        event
    };
    let Reply::Suggestions(items) = (unsafe { send(l.vt, &event) }) else {
        return vec![];
    };
    items
        .into_iter()
        .filter_map(|(label, value)| {
            if label.trim().is_empty()
                || label.chars().any(char::is_control)
                || value.chars().any(char::is_control)
                || !param.kind.accepts(&Argument::Text(value.clone()))
            {
                return None;
            }
            let literal = serde_json::to_string(&value).ok()?;
            Some((label, format!("{prefix}{name}={literal} ")))
        })
        .take(8)
        .collect()
}

pub(crate) fn valid_arguments(cmd: &Command, text: &str) -> bool {
    parse(cmd, text, false).is_ok()
}

pub(crate) fn run_local(
    selected: &LocalCommand,
    text: &str,
    channel: &str,
    account: u64,
) -> Result<Outcome, String> {
    let here = here()
        .filter(|h| h.channel == channel && crate::discord::confirmed() == Some(account))
        .ok_or("Conversation changed")?;
    invoke(
        &selected.plugin,
        &selected.command,
        text,
        Some(here),
        Some(selected),
    )
}

pub(crate) fn run(id: &str, cmd: &Command, text: &str) -> Result<Outcome, String> {
    invoke(id, cmd, text, here(), None)
}

pub(super) fn invoke(
    id: &str,
    cmd: &Command,
    text: &str,
    here: Option<Here>,
    selected: Option<&LocalCommand>,
) -> Result<Outcome, String> {
    let call = parse(cmd, text, false)?;
    let g = LOADED.try_read().map_err(|_| "Plugin is busy")?;
    let l = g.iter().find(|l| l.id == id).ok_or("Plugin stopped")?;
    let state = l.ctx.people.lock().map_err(|_| "Plugin stopped")?;
    if let Some(selected) = selected {
        if !state.current()
            || state.scope != selected.scope
            || !selected.owner.ptr_eq(&Arc::downgrade(&l.ctx))
            || !state.registry.entries().any(|(key, _, r)| {
                key == selected.key && matches!(r,Resource::Command(current) if current==cmd)
            })
        {
            return Err("Command changed. Try again.".into());
        }
    }
    let event = state
        .registry
        .invoke(&cmd.name, call, here)
        .map_err(|_| "Command changed. Try again.")?;
    drop(state);
    match unsafe { send(l.vt, &event) } {
        Reply::Command(outcome) => Ok(outcome),
        _ => Err("No reply".into()),
    }
}

struct Write {
    ticket: Ticket,
    ctx: Weak<HostCtx>,
    tag: u32,
    key: String,
    value: Value,
}
static WRITES: Mutex<Vec<Write>> = Mutex::new(Vec::new());

pub(super) fn queue(ctx: &Arc<HostCtx>, tag: u32, key: String, value: Value) -> Result<(), Error> {
    if key.is_empty() || key.len() > 128 || key.contains(char::is_control) {
        return Err(Error::Refused);
    }
    let mut jobs = WRITES.lock().map_err(|_| Error::Refused)?;
    if jobs.len() >= 64
        || jobs
            .iter()
            .filter(|w| std::ptr::eq(w.ctx.as_ptr(), &**ctx))
            .count()
            >= 8
    {
        return Err(Error::Refused);
    }
    jobs.push(Write {
        ticket: Ticket::capture(ctx)?,
        ctx: Arc::downgrade(ctx),
        tag,
        key,
        value,
    });
    drop(jobs);
    crate::render::wake();
    Ok(())
}
fn accepts(items: &[UiItem], key: &str, value: &Value) -> bool {
    let mut allowed = false;
    for item in items {
        let valid = match item {
            UiItem::Field(f) if f.key == key => f.accepts(value),
            UiItem::Switch { key: k, .. } if k == key => value.is_boolean(),
            UiItem::Number {
                key: k, min, max, ..
            } if k == key => value.as_i64().is_some_and(|n| (*min..=*max).contains(&n)),
            UiItem::Text {
                key: k,
                secret,
                max,
                ..
            } if k == key => {
                !*secret
                    && value
                        .as_str()
                        .is_some_and(|s| s.len() <= *max && !s.contains(['\r', '\n']))
            }
            UiItem::Select {
                key: k, choices, ..
            } if k == key => choices.iter().any(|(v, _)| value.as_str() == Some(v)),
            _ => continue,
        };
        if allowed || !valid {
            return false;
        }
        allowed = true;
    }
    allowed
}

// Drain once per frame. Saving synchronously in a callback would re-enter plugin sync.
pub(crate) fn flush(data: &mut crate::data::Data) {
    choices::flush(data);
    let jobs = match WRITES.lock() {
        Ok(mut g) => std::mem::take(&mut *g),
        Err(_) => return,
    };
    let mut changes = vec![];
    if jobs.is_empty() {
        return;
    }
    let mut replies = vec![];
    for Write {
        ticket,
        ctx,
        tag,
        key,
        value,
    } in jobs
    {
        let Some(ctx) = ctx.upgrade() else { continue };
        if !ticket.valid(&ctx) { continue; }
        let items = crate::plugins::ui(&ctx.id);
        let Ok(g) = LOADED.try_read() else {
            complete(&ctx, ticket, tag, Err(Error::Refused));
            continue;
        };
        if !g.iter().any(|l| Arc::ptr_eq(&l.ctx, &ctx)) {
            continue;
        }
        let valid = !data.read_only && accepts(&items, &key, &value);
        if valid {
            changes.push((ctx.id.clone(), key, value));
        }
        replies.push((ctx, ticket, tag, valid));
    }
    let mut saved = Ok(Value::Null);
    if !changes.is_empty() {
        match crate::data::save_plugin_changes(&crate::data::dir().join("settings.json"), &changes)
        {
            Ok(settings) => {
                data.settings = settings;
                data.error = None;
                data.sync_plugins();
            }
            Err(e) => {
                data.error = Some(format!("Couldn't save settings: {e}"));
                saved = Err(Error::Failed("couldn't save settings".into()));
            }
        }
    }
    for (ctx, ticket, tag, valid) in replies {
        complete(
            &ctx,
            ticket,
            tag,
            if valid {
                saved.clone()
            } else {
                Err(Error::Refused)
            },
        );
    }
}
