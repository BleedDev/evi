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
use evi_plugin::{export, Evi, Plugin};

pub struct Hello { evi: Evi }

impl Plugin for Hello {
    const EVENTS: &'static str = "MESSAGE_CREATE";
    fn new(evi: Evi) -> Self { Self { evi } }
    fn gateway(&self, event: &str, payload: &mut [u8]) {
        self.evi.log(&format!("{event}: {} bytes", payload.len()));
    }
}
export!(Hello);
```

The type in `export!` has to be `pub`: the store builds a crate of its own around yours.

To try it, run `cargo build --release` and put the DLL and the manifest into `%APPDATA%\Evi\phoenix-plugins\<id>`, with the DLL's file name as `"dll"` in that copy of the manifest. Then turn the plugin on in Evi, after a restart of Discord if it isn't listed yet. Turn it off before you put in another build: Windows locks a DLL that's in use. What it logs is in `%TEMP%\evi_phoenix.log`.

## Test and check it

`Evi::for_tests()` is an Evi in memory for unit tests, with `Evi::timers_for_tests()`, `Evi::notices_for_tests()` and more to see what the plugin did. It refuses views and actions, as an old Evi does. `extensions::testing::TestEvi` takes them:

```rust
let test = TestEvi::new();
let plugin = Hello::new(test.evi);
test.registered(); // its views, commands and more, with their tags
test.performed();  // its actions
```

It takes whatever is valid by itself. Only a real Evi knows what each place takes and how it looks.

Before you upload, build it by the store's rules:

```sh
cargo run --manifest-path phoenix/dev/Cargo.toml -- plugins/my-plugin --check
```

This runs your tests, checks the files, runs the store's lints (no `unsafe`, files, network, processes or threads; only `serde` and `serde_json` besides the SDK) and builds the DLL through the store's wrapper. It installs nothing. evi.rest still does its own build and review.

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

## What people are asked

Evi asks the person, not the plugin: once for requests to Discord as them, with the list in `Plugin::API`, and once for writing in their message box. An insert right after a press on something of yours needs no question; replacing what they typed always does. A no comes back as `Error::Refused`. "Right after a press" is one second. Messages are sent, edited and deleted at most ten times in ten seconds.
