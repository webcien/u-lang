# Android & Native Plugin Quickstart

This guide walks through building an Android app with U-Lang using either the offline WebView + `wasm32-freestanding` path or the multi-ABI native `.so` path, configuring native plugins with `ul-plugin.toml`, and using the portable and OS-backed `stdlib` modules in app logic cores.

For the full manifest schema and WebView IPC security model, see [PLUGIN_AND_WEBVIEW_SPEC.md](proposals/PLUGIN_AND_WEBVIEW_SPEC.md). For WASM32 runtime details, iOS templates, and hardware validation steps, see [MOBILE_AND_WASM_GUIDE.md](MOBILE_AND_WASM_GUIDE.md).

---

## 1. Scaffold an Android App (Offline WebView + WASM32)

```bash
ul new my-app --template android
cd my-app
```

Generated layout:

- `ul.toml` — package metadata plus `[app]` (`display_name`, `id = "dev.ulang.my_app"`, `entry = "src/main.ul"`) and `[app.android]` (`min_sdk = 24`, `target_sdk = 35`, `version_code = 1`).
- `src/main.ul` — logic core exporting functions directly with `#[export]` (no manual `wasm_exports.c` bridge required).
- `AndroidManifest.xml` & `res/values/strings.xml` — Android manifest and app label.
- `src/dev/ulang/my_app/MainActivity.java` — offline `android.webkit.WebView` serving bundled assets from the virtual origin `https://appassets.androidplatform.net/assets/` (`setAllowFileAccess(false)`, `setAllowContentAccess(false)`, serving `.wasm` with `application/wasm`).
- `assets/index.html` — starter UI loading `./app.wasm`.

In `src/main.ul`, mark functions to expose to WebView JS with `#[export]` (or `#[export("custom_name")]`):

```ul
#[export]
pub fn add(a: i32, b: i32) -> i32 {
    return a + b;
}

fn main() {
    print(add(2, 3));
}
```

---

## 2. Build, Package, and Deploy (Single Command)

Configure the orchestration declaratively inside `[app.android]` in `ul.toml`:

```toml
[app]
display_name = "My App"
id = "dev.ulang.my_app"
entry = "src/main.ul"

[app.android]
min_sdk = 24
target_sdk = 35
version_code = 1
ul_mode = "wasm" # "none" (default) | "wasm" | "native-so"
wasm_out = "assets/app.wasm"
# heap_bytes = 262144
# abis = ["arm64-v8a", "armeabi-v7a", "x86_64"]
permissions = ["android.permission.INTERNET"]
# features = ["android.hardware.nfc"]
plugins = ["plugins/ul-mobile-nfc"]
```

Then run a single command to load `ul-plugin.toml` manifests, merge permissions/features into `build/AndroidManifest.merged.xml`, stage plugin `.java` sources into `build/plugin_src/<plugin>/` (without modifying `AndroidManifest.xml` or `src/`), compile `.ul` to `assets/app.wasm` (or `lib/<abi>/libuapp.so`), and package the APK/AAB:

```bash
# Type-check first (optional)
ul check src/main.ul

# Single-command debug APK (uses ul.toml [app.android] + ANDROID_HOME / JAVA_HOME)
ul package --target android-apk

# Override any [app.android] setting directly from the CLI
ul package --target android-apk --ul-mode wasm --wasm-out assets/app.wasm \
  --permission android.permission.INTERNET --feature android.hardware.nfc \
  --plugin plugins/ul-mobile-nfc

# Optional: bump versionCode or build a signed release APK / AAB
ul package --target android-apk --bump-version-code --release \
  --keystore path/to/release.keystore --pass-env UL_ANDROID_STORE_PASS --alias ul-app
ul package --target android-aab --release \
  --keystore path/to/release.keystore --pass-env UL_ANDROID_STORE_PASS --alias ul-app

# Install and launch on a connected device or emulator via adb
ul deploy --target android --apk app-debug.apk --package-id dev.ulang.my_app
```

> **Note:** Never commit keystores (`*.keystore`, `*.jks`) or plaintext passwords. Pass secrets via environment variables (`--pass-env`, `UL_ANDROID_KEY_PASS`).

For manual compilation, you can still run `ul build --target wasm32-freestanding -o assets/app.wasm src/main.ul` directly. Programmatically, `build_android_wasm_asset(entry_ul, out_wasm, release, heap_bytes)` in `compiler/src/packager/android.rs` provides the same `wasm32-freestanding` build flow (using `-Oz` in release mode and optional custom heap sizing).

---

## 3. Native Multi-ABI `.so` Path & Bidirectional ABI

When an app needs native OS libraries, background threads, actors/async, or direct JNI plugins, enable `ul_mode = "native-so"` in `ul.toml` or pass CLI flags directly:

```bash
ul package --target android-apk --ul-mode native-so --abi arm64-v8a --abi x86_64
```

This compiles `libuapp.so` for each requested ABI into `build/native_libs/<abi>/libuapp.so` and bundles them inside the APK/AAB under `lib/<abi>/libuapp.so`.

You can also invoke `build_android_native_so` programmatically from Rust:

```rust
use std::path::Path;
use u_compiler::packager::android::build_android_native_so;

let libs = build_android_native_so(
    Path::new("src/main.ul"),
    Path::new("app/src/main/jniLibs"),
    &["arm64-v8a", "armeabi-v7a", "x86_64"],
    24,   // min_sdk
    true, // release (-O2 + llvm-strip --strip-unneeded)
)?;
```

Requirements and behavior:
- Uses the Android NDK LLVM toolchain (`ANDROID_NDK_HOME` or `ANDROID_HOME/ndk/<version>`).
- Supported ABIs: `arm64-v8a` (`aarch64-linux-android`), `armeabi-v7a` (`armv7a-linux-androideabi`), `x86_64` (`x86_64-linux-android`).
- Compiles each ABI with `-std=c99 -shared -fPIC -Dmain=u_program_main -DU_PROGRAM_MAIN=u_program_main`, links `runtime/mobile_entry.c` (plus `runtime/actor_runtime.c` when `uses_actors || uses_async`), `-llog`, and `-lm`.

### Bidirectional Bridge (`runtime/mobile_bridge.h` + `runtime/mobile_entry.c`)

Java/Kotlin JNI entry points on `dev.ulang.MainActivity`:

| JNI Method | Direction | Purpose |
|---|---|---|
| `nativeStart() -> int` | Host → Guest | Idempotently starts `U_PROGRAM_MAIN` once and returns its exit code. |
| `nativeRegisterHostBridge(Object bridge)` | Host → Bridge | Registers a Java/Kotlin object exposing `byte[] onHostCall(String op, byte[] payload)`. |
| `nativeCall(String op, byte[] payload) -> byte[]` | Host → Guest | Synchronous request/response routed to `u_mobile_dispatch_call`. Returns `null` on error/unhandled. |
| `nativeOnEvent(String event, byte[] payload)` | Host → Guest | Asynchronous event notification routed to `u_mobile_dispatch_event`. |
| `nativeOnLifecycle(int state)` | Host → Guest | Lifecycle transition (`U_MOBILE_ON_CREATE = 0` .. `U_MOBILE_ON_DESTROY = 5`). |
| `nativeOnPermissionResult(int reqCode, String permission, boolean granted)` | Host → Guest | Runtime permission callback routed to `u_mobile_notify_permission_result`. |

Corresponding C99 ABI in `runtime/mobile_bridge.h`:

- **Registration (thread-safe):** `u_mobile_register_handler`, `u_mobile_register_host_call`, `u_mobile_register_event_handler`, `u_mobile_register_lifecycle_handler`, `u_mobile_register_permission_handler`.
- **Dispatch (thread-safe):** `u_mobile_dispatch_call`, `u_mobile_host_call`, `u_mobile_dispatch_event`, `u_mobile_notify_lifecycle`, `u_mobile_notify_permission_result`, `u_mobile_free_buffer`.
- **Status codes:** `U_MOBILE_OK` (`0`), `U_MOBILE_ERR_UNHANDLED` (`-1`), `U_MOBILE_ERR_INVALID_ARG` (`-2`), `U_MOBILE_ERR_NO_HOST` (`-3`), `U_MOBILE_ERR_BUFFER` (`-4`), `U_MOBILE_ERR_INTERNAL` (`-5`).
- **Ownership contract:** Input buffers are borrowed for the call only. Output buffers returned by `u_mobile_dispatch_call` / `u_mobile_host_call` must be freed via `u_mobile_free_buffer`. On Android JNI fallback, returning `null` from `onHostCall` maps to `U_MOBILE_ERR_UNHANDLED`, while an empty `byte[0]` maps to `U_MOBILE_OK`.

> **Security:** Keep private keys, Keystore handles, and API tokens inside native code rather than passing them into WebView JS. Execute blocking host calls off the Android UI thread.

---

## 4. Native Plugin Manifests (`ul-plugin.toml`) & Permission Merging

Place a `ul-plugin.toml` at the root of each native plugin package. `u_compiler::packager::plugin::PluginManifest` validates paths, SemVer versions, Android permissions/features, Maven coordinates, and XML snippets (rejecting `..`, absolute paths, CRLF/NUL, `<!DOCTYPE`, and `<!ENTITY`).

```toml
[plugin]
name = "ul-mobile-nfc"
version = "0.1.0"
api_version = "1.0"
description = "NFC NDEF and IsoDep transceive plugin for U-Lang apps."

[bindings]
ul_entry = "src/nfc.ul"

[android]
min_sdk = 26
permissions = ["android.permission.NFC"]
features = ["android.hardware.nfc"]
kotlin_sources = ["android/NfcPlugin.kt"]
maven_deps = ["androidx.annotation:annotation:1.8.2"]
proguard_rules = ["android/consumer-rules.pro"]

[ios]
min_ios = "15.0"
swift_sources = ["ios/NfcPlugin.swift"]
frameworks = ["CoreNFC"]
entitlements = ["com.apple.developer.nfc.readersession.formats"]

[ios.plist_usage_descriptions]
NFCReaderUsageDescription = "Read and write NFC tags requested by the user."
```

When listed under `[app.android].plugins` or passed via `--plugin`, `ul package --target android-apk` (and `android-aab`) automatically validates and merges every `ul-plugin.toml`, writes the merged manifest to `build/AndroidManifest.merged.xml`, and copies declared `java_sources` into `build/plugin_src/<plugin>/` without mutating your project's `AndroidManifest.xml` or `src/`.

For programmatic use, merge plugin manifests deterministically with `merge_android_plugins(&plugins)` (deduplicated `BTreeSet` outputs and max `min_sdk`), then apply permissions and features idempotently to `AndroidManifest.xml`:

```rust
use std::path::Path;
use u_compiler::packager::android::{merge_manifest_file, merge_manifest_permissions_and_features};
use u_compiler::packager::plugin::{merge_android_plugins, PluginManifest};

let plugin = PluginManifest::load(Path::new("plugins/ul-mobile-nfc/ul-plugin.toml"))?;
let merged = merge_android_plugins(&[plugin])?;

// In-memory merge (inserts <uses-permission> and <uses-feature android:required="false">)
let updated_xml = merge_manifest_permissions_and_features(
    raw_manifest_xml,
    &merged.permissions,
    &merged.features,
)?;

// Or update AndroidManifest.xml on disk (writes only when new entries are added)
let added_count = merge_manifest_file(
    Path::new("AndroidManifest.xml"),
    &merged.permissions,
    &merged.features,
)?;
```

`merge_manifest_permissions_and_features` ignores existing entries inside XML comments, XML-escapes values, and inserts new elements before `<application>` (or `</manifest>` if absent).

---

## 5. Using the New `stdlib` Modules in App Logic Cores

Choose modules based on whether the logic core compiles to `wasm32-freestanding` or native `.so` (`android` C99):

| Module | `wasm32-freestanding` | Native `.so` | Key APIs |
|---|---|---|---|
| `std.bytes` | Yes | Yes | `bytes_new`, `bytes_from_string`, `bytes_to_string`, endian `bytes_read_*`/`bytes_write_*`, `hex_encode`/`hex_decode`, `base64_encode`/`base64_decode`, `base64url_*`, `percent_encode`/`percent_decode` |
| `std.crypto` | Pure only | Yes | `ct_eq_bytes`, `ct_eq_str`, `sha256`/`sha256_hex`, `sha512`/`sha512_hex`, `hmac_sha256`/`hmac_sha256_hex`, `pbkdf2_hmac_sha256`; OS CSPRNG `random_bytes`/`random_hex` guarded by `#[cfg(not(target_os = "wasm"))]` |
| `std.json` | Yes | Yes | `JsonValue` DOM, `json_parse`, `json_stringify`, `json_escape_string`/`json_unescape_string`, `json_obj_get`, `json_arr_len`/`json_arr_get`, builders & typed extractors |
| `std.regex` | Yes | Yes | Pure-U bounded backtracking VM: `regex_is_match`, `regex_find`, `regex_find_all`, `regex_replace`, `regex_replace_all`, `regex_split` |
| `std.http` | Parse/format only | Yes | `HttpRequest`/`HttpResponse`/`ParsedUrl`, `http_parse_request`/`http_parse_response`, `http_parse_url`/`http_parse_query`, `http_decode_chunked`, `http_build_multipart`; client calls (`http_get`, `http_post`, `http_request`, `http_get_url`) require `std.net` (native) |
| `std.kv` | No (`std.fs`) | Yes | Persistent JSON object store: `kv_open`, `kv_get`, `kv_get_or`, `kv_set`, `kv_remove`, `kv_contains`, `kv_keys`, `kv_save` |
| `std.log` | No (`std.io`/`std.time`) | Yes | Structured UTC stderr logging: `LOG_DEBUG`..`LOG_ERROR`, `log_event`, `log_event_if`, `log_debug`/`log_info`/`log_warn`/`log_error`, `log_kv` |

> **Tip for HTTPS on mobile:** Android and iOS block cleartext HTTP by default. For TLS/HTTPS requests, route calls through a native plugin (e.g. `ul-mobile-http` backed by `HttpsURLConnection`/`OkHttp` or `URLSession`) over the bidirectional bridge rather than calling plaintext `std.http::http_get`.

---

## Related Documentation

- [PLUGIN_AND_WEBVIEW_SPEC.md](proposals/PLUGIN_AND_WEBVIEW_SPEC.md) — full `ul-plugin.toml` specification, unified WebView IPC envelopes, security invariants, and plugin suite blueprints.
- [MOBILE_AND_WASM_GUIDE.md](MOBILE_AND_WASM_GUIDE.md) — `wasm32-freestanding` allocator & host ABI, `mobile/` Android/iOS templates, and device validation checklist.
- [CHEATSHEET.md](CHEATSHEET.md) — single-page U-Lang syntax, types, attributes, and `stdlib` reference.
