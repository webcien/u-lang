# Mobile & WebAssembly Guide

**Version:** `0.2.0-alpha`

This guide covers compiling U-Lang to freestanding WebAssembly (`wasm32-freestanding`) and embedding compiled U-Lang code into Android and iOS apps using the repository's `mobile/` templates.

---

## Part 1: Freestanding WebAssembly (`wasm32-freestanding`)

U-Lang ships a dedicated, zero-libc WebAssembly backend (`compiler/src/codegen/wasm.rs`) that targets `wasm32-freestanding` with no WASI or Emscripten runtime required.

### Building a `.wasm` Module

Requires `zig` on `PATH` (or `ZIG_EXE` / a cross-compiler in `UL_CC`):

```bash
ul build examples/wasm-browser/hello.ul --target wasm32-freestanding -o examples/wasm-browser/hello.wasm
```

Under the hood, `ul build` compiles the U program to freestanding ISO C99 (depending only on `<stdint.h>`, `<stdbool.h>`, and `<stddef.h>`) and invokes:

```text
zig cc -target wasm32-freestanding -std=c99 -O2 -Wall -Wextra -nostdlib -shared -Wl,--export-dynamic <tmp.c> -o <out.wasm>
```

### Freestanding Runtime & Host ABI

The generated `.wasm` binary embeds a self-contained **1 MiB, 8-byte-aligned linear bump+reset heap allocator** plus freestanding memory, string, and integer/float formatting helpers.

- **Required Host Import:**
  - `env.u_host_log(ptr: i32, len: i32)` — receives a `(ptr, len)` UTF-8 byte slice inside linear `memory` whenever U code calls `print(...)`.
- **Module Exports:**
  - `u_main() -> i32` — program entry point returning the exit code.
  - `u_alloc(size: i32) -> i32` — allocate `size` bytes from linear heap.
  - `u_dealloc(ptr: i32)` — deallocation hook (no-op in bump mode).
  - `u_heap_reset()` — resets the linear bump pointer to `0` between host invocations.
  - `memory` — WebAssembly linear memory.

### Language Parity & Scope

The freestanding WASM backend implements full `pre_stmts` lowering parity with the native C99 backend:

- **Supported:** Functions, first-class `fn(...)` types and inline closures, `?` error propagation, enum & literal `match` statements/expressions, value-producing `if` and block expressions, `for i in a..b`, `for x in vec`, generics, traits, `Box<T>`, `Vec<T>`, `HashMap<K, V>`, owned `String` + freestanding `str_*` helpers, `const`, bitwise operators, compound assignments, and deterministic drop elaboration.
- **Host-native only (not available in `wasm32-freestanding`):** OS-bound stdlib modules (`std.fs`, `std.net`, `std.http`, `std.process`, `std.env`, `std.time`), OS-threaded `async`/actors, and native desktop GUI windows.

### Running in the Browser or Node.js

Use the minimal ES module loader in `examples/wasm-browser/u-wasm-glue.js`:

```js
import { loadUWasm } from "./u-wasm-glue.js";

const { exitCode } = await loadUWasm("./hello.wasm", (line) => {
    console.log(line);
});
console.log("Exited with:", exitCode);
```

To try the included browser demo (`examples/wasm-browser/index.html`):

```bash
ul build examples/wasm-browser/hello.ul --target wasm32-freestanding -o examples/wasm-browser/hello.wasm
python -m http.server 8080 --directory examples/wasm-browser
# Open http://localhost:8080
```

---

## Part 2: Mobile Templates (`mobile/`)

U-Lang provides ready-to-build Android and iOS project templates backed by a single portable C99 entry shim in `runtime/mobile_entry.c`.

### Shared Idempotent Runtime Entry (`runtime/mobile_entry.c`)

`runtime/mobile_entry.c` wraps the compiled U program's entry function with an idempotency guard (`u_mobile_started` / `u_mobile_invoke_once()`), ensuring Android `Activity` recreation or repeated host calls do not re-execute `main` twice:

| Platform Macro | Exported Entry Point | Notes |
|---|---|---|
| `__ANDROID__` | `Java_dev_ulang_MainActivity_nativeStart` (+ `JNI_OnLoad`) | Logs start/exit to Android `logcat` (`tag: "ULang"`) via `-llog` |
| `__APPLE__ && TARGET_OS_IPHONE` | `int u_ios_start(void)` | Uses `-Dmain=u_program_main` and `-DU_PROGRAM_MAIN=u_program_main` so it does not collide with Swift's `@main` |
| Desktop fallback | `int u_mobile_start(void)` | Used for host testing on Linux/Windows/macOS |

### Android Template (`mobile/android/`)

**Stack:** Android Gradle Plugin (AGP) 8, Gradle, CMake (`3.18.1+`), Java 17, `compileSdk 34`, `minSdk 24`, ABIs `arm64-v8a`, `armeabi-v7a`, and `x86_64`.

**Architecture:**
- `mobile/android/app/src/main/cpp/CMakeLists.txt` compiles `u_program.c` and `mobile_entry.c` as ISO C99 into `libuapp.so` linked against Android's `log` library.
- `mobile/android/app/src/main/java/dev/ulang/MainActivity.java` loads `System.loadLibrary("uapp")` and invokes `nativeStart()` **off the Android UI thread** on a single-threaded `ExecutorService`, posting completion/error status back to the UI with `runOnUiThread(...)`.

**Build Workflow:**

```bash
# 1. Compile your .ul file to C and stage u_program.c + mobile_entry.c
cd mobile/android
./build.sh ../../examples/hello.ul

# 2. Build the debug APK with Gradle (CMake + NDK build libuapp.so automatically)
gradle assembleDebug

# Optional: cross-compile standalone libuapp.so binaries directly with the Android NDK
ANDROID_NDK_HOME=/path/to/android-ndk ./build.sh ../../examples/hello.ul
# Outputs: mobile/android/build/android/<abi>/libuapp.so
```

Optional environment variables for `mobile/android/build.sh`: `UL_BIN`, `ANDROID_NDK_HOME`, `API_LEVEL` (default `24`), `ANDROID_ABIS` (default `"arm64-v8a armeabi-v7a x86_64"`).

### iOS Template (`mobile/ios/`)

**Stack:** Swift Package Manager (`Package.swift`, Swift tools 5.9, iOS 14+) and `XCFramework` build pipeline (`mobile/ios/build.sh`).

**Architecture:**
- `CUApp` C target (`Sources/CUApp/`) builds `u_program.c` and `mobile_entry.c` with `main=u_program_main` and `U_PROGRAM_MAIN=u_program_main`, exposing `u_ios_start()` through `Sources/CUApp/include/u_bridge.h` and `module.modulemap`.
- `UApp` executable target (`Sources/UApp/AppDelegate.swift`) runs `u_ios_start()` **off the main thread** via `DispatchQueue.global(qos: .userInitiated).async` and updates a `UILabel` on `DispatchQueue.main`.

**Build Workflow:**

```bash
cd mobile/ios
./build.sh ../../examples/hello.ul
```

- On any OS, `build.sh` compiles the `.ul` source with `ul build --no-link` and stages `u_program.c` and `mobile_entry.c` into `Sources/CUApp/`.
- On **macOS with Xcode**, `build.sh` additionally compiles static libraries for `iphoneos` (`arm64`) and `iphonesimulator` (`arm64` + `x86_64` fat binary via `lipo`) and packages them into `mobile/ios/build/UApp.xcframework` via `xcodebuild -create-xcframework` (controlled by `MIN_IOS_VERSION`, default `14.0`).

> **Current Mobile GUI Scope:** The `mobile/` templates embed and execute U-Lang application logic natively on Android and iOS behind native Java/UIKit shells. Declarative `ui` blocks (`runtime/gui/`) currently target desktop OSes (Windows, Linux Wayland/X11, macOS Cocoa) and headless PPM rendering.

---

## Related Documentation

- [SPEC.md](SPEC.md) — U-Lang `0.2.0-alpha` language specification
- [WINDOWS_NATIVE_COMPILER.md](WINDOWS_NATIVE_COMPILER.md) — Host toolchain setup and `ul` CLI usage
- [FFI_AND_GUI_GUIDE.md](FFI_AND_GUI_GUIDE.md) — C FFI and Native Desktop GUI DSL reference
