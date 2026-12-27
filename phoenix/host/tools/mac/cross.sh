#!/bin/bash
# Cargo for the Mac in WSL: shows that Evi for it compiles and links. What comes out isn't for users (a
# Mac makes those, release.sh). C code goes through zig, linking through Rust's own lld against zig's list
# of what libSystem has. Needs what evi-phoenix-linux/scripts/macimage_tools.sh unpacks.
#   cross.sh aarch64 build --release -p evi_mac       cross.sh x86_64 check -p evi_core --tests
# In another workspace: IN=evi_setup_mac cross.sh aarch64 build --release
T=$HOME/evi-linux/tools/mac; W=$HOME/evi-linux
cpu=$1; command=$2; shift 2; target=$cpu-apple-darwin
root=$(cd "$(dirname "$0")/../.." && pwd); cd "$root/${IN:-.}" || exit 1
# An SDK as far as linking goes: libSystem, and an empty libiconv that Rust's libc names but nothing uses
sdk=$T/sdk; mkdir -p "$sdk/usr/lib" "$T/bin"
# (the real one has the C library's other names as links to it too)
cp "$T/zig/lib/libc/darwin/libSystem.tbd" "$sdk/usr/lib/"; for l in c m; do ln -sf libSystem.tbd "$sdk/usr/lib/lib$l.tbd"; done
printf -- '--- !tapi-tbd\ntbd-version: 4\ntargets: [ x86_64-macos, arm64-macos ]\ninstall-name: /usr/lib/libiconv.2.dylib\n...\n' > "$sdk/usr/lib/libiconv.tbd"
# Apple's frameworks as far as Evi names something of them (surface/cocoa.rs): a name that's missing here
# stops the linking. The real SDK has them all
framework() { mkdir -p "$sdk/System/Library/Frameworks/$1.framework"; printf -- '--- !tapi-tbd\ntbd-version: 4\ntargets: [ x86_64-macos, arm64-macos ]\ninstall-name: /System/Library/Frameworks/%s.framework/%s\nexports:\n  - targets: [ x86_64-macos, arm64-macos ]\n    symbols: [ %s ]\n...\n' "$1" "$2" "$3" > "$sdk/System/Library/Frameworks/$1.framework/$1.tbd"; }
framework AppKit Versions/C/AppKit "_NSAppearanceNameAqua, _NSAppearanceNameDarkAqua"
framework Foundation Versions/C/Foundation "_unused"
framework CoreFoundation Versions/A/CoreFoundation "_CFDataCreate, _CFRelease, _CFRetain"
framework CoreGraphics Versions/A/CoreGraphics "_CGColorSpaceCreateWithName, _CGDataProviderCreateWithCFData, _CGImageCreate, _kCGColorSpaceSRGB"
framework QuartzCore Versions/A/QuartzCore "_kCAGravityTopLeft"
printf -- '--- !tapi-tbd\ntbd-version: 4\ntargets: [ x86_64-macos, arm64-macos ]\ninstall-name: /usr/lib/libobjc.A.dylib\nexports:\n  - targets: [ x86_64-macos, arm64-macos ]\n    symbols: [ _class_addIvar, _class_addMethod, _class_addProtocol, _class_getInstanceVariable, _class_getName, _class_isMetaClass, _ivar_getOffset, _objc_alloc, _objc_allocateClassPair, _objc_autoreleaseReturnValue, _objc_disposeClassPair, _objc_getClass, _objc_getProtocol, _objc_msgSend, _objc_msgSendSuper, _objc_registerClassPair, _objc_release, _objc_retain, _objc_retainAutoreleasedReturnValue, _object_getClass, _sel_getName, _sel_registerName ]\n...\n' > "$sdk/usr/lib/libobjc.tbd"
printf '{"Version":"13.0","MaximumDeploymentTarget":"13.0.99","CanonicalName":"macosx13.0"}\n' > "$sdk/SDKSettings.json"
cat > "$T/bin/cc-$cpu" <<EOF
#!/bin/bash
# clang's words for the target, in zig's
a=()
while [ \$# -gt 0 ]; do
  case \$1 in
    --target=*|-mmacosx-version-min=*|-mmacos-version-min=*) ;;
    -arch|-isysroot|-target) shift;;
    *) a+=("\$1");;
  esac
  shift
done
exec "$T/zig/zig" cc -target $cpu-macos.13.0 "\${a[@]}"
EOF
printf '#!/bin/bash\nexec "%s" ar "$@"\n' "$T/zig/zig" > "$T/bin/ar"
chmod +x "$T/bin/cc-$cpu" "$T/bin/ar"
export SDKROOT=$sdk MACOSX_DEPLOYMENT_TARGET=13.0 RUSTC=$T/rust/bin/rustc ZIG_GLOBAL_CACHE_DIR=$W/targets/mac-zig
export "CC_${cpu}_apple_darwin=$T/bin/cc-$cpu" "AR_${cpu}_apple_darwin=$T/bin/ar"
lld=$T/rust/lib/rustlib/x86_64-unknown-linux-gnu/bin/rust-lld
up=$(echo "$cpu" | tr a-z A-Z)
export "CARGO_TARGET_${up}_APPLE_DARWIN_LINKER=$lld" "CARGO_TARGET_${up}_APPLE_DARWIN_RUSTFLAGS=-Clinker-flavor=ld64.lld"
export CARGO_TARGET_DIR=$W/targets/mac-cross
mkdir -p "$W/slots"; slot=
while [ -z "$slot" ]; do
  for i in 1 2 3 4 5; do exec 9> "$W/slots/$i"; if flock -n 9; then slot=$i; break; fi; done
  [ -n "$slot" ] || sleep 1
done
"$T/rust/bin/cargo" "$command" ${LOCKED---locked} -j 4 --target "$target" "$@"
