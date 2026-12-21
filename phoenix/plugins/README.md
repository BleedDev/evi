# Optional Rust plugins for Windows Phoenix

All ten packages use Evi's ABI 2 and are disabled by default. A DLL runs as trusted native code. These packages do not require a Sunbird, JavaScript or WebAssembly runtime.

The native UI integrations target **Phoenix 2.0.101989 stable on Windows x64**. Each integration checks the build and its own call sites and layouts before activation. A failed check disables the affected integration. The current checks cover the offline client image and synthetic host fixtures. Live Phoenix behavior remains unverified.

## Using the plugins

Channel Actions is the **+** menu beside the composer. Shortcuts below use **Ctrl+Shift** while Phoenix chat has focus. F6, F8 and F10 open that same menu. Choose the corresponding submenu there. Menus depend on a recognized target and the running build. Local saved lists use the confirmed account. Names may fall back to IDs until Phoenix displays the corresponding rows.

| Plugin | Where to find it | Behavior |
|---|---|---|
| [Message Tools](message-tools/src/lib.rs) | Message menu, Shift + double-click, F6 | Copy timestamps or a message link. Schedule 10- or 60-minute reminders, reschedule, dismiss or return to a message. The 12 reminders are session-only. |
| [Pinboard](pinboard/src/lib.rs) | DM, channel and server menus, Channel Actions, F7 | Toggle the active pin with F7. Organize up to 24 DMs into three groups, fold them or change order. Keep up to 24 server channel shortcuts with priority marks. Group names use text settings. |
| [Bookmarks](bookmarks/src/lib.rs) | Message menu, Channel Actions, F8 | Store up to 24 channel or message destinations locally. Jump in Phoenix, copy a link or remove a bookmark. Message bodies are excluded. |
| [Call Deck](call-deck/src/lib.rs) | Channel Actions, your own user menu, F9 | Request mute, deafen, disconnect or the share picker through verified controls with confirmation. Sharing still requires your selection. F9 toggles a 25-minute reminder. Optionally start a reminder on an observed voice join. |
| [GIF Shelf](gif-shelf/src/lib.rs) | GIF picker menu, Channel Actions, F10 | Save up to 20 public Tenor links, copy them, change order or remove them. Recently displayed favorites are a limited sample of rendered tiles. |
| [Profile Tools](profile-tools/src/lib.rs) | Profile badge, user menu | Show the creation time and copy timestamps, profile link or user ID. |
| [Server Card](server-card/src/lib.rs) | Server menu → Server info | Copy the server ID, timestamps or public widget link. Load an online count on demand from the public Discord widget if enabled. Reopen the menu to see the result, cached for five minutes. |
| [Platform Indicators](../evi_plugin/examples/people.rs) | Person rows | Show available desktop, mobile, web and console presence. |
| [Voice Indicator](voice-indicator/src/lib.rs) | Person rows | Mark observed peers in your call. Joining mid-call can leave gaps until the next voice event. |
| [Quick Look](quick-look/src/lib.rs) | Channel Actions | Choose reversible accents, supported installed font pairs, viewer zoom and wheel preferences, and the standard message tone and volume. Existing mute choices are respected. |

Call Deck also exposes alert settings. Chimes are opt-in and limited to one every five seconds. The Windows file chooser accepts a standard 16-bit mono or stereo PCM WAV at 8–48 kHz, up to two seconds. The host keeps the samples in memory. An optional Windows shortcut uses an approved Ctrl+Shift+F1…F24 combination, excluding F12 and conflicting bindings. Unloading the plugin or changing accounts releases the binding.

## Building and testing

Use PowerShell 7, the Windows SDK and the MSVC Rust toolchain from the repository root.

```powershell
./phoenix/plugins/build.ps1 -Test
./phoenix/plugins/build.ps1 -Release -Test
cargo test --locked --manifest-path phoenix/evi_plugin/Cargo.toml --target-dir phoenix/host/target
cargo build --locked --manifest-path phoenix/host/Cargo.toml -p evi_core --lib
```

The script stages manifest/DLL pairs in `phoenix/plugins/target/packages/debug` or `release`. With `-Test`, it runs workspace tests and loads all ten staged builds through the host with disposable app data. The host fixture exercises synthetic accounts, menus, decorations and stale actions. It skips actual network calls, clipboard changes, sound playback, Windows shortcut registration and live client actions. The script does not install or launch Phoenix.

The ignored `native_ui::tests::offline_image` test takes `EVI_PHOENIX_STATIC` pointing at an unmodified matching EXE and reads it as bytes. Run that one test by name. Other ignored tests have their own prerequisites.

## SDK and limits

- See the [extension protocol](../evi_plugin/src/extensions/mod.rs), [typed menu rows](../evi_plugin/src/extensions/menus.rs) and [destination helpers](../evi_plugin/src/links.rs). Keep registration handles alive. Use exact resource, action and query probes. Treat an unsupported variant or an older host's protocol error as unavailable. A registered resource alone cannot guarantee a matching Phoenix surface.
- Return `Reply::MenuTree` for a dynamic menu's children. Give commands stable unique keys. `Row::Jump` and `Row::Copy` use typed destinations and clipboard formats. `Row::Setting` supports declared switches and choices. Text and secret fields are excluded. Revalidate the account and selected conversation before making a change.
- `Query::FavoriteGifs` only returns recently observed public results. Lookup is a short-lived cache of rendered channel, user and server names. Neither API provides a complete account inventory. There is no authenticated Discord transport in this port.
- The packages use Phoenix menus and existing row and viewer surfaces. Native custom profile tabs, general page or floating mounts and a separate image lens remain unsupported. Evi's existing plugin settings and alert pop-ups still handle text preferences and feedback. Confirmations and file selection use Windows dialogs.
