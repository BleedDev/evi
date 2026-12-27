#!/bin/bash
# What of the Mac's Phoenix part can be tried without a Mac (evi_mac/check): on an arm64 Linux as it is, in
# WSL with what evi-phoenix-linux/scripts/macimage_tools.sh unpacks: std for arm64 Linux, and qemu's user
# mode.
#   check.sh <the Mac's Discord>
cd "$(dirname "$0")/../../evi_mac/check" || exit 1
set -e
if [ "$(uname -m)" = aarch64 ]; then
  cargo test --release --locked
  [ -n "$1" ] || exit 0
  cargo run --release --locked -- "$1"
  exec cargo run --release --locked -- "$1" run
fi
W=$HOME/evi-linux; T=$W/tools/mac
export CARGO_TARGET_DIR=$W/targets/mac-check RUSTC=$T/rust/bin/rustc
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=$T/rust/lib/rustlib/x86_64-unknown-linux-gnu/bin/rust-lld
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUNNER=$T/qemu-aarch64
cargo() { "$T/rust/bin/cargo" "$@"; }
arm="--target aarch64-unknown-linux-musl"
echo "== reading, this processor"; cargo test --release --locked -q
echo "== reading and hooks, arm64"; cargo test --release --locked -q $arm
[ -n "$1" ] || exit 0
echo "== the Mac's Phoenix"; cargo run --release --locked -q -- "$1"
echo "== hooks in it"; cargo run --release --locked -q $arm -- "$1" run
