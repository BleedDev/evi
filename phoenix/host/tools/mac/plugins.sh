#!/bin/bash
# On a Mac: plugins' Phoenix parts as .dylib, from evi.rest's own workspace for them, each in a folder as
# Evi has it in ~/Library/Application Support/Evi/phoenix-plugins, switched on.
#   plugins.sh <checkout of BleedDev/evi> <out folder> message-logger last-seen silent-typing
set -e
D=$(cd "$1" && pwd); mkdir -p "$2"; OUT=$(cd "$2" && pwd); shift 2
B=$(mktemp -d); mkdir "$B/evi_plugin"
cp -R "$D"/phoenix/store-build/{Cargo.toml,Cargo.lock,plugin,wrapper} "$B/"
cp -R "$D"/phoenix/evi_plugin/{Cargo.toml,src} "$B/evi_plugin/"
sed -i '' 's#\.\./\.\./evi_plugin#../evi_plugin#' "$B"/{plugin,wrapper}/Cargo.toml
export CARGO_TARGET_DIR=$B/target RUSTFLAGS="--cfg evi_store_build --check-cfg cfg(evi_store_build)" MACOSX_DEPLOYMENT_TARGET=13.0
for id in "$@"; do
  rm -rf "$B/plugin/src"; cp -R "$D/plugins/$id/phoenix/src" "$B/plugin/src"
  find "$B/plugin/src" -type f -exec touch {} +
  (cd "$B" && cargo build --release --locked -p wrapper)
  rm -rf "$OUT/$id"; mkdir "$OUT/$id"; f=$OUT/$id/$id.dylib
  cp "$B/target/release/libwrapper.dylib" "$f"
  install_name_tool -id "@rpath/$id.dylib" "$f"
  # (without a good signature macOS may refuse it, or end Discord as it loads it)
  codesign --force --sign - "$f"
  codesign --verify --strict "$f"
  nm -gU "$f" | grep -q ' _evi_plugin$'
  python3 -I - "$D/plugins/$id/manifest.json" "$id" > "$OUT/$id/manifest.json" <<'EOF'
import json, sys
m = json.load(open(sys.argv[1]))
m = {k: m[k] for k in ("id", "name", "description", "version", "authors") if k in m}
print(json.dumps({**m, "dll": sys.argv[2] + ".dylib", "enabledByDefault": True}))
EOF
  ls -l "$f"
done
