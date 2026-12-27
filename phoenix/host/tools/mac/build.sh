#!/bin/bash
# Cargo for evi_setup_mac, on a Mac or in WSL (its tests run on both):
#   build.sh test --release        build.sh build --release
# In WSL: a target folder on Linux's own disk, and one of this PC's shared build places
cd "$(dirname "$0")/../../evi_setup_mac" || exit 1
command=$1; shift
W=$HOME/evi-linux
[ -d "$W/slots" ] || exec cargo "$command" --locked "$@"
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$W/targets/macsetup-setup}
slot=
while [ -z "$slot" ]; do
  for i in 1 2 3 4 5; do exec 9> "$W/slots/$i"; if flock -n 9; then slot=$i; break; fi; done
  [ -n "$slot" ] || sleep 1
done
"$HOME/.cargo/bin/cargo" +1.98.0 "$command" ${LOCKED---locked} -j 4 "$@"
