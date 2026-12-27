#!/bin/bash
# On a Mac: evi_core's tests of the hook engine, signed the two ways Discord can be: with the hardened
# runtime and Evi's exceptions, and without it. Run by hand it needs evi_plugin beside it, see CARGO.
set -e
cd "$(dirname "$0")/../.."
test=$(cargo test --release $CARGO -p evi_core --lib --no-run --message-format=json | python3 -c '
import json, sys
for l in sys.stdin:
    m = json.loads(l) if l.startswith("{") else {}
    if m.get("executable") and m["target"]["name"] == "evi_core": print(m["executable"])' | tail -1)
[ -x "$test" ] || { echo "no test program"; exit 1; }
for how in "--options runtime" ""; do
  echo "== codesign $how"
  # (a new file each time: macOS remembers a file's old signature)
  t=$(mktemp -d)/hooks; cp "$test" "$t"
  codesign --force --sign - $how --entitlements tools/mac/hooks.entitlements "$t"
  n=$("$t" --list hook:: | grep -c ': test$' || true)
  [ "$n" -ge 5 ] || { echo "the tests of the hook engine are missing"; exit 1; }
  "$t" --test-threads=1 hook::
done
