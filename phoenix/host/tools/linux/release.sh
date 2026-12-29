#!/bin/bash
# Builds a release of Evi for Phoenix on Linux in WSL: every check first, then
# ~/evi-linux/out/release-<version>/Evi-for-Phoenix-linux-x64-<version>.tar.gz (the program `evi`, with
# libevi.so in it), its .sha256, and what reads a crash report later. Stops at the first thing that
# fails. It installs, pushes and publishes nothing.
#   release.sh            everything
#   release.sh --check    the tests and the Discord builds, without a release (uncommitted is fine)
# Needs ~/evi-linux as evi-phoenix-linux/scripts leave it, and Discord's last Linux builds in $BUILDS
set -eo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd); W=$HOME/evi-linux
BUILDS=${BUILDS:-/mnt/c/Users/Public/evi-phoenix-builds}
cd "$root"
fail() { echo "release: $*" >&2; exit 1; }
step() { echo; echo "== $*"; }

# (a Windows checkout can have its line ends)
version=$(sed -n 's/^version = "\([^"]*\)".*/\1/p' evi_core/Cargo.toml | head -1)
for c in evi_linux evi_setup_linux; do
  [ "$(sed -n 's/^version = "\([^"]*\)".*/\1/p' $c/Cargo.toml | head -1)" = "$version" ] || fail "$c has another version than evi_core ($version)"
done
scratch=$(mktemp -d); trap 'rm -rf "$scratch"' EXIT
# Windows' git, as it's Windows' checkout, for this and for Evi's build (which says in the log what it is)
mkdir "$scratch/bin"; printf '#!/bin/sh\nexec git.exe "$@"\n' > "$scratch/bin/git"; chmod 755 "$scratch/bin/git"
PATH=$scratch/bin:$PATH
if [ "$1" != --check ]; then
  dirty=$(git status --porcelain); [ -z "$dirty" ] || fail "commit first: $dirty"
fi
name=Evi-for-Phoenix-linux-x64-$version; out=$W/out/release-$version
[ "$1" = --check ] || [ ! -e "$out" ] || fail "$out is there already: raise the version, or move it away"

# For the oldest system Phoenix runs on, in a target folder of its own. Paths in panic messages would
# have this PC's user name in them
export EVI_SYSROOT; EVI_SYSROOT=$(bash "$here/sysroot.sh")
export CARGO_TARGET_DIR=$W/targets/$(basename "$root")-release CARGO_PROFILE_RELEASE_DEBUG=line-tables-only
mkdir -p "$CARGO_TARGET_DIR"
delight=$(cd "$root/../.." && pwd)
remap="$HOME/.cargo=cargo $HOME/.rustup=rustup $HOME=home $delight=evi $root=evi"
for m in $remap; do RUSTFLAGS="$RUSTFLAGS --remap-path-prefix=$m"; CFLAGS="$CFLAGS -ffile-prefix-map=$m"; done
export RUSTFLAGS CFLAGS

step tests
bash "$here/build.sh" test --release -p evi_core -p evi_shared -p evi_chain -p evi_linux -p evi_setup_linux

step 'release build'
unset EVI_PAYLOAD_DIR
bash "$here/build.sh" build --release -p evi_linux --lib
bash "$here/build.sh" build --release -p evi_core --bin probe
rel=$CARGO_TARGET_DIR/release

step "Discord's last builds"
found=$(ls -d "$BUILDS"/linux-*/ | sort -V | tail -2)
[ -n "$found" ] || fail "keep Discord's last Linux builds in $BUILDS"
for b in $found; do
  h=$scratch/probe-$(basename "$b"); mkdir -p "$h"
  XDG_DATA_HOME=$h XDG_CONFIG_HOME=$h EVI_PHOENIX_LOG=$h/log "$rel/probe" "$b/discord-phoenix" > "$h/said" 2>&1 || { cat "$h/said"; fail "$(basename "$b"): not everything was found"; }
  echo "  ok  $(basename "$b")"
done

step 'the program'
mkdir "$scratch/payload"
objcopy --strip-unneeded "$rel/libevi.so" "$scratch/payload/libevi.so"
EVI_PAYLOAD_DIR=$scratch/payload bash "$here/build.sh" build --release -p evi_setup_linux
mkdir "$scratch/pack"
objcopy --strip-all "$rel/evi" "$scratch/pack/evi"; chmod 755 "$scratch/pack/evi"
for f in "$scratch/payload/libevi.so" "$scratch/pack/evi"; do
  bash "$here/check-file.sh" "$f"
done
# Evi has to be inside, whole: one built without it installs nothing
python3 -I - "$scratch/pack/evi" "$scratch/payload/libevi.so" <<'P' || fail 'the program has no Evi in it'
import sys
sys.exit(open(sys.argv[2], "rb").read() not in open(sys.argv[1], "rb").read())
P

step 'as a user'
newer=99.0.0
EVI_AS_VERSION=$newer EVI_PAYLOAD_DIR=$scratch/payload CARGO_TARGET_DIR=$CARGO_TARGET_DIR/newer bash "$here/build.sh" build --release -p evi_setup_linux
bash "$here/setup-test.sh" "$scratch/pack/evi" "$version" "$CARGO_TARGET_DIR/newer/release/evi" $newer
if [ "$1" = --check ]; then echo; echo 'Everything passed. No release was made (--check).'; exit; fi

step 'the release'
mkdir -p "$out/symbols"
# (the same files give the same archive)
tar -C "$scratch/pack" --format=ustar --owner=0 --group=0 --numeric-owner --mtime=@0 -cf - evi | gzip -9n > "$out/$name.tar.gz"
(cd "$out" && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
cp "$rel/libevi.so" "$rel/evi" "$out/symbols/"
git rev-parse HEAD > "$out/commit.txt"
ls -la "$out"
echo; echo "Ready: $out/$name.tar.gz (nothing is published)"
