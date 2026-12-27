#!/bin/bash
# The part of setup-test.sh that runs in its namespace
PART=$1; EVI=$2; V=$3; NEW=$4; N=$5; R=$6; H=$R/$PART/home; W=$HOME/evi-linux; T=$W/tools/root; bad=0
ok() { echo "  ok  $1"; }
no() { echo "  NO  $1"; bad=1; }
is() { if eval "$2"; then ok "$1"; else no "$1"; fi; }
LD_LIBRARY_PATH=$T/usr/lib/x86_64-linux-gnu Xvfb :99 -screen 0 1280x800x24 -nolisten tcp > "$R/xvfb.log" 2>&1 & X=$!
sleep 2
# In a user's own environment, with nothing of this one's
as() { local h=$1; shift; env -i PATH="$h/.local/bin:/usr/bin:/bin" HOME="$h" XDG_RUNTIME_DIR=$R/rt LANG=C.UTF-8 $MORE prlimit --core=1:1 "$@"; }
libs=$W/tools/applibs/usr/lib/x86_64-linux-gnu
# What's in a home, but for what Discord writes there itself
tree() { (cd "$1" && find . -path ./.config/discord -prune -o -path ./.cache -prune -o -path ./.dbus -prune -o -path ./.local/share/discord-phoenix -prune -o -printf '%p %y %l\n' | sort; find . -name '*.desktop' -path './.*' -not -path './.config/discord/*' -exec cat {} +); }
phoenix() { pgrep -x discord-phoenix | head -1; }

launch() { # home, menu entry
  MORE="DISPLAY=:99 LD_LIBRARY_PATH=$libs" as "$1" gio launch "$2" > "$R/launch.log" 2>&1
  for i in $(seq 40); do sleep 0.5; [ -n "$(phoenix)" ] && grep -q 'scans: Phoenix build' "$1/.local/share/evi/evi_phoenix.log" 2>/dev/null && break; done
  P=$(phoenix)
}
quit() { [ -n "$P" ] && kill "$P"; for i in 1 2 3 4 5 6 7 8 9 10; do sleep 0.5; [ -z "$(phoenix)" ] && break; done; }

if [ $PART = deb ]; then
echo "== Discord's .deb"
mkdir -p "$H/.config/autostart" "$H/.local/share"
printf '[Desktop Entry]\nType=Application\nExec=/usr/bin/discord --start-minimized\nX-GNOME-Autostart-enabled=true\n' > "$H/.config/autostart/discord-stable.desktop"
tree "$H" > "$R/before"
as "$H" "$EVI" install > "$R/said" 2>&1
is 'installs' "grep -q 'Evi $V is installed' $R/said"
is "says that Discord opens its classic app, and doesn't change it unasked" "grep -q 'opens its classic app now, without Evi' $R/said && [ ! -e $H/.config/discord/launcher_settings.toml ]"
# At a terminal, answered
MORE="TERM=dumb" as "$H" bash -c "echo y | script -qec '$EVI install' /dev/null" > "$R/said" 2>&1
is 'asks, and switches Discord to Phoenix' "grep -q 'Switch Discord to Phoenix' $R/said && grep -q 'distribution = \"phoenix\"' $H/.config/discord/launcher_settings.toml"
E1=$H/.local/share/applications/discord.desktop
is 'the menu entry starts Evi' "grep -q '^Exec=env LD_PRELOAD=$H/.local/share/evi/current/libevi.so /usr/bin/discord --url -- %u' $E1"
is 'so does autostart' "grep -q '^Exec=env LD_PRELOAD=' $H/.config/autostart/discord-stable.desktop"
is 'both are proper entries' "! command -v desktop-file-validate > /dev/null || desktop-file-validate $E1"
is 'evi is a command' "[ \"\$(as $H evi version)\" = $V ]"
launch "$H" "$E1"
is 'the entry starts Phoenix with Evi' "grep -q 'versions/$V/libevi.so' /proc/$P/maps"
is 'Evi says so in its log' "grep -q 'evi_core $V ' $H/.local/share/evi/evi_phoenix.log"
is 'Evi keeps the entries and looks for updates' "sleep 11; grep -q 'updates: ' $H/.local/share/evi/evi_phoenix.log"
is 'evi status sees it' "as $H evi status | tee $R/status | grep -q 'open with Evi $V'"
cat "$R/status"
printf '[Desktop Entry]\nType=Application\nExec=/usr/bin/discord --start-minimized\n' > "$H/.config/autostart/discord-stable.desktop"
is 'a new autostart entry gets Evi' "for i in \$(seq 40); do sleep 1; grep -q LD_PRELOAD $H/.config/autostart/discord-stable.desktop && break; done; grep -q LD_PRELOAD $H/.config/autostart/discord-stable.desktop"
printf '[Desktop Entry]\nType=Application\nExec=/usr/bin/discord --start-minimized\nX-GNOME-Autostart-enabled=true\n' > "$H/.config/autostart/discord-stable.desktop"

echo '== an update, while Discord is open'
U=$R/server/repos/BleedDev/evi; mkdir -p "$U" "$R/server/dl" "$R/new"; cp "$NEW" "$R/new/evi"
F=Evi-for-Phoenix-linux-x64-$N.tar.gz
tar -C "$R/new" --format=ustar -cf - evi | gzip -1 > "$R/server/dl/$F"; (cd "$R/server/dl" && sha256sum "$F" > "$F.sha256")
printf '[{"tag_name":"phoenix-v%s","draft":false,"prerelease":true,"assets":[{"name":"%s","browser_download_url":"http://127.0.0.1:8099/dl/%s"},{"name":"%s.sha256","browser_download_url":"http://127.0.0.1:8099/dl/%s.sha256"}]}]' "$N" "$F" "$F" "$F" "$F" > "$U/releases"
python3 -I -m http.server 8099 --bind 127.0.0.1 --directory "$R/server" > "$R/server.log" 2>&1 & S=$!
sleep 1
cp "$R/server/dl/$F.sha256" "$R/right"; printf '%064d  x\n' 0 > "$R/server/dl/$F.sha256"
is 'a damaged download is refused' "MORE=EVI_UPDATE_API=http://127.0.0.1:8099 as $H evi update 2>&1 | grep -q \"doesn't match\" && [ \"\$(as $H evi version)\" = $V ]"
cp "$R/right" "$R/server/dl/$F.sha256"
is 'evi update brings the new one' "MORE=EVI_UPDATE_API=http://127.0.0.1:8099 as $H evi update 2>&1 | tee $R/said | grep -q 'Evi $N is installed'"; cat "$R/said"
is 'it counts from now on' "[ \"\$(as $H evi version)\" = $N ] && [ \"\$(readlink $H/.local/share/evi/current)\" = versions/$N ]"
is 'the open Discord keeps its own' "kill -0 $P && grep -q 'versions/$V/libevi.so\$' /proc/$P/maps && [ -e $H/.local/share/evi/versions/$V/libevi.so ]"
is 'there is nothing newer after it' "MORE=EVI_UPDATE_API=http://127.0.0.1:8099 as $H evi update | grep -q 'is the newest'"
quit
MORE="DISPLAY=:99 LD_LIBRARY_PATH=$libs" as "$H" evi settings > "$R/said" 2>&1
for i in $(seq 60); do sleep 0.5; P=$(phoenix); [ -n "$P" ] && break; done; cat "$R/said"
is 'evi settings starts Discord, asked to show them' "tr '\0' '\n' < /proc/$P/environ | grep -qx EVI_OPEN=settings && grep -q 'versions/$N/libevi.so' /proc/$P/maps"
is 'and opens them in the one that is running' "for i in \$(seq 40); do sleep 0.5; as $H evi settings plugins 2> $R/said && break; done; [ ! -s $R/said ] && [ \"\$(phoenix)\" = \"$P\" ]"
quit
as "$H" "$EVI" install --quiet > /dev/null
is 'versions nobody has open are gone' "[ \"\$(ls $H/.local/share/evi/versions)\" = $V ]"
as "$H" evi uninstall --all > "$R/said" 2>&1; cat "$R/said"
tree "$H" > "$R/after"
is 'uninstalling leaves nothing' "diff $R/before $R/after"
kill $S

else
echo "== Discord's .tar.gz, without a menu entry"
mkdir -p "$H/Apps"; cp -r "$W/boot-tgz/Discord" "$H/Apps/Discord"; echo 'distribution = "phoenix"' > "$H/.config/discord/launcher_settings.toml"
tree "$H" > "$R/before"
as "$H" "$EVI" install > "$R/said" 2>&1; cat "$R/said"
E1=$H/.local/share/applications/discord.desktop
is 'gets an entry' "grep -q '^Exec=env LD_PRELOAD=$H/.local/share/evi/current/libevi.so $H/Apps/Discord/discord --url -- %u' $E1"
launch "$H" "$E1"
is 'which starts Phoenix with Evi' "grep -q 'versions/$V/libevi.so' /proc/$P/maps"
quit
MORE="DISPLAY=:99 LD_LIBRARY_PATH=$libs"; as "$H" "$H/.local/bin/evi" run -- --help-nothing > "$R/run.log" 2>&1 &
for i in $(seq 30); do sleep 0.5; P=$(phoenix); [ -n "$P" ] && break; done
is 'evi run starts it too, with its arguments' "grep -q 'versions/$V/libevi.so' /proc/$P/maps && tr '\0' ' ' < /proc/$P/cmdline | grep -q -- --help-nothing"
quit
MORE=; as "$H" "$H/.local/bin/evi" uninstall > "$R/said" 2>&1; cat "$R/said"
rm -rf "$H/.config/evi"; tree "$H" > "$R/after"
is 'uninstalling leaves nothing' "diff $R/before $R/after"

echo '== double-clicked: no terminal, and a zenity that says yes, then one that says no'
for answer in 0 1; do
  h=$R/window$answer; mkdir -p "$h/.local/bin"
  printf '#!/bin/sh\necho "$*" >> "$HOME/asked"\nexit %s\n' $answer > "$h/.local/bin/zenity"; chmod 755 "$h/.local/bin/zenity"
  MORE=DISPLAY=:99; as "$h" "$EVI" < /dev/null > /dev/null 2>&1
done
is 'yes installs, and says there is no Discord' "grep -q -- '--question.*Install Evi $V' $R/window0/asked && grep -q -- '--info.*Evi $V is installed' $R/window0/asked && grep -q \"Discord wasn't found\" $R/window0/asked && [ -e $R/window0/.local/share/evi/current/libevi.so ]"
is 'no installs nothing' "[ \"\$(cd $R/window1 && find . -type f | sort | tr '\n' ' ')\" = './.local/bin/zenity ./asked ' ]"

echo '== a home Evi can only say no to'
mkdir -p "$R/a b"; MORE=; as "$R/a b" "$EVI" install > "$R/said" 2>&1; r=$?
is 'a space in it' "[ $r = 1 ] && grep -q 'a space, a colon' '$R/said' && [ -z \"\$(ls -A '$R/a b')\" ]"
fi
kill $X
exit $bad
