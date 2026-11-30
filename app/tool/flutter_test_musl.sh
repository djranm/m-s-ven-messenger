#!/bin/sh
# Runs `flutter test` on musl hosts (e.g. Chimera Linux with gcompat).
#
# Flutter's prebuilt flutter_tester is a glibc PIE without a PT_PHDR program
# header, so musl's loader computes a wrong load base and it segfaults before
# main(); it also needs glibc's strtoll_l/strtoull_l. This script leaves the
# SDK untouched: it builds a tiny shim, and points `flutter test` at a fake
# "local engine" (under build/) whose flutter_tester is a wrapper that starts
# the real binary through ld-musl explicitly (which loads it correctly) with
# libgcompat preloaded, as gcompat's own ld-linux stub would do.
#
#   tool/flutter_test_musl.sh [flutter test args...]
set -eu
cd "$(dirname "$0")/.."
FLUTTER="${FLUTTER:-$HOME/development/flutter/bin/flutter}"
ROOT="$(cd "$(dirname "$FLUTTER")/.." && pwd)"
CACHE="$ROOT/bin/cache"
ENGINE="$CACHE/artifacts/engine/linux-x64"
OUT="$PWD/build/musl_engine/out/host_debug"
LDSO="${LDSO:-/lib/ld-musl-x86_64.so.1}"
GCOMPAT="${GCOMPAT:-/usr/lib/libgcompat.so.0}"

mkdir -p "$OUT/gen/dart-pkg"
cc -shared -fPIC -O2 -o build/gcompat_shim.so tool/gcompat_shim.c
ln -sfn "$CACHE/artifacts/engine/common/flutter_patched_sdk" "$OUT/flutter_patched_sdk"
ln -sfn "$CACHE/dart-sdk" "$OUT/dart-sdk"
ln -sfn "$ENGINE/icudtl.dat" "$OUT/icudtl.dat"
ln -sfn "$CACHE/pkg/sky_engine" "$OUT/gen/dart-pkg/sky_engine"
cat > "$OUT/flutter_tester" <<WRAP
#!/bin/sh
LD_PRELOAD="$PWD/build/gcompat_shim.so:$GCOMPAT\${LD_PRELOAD:+:\$LD_PRELOAD}" exec "$LDSO" "$ENGINE/flutter_tester" --icu-data-file-path="$ENGINE/icudtl.dat" "\$@"
WRAP
chmod +x "$OUT/flutter_tester"

exec "$FLUTTER" test \
  --local-engine-src-path="$PWD/build/musl_engine" \
  --local-engine=host_debug --local-engine-host=host_debug "$@"
