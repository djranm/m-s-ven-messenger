#!/bin/sh
# Run from app/. Flutter native hooks select their compiler independently of AGP.
set -eu
revision=$(sed -n 's/^msv\.ndkVersion=//p' android/gradle.properties)
sdk=${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$(sed -n 's/^sdk\.dir=//p' android/local.properties 2>/dev/null || true)}}
if [ -z "$sdk" ]; then
    case $(uname -s) in Darwin) sdk=$HOME/Library/Android/sdk ;; *) sdk=$HOME/Android/Sdk ;; esac
fi
export ANDROID_NDK_HOME="$sdk/ndk/$revision"
if [ ! -f "$ANDROID_NDK_HOME/source.properties" ]; then
    echo "Install ndk;$revision in $sdk with the Android SDK Manager." >&2
    exit 1
fi

if ldd --version 2>&1 | grep -qi musl; then
    export JAVA_TOOL_OPTIONS="${JAVA_TOOL_OPTIONS:+$JAVA_TOOL_OPTIONS }-Dorg.gradle.native=false"
fi
if [ -f /etc/chimera-release ]; then
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER="$PWD/tool/chimera_rust_host_linker.sh"
    test -x /usr/bin/ld.lld || { echo 'Install LLVM lld for Android linking on Chimera.' >&2; exit 1; }
    if ! command -v rustup >/dev/null && [ -x "$HOME/.local/share/rustup-bin/rustup" ]; then
        export PATH="$HOME/.local/share/rustup-bin:$PATH"
    fi
    export MSV_CARGO="${MSV_CARGO:-$(command -v cargo)}" RUSTC="${RUSTC:-$(command -v rustc)}"
    export GRADLE_OPTS="${GRADLE_OPTS:+$GRADLE_OPTS }-Dorg.gradle.daemon=false"
    # Only wrap r30 clang: changing the ELF loader for the whole build breaks
    # Dart hooks, which deliberately discard LD_PRELOAD. No SDK file is edited.
    bin=$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin
    exec bwrap --bind / / --dev-bind /dev /dev \
        --tmpfs /mnt --ro-bind "$bin/clang-21" /mnt/msv-ndk-clang \
        --ro-bind "$PWD/tool/chimera_ndk_clang.sh" "$bin/clang-21" -- "$@"
fi
exec "$@"
