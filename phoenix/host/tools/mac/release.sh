#!/bin/bash
# On a Mac: evi, Evi itself and the load test, for both kinds of Mac, in evi_setup_mac/target/mac/
#   libevi.dylib            Evi (evi_mac)
#   load-test/libevi.dylib  only writes down what macOS lets it do
set -e
cd "$(dirname "$0")/../.."
export MACOSX_DEPLOYMENT_TARGET=13.0
out=$PWD/evi_setup_mac/target/mac; rm -rf "$out"; mkdir -p "$out/load-test"
for t in aarch64 x86_64; do
  (cd evi_setup_mac && cargo build --release --locked --workspace --target $t-apple-darwin)
  cargo build --release --locked -p evi_mac --target $t-apple-darwin
done
both() { lipo -create "$1"/{aarch64,x86_64}-apple-darwin/release/"$2" -output "$3"; }
both evi_setup_mac/target evi "$out/evi"
both evi_setup_mac/target libevi.dylib "$out/load-test/libevi.dylib"
both target libevi.dylib "$out/libevi.dylib"
for f in "$out"/{evi,libevi.dylib,load-test/libevi.dylib}; do
  # (or it says which folder it was built in)
  case $f in *.dylib) install_name_tool -id @rpath/libevi.dylib "$f";; esac
  codesign --force --sign - "$f"
  codesign --verify --strict "$f"
done
ls -l "$out" "$out/load-test"
