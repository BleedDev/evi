//! Text into the open chat's message box, then a message sent, edited and deleted. The pencil by the message
//! box opens it.
use evi_plugin::extensions::{discord::DiscordOp, ui::*, Action, Error, Event, Handle, Input, Reply, Resource};
use evi_plugin::{Dialog, Evi, Need, Permission, Plugin, Row};
use std::{
    num::NonZeroU64,
    sync::{Mutex, MutexGuard},
};

const WINDOW: &str = "messages";
const LATER: &str = "later";
const PENCIL: &str = "M3 17.25V21h3.75L17.8 9.94l-3.75-3.75L3 17.25ZM20.7 7.04a1 1 0 0 0 0-1.41l-2.34-2.34a1 1 0 0 0-1.41 0l-1.83 1.83 3.75 3.75 1.83-1.83Z";

const ICON: u32 = 1;
const INSERT: u32 = 2;
const SEND: u32 = 3;
const EDIT: u32 = 4;
const DELETE: u32 = 5;

fn worked(worked: bool) -> Result<(), Error> {
    worked.then_some(()).ok_or(Error::Refused)
}

#[derive(Default)]
struct State {
    open: bool,
    said: String,
    /// Send was pressed once: the next press sends
    sure: bool,
    /// Chat and message
    sent: Option<(NonZeroU64, NonZeroU64)>,
}

struct Messages {
    evi: Evi,
    state: Mutex<State>,
    _icon: Option<Handle>,
}

fn id(text: &str) -> Option<NonZeroU64> {
    text.parse().ok()
}

impl Messages {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn say(&self, what: &str, result: Result<&str, Error>) {
        let said = match result {
            Ok(done) => format!("{what}: {done}"),
            Err(why) => format!("{what}: no ({why:?})"),
        };
        self.evi.log(&said);
        self.state().said = said;
    }

    fn press(&self, button: &str) {
        let evi = self.evi;
        let sure = std::mem::take(&mut self.state().sure);
        let sent = self.state().sent;
        match button {
            "insert" => self.say("Insert", worked(evi.insert_text("[inserted]")).map(|()| "on its way")),
            "told" => self.say("Insert and tell", evi.perform(INSERT, Action::InsertComposer("[told]".into())).map(|()| "on its way")),
            "set" => self.say("Replace", worked(evi.set_draft("[replaced]")).map(|()| "on its way, or asked about")),
            "later" => {
                let set = evi.timer(LATER, 5_000);
                self.say("In 5 seconds", if set { Ok("waiting") } else { Err(Error::Unsupported) });
            }
            "send" if !sure => {
                let mut state = self.state();
                state.sure = true;
                state.said = "Everyone in this chat will see it. Press Send again to do it.".into();
            }
            "send" => {
                let sending = evi.here().and_then(|here| id(&here.channel)).ok_or(Error::Missing);
                self.say("Send", sending.and_then(|chat| evi.discord_op(SEND, DiscordOp::SendMessage { channel: chat, content: "Evi test message".into(), reply_to: None, mention_replied_user: None })).map(|()| "on its way, or asked about"));
            }
            "edit" => self.say("Edit", sent.ok_or(Error::Missing).and_then(|(chat, message)| evi.discord_op(EDIT, DiscordOp::EditMessage { channel: chat, message, content: "Evi test message, edited".into() })).map(|()| "on its way")),
            "delete" => self.say("Delete", sent.ok_or(Error::Missing).and_then(|(chat, message)| evi.discord_op(DELETE, DiscordOp::DeleteMessage { channel: chat, message })).map(|()| "on its way")),
            _ => {}
        }
    }
}

impl Plugin for Messages {
    const API: &'static str = "POST /channels/*/messages,PATCH /channels/*/messages/*,DELETE /channels/*/messages/*";
    const CONSENT: &'static [Need] = &[
        Need::new(Permission::Discord, "Sends, edits and deletes the message you test with."),
        Need::new(Permission::Writing, "Puts the sample text into your message box."),
    ];

    fn new(evi: Evi) -> Self {
        let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="currentColor" d="{PENCIL}"/></svg>"#);
        let icon = Resource::View { at: Mount::ComposerActions, root: Node::icon(1, Image::Svg(svg)) };
        let icon = evi.register(ICON, icon).map_err(|why| evi.log(&format!("no pencil by the message box: {why:?}")));
        Self { evi, state: Mutex::default(), _icon: icon.ok() }
    }

    fn dialog(&self, _: &str) -> Option<Dialog> {
        let state = self.state();
        let row = |id: &str, title: &str, text: &str, button: &str| Row::action(id, title, text, button);
        let mut mine = [
            row("edit", "4. Edit it", "The message this sent. No press needed while it's fresh.", "Edit"),
            row("delete", "5. Delete it", "Only right after a press, as this is.", "Delete"),
        ];
        mine.iter_mut().for_each(|r| r.enabled = state.sent.is_some());
        let [edit, delete] = mine;
        let said = if state.said.is_empty() { "Nothing pressed yet." } else { &state.said };
        let send = if state.sure { "Send, others see it" } else { "Send" };
        Some(
            Dialog::new("Try Evi's message calls")
                .item(evi_plugin::Item::text(said))
                .item(row("insert", "1. Insert at the caret", "Goes in at once, as you pressed for it.", "Insert"))
                .item(row("told", "1b. Insert, and hear how it went", "The line at the top changes when it's in.", "Insert"))
                .item(row("later", "1c. Insert in 5 seconds", "Long after your press, so Evi asks the first time.", "Start"))
                .item(row("set", "2. Replace what's in the box", "Evi asks the first time, also right after a press.", "Replace"))
                .item(row("send", "3. Send a message", "To the chat that's open. Use a server with only you in it.", send))
                .item(edit)
                .item(delete),
        )
    }

    fn input(&self, _: &str, button: &str, _: &str) {
        if button.is_empty() {
            self.state().open = false;
        } else {
            self.press(button);
        }
    }

    fn timer(&self, timer: &str) {
        if timer == LATER {
            self.say("In 5 seconds", worked(self.evi.insert_text("[later]")).map(|()| "on its way, or asked about"));
        }
    }

    fn extension(&self, event: Event) -> Reply {
        match event {
            Event::Input { tag: ICON, input: Input::Press | Input::Header(_), .. } => {
                self.state().open = self.evi.show(WINDOW);
                return Reply::Handled;
            }
            Event::Completed { tag: INSERT, result } => self.say("Insert and tell", result.map(|_| "it's in the box")),
            Event::Completed { tag: SEND, result } => {
                let message = result.map(|m| Some((id(m["channel"].as_str()?)?, id(m["message"].as_str()?)?)));
                if let Ok(sent) = message {
                    self.state().sent = sent;
                }
                self.say("Send", message.map(|_| "sent"));
            }
            Event::Completed { tag: EDIT, result } => self.say("Edit", result.map(|_| "edited")),
            Event::Completed { tag: DELETE, result } => {
                if result.is_ok() {
                    self.state().sent = None;
                }
                self.say("Delete", result.map(|_| "deleted"));
            }
            // Also comes once as Discord starts
            Event::AccountChanged(_) => {
                let mut state = self.state();
                *state = State { open: state.open, ..State::default() };
            }
            _ => return Reply::Pass,
        }
        if self.state().open {
            self.evi.show(WINDOW);
        }
        Reply::Pass
    }
}

evi_plugin::export!(Messages);
