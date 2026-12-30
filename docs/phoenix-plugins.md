# Writing plugins for Evi on Phoenix

Phoenix is Discord's native client. A plugin's part for it is a small Rust crate, separate from the desktop part that [Writing Evi plugins](plugins.md) is about. The SDK is the crate [`phoenix/evi_plugin`](../phoenix/evi_plugin/src/lib.rs). Its docs are the reference (`cargo doc --open` in that folder); this page says what there is and where to look.

## A plugin

```
my-plugin/
  manifest.json          id, name, version, description, authors
  phoenix/Cargo.toml
  phoenix/src/lib.rs
```

```toml
[package]
name = "my_plugin"
version = "1.0.0"
edition = "2021"

[lib]
crate-type = ["cdylib", "rlib"]

[dependencies]
evi_plugin = { path = "../../../phoenix/evi_plugin" }

[lints.rust]
unexpected_cfgs = { level = "warn", check-cfg = ['cfg(evi_store_build)'] }

[workspace]
```

```rust
use evi_plugin::{export, Evi, Need, Plugin};

struct Hello { evi: Evi }

impl Plugin for Hello {
    const EVENTS: &'static str = "MESSAGE_CREATE";
    const CONSENT: &'static [Need] = &[];
    fn new(evi: Evi) -> Self { Self { evi } }
    fn gateway(&self, event: &str, payload: &mut [u8]) {
        self.evi.log(&format!("{event}: {} bytes", payload.len()));
    }
}
export!(Hello);
```

To try it, run `cargo build --release` and put the DLL and the manifest into `%APPDATA%\Evi\phoenix-plugins\<id>`, with the DLL's file name as `"dll"` in that copy of the manifest. Then turn the plugin on in Evi, after a restart of Discord if it isn't listed yet. Turn it off before you put in another build: Windows locks a DLL that's in use. What it logs is in `%TEMP%\evi_phoenix.log`.

## Consent comes first

Some things a plugin does only with the person's consent. Decide which ones yours needs before you write it, and list them in `Plugin::CONSENT`, each with one plain sentence that says why:

```rust
const CONSENT: &'static [Need] = &[
    Need::new(Permission::ReturnToVoice, "So nobody can drag you out of your channel."),
    Need::new(Permission::Status, "Switches your status on your schedule."),
];
```

| Permission | For |
|---|---|
| `Discord` | Requests to Discord as them: `Plugin::API`, `DiscordOp::SendMessage`, `EditMessage`, `DeleteMessage` |
| `Voice` | `Evi::voice`: joining and leaving any channel |
| `ReturnToVoice` | `Evi::voice`, but only back to the channel they were just moved out of or disconnected from |
| `Writing` | `Evi::insert_text`, `Evi::set_draft`, `Action::InsertComposer`, `Action::ReplaceComposer` |
| `Typing` | `DRAFT_CHANGE` |
| `Sending` | `MESSAGE_SEND` |
| `Status` | `DiscordOp::SetStatus`, `SetCustomStatus`, `ClearCustomStatus` |
| `Spotify` | `DiscordOp::SpotifyPlayer` |
| `SavedChats` | `extensions::history`, and drafts from `extensions::stores` |

- **When Evi asks:** once, for everything on the list, right after your plugin is installed. An update is asked about only if it adds a permission or a request to `API`. Your sentence is shown with each one, so write it for the person, not for a reviewer.
- **What isn't listed is refused.** `API` without `Permission::Discord`, or `DRAFT_CHANGE` or `MESSAGE_SEND` in `EVENTS` without theirs, doesn't compile. Anything else you use without listing it is refused as it runs, and `evi_phoenix.log` says so.
- **Expect a no, or no answer.** It comes back as `false` or `Error::Refused`, the answer is for each account, and it can change at any time in Plugins > Consent. Keep the rest of your plugin working without it, and don't ask the person yourself.
- **Ask for as little as you can.** Take the narrower of two permissions, list only the requests you make in `API` (each is described on its own), and leave out what you don't use yet; a later version can add it.

A plugin that needs none of this keeps `CONSENT` empty. Plugins built with an SDK from before `CONSENT` still work, and are asked about as they use something.

## Ask before you count on something

Discord and Evi both change, so ask at run time and have something simpler ready:

- `evi.has(Feature::X)`: whether this kind of thing works here at all.
- `evi.probe(&resource)`: whether Evi takes exactly this view, with these icons and styles, in this place. `Node::validate` only checks that a tree makes sense by itself.
- `evi.probe_action(tag, action)`: the same for an action.

## What you can do

| To | Use | Example |
|---|---|---|
| Follow what happens in Discord | `Plugin::EVENTS`, `Plugin::gateway` | [counter.rs](../phoenix/evi_plugin/examples/counter.rs) |
| Look up people, servers, channels, voice | `Evi::entity`, `extensions::stores` | |
| Put text into the message box | `Evi::insert_text`, `Evi::set_draft`; with word of how it went: `Action::InsertComposer`, `Action::ReplaceComposer` | [messages.rs](../phoenix/evi_plugin/examples/messages.rs) |
| Send, edit or delete a message | `DiscordOp::SendMessage`, `EditMessage`, `DeleteMessage`, with their routes in `Plugin::API` | [messages.rs](../phoenix/evi_plugin/examples/messages.rs) |
| Put an icon in the toolbar, or in the message box | `Mount::HeaderActions`, `Mount::ComposerActions` | [icons.rs](../phoenix/evi_plugin/examples/icons.rs) |
| Put buttons above the message box, apart or as one bar | `Mount::AboveComposer`; without a gap it's one bar | [icons.rs](../phoenix/evi_plugin/examples/icons.rs) |
| Put a line at the top of the member list, or above your name | `Mount::MemberList`, `Mount::UserPanel` | [icons.rs](../phoenix/evi_plugin/examples/icons.rs) |
| Put a button in the server list | `Mount::ServerList` | [icons.rs](../phoenix/evi_plugin/examples/icons.rs) |
| Have an icon move | `Image::Frames` (over and over), `Image::Cued` (while it's pointed at, or your window is open) | [icons.rs](../phoenix/evi_plugin/examples/icons.rs) |
| Put icons beside people's names, with a popup | `Resource::Decorator` with `Decorate::Person`; `Rendered::popup` | [people.rs](../phoenix/evi_plugin/examples/people.rs) |
| Open a window of your own design | `Mount::Dialog`, `Mount::Popout`, `Mount::Card` | [window.rs](../phoenix/evi_plugin/examples/window.rs) |
| Add to a right-click menu | `Plugin::menu`, `Resource::Menu` | [counter.rs](../phoenix/evi_plugin/examples/counter.rs) |
| Add settings, a slash command or a shortcut | `Plugin::fields`, `Resource::Command`, `Resource::Shortcut` | [counter.rs](../phoenix/evi_plugin/examples/counter.rs) |

Each place says in its docs what it takes, how much of it, and what a press sends you.

## Presses and limits

What people consent to is under [Consent comes first](#consent-comes-first). With `Permission::Writing` listed, an insert right after a press on something of yours goes in even before they've answered; replacing what they typed always needs their yes. "Right after a press" is one second. Messages are sent, edited and deleted at most ten times in ten seconds.
