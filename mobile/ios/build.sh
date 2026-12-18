#!/usr/bin/env bash
# U Language — iOS XCFramework Build Script
# MIT License — Copyright (c) 2025 Webcien and U contributors
#
# Usage:
#   ./build.sh [path/to/program.ul]
#
# Environment variables:
#   UL_BIN           Path to the `ul` compiler binary (default: auto-detected)
#   MIN_IOS_VERSION  Minimum iOS deployment target (default: 14.0)

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
CUAPP_DIR="$SCRIPT_DIR/Sources/CUApp"
HEADERS_DIR="$CUAPP_DIR/include"
BUILD_DIR="$SCRIPT_DIR/build/intermediate"
XCFRAMEWORK_OUT="$SCRIPT_DIR/build/UApp.xcframework"
MIN_IOS_VERSION="${MIN_IOS_VERSION:-14.0}"

usage() {
    cat <<EOF
Usage: $(basename "$0") [path/to/program.ul]

Compiles a U-Lang source file to C, stages u_program.c and runtime/mobile_entry.c
into Sources/CUApp/, builds static libraries for iOS device (arm64) and iOS
simulator (arm64 + x86_64), and packages them into build/UApp.xcframework.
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

echo "=== U Language iOS XCFramework Build ==="

UL_COMPILER="$(resolve_ul_bin)"
RUNTIME_ENTRY="$REPO_ROOT/runtime/mobile_entry.c"
if [ ! -f "$RUNTIME_ENTRY" ]; then
    echo "ERROR: Mobile runtime entry not found: $RUNTIME_ENTRY" >&2
    exit 1
fi

mkdir -p "$CUAPP_DIR"

echo "1. Compiling U source to C: $INPUT_FILE"
"$UL_COMPILER" build "$INPUT_FILE" --no-link -o "$CUAPP_DIR/u_program.c"

echo "2. Staging runtime/mobile_entry.c into Sources/CUApp/"
cp "$RUNTIME_ENTRY" "$CUAPP_DIR/mobile_entry.c"

echo "Staged native C sources in: $CUAPP_DIR"

if [ "$(uname -s)" != "Darwin" ]; then
    echo ""
    echo "NOTE: XCFramework compilation requires macOS with Xcode installed."
    echo "C sources have been staged in $CUAPP_DIR."
    echo "Run this script on macOS to produce $XCFRAMEWORK_OUT."
    exit 0
fi

for tool in xcrun xcodebuild libtool lipo; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "ERROR: Required Xcode tool not found: $tool" >&2
        echo "Install Xcode and run 'xcode-select --install'." >&2
        exit 1
    fi
done

IOS_SDK="$(xcrun --sdk iphoneos --show-sdk-path)"
SIM_SDK="$(xcrun --sdk iphonesimulator --show-sdk-path)"

echo "3. Building iOS device static library (iphoneos / arm64, iOS $MIN_IOS_VERSION+)"
mkdir -p "$BUILD_DIR/iphoneos"
xcrun --sdk iphoneos clang \
    -c \
    -arch arm64 \
    -isysroot "$IOS_SDK" \
    -miphoneos-version-min="$MIN_IOS_VERSION" \
    -std=c99 \
    -O2 \
    -Wall \
    -Wextra \
    -Dmain=u_program_main \
    "$CUAPP_DIR/u_program.c" \
    -o "$BUILD_DIR/iphoneos/u_program.o"

xcrun --sdk iphoneos clang \
    -c \
    -arch arm64 \
    -isysroot "$IOS_SDK" \
    -miphoneos-version-min="$MIN_IOS_VERSION" \
    -std=c99 \
    -O2 \
    -Wall \
    -Wextra \
    -DU_PROGRAM_MAIN=u_program_main \
    "$CUAPP_DIR/mobile_entry.c" \
    -o "$BUILD_DIR/iphoneos/mobile_entry.o"

libtool -static \
    -o "$BUILD_DIR/iphoneos/libuapp.a" \
    "$BUILD_DIR/iphoneos/u_program.o" \
    "$BUILD_DIR/iphoneos/mobile_entry.o"

echo "4. Building iOS simulator static libraries (iphonesimulator / arm64 + x86_64)"
for ARCH in arm64 x86_64; do
    ARCH_DIR="$BUILD_DIR/iphonesimulator-$ARCH"
    mkdir -p "$ARCH_DIR"

    xcrun --sdk iphonesimulator clang \
        -c \
        -arch "$ARCH" \
        -isysroot "$SIM_SDK" \
        -mios-simulator-version-min="$MIN_IOS_VERSION" \
        -std=c99 \
        -O2 \
        -Wall \
        -Wextra \
        -Dmain=u_program_main \
        "$CUAPP_DIR/u_program.c" \
        -o "$ARCH_DIR/u_program.o"

    xcrun --sdk iphonesimulator clang \
        -c \
        -arch "$ARCH" \
        -isysroot "$SIM_SDK" \
        -mios-simulator-version-min="$MIN_IOS_VERSION" \
        -std=c99 \
        -O2 \
        -Wall \
        -Wextra \
        -DU_PROGRAM_MAIN=u_program_main \
        "$CUAPP_DIR/mobile_entry.c" \
        -o "$ARCH_DIR/mobile_entry.o"

    libtool -static \
        -o "$ARCH_DIR/libuapp.a" \
        "$ARCH_DIR/u_program.o" \
        "$ARCH_DIR/mobile_entry.o"
done

mkdir -p "$BUILD_DIR/iphonesimulator"
lipo -create \
    "$BUILD_DIR/iphonesimulator-arm64/libuapp.a" \
    "$BUILD_DIR/iphonesimulator-x86_64/libuapp.a" \
    -output "$BUILD_DIR/iphonesimulator/libuapp.a"

echo "5. Packaging XCFramework -> $XCFRAMEWORK_OUT"
rm -rf "$XCFRAMEWORK_OUT"
xcodebuild -create-xcframework \
    -library "$BUILD_DIR/iphoneos/libuapp.a" \
    -headers "$HEADERS_DIR" \
    -library "$BUILD_DIR/iphonesimulator/libuapp.a" \
    -headers "$HEADERS_DIR" \
    -output "$XCFRAMEWORK_OUT"

echo ""
echo "iOS build complete:"
echo "  - XCFramework: $XCFRAMEWORK_OUT"
echo "  - SwiftPM package: $SCRIPT_DIR/Package.swift"
