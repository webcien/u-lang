#!/usr/bin/env bash
# U Language — Android Build Script
# MIT License — Copyright (c) 2025 Webcien and U contributors
#
# Usage:
#   ./build.sh [path/to/program.ul]
#
# Environment variables:
#   UL_BIN            Path to the `ul` compiler binary (default: auto-detected)
#   ANDROID_NDK_HOME  Optional path to Android NDK for standalone .so cross-compilation
#   API_LEVEL         Android API level for standalone NDK build (default: 24)
#   ANDROID_ABIS      Space-separated ABIs (default: "arm64-v8a armeabi-v7a x86_64")

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
CPP_DIR="$SCRIPT_DIR/app/src/main/cpp"
OUTPUT_DIR="$SCRIPT_DIR/build/android"
API_LEVEL="${API_LEVEL:-24}"
ANDROID_ABIS="${ANDROID_ABIS:-arm64-v8a armeabi-v7a x86_64}"

usage() {
    cat <<EOF
Usage: $(basename "$0") [path/to/program.ul]

Compiles a U-Lang source file to C, stages u_program.c and runtime/mobile_entry.c
into app/src/main/cpp/ for Gradle/CMake, and optionally cross-compiles libuapp.so
when ANDROID_NDK_HOME is set.
EOF
}

if [ "${1:-}" = "-h" ] || [ "${1:-}" = "--help" ]; then
    usage
    exit 0
fi

INPUT_FILE="${1:-$REPO_ROOT/examples/hello.ul}"
if [ ! -f "$INPUT_FILE" ]; then
    echo "ERROR: U source file not found: $INPUT_FILE" >&2
    exit 1
fi

resolve_ul_bin() {
    if [ -n "${UL_BIN:-}" ]; then
        echo "$UL_BIN"
        return 0
    fi
    if command -v ul >/dev/null 2>&1; then
        command -v ul
        return 0
    fi
    for candidate in \
        "$REPO_ROOT/target/release/ul" \
        "$REPO_ROOT/target/release/ul.exe" \
        "$REPO_ROOT/target/debug/ul" \
        "$REPO_ROOT/target/debug/ul.exe"; do
        if [ -x "$candidate" ]; then
            echo "$candidate"
            return 0
        fi
    done
    echo "ERROR: 'ul' compiler not found. Build it with 'cargo build --release' or set UL_BIN." >&2
    return 1
}

detect_ndk_host_tag() {
    local ndk_root="$1"
    local uname_s
    uname_s="$(uname -s)"
    case "$uname_s" in
        Linux*)
            echo "linux-x86_64"
            ;;
        Darwin*)
            if [ -d "$ndk_root/toolchains/llvm/prebuilt/darwin-arm64/bin" ]; then
                echo "darwin-arm64"
            else
                echo "darwin-x86_64"
            fi
            ;;
        MINGW64_NT*|MINGW32_NT*|MSYS_NT*|CYGWIN_NT*)
            echo "windows-x86_64"
            ;;
        *)
            echo "ERROR: Unsupported host OS for Android NDK: $uname_s" >&2
            return 1
            ;;
    esac
}

abi_to_triple() {
    case "$1" in
        arm64-v8a)   echo "aarch64-linux-android" ;;
        armeabi-v7a) echo "armv7a-linux-androideabi" ;;
        x86_64)      echo "x86_64-linux-android" ;;
        x86)         echo "i686-linux-android" ;;
        *)
            echo "ERROR: Unsupported Android ABI: $1" >&2
            return 1
            ;;
    esac
}

echo "=== U Language Android Build ==="

UL_COMPILER="$(resolve_ul_bin)"
RUNTIME_ENTRY="$REPO_ROOT/runtime/mobile_entry.c"
if [ ! -f "$RUNTIME_ENTRY" ]; then
    echo "ERROR: Mobile runtime entry not found: $RUNTIME_ENTRY" >&2
    exit 1
fi

mkdir -p "$CPP_DIR"

echo "1. Compiling U source to C: $INPUT_FILE"
"$UL_COMPILER" build "$INPUT_FILE" --no-link -o "$CPP_DIR/u_program.c"

echo "2. Staging runtime/mobile_entry.c into app/src/main/cpp/"
cp "$RUNTIME_ENTRY" "$CPP_DIR/mobile_entry.c"

echo "Staged native C sources in: $CPP_DIR"

# Optional standalone cross-compilation with Android NDK
NDK_PATH="${ANDROID_NDK_HOME:-${ANDROID_NDK_ROOT:-}}"
if [ -z "$NDK_PATH" ]; then
    echo ""
    echo "ANDROID_NDK_HOME is not set — skipping standalone NDK clang build."
    echo "Next steps:"
    echo "  - Build the APK with Gradle (uses CMake + NDK automatically):"
    echo "      cd \"$SCRIPT_DIR\" && gradle assembleDebug"
    echo "  - Or set ANDROID_NDK_HOME and re-run this script to build standalone libuapp.so files."
    exit 0
fi

if [ ! -d "$NDK_PATH" ]; then
    echo "ERROR: ANDROID_NDK_HOME points to a non-existent directory: $NDK_PATH" >&2
    exit 1
fi

HOST_TAG="$(detect_ndk_host_tag "$NDK_PATH")"
TOOLCHAIN_BIN="$NDK_PATH/toolchains/llvm/prebuilt/$HOST_TAG/bin"
if [ ! -d "$TOOLCHAIN_BIN" ]; then
    echo "ERROR: Android NDK LLVM toolchain not found at: $TOOLCHAIN_BIN" >&2
    echo "Verify that ANDROID_NDK_HOME points to a valid NDK root directory." >&2
    exit 1
fi

echo "3. Cross-compiling libuapp.so with Android NDK ($HOST_TAG, API $API_LEVEL)"
for ABI in $ANDROID_ABIS; do
    TRIPLE="$(abi_to_triple "$ABI")"
    CC="$TOOLCHAIN_BIN/${TRIPLE}${API_LEVEL}-clang"
    if [ ! -x "$CC" ] && [ -f "${CC}.cmd" ]; then
        CC="${CC}.cmd"
    fi
    if [ ! -e "$CC" ]; then
        echo "ERROR: NDK compiler not found for $ABI (API $API_LEVEL): $CC" >&2
        exit 1
    fi

    ABI_OUT="$OUTPUT_DIR/$ABI"
    mkdir -p "$ABI_OUT"
    echo "   Building $ABI -> $ABI_OUT/libuapp.so"
    "$CC" \
        -shared \
        -fPIC \
        -O2 \
        -std=c99 \
        -Wall \
        -Wextra \
        "$CPP_DIR/u_program.c" \
        "$CPP_DIR/mobile_entry.c" \
        -llog \
        -o "$ABI_OUT/libuapp.so"
done

echo ""
echo "Android build complete:"
echo "  - Staged Gradle/CMake sources: $CPP_DIR"
echo "  - Standalone shared libraries: $OUTPUT_DIR/<abi>/libuapp.so"
