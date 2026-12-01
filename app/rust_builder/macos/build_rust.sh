#!/bin/sh
# Xcode script phase (see msv_bridge.podspec): builds core/msv-bridge as a
# static library for each of $ARCHS and combines them into
# $BUILT_PRODUCTS_DIR/libmsv_bridge.a.
#
# Overrides: MSV_CARGO (cargo executable), MSV_BRIDGE_MANIFEST (Cargo.toml),
# CARGO_TARGET_DIR.
set -eu

here=$(cd "$(dirname "$0")" && pwd -P)
manifest=${MSV_BRIDGE_MANIFEST:-$here/../../../core/msv-bridge/Cargo.toml}
crate_dir=$(cd "$(dirname "$manifest")" && pwd -P)
target_dir=${CARGO_TARGET_DIR:-$crate_dir/../target}

cargo=${MSV_CARGO:-}
if [ -z "$cargo" ]; then
  if command -v cargo >/dev/null 2>&1; then cargo=cargo
  elif [ -x "$HOME/.cargo/bin/cargo" ]; then cargo=$HOME/.cargo/bin/cargo
  else echo "error: cargo not found; install Rust (https://rustup.rs) or set MSV_CARGO" >&2; exit 1
  fi
fi

if [ "${CONFIGURATION:-Debug}" = "Debug" ]; then
  profile_flag=""; profile_dir=debug
else
  profile_flag="--release"; profile_dir=release
fi

# Xcode's environment targets the app; cargo's build scripts (and the C code they
# compile: SQLCipher, OpenSSL, aws-lc) need the macOS SDK explicitly, or clang
# can't find system headers such as <sys/types.h>.
unset LIBRARY_PATH
SDKROOT=$(xcrun --sdk macosx --show-sdk-path)
export SDKROOT
export MACOSX_DEPLOYMENT_TARGET=${MACOSX_DEPLOYMENT_TARGET:-10.15}

libs=""
for arch in ${ARCHS:-$(uname -m)}; do
  case "$arch" in
    arm64) triple=aarch64-apple-darwin ;;
    x86_64) triple=x86_64-apple-darwin ;;
    *) echo "error: unsupported architecture $arch" >&2; exit 1 ;;
  esac
  # shellcheck disable=SC2086
  "$cargo" rustc --manifest-path "$manifest" --lib --crate-type staticlib \
    --target "$triple" --target-dir "$target_dir" $profile_flag
  libs="$libs $target_dir/$triple/$profile_dir/libmsv_bridge.a"
done

mkdir -p "$BUILT_PRODUCTS_DIR"
# shellcheck disable=SC2086
lipo -create $libs -output "$BUILT_PRODUCTS_DIR/libmsv_bridge.a"
