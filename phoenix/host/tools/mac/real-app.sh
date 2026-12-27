#!/bin/bash
# On a Mac nobody uses (a build machine): Discord's own Phoenix, downloaded from Discord, first with the
# load test in it, then with Evi. Never signs in; the app runs for half a minute each time.
#   real-app.sh 2.0.102170 evi_setup_mac/target/mac [plugins.sh's folder]
here=$(cd "$(dirname "$0")" && pwd)
version=$1; tools=$(cd "$2" && pwd); plugins=$3
case $(uname -m) in arm64) arch=arm64;; *) arch=x64;; esac
d=$(mktemp -d)
program=$("$here/get-app.sh" "$version" "$arch" "$d/app") || exit 1
app=${program%/Contents/MacOS/Discord}
codesign --verify --deep --strict "$app" || exit 1
tested=$HOME/Library/Logs/evi-load-test.txt; log="$HOME/Library/Application Support/Evi for Phoenix/evi_phoenix.log"

# try_it <name> <library> <log> [--plain]: the end of what Discord says, then the log
try_it() {
  echo "== $1 $4"
  rm -f "$3"
  "$tools/evi" try "$d/$1$4" --app "$app" --library "$2" $4 || return
  local copy=$d/$1$4/Discord.app
  codesign --verify --deep --strict --verbose=2 "$copy"
  codesign -d --entitlements - "$copy" 2>&1 | tail -30
  "$copy/Contents/MacOS/Discord" > "$d/out.txt" 2>&1 & local p=$!
  sleep 25
  # Evi's window, as its menu item opens it, and a picture of each page
  if [ "$1" = evi ]; then
    local socket; socket=$(ls "$HOME/Library/Application Support/Evi for Phoenix/run/"phoenix-* 2> /dev/null | tail -1)
    mkdir -p "$tools/pictures"
    for page in plugins themes themes/editor general advanced; do
      printf 'settings %s\n' "$page" | nc -U -w 12 "$socket"
      sleep 2; screencapture -x "$tools/pictures/${page//\//-}$4.png"
    done
  fi
  sleep 5
  kill -0 $p 2> /dev/null && echo "still running" || echo "it ended by itself"
  kill $p 2> /dev/null; wait $p 2> /dev/null
  tail -5 "$d/out.txt"; cat "$3" || echo "the library wasn't loaded"
}
for how in "" --plain; do
  try_it load-test "$tools/load-test/libevi.dylib" "$tested" $how
  # Both ways have to say so; the lines above tell which didn't and at which step
  grep -q '^\[[0-9]*\] done$' "$tested" || failed=1
done
[ $arch = arm64 ] || exit ${failed:-0}
if [ -n "$plugins" ]; then
  to="$HOME/Library/Application Support/Evi/phoenix-plugins"; mkdir -p "$to"; cp -R "$plugins"/* "$to/"
fi
try_it evi "$tools/libevi.dylib" "$log"
for line in 'native_typing ready' 'reading the gateway at' 'gateway events go through' 'features on this Phoenix: .*gateway' "Evi's window draws them" 'is in Discord.s menu' 'colours read'; do
  grep -q "$line" "$log" && echo "ok      $line" || { echo "MISSING $line"; failed=1; }
done
for p in $([ -z "$plugins" ] || ls "$plugins"); do
  grep -q "plugins: started $p" "$log" && echo "ok      $p" || { echo "MISSING $p"; failed=1; }
done
exit ${failed:-0}
