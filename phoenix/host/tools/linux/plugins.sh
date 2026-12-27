#!/bin/bash
# Builds plugins' Phoenix parts for Linux in WSL, as evi.rest builds them for Windows (its workspace,
# phoenix/store-build, and wrapper): ~/evi-linux/out/phoenix-plugins/<id>/{manifest.json,<id>.so}, a
# folder Evi loads plugins from ($OUT: another folder). The checkout they're in is only read. With
# EVI_SYSROOT and RUSTFLAGS as ci.sh sets them they run on the oldest system Phoenix does.
#   plugins.sh message-logger last-seen silent-typing
D=$(cd "$(dirname "$0")/../../../.." && pwd)
W=$HOME/evi-linux; B=$W/plugin-build; OUT=${OUT:-$W/out/phoenix-plugins}
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$W/target} RUSTFLAGS="$RUSTFLAGS --cfg evi_store_build --check-cfg cfg(evi_store_build)"
[ -z "$EVI_SYSROOT" ] || RUSTFLAGS="$RUSTFLAGS --remap-path-prefix=$B=evi -C strip=symbols -C link-arg=--sysroot=$EVI_SYSROOT -C link-arg=-B$EVI_SYSROOT/usr/lib/x86_64-linux-gnu"
rm -rf "$B"; mkdir -p "$B/evi_plugin" "$OUT"
cp -r "$D"/phoenix/store-build/{Cargo.toml,Cargo.lock,plugin,wrapper} "$B/" || exit 1
cp -r "$D"/phoenix/evi_plugin/{Cargo.toml,src} "$B/evi_plugin/" || exit 1
sed -i 's#\.\./\.\./evi_plugin#../evi_plugin#' "$B"/{plugin,wrapper}/Cargo.toml
for id in "$@"; do
  P=$D/plugins/$id
  rm -rf "$B/plugin/src"; cp -r "$P/phoenix/src" "$B/plugin/src" || exit 1
  # (cargo goes by the files' times, which a copied plugin's may be older than the last one's)
  find "$B/plugin/src" -type f -exec touch {} +
  (cd "$B" && "$HOME/.cargo/bin/cargo" +1.98.0 build --release --locked -j 4 -p wrapper) || exit 1
  mkdir -p "$OUT/$id"; cp "$CARGO_TARGET_DIR/release/libwrapper.so" "$OUT/$id/$id.so"
  version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$P/phoenix/Cargo.toml" | head -1)
  python3 - "$P/manifest.json" "$OUT/$id" "$id" "$version" <<'P'
import json, sys
source, to, id, version = sys.argv[1:]
m = json.load(open(source, encoding="utf-8"))
json.dump({"id": id, "name": m["name"], "description": m["description"], "version": version, "authors": m["authors"], "dll": id + ".so"}, open(to + "/manifest.json", "w"))
P
  echo "$id $version: $(stat -c %s "$OUT/$id/$id.so") bytes"
done
