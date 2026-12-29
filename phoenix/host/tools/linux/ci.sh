#!/bin/bash
# Builds Evi for Phoenix on an Ubuntu of a build service (.depot/workflows): the tests, then
# <out>/Evi-for-Phoenix-linux-x64-<version>.tar.gz (the program `evi`, with libevi.so in it), its .sha256,
# what reads a crash report later in <out>/symbols, and the plugins named, in <out>/plugins. Publishes
# nothing. A release is made by release.sh, which also tries Evi in Discord's own builds.
#   ci.sh <out> [plugin...]
set -eo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd); repo=$(cd "$root/../.." && pwd)
mkdir -p "$1"; out=$(cd "$1" && pwd); shift
version=$(sed -n 's/^version = "\([^"]*\)".*/\1/p' "$root/evi_core/Cargo.toml" | head -1)
step() { echo; echo "== $*"; }

step tests
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$HOME/evi-linux/targets/ci}
mkdir -p "$CARGO_TARGET_DIR"
bash "$here/build.sh" test --release -p evi_core -p evi_shared -p evi_chain -p evi_linux -p evi_setup_linux

# For the oldest system Phoenix runs on. Paths in panic messages would say where it was built
step 'release build'
export EVI_SYSROOT; EVI_SYSROOT=$(bash "$here/sysroot.sh")
export CARGO_TARGET_DIR=$CARGO_TARGET_DIR/release-build CARGO_PROFILE_RELEASE_DEBUG=line-tables-only
mkdir -p "$CARGO_TARGET_DIR"
for m in "$HOME/.cargo=cargo" "$HOME/.rustup=rustup" "$HOME=home" "$repo=evi" "$root=evi"; do
  RUSTFLAGS="$RUSTFLAGS --remap-path-prefix=$m"; CFLAGS="$CFLAGS -ffile-prefix-map=$m"
done
export RUSTFLAGS CFLAGS
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
mkdir "$work/payload" "$work/pack"
rel=$CARGO_TARGET_DIR/release
bash "$here/build.sh" build --release -p evi_linux --lib
objcopy --strip-unneeded "$rel/libevi.so" "$work/payload/libevi.so"
EVI_PAYLOAD_DIR=$work/payload bash "$here/build.sh" build --release -p evi_setup_linux
objcopy --strip-all "$rel/evi" "$work/pack/evi"; chmod 755 "$work/pack/evi"
bash "$here/check-file.sh" "$work/payload/libevi.so"
bash "$here/check-file.sh" "$work/pack/evi"
# Evi has to be inside, whole: one built without it installs nothing
python3 -I -c 'import sys; sys.exit(open(sys.argv[2], "rb").read() not in open(sys.argv[1], "rb").read())' "$work/pack/evi" "$work/payload/libevi.so" ||
  { echo 'the program has no Evi in it' >&2; exit 1; }

step 'the archive'
name=Evi-for-Phoenix-linux-x64-$version.tar.gz
# (the same files give the same archive)
tar -C "$work/pack" --format=ustar --owner=0 --group=0 --numeric-owner --mtime=@0 -cf - evi | gzip -9n > "$out/$name"
(cd "$out" && sha256sum "$name" > "$name.sha256")
mkdir -p "$out/symbols"; cp "$rel/libevi.so" "$rel/evi" "$out/symbols/"

if [ $# -gt 0 ]; then
  step plugins
  OUT=$out/plugins bash "$here/plugins.sh" "$@"
  for id in "$@"; do bash "$here/check-file.sh" "$out/plugins/$id/$id.so"; done
fi
ls -lR "$out"
