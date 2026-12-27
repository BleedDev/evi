#!/bin/bash
# Reads every Linux Phoenix in evi-phoenix-builds (linux-<version>-x64/discord-phoenix) with probe, in WSL,
# and makes what Evi ships of it: evi_core/scans-linux.txt, so its start on those builds searches nothing.
#   probes.sh          before a release, and whenever what Evi looks for changes
#   probes.sh atlas    first makes evi_core/atlas-linux.bin again: when a place was added in places/linux.rs
#   probes.sh check    changes nothing
# Then says where the rules and the code itself lead to another function (atlas agree), from the build
# places are named in to each other one. Ends with 1 when a build misses something
HERE=$(cd "$(dirname "$0")/../.." && pwd); W=$HOME/evi-linux; NAMED=2.0.102204
BUILDS=${BUILDS:-/mnt/c/Users/Public/evi-phoenix-builds}; tree=$(basename "$HERE")
target=${CARGO_TARGET_DIR:-$W/targets/$tree}; [ "$tree" = evi-wt-linux ] && target=$W/target
version=$(sed -n 's/^version = "\([^"]*\)".*/\1/p' "$HERE/evi_core/Cargo.toml" | head -1)
make_tools() { bash "$HERE/tools/linux/build.sh" build --release -p evi_core --bin probe --bin atlas 2>&1 | grep -E '^(error|warning: unused)|-->' ; [ "${PIPESTATUS[0]}" = 0 ]; }
make_tools || exit 1
# (Windows' disk is slow to read from here)
versions=()
for b in "$BUILDS"/linux-*-x64/discord-phoenix; do
  v=${b%-x64/*}; v=${v##*/linux-}; versions+=("$v"); mkdir -p "$W/builds/$v"
  [ "$(stat -c %s "$b")" = "$(stat -c %s "$W/builds/$v/discord-phoenix" 2>/dev/null)" ] || cp "$b" "$W/builds/$v/discord-phoenix"
done
if [ "$1" = atlas ]; then
  "$target/release/atlas" make "$W/builds/$NAMED/discord-phoenix" "$HERE/evi_core/atlas-linux.bin" && make_tools || exit 1
fi
out=$(mktemp -d); bad=0
for v in "${versions[@]}"; do
  EVI_SCAN_FRESH=1 XDG_DATA_HOME=$out/$v XDG_CONFIG_HOME=$out/$v "$target/release/probe" "$W/builds/$v/discord-phoenix" > "$out/$v.txt" 2>&1 || bad=1
  cat "$out/$v.txt"
  # As the next start has it: nothing is searched for. (One that takes long reads much without asking scans.rs)
  again=$(XDG_DATA_HOME=$out/$v XDG_CONFIG_HOME=$out/$v "$target/release/probe" "$W/builds/$v/discord-phoenix" | grep '^checked in')
  echo "known: $again"; [[ "$again" == *", 0 searches"* ]] || bad=1
done
for v in "${versions[@]}"; do
  [ "$v" = "$NAMED" ] && continue
  echo "$NAMED and $v:"
  "$target/release/atlas" agree "$W/builds/$NAMED/discord-phoenix" "$(echo "$out/$NAMED"/evi/scans/*.txt)" "$W/builds/$v/discord-phoenix" "$(echo "$out/$v"/evi/scans/*.txt)" || bad=1
done
{
  echo "# Linux's Phoenix builds Evi knows: <build> <query> <answers> (scans.rs). Made by tools/linux/probes.sh"
  for v in "${versions[@]}"; do
    for f in "$out/$v"/evi/scans/*.txt; do
      echo "# $(basename "$f" .txt) = Discord Phoenix $v"
      echo "# by $version"
      grep -E '^([0-9a-f]{16} |# complete )' "$f"
    done
  done
} > "$out/scans.txt"
if cmp -s "$out/scans.txt" <(tr -d '\r' < "$HERE/evi_core/scans-linux.txt"); then echo "scans-linux.txt has it all already"
elif [ "$1" = check ]; then echo "scans-linux.txt is another now: run probes.sh"; bad=1
else cp "$out/scans.txt" "$HERE/evi_core/scans-linux.txt"; echo "scans-linux.txt: $(grep -vc '^#' "$out/scans.txt") answers for ${#versions[@]} builds"; fi
rm -rf "$out"; exit $bad
