#!/bin/bash
# Cargo in WSL, as Evi needs it there: a target folder on Linux's own disk and a throwaway
# home for tests.
#   build.sh build --release -p evi_linux --example count_clones     -> ~/evi-linux/target/release/libevi.so
#   build.sh build --release -p evi_core --bin probe                 -> .../probe <discord-phoenix>
#   build.sh test --release -p evi_core -p evi_chain -p evi_linux
# (EVI_SYSROOT=$(tools/linux/sysroot.sh): built for the oldest system Phoenix runs on, as release.sh does)
# A target folder for each checkout, begun as a copy of the first one's, and at most 5 builds at once on
# this PC (a build of evi_core takes about 2 GB)
W=$HOME/evi-linux; tree=$(basename "$(cd "$(dirname "$0")/../.." && pwd)")
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$W/targets/$tree}
[ "$tree" = evi-wt-linux ] && CARGO_TARGET_DIR=$W/target
[ -d "$CARGO_TARGET_DIR" ] || { mkdir -p "$W/targets"; cp -a "$W/target" "$CARGO_TARGET_DIR.new.$$" && mv "$CARGO_TARGET_DIR.new.$$" "$CARGO_TARGET_DIR"; }
mkdir -p "$W/slots"; slot=; tries=0
while [ -z "$slot" ]; do
  # (who waited for minutes gets the next one that's free, not whoever happens to look first)
  tries=$((tries + 1)); if [ $tries -gt 180 ]; then slot=$((RANDOM % 5 + 1)); exec 9> "$W/slots/$slot"; flock 9; break; fi
  for i in 1 2 3 4 5; do exec 9> "$W/slots/$i"; if flock -n 9; then slot=$i; break; fi; done
  [ -n "$slot" ] || sleep 1
done
export XDG_CONFIG_HOME=$(mktemp -d) XDG_DATA_HOME=$(mktemp -d)
if [ -n "$EVI_SYSROOT" ]; then
  # (-B: gcc looks in its own folders first, which has this PC's C library beside them)
  export CFLAGS="$CFLAGS --sysroot=$EVI_SYSROOT" RUSTFLAGS="$RUSTFLAGS -C link-arg=--sysroot=$EVI_SYSROOT -C link-arg=-B$EVI_SYSROOT/usr/lib/x86_64-linux-gnu"
fi
cd "$(dirname "$0")/../.." || exit 1
command=$1; shift
"$HOME/.cargo/bin/cargo" +1.98.0 "$command" --locked -j 4 "$@"
r=$?
rm -rf "$XDG_CONFIG_HOME" "$XDG_DATA_HOME"
exit $r
