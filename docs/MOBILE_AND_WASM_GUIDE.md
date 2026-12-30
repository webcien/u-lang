# Mobile & WebAssembly Guide

**Version:** `1.0.0-rc.1`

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

The generated `.wasm` binary embeds a self-contained **coalescing 8-byte-aligned free-list allocator** backed by a **1 MiB initial pool** that grows dynamically on demand via `__builtin_wasm_memory_grow`, plus freestanding memory, string, and integer/float formatting helpers.

- **Required Host Import:**
  - `env.u_host_log(ptr: i32, len: i32)` — receives a `(ptr, len)` UTF-8 byte slice inside linear `memory` whenever U code calls `print(...)`.
- **Module Exports:**
  - `u_main() -> i32` — program entry point returning the exit code.
  - `u_alloc(size: i32) -> i32` — allocate `size` bytes (8-byte aligned) from the coalescing free-list heap, growing linear memory via `__builtin_wasm_memory_grow` if needed.
  - `u_dealloc(ptr: i32)` — return a block to the free list and coalesce adjacent free blocks.
  - `u_heap_reset()` — resets the heap allocator state between host invocations.
  - `memory` — WebAssembly linear memory.

### `wasm32-freestanding` vs Native C99 Parity & Limitations

The freestanding WASM backend implements `pre_stmts` lowering parity with the native C99 backend for sequential, pure, and heap-allocated U programs, with explicit freestanding runtime boundaries:

| Capability | Native C99 | `wasm32-freestanding` | Notes |
|---|---|---|---|
| Core language, closures, generics, traits, ADT/`match`, `?`, tuples, `macro_rules!` | Supported | Supported | Shares `pre_stmts` lowering semantics |
| Heap types (`Box<T>`, `Vec<T>`, `HashMap<K, V>`, `String`) & drop elaboration | `malloc`/`free` | Coalescing 8-byte-aligned free-list allocator | 1 MiB initial pool + `__builtin_wasm_memory_grow` |
| Printing (`print(...)`) | `stdout` (`libc`) | Host import `env.u_host_log(ptr, len)` | Host decodes UTF-8 slice from linear `memory` |
| Module ABI / lifecycle | `main()` | Exports `u_main`, `u_alloc`, `u_dealloc`, `u_heap_reset` | Plus exported linear `memory` |
| `async`/`await` cooperative thread pool & actors | Supported | **Not supported** | No OS threads, pthreads, or scheduler on freestanding WASM32 |
| OS-bound stdlib (`std.fs`, `std.net`, `std.http`, `std.process`, `std.env`, `std.time`) | Supported | **Not supported** | No libc/syscall layer in freestanding mode |
| Native desktop GUI DSL (`runtime/gui/`) | Supported | **Not supported** | Targets Windows, Linux Wayland/X11, macOS Cocoa, and headless PPM |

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

### Reference Android WASM App & `ul package --target android-apk`

- **`apps/percentage-calc-android/build_apk.ps1`** demonstrates compiling `calc_core.ul` to a real `assets/calc_core.wasm` binary via `ul build --target wasm32-freestanding --no-link --release --heap-bytes 4096` and a generated C export bridge (`wasm_exports.c`) that re-exports the compiled `u_fn_*` functions using `__attribute__((export_name(...)))`, linked with `zig cc`, before building and signing the APK.
- **`ul package --target android-apk`** (and `android-aab`, implemented in `compiler/src/packager/android.rs`) currently runs the Android SDK CLI pipeline (`aapt2` → `javac` → `d8` → `jar uf` → `zipalign` → `apksigner`) over **pre-staged** `src/`, `res/`, and `assets/` directories (plus `AndroidManifest.xml`). It does not yet compile `.ul` sources into `.wasm` or native `.so` libraries automatically, and does not perform manifest merging.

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

## Real Hardware / SDK Validation Checklist (`v1.0.0-rc.1` -> `v1.0.0`)

Before tagging final `v1.0.0`, run each smoke test on real hardware or the official SDK emulator/device and record results in the release notes.

### 1. Android NDK (`arm64-v8a`)
- [ ] Cross-compile `libuapp.so` with the Android NDK:
  ```bash
  ANDROID_NDK_HOME=/path/to/android-ndk ANDROID_ABIS="arm64-v8a" API_LEVEL=24 \
    ./mobile/android/build.sh examples/hello.ul
  ```
- [ ] Build the debug APK and install on an `arm64-v8a` device/emulator:
  ```bash
  (cd mobile/android && gradle assembleDebug)
  adb install -r mobile/android/app/build/outputs/apk/debug/app-debug.apk
  adb logcat -s ULang:*
  ```
- [ ] Confirm `nativeStart()` completes off the UI thread, logs start/exit code `0`, and rotating the device does not re-run `main`.

### 2. iOS (`arm64` simulator & device)
- [ ] On macOS with Xcode installed, stage `CUApp` and build `UApp.xcframework`:
  ```bash
  MIN_IOS_VERSION=14.0 ./mobile/ios/build.sh examples/hello.ul
  xcodebuild -version && ls -la mobile/ios/build/UApp.xcframework
  ```
- [ ] Build and run `UApp` on an `arm64` iOS Simulator:
  ```bash
  xcodebuild -scheme UApp -destination 'platform=iOS Simulator,arch=arm64' build
  ```
- [ ] Sign, deploy, and launch on a physical `arm64` iOS device; confirm `u_ios_start()` completes off the main thread and updates the status `UILabel`.

### 3. ARM64 Linux (`aarch64-linux-musl`)
- [ ] Cross-compile a standalone static binary:
  ```bash
  ul build examples/hello.ul --target aarch64-linux-musl -o /tmp/hello-arm64
  file /tmp/hello-arm64
  ```
- [ ] Execute on real `aarch64` Linux hardware (or `qemu-aarch64` as pre-flight):
  ```bash
  scp /tmp/hello-arm64 user@arm64-host:/tmp/hello-arm64
  ssh user@arm64-host '/tmp/hello-arm64'
  ```
- [ ] Verify exit code `0`, expected stdout, and clean leak check (`-DU_CHECK_LEAKS`) on a collection/actor sample.

### 4. RISC-V64 Linux (`riscv64-linux-musl`)
- [ ] Cross-compile a standalone static binary:
  ```bash
  ul build examples/hello.ul --target riscv64-linux-musl -o /tmp/hello-riscv64
  file /tmp/hello-riscv64
  ```
- [ ] Execute on real `riscv64` Linux hardware (or `qemu-riscv64` as pre-flight):
  ```bash
  scp /tmp/hello-riscv64 user@riscv64-host:/tmp/hello-riscv64
  ssh user@riscv64-host '/tmp/hello-riscv64'
  ```
- [ ] Verify exit code `0`, expected stdout, and clean leak check (`-DU_CHECK_LEAKS`) on a collection/actor sample.

---

## Related Documentation

- [SPEC.md](SPEC.md) — U-Lang language specification
- [WINDOWS_NATIVE_COMPILER.md](WINDOWS_NATIVE_COMPILER.md) — Host toolchain setup and `ul` CLI usage
- [FFI_AND_GUI_GUIDE.md](FFI_AND_GUI_GUIDE.md) — C FFI and Native Desktop GUI DSL reference
