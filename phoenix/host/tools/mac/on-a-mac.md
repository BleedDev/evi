# Trying Evi for Phoenix on a Mac

About an hour. Parts 1 to 3 leave your own Discord as it is. Part 4 changes it, and Undo puts it back.

**You need:** a Mac with an Apple processor (M1 or newer; on an Intel Mac stop after part 2, Evi itself stays out there), macOS 13 or newer, Discord with the new client (Phoenix) on it, and these files (`tools/mac/release.sh` and `plugins.sh` make them on a Mac):
- `evi`, the setup
- `libevi.dylib`, Evi itself: its own window, themes, and what plugins do with messages. No marks in messages, no right-click items and no wallpaper on the Mac yet
- `load-test/libevi.dylib`, which only writes down what macOS allows and does nothing else
- `plugins`, a folder with three plugins in it

Xcode isn't needed. Send back the whole text of the Terminal window, and what you saw where it says **Look**.

Put them all in a folder `evi-test` in Downloads, open Terminal, then:

```
cd ~/Downloads/evi-test
xattr -dr com.apple.quarantine .
chmod +x evi
sw_vers; uname -m
```
(`No such xattr` is fine.)

## 1. What's there

```
./evi status
```
**Look:** does it find Discord, and where? If it says Discord Phoenix isn't here, send this and stop:
```
ls -d /Applications/Discord* ~/Applications/Discord* 2>/dev/null
ls ~/Library/Application\ Support/discord | head -50
cat ~/Library/Application\ Support/discord/launcher_settings.toml
ps -axo comm | grep -i discord
```
Otherwise, with the path it showed (here `/Applications/Discord.app`):
```
./evi check /Applications/Discord.app
codesign --verify --deep --strict --verbose=2 /Applications/Discord.app
```

## 2. A copy with the load test in it

Quit your Discord (Command-Q). Then:
```
rm -f ~/Library/Logs/evi-load-test.txt
./evi try ~/evi-try --library ./load-test/libevi.dylib
codesign --verify --deep --strict --verbose=2 ~/evi-try/Discord.app
open -n ~/evi-try/Discord.app
sleep 20; cat ~/Library/Logs/evi-load-test.txt
```
**Look:**
- Does the copy open? What does macOS ask, word for word? Take a picture of each question.
- The last line of the text file should be `done`. If the copy closes at once, the last line says at what.
- Does it say `replacing a page of Discord's code: ok`? That is how Evi's hooks go in. Without it part 3 can't work: stop here.
- Is it logged in, or does it ask you to log in? Does it say your login isn't saved, or is saved unencrypted?

If it closed at once, or the last line isn't `done`:
```
ls -t ~/Library/Logs/DiagnosticReports | grep -i discord | head -3
log show --last 3m --predicate 'process == "amfid" OR eventMessage CONTAINS "CODESIGNING"' | tail -30
rm -rf ~/evi-try; rm -f ~/Library/Logs/evi-load-test.txt
./evi try ~/evi-try --library ./load-test/libevi.dylib --plain
open -n ~/evi-try/Discord.app
sleep 20; cat ~/Library/Logs/evi-load-test.txt
```

If you want to log in to the copy, check these and quit it with Command-Q afterwards:
1. Open it again: are you still logged in?
2. A voice channel: microphone, camera, screen share. Quit, open again: does macOS ask again?
3. A notification for a message, and a click on it.

Then delete the copy (`rm -rf ~/evi-try`) and open your own Discord. **Look:** is it still logged in?

## 3. A copy with Evi in it

Only if part 2 ended with `done`. Quit Discord. Add `--plain` to `evi try` if part 2 needed it.
```
mkdir -p ~/Library/Application\ Support/Evi/phoenix-plugins
cp -R plugins/* ~/Library/Application\ Support/Evi/phoenix-plugins/
./evi try ~/evi-try --library ./libevi.dylib
open -n ~/evi-try/Discord.app
sleep 20; cat ~/Library/Application\ Support/Evi\ for\ Phoenix/evi_phoenix.log
```
**Look** for these lines. If one says `off`, `no gateway events` or `can't`, the reason is in it:
- `Phoenix: native_typing ready`
- `plugins: reading the gateway at 0x...`
- `inject: Phoenix's gateway events go through 0x...`
- `plugins: features on this Phoenix: ...` with `gateway`, `me`, `rewrite`, `dispatch` and `native_typing` in it
- `plugins: started message-logger`, and the same for `last-seen` and `silent-typing`

Does Discord open as fast as without Evi, and scroll as well?

**Evi's window** (no account needed): Discord's menu at the top of the screen, next to the apple, has **Evi Settings…**.
1. It opens a window with Evi's pages. Is the text sharp? Does it scroll and resize smoothly? Take a picture of each page.
2. In a text box: type, also `é` with Option+E then E; Command+A, C, X, V, Z; Command and Option with the arrows.
3. Command+W and the red button close it, and it opens again as large as it was. Command+Q still quits Discord.
4. Themes, Editor: change a colour and save. Does Discord take the colours, at once and after it's opened again?
5. General, Backup: does saving a backup ask where?

With an account you can log in to in the copy (a second one is best):
1. The log then says `inject: a client's event channel` and `inject: READY on channel 1`.
2. Let someone write a message and delete it. It stays in the chat. The same with one they edit: the old text stays.
3. Let someone look at the chat while you type. They don't see that you're typing. Turn it off (`rm -r ~/Library/Application\ Support/Evi/phoenix-plugins/silent-typing`, quit, open again): now they do.
4. Quit with Command-Q within the first minute, three times. The log must not say `ended in its first minute`.
5. Leave it open for an hour with voice, a screen share and a few servers. If it closes by itself, send the newest file from:
```
ls -t ~/Library/Logs/DiagnosticReports | grep -i discord | head -3
```
Then quit it and `rm -rf ~/evi-try`.

## 4. Into your own Discord

Only if part 3 went well. Quit Discord, then:
```
./evi install --library ./libevi.dylib
```
Add `--plain` if part 2 needed it.
**Look:** if it says macOS doesn't let it, System Settings opens. Turn on Terminal under App Management, let Terminal quit and reopen, and run it again. Is `evi` in that list as well?
```
./evi status
launchctl print gui/$(id -u)/rest.evi.phoenix | head -20
```
Open Discord from the Dock, then look at `evi_phoenix.log` as in part 3.

**After Discord's next update** (Discord offers it, it isn't needed today):
1. Does the update go in, or does Discord complain?
2. Quit Discord, wait a minute, open it, and run `./evi status` and:
```
tail -20 ~/Library/Application\ Support/Evi\ for\ Phoenix/evi_setup.log
tail -20 ~/Library/Application\ Support/Evi\ for\ Phoenix/evi_phoenix.log
```
**Look:** does it say `with Evi` again? Did macOS show a message about `evi` and App Management?

## Undo

Quit Discord, then:
```
./evi uninstall
codesign --verify --deep --strict --verbose=2 /Applications/Discord.app
rm -f ~/Library/Logs/evi-load-test.txt
rm -rf ~/Library/Application\ Support/Evi\ for\ Phoenix ~/Library/Application\ Support/Evi/phoenix-{plugins,data}
```
The last line also takes Evi's log and what the plugins kept: send the log first.
**Look:** `valid on disk` and `satisfies its Designated Requirement`, and Discord opens. You may have to log in once more.

If that doesn't work: delete Discord from Applications and download it again from discord.com. Messages and settings stay. What's left of Evi goes with:
```
launchctl bootout gui/$(id -u)/rest.evi.phoenix
rm -f ~/Library/LaunchAgents/rest.evi.phoenix.plist
rm -rf ~/Library/Application\ Support/Evi\ for\ Phoenix
```
Turn Terminal and `evi` off again in System Settings, Privacy & Security, App Management.
