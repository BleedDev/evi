use super::*;
use crate::plugins::UiItem;
use evi_plugin::{
    extensions::{commands::{Argument, Command, Invocation, Kind, Outcome, Shape}, Input},
    Here,
};
use std::sync::{Mutex, Weak};

pub(super) fn supported(node: &Node) -> bool {
    match &node.widget {
        Widget::Stack { .. } | Widget::Card { .. } => node.children.iter().all(supported),
        Widget::Icon(image) | Widget::Image { image, .. } => match image {
            Image::Frames { svgs, .. } => image.valid() && svgs.iter().all(|svg| svg.len() <= 8192),
            Image::Svg(svg) => svg.len() <= 8192,
            Image::Named(_) | Image::Url(_) => true,
            _ => false,
        },
        Widget::Person(_) | Widget::Text { .. } | Widget::Badge { .. } | Widget::Toggle { .. }
        | Widget::Checkbox { .. } | Widget::Picker { .. } | Widget::Divider | Widget::Progress { .. }
        | Widget::Slider { .. } | Widget::Range { .. } | Widget::Input { .. } => true,
        // What `dialog_button` draws: an icon by its name, which can stand alone in `ButtonStyle::Icon`
        Widget::Button { icon: icon @ (None | Some(Image::Named(_))), label, style, .. } => {
            label.chars().count() <= 48 && (!label.is_empty() || icon.is_some() && *style == ButtonStyle::Icon)
        }
        _ => false,
    }
}

/// A dialog has the same controls
pub(crate) fn dialog_supported(node: &Node) -> bool {
    supported(node)
}

fn find_node(root: &Node, tag: u32) -> bool {
    root.tag == tag || root.parts().any(|child| find_node(child, tag))
}

fn append(out: &mut Vec<UiItem>, key: NonZeroU64, scope: u64, node: &Node) {
    match &node.widget {
        Widget::Stack { horizontal: false, .. } => node.children.iter().for_each(|child| append(out, key, scope, child)),
        // Whole, with what's in it: any number of them can have tag 0
        Widget::Stack { .. } | Widget::Card { .. } => out.push(UiItem::Styled { key, scope, root: Arc::new(node.clone()) }),
        widget => out.push(UiItem::Widget { key, scope, node: node.tag, widget: widget.clone() }),
    }
}

pub(in crate::plugins) fn items(ctx: &HostCtx) -> Vec<UiItem> {
    let mut items = Vec::new();
    let Ok(s) = ctx.people.lock() else { return items };
    if !s.current() { return items; }
    if let Some(v) = &s.viewer { items.push(UiItem::Viewer(v.clone())); }
    if let Some(review) = &s.review { items.push(UiItem::Review(Box::new(review.clone()))); }
    for (key, _, r) in s.registry.entries() {
        match r {
            Resource::View { at: Mount::SettingsPage, root } if root.widget.style().is_some() => {
                items.push(UiItem::Styled { key, scope: s.scope.0, root: crate::ui::panels::shared(&ctx.id, key, root) });
            }
            Resource::View { at: Mount::SettingsPage, root } => append(&mut items, key, s.scope.0, root),
            _ => (),
        }
    }
    crate::ui::panels::keep(&ctx.id, &items);
    items.extend(crate::cover::Asked::of(s.registry.entries().map(|e| e.2)).row());
    items.extend(consent::rows(ctx));
    items
}

fn here() -> Option<Here> {
    let (channel, home) = crate::pages::here()?;
    let guild = crate::discord::guild_of(&channel);
    Some(Here { channel, dm: guild.is_none() && home == Some(true), guild })
}

/// Only a pass from a still-mounted icon action opens the default panel.
pub(crate) fn mount_icon_pressed(
    mount: Mount,
    icon: &HeaderIcon,
    anchor: evi_plugin::extensions::HeaderAnchor,
) -> Option<Reply> {
    let loaded = LOADED.try_read().ok()?;
    let plugin = loaded.iter().find(|p| p.id == icon.id)?;
    let (tag, node) = {
        let state = plugin.ctx.people.try_lock().ok()?;
        if state.scope != icon.scope || !state.current() { return None; }
        let found = state.registry.entries().find_map(|(key, tag, resource)| match resource {
            Resource::View { at, root }
                if *at == mount && key == icon.key && matches!(&root.widget, Widget::Icon(image) if *image == icon.image) => Some((tag, root.tag)),
            _ => None,
        })?;
        found
    };
    if plugin.ctx.steady() {
        plugin.ctx.pressed();
    }
    crate::ui::plugin_windows::pressed(&icon.id, [anchor.left, anchor.top, anchor.right, anchor.bottom]);
    Some(unsafe { send(plugin.vt, &Event::Input { tag, node, input: Input::Header(anchor), here: here() }) })
}

#[cfg(test)]
pub(crate) fn header_pressed(icon: &HeaderIcon, anchor: evi_plugin::extensions::HeaderAnchor) -> Option<Reply> {
    mount_icon_pressed(Mount::HeaderActions, icon, anchor)
}

/// `meant`: a click on what had been there long enough, or Enter on what Tab had got to that long before
pub(crate) fn window_input(id: &str, scope: u64, key: NonZeroU64, node: u32, input: Input, meant: bool) {
    let Ok(g) = LOADED.try_read() else { return };
    let Some(l) = g.iter().find(|l| l.id == id) else { return };
    let tag = {
        let Ok(s) = l.ctx.people.lock() else { return };
        if !s.current() || s.scope.0 != scope { return; }
        let found = s.registry.entries().find_map(|(k, tag, r)| {
            match r {
                Resource::View { at, root } if k == key && find_node(root, node) => Some((tag, super::among_phoenixs(at))),
                _ => None,
            }
        });
        found
    };
    if let Some((tag, native)) = tag {
        if meant && input == Input::Press && (!native || l.ctx.steady()) {
            l.ctx.pressed();
        }
        unsafe { send(l.vt, &Event::Input { tag, node, input, here: here() }) };
    }
}

fn parse(cmd: &Command, text: &str) -> Result<Invocation, String> {
    if cmd.shape == Shape::Raw {
        return Ok(Invocation { raw: Some(text.into()), ..Default::default() });
    }
    let mut call = Invocation::default();
    let mut fields = text.split_whitespace();
    if let Shape::Branches(branches) = &cmd.shape {
        let branch = fields.next().ok_or("Choose a subcommand")?;
        call.path.push(branch.into());
        if branches.iter().any(|b| b.name == branch && matches!(b.children, evi_plugin::extensions::commands::Children::Group(_))) {
            call.path.push(fields.next().ok_or("Choose a subcommand")?.into());
        }
    }
    let params = cmd.parameters(&call.path).ok_or("Unknown subcommand")?;
    while let Some(field) = fields.next() {
        let (key, value) = field.split_once('=').ok_or("Use name=value for each argument")?;
        let mut quoted = None;
        if value.starts_with('"') {
            let tail = &text[value.as_ptr() as usize - text.as_ptr() as usize..];
            let mut stream = serde_json::Deserializer::from_str(tail).into_iter::<String>();
            quoted = Some(stream.next().ok_or("Missing text")?.map_err(|_| "Invalid quoted text")?);
            let rest = &tail[stream.byte_offset()..];
            if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
                return Err("Expected a space after the quote".into());
            }
            fields = rest.split_whitespace();
        }
        let value = quoted.as_deref().unwrap_or(value);
        let param = params.iter().find(|p| p.name == key).ok_or_else(|| format!("Unknown argument: {key}"))?;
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
                    Argument::Channel { id: id.parse().map_err(|_| invalid())?, kind: kind.parse().map_err(|_| invalid())? }
                }
                Kind::Attachment => return Err("File inputs aren't available here".into()),
                _ => return Err(invalid()),
            }
        };
        if !param.kind.accepts(&arg) || (!param.choices.is_empty() && !param.choices.iter().any(|(_, v)| *v == arg)) {
            return Err(invalid());
        }
        if call.arguments.insert(key.into(), arg).is_some() { return Err(format!("Duplicate argument: {key}")); }
    }
    if !cmd.accepts(&call) { return Err("Check the required arguments and their limits".into()); }
    Ok(call)
}

pub(crate) fn valid_arguments(cmd: &Command, text: &str) -> bool { parse(cmd, text).is_ok() }

pub(crate) fn run_local(selected: &LocalCommand, text: &str, channel: &str, account: u64) -> Result<Outcome, String> {
    let here = here().filter(|h| h.channel == channel && crate::discord::confirmed() == Some(account)).ok_or("Conversation changed")?;
    invoke(&selected.plugin, &selected.command, text, Some(here), Some(selected))
}

#[cfg(test)]
pub(crate) fn run(id: &str, cmd: &Command, text: &str) -> Result<Outcome, String> {
    invoke(id, cmd, text, here(), None)
}

pub(super) fn invoke(id: &str, cmd: &Command, text: &str, here: Option<Here>, selected: Option<&LocalCommand>) -> Result<Outcome, String> {
    let call = parse(cmd, text)?;
    let g = LOADED.try_read().map_err(|_| "Plugin is busy")?;
    let l = g.iter().find(|l| l.id == id).ok_or("Plugin stopped")?;
    let state = l.ctx.people.lock().map_err(|_| "Plugin stopped")?;
    if !state.current() { return Err("Account changed. Try again.".into()); }
    if let Some(selected) = selected {
        if state.scope != selected.scope || !selected.owner.ptr_eq(&Arc::downgrade(&l.ctx))
            || !state.registry.entries().any(|(key, _, r)| key == selected.key && matches!(r, Resource::Command(current) if current == cmd))
        {
            return Err("Command changed. Try again.".into());
        }
    }
    let event = state.registry.invoke(&cmd.name, call, here).map_err(|_| "Command changed. Try again.")?;
    drop(state);
    l.ctx.ran_command();
    match unsafe { send(l.vt, &event) } {
        Reply::Command(outcome) => Ok(outcome),
        _ => Err("No reply".into()),
    }
}

struct Write { ticket: Ticket, ctx: Weak<HostCtx>, tag: u32, key: String, value: Value }
static WRITES: Mutex<Vec<Write>> = Mutex::new(Vec::new());

pub(super) fn queue(ctx: &Arc<HostCtx>, tag: u32, key: String, value: Value) -> Result<(), Error> {
    if key.is_empty() || key.len() > 128 || key.contains(char::is_control) { return Err(Error::Refused); }
    let ticket = Ticket::capture(ctx)?;
    let mut jobs = WRITES.lock().map_err(|_| Error::Refused)?;
    if jobs.len() >= 64 || jobs.iter().filter(|w| std::ptr::eq(w.ctx.as_ptr(), &**ctx)).count() >= 8 {
        return Err(Error::Refused);
    }
    jobs.push(Write { ticket, ctx: Arc::downgrade(ctx), tag, key, value });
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
            UiItem::Number { key: k, min, max, .. } if k == key => value.as_i64().is_some_and(|n| (*min..=*max).contains(&n)),
            UiItem::Text { key: k, secret, max, .. } if k == key => {
                !*secret && value.as_str().is_some_and(|s| s.len() <= *max && !s.contains(['\r', '\n']))
            }
            UiItem::Select { key: k, choices, .. } if k == key => choices.iter().any(|(v, _)| value.as_str() == Some(v)),
            _ => continue,
        };
        if allowed || !valid { return false; }
        allowed = true;
    }
    allowed
}

// Drain once per frame. Saving synchronously in a callback would re-enter plugin sync.
pub(crate) fn flush(data: &mut crate::data::Data) {
    choices::flush(data);
    let Ok(jobs) = WRITES.lock().map(|mut g| std::mem::take(&mut *g)) else { return };
    if jobs.is_empty() { return; }
    let (mut changes, mut replies) = (Vec::new(), Vec::new());
    for Write { ticket, ctx, tag, key, value } in jobs {
        let Some(ctx) = ctx.upgrade() else { continue };
        if !ticket.valid(&ctx) { continue; }
        let items = crate::plugins::declared(&ctx.id);
        let Ok(g) = LOADED.try_read() else {
            complete(&ctx, ticket, tag, Err(Error::Refused));
            continue;
        };
        if !g.iter().any(|l| Arc::ptr_eq(&l.ctx, &ctx)) { continue; }
        let valid = !data.read_only && accepts(&items, &key, &value);
        if valid { changes.push((ctx.id.clone(), key, value)); }
        replies.push((ctx, ticket, tag, valid));
    }
    let mut saved = Ok(Value::Null);
    if !changes.is_empty() {
        match crate::data::save_plugin_changes(&crate::data::dir().join("settings.json"), &changes) {
            Ok(settings) => { data.settings = settings; data.error = None; data.sync_plugins(); }
            Err(e) => {
                data.error = Some(format!("Couldn't save settings: {e}"));
                saved = Err(Error::Failed("couldn't save settings".into()));
            }
        }
    }
    for (ctx, ticket, tag, valid) in replies {
        complete(&ctx, ticket, tag, if valid { saved.clone() } else { Err(Error::Refused) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use evi_plugin::extensions::ui::Align;

    fn button(tag: u32, label: &str, icon: Option<Image>, style: ButtonStyle) -> Node {
        Node::new(tag, Widget::Button { label: label.into(), icon, style, active: false, disabled: false, active_rgb: None })
    }

    fn stack(tag: u32, horizontal: bool, children: Vec<Node>) -> Node {
        Node { children, ..Node::new(tag, Widget::Stack { horizontal, gap: 8, align: Align::Center, wrap: true }) }
    }

    #[test]
    fn cards_and_rows_with_tag_0_are_all_kept() {
        let card = |tag, text: &str| Node { children: vec![Node::text(tag, text)], ..Node::new(0, Widget::Card { gap: 4 }) };
        let row = stack(0, true, vec![button(3, "Save", None, ButtonStyle::Primary), button(4, "Reset", None, ButtonStyle::Secondary)]);
        let root = stack(0, false, vec![card(1, "One"), card(2, "Two"), row.clone(), Node::text(5, "Last")]);
        root.validate().unwrap();
        assert!(supported(&root) && dialog_supported(&root));
        let mut out = Vec::new();
        append(&mut out, NonZeroU64::MIN, 1, &root);
        let [UiItem::Styled { root: one, .. }, UiItem::Styled { root: two, .. }, UiItem::Styled { root: three, .. }, UiItem::Widget { node: 5, .. }] = &out[..] else {
            panic!("{out:?}")
        };
        assert_eq!((&**one, &**two, &**three), (&card(1, "One"), &card(2, "Two"), &row));
    }

    #[test]
    fn a_button_has_an_icon_evi_can_draw_on_it() {
        let clock = || Some(Image::Named("Clock".into()));
        let ok = |label: &str, icon, style| supported(&button(1, label, icon, style));
        assert!(ok("Remind me", None, ButtonStyle::Secondary) && ok("Remind me", clock(), ButtonStyle::Secondary));
        assert!(ok("", clock(), ButtonStyle::Icon));
        assert!(!ok("", clock(), ButtonStyle::Primary) && !ok("", None, ButtonStyle::Icon));
        assert!(!ok("Go", Some(Image::Svg("<svg/>".into())), ButtonStyle::Icon));
        assert!(!ok("Go", Some(Image::Url("https://example.org/x.png".into())), ButtonStyle::Icon));
        assert!(ok(&"x".repeat(48), None, ButtonStyle::Ghost) && !ok(&"x".repeat(49), None, ButtonStyle::Ghost));
    }
}

#[test]
fn a_hidden_setting_keeps_its_limits() {
    use evi_plugin::Opt;
    let choices = [("a", "A"), ("b", "B")];
    let lines = [Opt::switch("on", "On", "", true).line(), Opt::number("n", "N", "", 3, 1, 9, 2).hidden().line(), Opt::select("s", "S", "", "a", &choices).hidden().line()];
    let items = crate::plugins::parse_ui(&lines);
    assert!(matches!(&items[..], [UiItem::Switch { .. }, UiItem::Hidden(_), UiItem::Hidden(_)]));
    let declared: Vec<_> = items.into_iter().map(crate::plugins::shown_or_not).collect();
    for (key, value, taken) in [("n", json!(9), true), ("n", json!(10), false), ("n", json!("9"), false), ("s", json!("b"), true), ("s", json!("c"), false), ("other", json!(1), false)] {
        assert_eq!(accepts(&declared, key, &value), taken, "{key} {value}");
    }
}
