# U-Lang Mobile Targets (Android & iOS)

This directory contains ready-to-use project templates and build scripts for compiling U-Lang programs (`.ul`) to C and embedding them in native Android (Gradle + CMake + JNI) and iOS (SwiftPM + UIKit + XCFramework) applications.

## How Mobile Entry Works

All mobile targets share [`runtime/mobile_entry.c`](../runtime/mobile_entry.c):

- **Android (`__ANDROID__`)**: Exports `Java_dev_ulang_MainActivity_nativeStart` (JNI) and `JNI_OnLoad`, logging startup/exit status via Android `logcat` (`ULang` tag).
- **iOS (`__APPLE__` + `TARGET_OS_IPHONE`)**: Exports `int u_ios_start(void)` via `Sources/CUApp/include/u_bridge.h` (macOS desktop builds are excluded via `<TargetConditionals.h>`).
- **Desktop / Host fallback**: Exports `int u_mobile_start(void)` so the file also compiles cleanly on Linux, Windows, and macOS desktop hosts.
- **Re-entry guard**: A `static int u_mobile_started` guard ensures Activity recreation or repeated calls return the original exit code without re-executing the U entry point.

---

## Android

### Prerequisites

- U-Lang compiler (`ul`, built via `cargo build --release` from the repository root)
- JDK 17+
- Android SDK (API 34) with NDK (r25+ / r26+) and CMake 3.18.1+
- Gradle 8.2+ (or Android Studio)

### Project Layout

```text
mobile/android/
├── build.gradle                     # Top-level AGP 8.x configuration
├── settings.gradle                  # Root project "UApp", includes :app
├── gradle.properties                # AndroidX + JVM memory settings
├── build.sh                         # Stages U C sources & optional standalone NDK build
└── app/
    ├── build.gradle                 # AGP 8 app config (compileSdk 34, minSdk 24, CMake)
    └── src/main/
        ├── AndroidManifest.xml      # AGP 8 manifest (no deprecated package/uses-sdk)
        ├── cpp/
        │   └── CMakeLists.txt       # Builds shared library libuapp.so and links log
        ├── java/dev/ulang/
        │   └── MainActivity.java    # Loads libuapp.so, runs nativeStart() off UI thread
        └── res/values/strings.xml
```

### Build Steps

1. **Compile your `.ul` program to C and stage native sources**:

   ```bash
   cd mobile/android
   ./build.sh ../../examples/hello.ul
   ```

   This runs `ul build <file> --no-link -o app/src/main/cpp/u_program.c` and copies `runtime/mobile_entry.c` into `app/src/main/cpp/`.

2. **Build the Android APK with Gradle** (recommended):

   ```bash
   cd mobile/android
   gradle assembleDebug
   ```

   Or open `mobile/android/` directly in Android Studio and click **Run**. Gradle automatically invokes CMake and the Android NDK for `arm64-v8a`, `armeabi-v7a`, and `x86_64`.

3. **Optional — standalone NDK `.so` cross-compilation**:

   Set `ANDROID_NDK_HOME` to your NDK root directory (works on Linux, macOS, and Windows Git Bash / MSYS2 / MinGW):

   ```bash
   export ANDROID_NDK_HOME=/path/to/android-ndk
   ./build.sh ../../examples/hello.ul
   ```

   Standalone shared libraries are written to `mobile/android/build/android/<abi>/libuapp.so`. You can customize `API_LEVEL` (default `24`) and `ANDROID_ABIS` (default `"arm64-v8a armeabi-v7a x86_64"`).

---

## iOS

### Prerequisites

- U-Lang compiler (`ul`, built via `cargo build --release` from the repository root)
- macOS with Xcode 15+ and Xcode Command Line Tools (`xcode-select --install`)
- iOS 14.0+ deployment target (configurable via `MIN_IOS_VERSION`)

### Project Layout

```text
mobile/ios/
├── Package.swift                        # Swift 5.9 package (CUApp C target + UApp Swift target)
├── Info.plist                           # iOS application metadata
├── build.sh                             # Compiles U -> C and builds build/UApp.xcframework
└── Sources/
    ├── CUApp/
    │   └── include/
    │       ├── module.modulemap         # Exposes CUApp module to Swift
    │       └── u_bridge.h               # Declares int u_ios_start(void);
    └── UApp/
        └── AppDelegate.swift            # UIKit entry point; calls u_ios_start() off main thread
```

### Build Steps

1. **Compile your `.ul` program and build the XCFramework** (on macOS):

   ```bash
   cd mobile/ios
   ./build.sh ../../examples/hello.ul
   ```

   This script:
   - Compiles `<file.ul>` to `Sources/CUApp/u_program.c` via `ul build --no-link`
   - Stages `runtime/mobile_entry.c` into `Sources/CUApp/`
   - Compiles `arm64` (`iphoneos`) and universal `arm64` + `x86_64` (`iphonesimulator`) static libraries with `-Dmain=u_program_main` / `-DU_PROGRAM_MAIN=u_program_main` so the U entry point does not collide with Swift's `@main`
   - Packages everything into `mobile/ios/build/UApp.xcframework` via `xcodebuild -create-xcframework`

2. **Use in Xcode / SwiftPM**:
   - Drag `mobile/ios/build/UApp.xcframework` into your Xcode app target's **Frameworks, Libraries, and Embedded Content**, then `import CUApp` and call `u_ios_start()` on a background queue (see `Sources/UApp/AppDelegate.swift`).
   - Or open `mobile/ios/Package.swift` directly in Xcode after running `./build.sh` to stage `Sources/CUApp/u_program.c` and `Sources/CUApp/mobile_entry.c`.
