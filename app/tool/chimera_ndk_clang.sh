#!/bin/sh
# Mounted over NDK r30 clang-21 by android_flutter.sh on Chimera x86_64.
# Keep the invoked name (clang/clang++/cc1) and real NDK sysroot discovery.
exec /lib/ld-musl-x86_64.so.1 --preload /usr/lib/libgcompat.so.0 \
    --argv0 "$0" /mnt/msv-ndk-clang "$@"
