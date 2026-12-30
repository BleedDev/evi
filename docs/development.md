# Developing Evi

A Discord desktop client mod. Plugins are separate bundles loaded at runtime and hot-reload when their files change. They can rewrite Discord's source, hook any exported function, and run code in Electron's main process.

## Quick start

Use the Bun version pinned in `package.json`.

```sh
bun install
bun run build            # core + plugins into dist/
bun run inject           # point Discord Stable at this repo's dist/ (quit Discord first, or add --restart)
bun run dev              # rebuild on save
```

With `bun run dev` running:

- **Plugin edits** apply live: the plugin stops, its new code is evaluated, and it starts again. Discord doesn't reload.
- **Renderer core edits** apply on `Ctrl+R` in Discord.
- **Main process edits** need Discord restarted.

Press `Ctrl+Shift+D` in Discord to open the settings panel, where you manage plugins, themes, Quick CSS and patch health, and try out new source patches in the Patch Helper. The same pages are also in Discord's own settings, under Evi, and Discord's settings search finds Evi's tabs, the installed plugins and every plugin setting (with the Plugins tab's matching, `src/shared/settingsSearch.ts`). Results are Discord's own rows under Evi; choosing one opens that tab, the plugin's card, or the plugin's settings with that setting highlighted.

The Bun developer CLI (`src/cli`, run as `evi`) works with local builds. `bun run compile` builds `dist/evi.exe`; `bun scripts/build.ts --release --cli` builds it for every system at once (re-signing the macOS ones ad hoc with [rcodesign](https://github.com/indygreg/apple-platform-rs/releases), on your `PATH` or `RCODESIGN=`). For release downloads, use [Evi Setup](#evi-setup).

Where it finds Discord and keeps its data:

| | Discord | Evi's data |
|---|---|---|
| Windows | `%LOCALAPPDATA%\Discord\app-*` | `%APPDATA%\Evi` |
| macOS | `Discord*.app` in `/Applications` or `~/Applications` | `~/Library/Application Support/Evi` |
| Linux | `$XDG_CONFIG_HOME/<folder>/app-*` first; then packages in `/usr/share`, `/usr/lib`, `/usr/lib64`, `/opt`, `~/.local/share`, or tarballs in `~/Discord*` | `$XDG_CONFIG_HOME/Evi` |

On Linux, `XDG_CONFIG_HOME` defaults to `~/.config`; bootstrap folders are `discord`, `discordptb`, `discordcanary` and `discorddevelopment`. Under sudo, the tools use the invoking user's `~/.config`. Paths below use Windows notation (`%APPDATA%\Evi`); substitute the data directory above on macOS/Linux.

System-wide Linux package installs belong to root: terminal operations that change them need `sudo` (user-owned `~/.config` and `~/Discord` installs do not). Evi's data still goes to your home and belongs to you; start Discord manually afterward, so it doesn't run as root. On macOS, the terminal needs **App Management** (System Settings → Privacy & Security) to change `Discord.app`. Flatpak and Snap aren't supported: Snap is read-only and Flatpak's sandbox can't see Evi's data.

```
evi install   [--flavor stable|ptb|canary|development|all] [--restart | --wait] [--dev]
evi uninstall [--flavor ...] [--restart]
evi status
evi update    [--check] [--flavor ...] [--restart]
```

### Evi Setup

Evi Setup (`installer/`, Rust with an optional [Tauri](https://tauri.app) GUI) accepts `status`, `check`, `install` and `uninstall`. With no arguments, GUI builds open a window; CLI-only builds show status. Install/uninstall accept comma-separated `--flavor stable,ptb` or `all` (default `stable`) and `--no-restart`. `--json` (alias `--headless`) prints results to stdout; progress goes to stderr.

It closes Discord before swapping archives, migrates `Delight` data, and writes core into `%APPDATA%\Evi\core`. Existing official plugins are refreshed; removed ones stay removed, and retired IDs are deleted unless store-installed. Fresh installs add no plugins. Successful installs start Discord; uninstalls reopen only a previously running Discord. `--no-restart` or sudo/pkexec means starting it manually.

Setup checks the latest release's `evi-core.json` against `evi-core.json.sha256`, using `https://evi.rest/v1/github` then GitHub. `EVI_UPDATE_API` overrides the API; `EVI_CORE_FILE=dist/embed.json` uses a local build. HTTPS uses rustls and system trust, not OpenSSL; minimal Linux systems need a CA bundle (usually `ca-certificates`).

With Rust installed, `bun scripts/build.ts --installer` builds `dist/Evi-Setup.exe`, universal `Evi-Setup-macos.zip` or `Evi-Setup-linux-<x64|arm64>`. Linux GUI builds need WebKitGTK 4.1; `--installer-cli` instead produces `Evi-Setup-linux-cli-<x64|arm64>` without Tauri, GTK, WebKit or OpenSSL. Standalone installer builds leave core/plugins untouched.

`src/main/persist.ts` carries the loader into Windows/Linux `app-*` updates at startup, after publication/settling, and on quit. Linux watches the profile root shallowly and only `app-*` trees recursively, ignoring caches. On macOS, it hands off a helper when Discord quits into a ShipIt update.

In-place installs use launchd (macOS) or systemd path units (Linux), running `--headless relink` (`installer/src/autorepair.rs`). Watcher setup failure is a note, not installation failure. Root-owned Linux folders need `sudo` in the terminal; the GUI asks via `pkexec` (polkit). System watchers run a root-owned Setup copy in `/usr/local/lib/evi`.

### Updating

Evi updates from inside Discord: Evi settings → **Updates** downloads `evi-core.json` (trying `.gz` first), checks `evi-core.json.sha256`, writes the core and refreshes existing official plugins (`src/main/coreUpdate.ts`), then restarts Discord. With **Install updates in the background** on, Evi stages a newer release as `update-core.json.pending` (`update-staged.json`) and applies it on `will-quit`. Dev builds and source checkouts never update silently; update source checkouts with `git pull` and `bun run build`.

### Releasing

`.github/workflows/release.yml` runs from the Actions tab (`version` input) or a `v*` tag matching `package.json` and `src/shared/changelog.ts`. It builds `evi-core.json` (`.gz`, `.sha256`) and runs typecheck, Bun tests and the source CLI integration tests. It reuses the previous Setup assets after verifying their checksums when `installer/` and `.github/workflows/setup-builds.yml` are unchanged; otherwise, or with `rebuild_setup`, it builds them across Windows, macOS and Linux. A separate `publish` job attaches the core and Setup assets (`--prerelease` when the version has a `-suffix`); developer CLI binaries are not published.

## How it works

```
Discord.exe
 └ resources/app.asar        our loader (src/shared/shim.ts). Falls back to vanilla if the core fails
    └ core/main.js           src/main: IPC, settings, plugin host + native modules, file watchers
       ├ session preload     src/preload: hands EviNative to the renderer only, injects it before Discord's scripts
       │  └ renderer.js      src/renderer: webpack capture, patching, plugin manager, UI
       └ resources/_app.asar Discord's untouched original, loaded after setup
```

- **Setup.** `installer/src/cli.rs` parses commands with Clap; `gui.rs` handles the window. They share `ops.rs` for installation, rustls with the system's certificate trust for downloads, and a version embedded from `package.json` by `build.rs`.
- **Injection.** Electron loads `app.asar` before an `app` folder, so the installer renames Discord's archive to `_app.asar` and writes a tiny loader in its place. Update persistence is handled by `src/main/persist.ts` and the external watchers described above.
- **Preload.** Instead of replacing Discord's `BrowserWindow`, we register an extra session preload, so Discord's own preload is never touched.
- **Webpack capture.** Discord is built with rspack. Four runtimes share `webpackChunkdiscord_app`: libdiscore, fast-connect, sentry and the main app. We trap the array's `push` assignment, get each runtime's `__webpack_require__` through a fake chunk, and wrap every module factory. The runtime that executes the most modules is treated as the main one.
- **Two patching models**, both first-class:
  - **Source patches** (`src/renderer/patching/source.ts`) rewrite a module's code right before it first runs. They can change anything. `\i` matches any minified identifier, and `$self` refers to your plugin. Each patch is compiled separately and reverted if it produces invalid code.
  - **Export hooks** (`src/renderer/patching/hooks.ts`) are chained `before` / `after` / `instead` hooks on any function (module exports, store methods, components). They survive most Discord updates. Exports are made configurable at capture time so this always works.
- **Patch health.** The Patches tab checks every source patch against every module factory Discord has registered. Each patch is reported as `applied`, `waiting` (lazy chunk), `broken` (Discord changed) or `ambiguous`. After a Discord update, you see exactly which patch broke.
- **Patch Helper.** Write a `find`, `match` and `replace` and see, as you type, which modules the find hits, what the match catches with context, the code before and after, and whether the patched module still compiles. It uses the patcher's own matching and compile steps, and gives you the finished patch to paste into your plugin. Started from a plugin's own patch, it also gives the fix as a hotfix.
- **Hotfixes.** When a Discord update breaks a plugin, Evi's team publishes the fix on evi.rest and every install picks it up within minutes, without a new version of the plugin (`src/shared/hotfixes.ts`). A hotfix covers a range of the plugin's versions and swaps out what broke: a source patch's `find` and replacements (by its place in `patches`, guarded by the find it has now), or a lookup's target (as the Patches tab shows it). Evi fetches them as Discord starts and keeps the last list on disk, so fixed patches apply as modules first load, even offline; a new one arriving later restarts the plugin with it. A withdrawn hotfix stops applying when the plugin next starts. Health reports from an install running a hotfix carry its revision, so the store shows the plugin as fixed by Evi until installs running the fix report it broken again.

## Plugins

Install plugins from the [store](#plugin-store) and toggle them in the Plugins tab. Some official plugins and their manifest defaults:

| Plugin | Default | What it does |
|---|---|---|
| Clear URLs | on | Removes tracking parameters (utm_source, si...) from links you send |
| Fast Lists | on | Skips rendering work for servers, messages and members far out of view |
| No Track | on | Turns off Discord's analytics, metrics and Sentry, and blocks their requests |
| Smooth Typing | on | Batches draft saves while you type, halving the worst frame drops |
| Experiments | off | Unlocks the Experiments and developer settings tabs |
| Dedicated GPU | off | Runs Discord on the dedicated GPU on computers with two (after a restart) |
| Silent Typing | off | Others don't see you typing. Toggle with `/silenttyping` or the keyboard button in the chat bar |

## Themes

A theme is a `.css` file in `%APPDATA%\Evi\themes`. Turn it on in the Themes tab. Saving the file restyles Discord right away, and new files show up without a reload. BetterDiscord-style headers are read for the name, description, author and version:

```css
/**
 * @name Midnight
 * @description A darker Discord
 * @author you
 * @version 1.0.0
 */
```

Without a header, the file name is used. **Add from URL** downloads an `https://` link to a CSS file (up to 2 MB) into the themes folder and turns it on. For GitHub, use the Raw link. Enabled themes apply before Discord first paints, and Quick CSS always goes on top of them.

**Editor** (the tab next to the Theme Store) makes a theme without writing CSS: start from Discord's dark or light colours, or from a theme you have, and pick colours for the backgrounds, text, icons, accent, links and mentions, plus corner roundness and a font. Discord changes as you pick them; while settings are closed, a small bar keeps the unsaved preview in view with **Keep editing** and **Discard changes**, and discarding puts Discord back exactly as it was. **Save theme** writes a plain `.css` file with the usual header (`@base dark|light` says which of Discord's appearances it styles) and turns it on. Themes the editor made are edited in place; any other theme is only a starting point and stays as it is. The model lives in `src/shared/themeEditor.ts`.

**Publish to store** sends a saved theme to evi.rest for review, as the account this install is linked to (verified authors only). Authors can also send one from their dashboard on the site. Community themes load nothing from the internet: `@import` is refused, and `url()` may only hold `data:` URLs or images on Discord's CDN, since anything else tells whoever hosts it who uses the theme (`src/shared/themeSubmissions.ts`). Approved themes show in the Theme Store with the Community label and their verified author, and can be reported like plugins.

## Backup and restore

The Backup tab saves everything to one JSON file (`evi-backup-YYYY-MM-DD.json`): settings, which plugins are on and their settings, themes and Quick CSS. Plugin code isn't included; the file lists the plugins you had, and restoring shows which ones aren't installed so you know what to reinstall.

**Choose backup file** validates the file (format `evi-backup`, version 1, up to 16 MB) and shows what would change before anything is written. Pick how to restore:

- **Merge**: the backup's plugin choices and settings win, everything else stays, enabled themes are combined, and your Quick CSS is kept unless it's empty.
- **Replace**: settings and Quick CSS become exactly the backup's, and themes that aren't in the backup are turned off.

Both write the backup's themes (new files, or changed ones overwritten) and never delete anything. All files are written together or not at all, and Discord updates live, no reload.

## Plugin store

The **Plugin Store** lists plugins from `https://evi.rest/registry.json`; themes have their own store in the Themes tab. Search by name, description, author or tag, then **Install**, **Update** or **Uninstall**. Main writes plugins into `%APPDATA%\Evi\plugins\<id>` and announces changes to the renderer for live reload, without restarting Discord. The install/update IPC reply and plugin-change notification use separate channels: a successful reply does not itself confirm that renderer hot reload has finished.

- **Every file is verified.** The registry lists a sha256 for each file. Evi downloads all of them (https only, redirects included, 5 MB per file, 1 MB for the registry), checks each hash and the manifest (same id, standard file names), and only then writes anything. A mismatch is rejected and nothing is written.
- **Installs are atomic.** Files are staged in `%APPDATA%\Evi\store-staging`, outside the plugins folder, and moved into place with one rename. An update moves the old folder aside first and puts it back if the swap fails.
- **Native plugins ask first.** A plugin with a `native.js`, or with `chromiumSwitches`, runs outside Discord's page with full access to your computer. The registry must mark it `"native": true`, and installing it (or updating it) takes an explicit confirmation that says so. Main refuses the install without it.
- **Permissions are enforced.** A plugin declares the sites it contacts and whether it reads messages, sends messages or changes settings (`permissions` in its manifest, see [docs/plugins.md](plugins.md#permissions)); the registry carries it, the store shows it, and Evi blocks the rest of what the plugin does through Evi. An update that asks for more asks first, from main like full access. Plugins that don't declare still run, labelled *Doesn't declare its permissions*.
- **Protects local work.** Store installs carry a `.evi-store.json` marker; installs/updates never overwrite an unmarked local plugin folder. Uninstalling a manually added plugin asks before deleting it. Dev-build plugins are hidden, not deleted from the repo.
- **Updates** are offered when the registry's version is newer than the installed one (`1.10.0` > `1.9.0`, `1.0.0` > `1.0.0-beta`). Plugins whose `minEviVersion` is newer than your Evi can't be installed.
- **Another registry.** Put `{ "registryUrl": "https://…/registry.json" }` in `%APPDATA%\Evi\store.json`. The renderer can't change it: Discord's page only ever asks for a plugin id, main decides where the files come from. `EVI_STORE_URL` overrides both (the tests use it).

### Registry format

```json
{
    "schema": 1,
    "plugins": [{
        "id": "no-track",
        "name": "No Track",
        "description": "Blocks Discord's analytics requests.",
        "authors": ["Evi"],
        "version": "1.0.0",
        "tags": ["privacy"],
        "native": true,
        "minEviVersion": "0.1.0",
        "files": {
            "manifest.json": { "url": "https://…/no-track/manifest.json", "sha256": "…" },
            "index.js": { "url": "https://…/no-track/index.js", "sha256": "…" },
            "native.js": { "url": "https://…/no-track/native.js", "sha256": "…" }
        }
    }]
}
```

`id` is lowercase letters, digits and dashes (it becomes the folder name). `manifest.json` and `index.js` are required, `native.js` only on native entries, and no other files are allowed. URLs must be `https://`, hashes 64 lowercase hex digits. An invalid entry is skipped and the rest still load; a malformed document is rejected. The rules live in `src/shared/store.ts`.

### Publishing to the registry

```sh
bun run build
bun scripts/registry.ts
```

This copies the built official plugins into `store/plugins/<id>/` and writes `registry.json` with their hashes, pointing at `https://evi.rest/store/plugins`, and copies `themes/*.css` into `store/themes/`. Commit both together: the registry only matches the files from the same run. The same build always gives the same files and hashes. Name, description, authors, version and `tags` come from each plugin's `manifest.json`; `minEviVersion` too, defaulting to the current Evi version. Options: `--base <https url>` to serve the files from somewhere else, `--files <dir>` for where to copy them, `--out <file>` for the registry, `--only id,id` to publish a subset. The script checks its output with the app's own validation before writing it.

## Safe mode

A plugin, theme or Quick CSS that breaks Discord can't lock you out of it. Safe mode keeps Discord and Evi's settings working, but disables all plugins (official ones included, even their top-level code, native side and Chromium switches), themes and Quick CSS.

- **Crash loops.** Each start is counted in `%APPDATA%\Evi\safe-mode.json`. Once plugins have started and Discord has stayed up for 5 seconds, the start counts as healthy and the counter goes back to 0. A start that crashes, hangs or gets closed before that leaves it up. After 2 of those in a row, the next start is in safe mode.
- **Crashes while Discord runs.** If Discord's window crashes twice within 2 minutes, Discord switches to safe mode on the spot: native plugin code is stopped and the window reloads without plugins.
- **Staying safe.** Safe mode caused by crashes stays on across restarts until you leave it. If Discord still fails to start twice in safe mode, the next start skips Evi entirely, then it's back to safe mode.
- **On demand.** `Discord.exe --evi-safe` starts in safe mode once; `Discord.exe --vanilla` skips Evi entirely for one start.

A notice in Discord (and at the top of the Plugins tab) says why safe mode is on and names the most recent change that's still on: a plugin turned on, added or updated, its settings changed, a theme turned on or edited, or a Quick CSS edit. It offers **Disable &lt;it&gt; and restart** and **Exit safe mode and restart**. Turning a plugin on is written to disk before any of its code runs, so a plugin that crashes Discord the moment you enable it is still named. In safe mode you can still turn plugins and themes on and off; the changes apply once you leave it.

## Message Logger

An official plugin, off by default. Deleted messages stay in the chat, tinted red and marked **Deleted**, and edited messages show their previous versions under them, rendered with Discord's own markdown. Messages you delete yourself vanish as usual. Settings: keep deleted messages, keep edit history, ignore my own deletes, ignore my own messages, ignore bots, and how many messages to log per channel (the oldest are forgotten past it). The settings card counts what's logged and has a **Clear logged messages** button.

Nothing is written to disk. It uses no source patches: it hooks MessageStore's own entries in the Flux dispatcher, so only MessageStore keeps a deleted message (unread counts and mentions still see the delete), and the exported function that renders a message's accessories. Turning it off really deletes the kept messages and hides every edit history.

## Writing a plugin

The full guide, including how to have Claude generate a plugin, is in [docs/plugins.md](plugins.md).

`bun run plugin new my-plugin` creates a buildable starter in `userplugins/`. `bun run plugin check my-plugin --open` shows its store page, runs the upload checks and prints the safety check reviewers see. `bun run plugin login` links the terminal to your evi.rest account; `bun run plugin upload my-plugin` sends it for review, and `bun run plugin status my-plugin` shows the result. The older `new-plugin` and `preview-plugin` scripts still work.

A plugin is a folder in `plugins/` (official) or `userplugins/` (yours, gitignored):

```
plugins/my-plugin/
  manifest.json    { "id": "my-plugin", "name": "My Plugin", "description": "…" }
  index.ts(x)      renderer code, required
  native.ts        main-process code, optional
```

```tsx
import { definePlugin, filters } from "@evi/api";

export default definePlugin({
    settings: {
        loud: { type: "boolean", label: "Shout every message", default: false },
    },

    // Source patch: rewrite Discord's code before it runs
    patches: [{
        find: "Object.defineProperties(this,{isDeveloper",
        replace: { match: /(?<=isDeveloper:\{[^}]*?get:\(\)=>)\i/, with: "$self.isDev()" },
    }],
    isDev: () => true,

    // Everything registered through ctx is undone automatically on stop / hot reload
    start(ctx) {
        ctx.hookExport("before", filters.byProps("sendMessage", "editMessage"), "sendMessage", ({ args }) => {
            if (ctx.settings.get("loud")) args[1].content = args[1].content.toUpperCase();
        });
        ctx.flux.subscribe("MESSAGE_CREATE", action => ctx.logger.info(action.message.content));
        ctx.addStyle(".some-class { color: hotpink; }");
    },
});
```

The `ctx` object:

| Member | What it does |
|---|---|
| `hook.before / after / instead(obj, key, cb)` | Hook a function on an object |
| `hookExport(kind, filter, [method], cb)` | Hook a webpack export as soon as its module loads, even if the module is lazy |
| `waitFor(filter, cb)` | Get notified when a matching export appears |
| `flux.subscribe(type, handler)`, `flux.dispatch(action)` | Subscribe to and dispatch Flux actions |
| `settings.get / set / all / use() / onChange(cb)` | Typed settings from your schema. `use()` is a React hook, `onChange` is removed on stop |
| `native.call(method, ...args)` | Call a function exported by your `native.ts` |
| `toast(message, { type?, duration?, position? })` | Show one of Discord's toasts. `type` is `"info"` (default), `"success"` or `"failure"` |
| `contextMenu(navId, (children, props, menuProps) => void)` | Add items to a Discord menu. Removed on stop |
| `command({ name, description, options?, predicate?, execute })` | Register a local slash command. Removed on stop |
| `addStyle(css)`, `setInterval`, `setTimeout`, `onDispose(fn)` | Tracked resources, cleaned up on stop |

### Hot reload on Phoenix

```sh
cargo run --manifest-path phoenix/dev/Cargo.toml -- plugins/last-seen
```

This builds the plugin's Phoenix part, installs it into `%APPDATA%\Evi\phoenix-plugins\<id>`, and does it again on every save (`--once`: only once; `--check`: installs nothing, but tests and builds it by the store's rules). Turn the plugin on in Evi; a running Phoenix then swaps each new build in. A plugin installed from the store has to be removed first.

- **What triggers a swap.** Evi watches the plugins folder and follows a changed `manifest.json`. Windows locks a loaded DLL, so every build needs a file name of its own, and the manifest naming it is written last, in one rename. Evi deletes the old DLL.
- **Builds that don't work.** A DLL that isn't a plugin never stops the running one. If a new build can't start, the last one is started again.
- **What's kept.** Settings and what the plugin saved with `Evi::save`. What it held in memory is gone.
- **Threads.** A plugin that starts threads of its own must end them when it's dropped: Evi frees the DLL right after, and a thread still in it crashes Phoenix.

### Toasts, menu items and slash commands

These use Discord's own systems, so they look and behave like Discord's.

```tsx
import { definePlugin, findMenuGroup, Menu } from "@evi/api";

export default definePlugin({
    start(ctx) {
        ctx.command({
            name: "roll",
            description: "Roll a die",
            options: [{ name: "sides", description: "How many sides", type: "integer", required: true }],
            execute(args, { channel }) {
                ctx.toast(`Rolled ${1 + Math.floor(Math.random() * args.sides)}`, { type: "success" });
                // or: return { content: "..." } and Discord sends it as your message
            },
        });

        ctx.contextMenu("message", (children, { message }) => {
            if (!message) return;
            // Next to Discord's own "Copy Text" item, or at the end if it's missing
            (findMenuGroup(children, "copy-text") ?? children).push(
                <Menu.Item id="my-copy" label="Copy Content" action={() => navigator.clipboard.writeText(message.content)} />,
            );
        });
    },
});
```

- **Toasts** go through Discord's toast queue: one shows at a time, the rest wait their turn.
- **Menus.** `navId` is Discord's name for the menu: `"message"`, `"user-context"`, `"guild-context"`, `"channel-context"`, `"gdm-context"`… or `"*"` for all of them. `children` is the menu's item list; push to it, splice into it, or use `findMenuGroup(children, itemId)` to add next to one of Discord's items. It's a fresh copy on every render, groups included, so edits never touch Discord's own arrays. Items must be `Menu.Item`, `Menu.Group`, `Menu.Separator`, `Menu.CheckboxItem`, `Menu.RadioItem`, `Menu.SwitchItem` or `Menu.ControlItem`, Discord's own components (it rejects anything else). `props` holds what the menu was rendered with (the message and channel, the user, the guild...). It comes from a core source patch, shown as `evi` in the Patches tab, that adds the rendering component's props next to every `navId` in Discord's code. Where that isn't possible (class fields, module scope), `props` is `{}`.
- **Commands** are listed with Discord's built-ins (`/shrug`, `/tableflip`) and run locally. `args` maps option names to values. Option `type` is `"string"` (default), `"integer"`, `"number"`, `"boolean"`, `"user"`, `"channel"`, `"role"`, `"mentionable"` or `"attachment"`. Returning `{ content }` makes Discord send it as a message from you. A thrown error shows a failure toast.

The same functions exist outside `ctx` as `showToast`, `addContextMenuPatch` and `registerCommand`. The last two return a removal function you must call yourself.

Finders exported from `@evi/api`: `find`, `findAll`, `findByProps`, `findByCode`, `findComponent`, `findStore`, `findExport` (returns where the value lives, for hooking), lazy variants (`findByPropsLazy`…), `findModuleIds`, `requireModule`, `waitFor`. Common modules are `React`, `ReactDOM`, `createRoot`, `Dispatcher` and `getStore(name)`. Plugins may `import` `react` and use JSX. Both resolve to Discord's own React at runtime.

`native.ts` runs in the main process:

```ts
import type { NativePlugin } from "@evi/api/native";

export default {
    start(ctx) {
        // Optional Chrome match patterns: other requests never reach main's JS
        ctx.onBeforeRequest(({ url }) => url.includes("/science") ? { cancel: true } : undefined, ["https://*.discord.com/api/*"]);
    },
    async readConfig(path: string) { /* full Node + Electron access */ },
} satisfies NativePlugin;
```

**Hot reload rules.** Code, hooks, styles and settings reload live, and so do source patches in most cases. When a patch changes for a module that already ran, *live module replacement* (`src/renderer/patching/live.ts`) re-runs that module with the new patch set. It moves the fresh exports into the existing exports object, so every importer switches to the patched code, and it carries existing export hooks over. Some modules can't safely run twice: Flux stores, modules whose exports are a bare function, and modules that subscribe to Flux actions when they run (detected by diffing the dispatcher, and undone). Those fall back to a reload banner that says why. A patch can force the choice with `live: true` or `live: false`.

## Performance

`Evi.stats` counts what Evi adds to module loading. `bun run bench` measures it on the live bundle. Historical measurements on about 6,800 modules:

| | Before | After |
|---|---|---|
| Source patch scanning | 12.6 ms | 7 ms |
| Export lookups (`waitFor`) | 104 ms | 49 ms (worst case: one waiter that never resolves on the logged-out page) |
| Hooked call | n/a | about 86 ns (unhooked 5 ns) |

These come from:
- A single dispatcher for all waiters, which reads each module's exports once.
- Code filters that check the module's source first, so no per-function stringification.
- Copy-on-write hook lists and no per-call closures.
- A JSX runtime that's resolved once.

Settings and Quick CSS are flushed synchronously when the page unloads.

## Tests

**The full suite (`bun run test`) currently targets Windows.** It builds the developer CLI, typechecks and runs the suites below except `test:installer`. The CLI fixtures only isolate Windows data paths, and Electron fixtures use `electron.exe`: do not run these fixtures on Linux/macOS, where discovery may reach a real Discord install.

Browser suites run on Node (CI uses Node 24) and need an existing `bun run build` output. Set `CHROME_PATH` to your Chromium executable when it is not in the default Windows locations. For the native installer E2E test on Windows, run `bun run build`, `bun scripts/build.ts --installer`, then `bun run test:installer`.

| Suite | What it proves |
|---|---|
| `test:unit` | Hooks, finders, source patches, theme/backup/store validation, hashing and safe-mode logic |
| `test:web` | Built renderer on the **live discord.com bundle** in headless Chromium: capture, patches, plugins and UI. Uses Node/Playwright; disables WebAuthn to avoid passkey prompts |
| `test:electron` | Main/preload in real Electron with a fake Windows Discord: IPC, live plugins, themes, backups, store validation, safe mode and update persistence. `EVI_TEST_APP_NAME` chooses the test profile name |
| `test:cli` | Developer CLI with fake Windows installs and a local release API. `bun scripts/test-cli.ts --exe` also checks the compiled CLI's checksum rejection and self-update on a copy |
| `test:installer` | Packaged Windows Setup (`dist/Evi-Setup.exe`, headless): loader parity, checksums, release selection, plugin preservation, uninstall and migration |
| `test:plugins` | Fast Lists on synthetic server/member lists: visibility, scrolling, cleanup and screen-reader support |

Rust tests run separately: `cargo test --locked --manifest-path installer/Cargo.toml`; add `--no-default-features` for the CLI build without GUI system dependencies.

## CI

[![CI](https://github.com/BleedDev/evi/actions/workflows/ci.yml/badge.svg)](https://github.com/BleedDev/evi/actions/workflows/ci.yml)

Every push and pull request to `main` runs `ci.yml` on `windows-latest` and calls `setup-builds.yml` to build and test Evi Setup across Windows, macOS (universal) and Ubuntu 24.04 x64/ARM64 (GUI and CLI). Screenshots and logs in `test-results/` are uploaded as artifacts; set `CHROME_PATH` to use another Chromium browser.
