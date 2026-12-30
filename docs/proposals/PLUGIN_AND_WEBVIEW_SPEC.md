# Plugin Manifest (`ul-plugin.toml`) & Unified WebView IPC Specification

**Status:** Proposed (Phase 3 foundation — parser implemented in `compiler/src/packager/plugin.rs`)  
**Related:** [ROBUSTNESS_AND_ECOSYSTEM_ROADMAP.md](ROBUSTNESS_AND_ECOSYSTEM_ROADMAP.md) · [`compiler/src/packager/plugin.rs`](../../compiler/src/packager/plugin.rs) · [`runtime/mobile_entry.c`](../../runtime/mobile_entry.c)

---

## 1. Purpose

Rather than bloating `stdlib/` with OS-specific mobile or hardware APIs, U-Lang exposes platform capabilities through:

1. **Native plugin manifests (`ul-plugin.toml`)** that declare U-Lang bindings alongside Android, iOS, Web, and Desktop build inputs for deterministic merging during packaging.
2. **A single WebView ↔ WASM/Native IPC protocol** shared across Android `WebView`, iOS `WKWebView`, Windows `WebView2`, and Linux `WebKitGTK`.

---

## 2. `ul-plugin.toml` Manifest Format

Each plugin package places a `ul-plugin.toml` file at its root. The compiler parses and validates it via `PluginManifest::from_toml_str` / `PluginManifest::load` (`u_compiler::packager::plugin`).

### 2.1 Sections and Fields

| Section | Field | Type | Required | Description |
|---|---|---|---|---|
| `[plugin]` | `name` | `string` | Yes | Unique plugin ID (`[A-Za-z0-9][A-Za-z0-9_-]*`, max 128 bytes). |
| `[plugin]` | `version` | `string` | Yes | SemVer `MAJOR.MINOR.PATCH[-pre][+build]`. |
| `[plugin]` | `api_version` | `string` | No | Target plugin ABI/IPC version (`1.0`, `1.0.0`, etc.). |
| `[plugin]` | `description` | `string` | No | Human-readable summary (no CR or NUL). |
| `[bindings]` | `ul_entry` | `string` | No | Relative path to the plugin's entry `.ul` module. |
| `[android]` | `min_sdk` | `u32` | No | Minimum Android API level (`>= 1`). |
| `[android]` | `permissions` | `string[]` | No | Dotted `<uses-permission>` names (e.g. `android.permission.NFC`). |
| `[android]` | `features` | `string[]` | No | Dotted `<uses-feature>` names (e.g. `android.hardware.nfc`). |
| `[android]` | `java_sources` | `string[]` | No | Relative paths to `.java` source files. |
| `[android]` | `kotlin_sources` | `string[]` | No | Relative paths to `.kt` source files. |
| `[android]` | `maven_deps` | `string[]` | No | Maven coordinates (`group:artifact:version[:classifier]`). |
| `[android]` | `proguard_rules` | `string[]` | No | Relative paths to ProGuard/R8 `.pro` rule files. |
| `[android]` | `manifest_snippets` | `string[]` | No | Raw XML elements merged into `AndroidManifest.xml`. |
| `[ios]` | `min_ios` | `string` | No | Minimum iOS version (`15.0`, `16.4`, etc.). |
| `[ios]` | `swift_sources` | `string[]` | No | Relative paths to `.swift` source files. |
| `[ios]` | `objc_sources` | `string[]` | No | Relative paths to `.m`/`.mm` source files. |
| `[ios]` | `frameworks` | `string[]` | No | Apple framework names (e.g. `CoreNFC`, `Security`). |
| `[ios.plist_usage_descriptions]` | `<Key>` | `string` | No | `Info.plist` privacy usage keys mapped to single-line explanations. |
| `[ios]` | `entitlements` | `string[]` | No | Required Apple entitlement keys. |
| `[web]` | `js_shim` | `string` | No | Relative path to optional ES module shim. |
| `[web]` | `npm_deps` | `string[]` | No | Optional npm package specifiers. |
| `[desktop]` | `c_sources` | `string[]` | No | Relative paths to C source files. |
| `[desktop]` | `link_libs` | `string[]` | No | Native library names passed to the linker (e.g. `sqlite3`, `pcsclite`). |

### 2.2 Validation & Safety Invariants

`PluginManifest::validate` rejects:
- Empty, overly long, or malformed `plugin.name`, `plugin.version`, `plugin.api_version`, or `ios.min_ios`.
- Any absolute path (`/abs`, `\abs`, `C:\...`), parent-directory traversal (`..`), or control/CRLF/NUL character in any source, binding, shim, or ProGuard path.
- Non-dotted or malformed Android permission/feature identifiers (`NFC`, `android..permission.NFC`, whitespace, CRLF).
- `android.min_sdk == 0`.
- Malformed `android.maven_deps` coordinates (must be `group:artifact:version[:classifier]`).
- `android.manifest_snippets` containing CR, NUL, `<!DOCTYPE`, or `<!ENTITY` (prevents header/CRLF injection and XML entity expansion).
- Multi-line or empty `ios.plist_usage_descriptions` values, and path characters inside `ios.frameworks`, `ios.entitlements`, or `desktop.link_libs`.

### 2.3 Concrete Example

```toml
[plugin]
name = "ul-mobile-nfc"
version = "0.1.0"
api_version = "1.0"
description = "NFC NDEF and NfcA/IsoDep transceive plugin for U-Lang apps."

[bindings]
ul_entry = "src/nfc.ul"

[android]
min_sdk = 26
permissions = ["android.permission.NFC"]
features = ["android.hardware.nfc"]
kotlin_sources = ["android/NfcPlugin.kt"]
maven_deps = ["androidx.annotation:annotation:1.8.2"]
proguard_rules = ["android/consumer-rules.pro"]
manifest_snippets = [
  '<meta-data android:name="ul.plugin.nfc" android:value="1" />',
]

[ios]
min_ios = "15.0"
swift_sources = ["ios/NfcPlugin.swift"]
frameworks = ["CoreNFC"]
entitlements = ["com.apple.developer.nfc.readersession.formats"]

[ios.plist_usage_descriptions]
NFCReaderUsageDescription = "Read and write NFC tags requested by the user."

[web]
js_shim = "web/nfc_shim.js"

[desktop]
c_sources = ["desktop/nfc_pcsc.c"]
link_libs = ["pcsclite"]
```

### 2.4 Deterministic Android Merging

`merge_android_plugins(plugins: &[PluginManifest]) -> Result<MergedAndroidPlugins, String>` validates every manifest and produces:
- `min_sdk`: maximum `min_sdk` across plugins that specify one (`None` if none do).
- `permissions`, `features`, `java_sources`, `kotlin_sources`, `maven_deps`, `proguard_rules`, `manifest_snippets`: deduplicated and sorted lexicographically via `BTreeSet` so generated Gradle/SDK build inputs are reproducible across machines and plugin ordering.

> **Note:** In a follow-up packaging step, `ul.toml` will reference plugins via `[plugins]` (path or registry version + lockfile digest), and `compiler/src/packager/android.rs` will feed `MergedAndroidPlugins` into manifest merging, `javac`/`kotlinc`, `d8`, and R8/ProGuard.

---

## 3. Unified WebView ↔ WASM/Native IPC Protocol

All hybrid U-Lang apps share one JSON-envelope contract between the WebView JS layer and the native/WASM host bridge.

### 3.1 Message Envelopes

Every message is a single UTF-8 JSON object.

#### Request (JS → Native/WASM)

```json
{
  "id": "req-00042",
  "op": "secure_storage.set",
  "payload": {
    "key": "session_token",
    "value": "<redacted-in-logs>"
  }
}
```

- `id`: caller-chosen correlation ID (`string` or non-negative integer, echoed verbatim in the response).
- `op`: namespaced command `<plugin_namespace>.<method>` (lowercase ASCII `[a-z0-9_]+`).
- `payload`: JSON object with method parameters (`{}` when empty).

#### Response (Native/WASM → JS)

Success:

```json
{
  "id": "req-00042",
  "ok": true,
  "result": { "stored": true },
  "error": null
}
```

Failure:

```json
{
  "id": "req-00042",
  "ok": false,
  "result": null,
  "error": {
    "code": "PERMISSION_DENIED",
    "message": "Biometric authentication was cancelled by the user.",
    "retryable": true
  }
}
```

Standard error codes: `UNKNOWN_OP`, `INVALID_PAYLOAD`, `PERMISSION_DENIED`, `UNAVAILABLE`, `CANCELLED`, `TIMEOUT`, `IO_ERROR`, `AUTH_REQUIRED`, `INTERNAL_ERROR`.

#### Event (Native/WASM → JS)

Unsolicited notifications (hardware scans, lifecycle transitions, connectivity changes, download progress) use an event envelope without `id`:

```json
{
  "event": "nfc.tag_discovered",
  "payload": {
    "uid_hex": "04A1B2C3D4E5F6",
    "techs": ["Ndef", "NfcA"]
  }
}
```

### 3.2 Platform Transport Bindings

A single JS helper (`window.ul.invoke(op, payload)` and `window.ul.on(event, handler)`) adapts to each host's native messaging channel:

| Platform | WebView Engine | JS → Host | Host → JS |
|---|---|---|---|
| **Android** | `android.webkit.WebView` | `WebMessageListener` (preferred) or `@JavascriptInterface` bound only to the allowed origin | `WebView.postWebMessage` / `evaluateJavascript` on UI thread |
| **iOS** | `WKWebView` | `WKScriptMessageHandler` (`window.webkit.messageHandlers.ulIpc.postMessage`) | `WKWebView.evaluateJavaScript` on main actor |
| **Windows** | `WebView2` | `window.chrome.webview.postMessage(msg)` | `CoreWebView2.PostWebMessageAsJson` |
| **Linux** | `WebKitGTK` | `window.webkit.messageHandlers.ulIpc.postMessage` | `webkit_web_view_evaluate_javascript` on GLib main loop |

Host plugins execute blocking or hardware work off the UI/main thread and marshal the JSON response/event back onto the platform UI thread before dispatching into the WebView.

### 3.3 Security Invariants

1. **Secrets never cross into JS.** Private keys, Keystore/Keychain master keys, raw biometric tokens, TLS client certificates, and API signing secrets remain inside native/WASM/C99 code. JS only invokes high-level operations (e.g. `sign`, `request_with_saved_token`, `has_key`) or receives opaque handles and non-secret metadata.
2. **Origin locked to virtual asset host.** Bundled web assets MUST be served from a dedicated virtual origin — never `file://`:
   - Android: `https://appassets.androidplatform.net/` (via `WebViewAssetLoader`).
   - Windows (`WebView2`): `https://ulapp.localhost/` (via `SetVirtualHostNameToFolderMapping`).
   - iOS (`WKWebView`) / Linux (`WebKitGTK`): custom scheme `ulapp://localhost/` (via `WKURLSchemeHandler` / `webkit_web_context_register_uri_scheme`).
3. **Origin & navigation enforcement.** The native dispatcher MUST verify the sender frame's origin matches the exact virtual host before processing any IPC message. External URLs open in the system browser / Custom Tabs / `SFSafariViewController` instead of gaining IPC access.
4. **Hardened WebView defaults.** Disable `allowFileAccess`, `allowFileAccessFromFileURLs`, `allowUniversalAccessFromFileURLs`, mixed content, and remote debugging in release builds. Never pass wildcard `"*"` origins to `postMessage`.
5. **Allowlist dispatch & bounds.** Only registered plugin `op` handlers may be invoked. Enforce a maximum envelope size (default 4 MiB; larger payloads use chunked handles or native file references). Reject unknown fields or malformed JSON with `INVALID_PAYLOAD`. Do not construct JS code by raw string interpolation of untrusted payloads (`JSON.stringify` / structured JSON message passing only).
6. **Secret scrubbing in logs.** Plugin bridges and diagnostics MUST redact sensitive fields (`value`, `token`, `secret`, `password`, `authorization`) before logging to `logcat`, `os_log`, or stderr.

---

## 4. Reference Mobile Plugin Suite Blueprints

| Plugin | IPC Ops / Events | Android (APIs / Permissions / Features) | iOS (APIs / `Info.plist` / Entitlements) | Security Note |
|---|---|---|---|---|
| `ul-mobile-secure-storage` | Ops: `get_opaque`, `set`, `delete`, `exists`, `sign_with_key` | `AndroidKeyStore`, `androidx.security:security-crypto` / Keystore-wrapped AEAD; no extra permission | `Security.framework` Keychain (`kSecAttrAccessibleWhenUnlockedThisDeviceOnly`) | Prefer keeping secrets native-only (`sign_with_key` / `auth_header`) rather than returning raw secret bytes to JS. |
| `ul-mobile-biometric` | Ops: `can_authenticate`, `authenticate`, `unlock_key` | `androidx.biometric.BiometricPrompt`, `USE_BIOMETRIC`, feature `android.hardware.biometrics` | `LocalAuthentication` (`LAContext`), `NSFaceIDUsageDescription` | Bind cryptographic operations to `CryptoObject` / Keychain ACLs when available; treat boolean UI results as non-authoritative alone. |
| `ul-mobile-http` | Ops: `request`, `cancel`; Events: `progress` | `HttpsURLConnection` / `OkHttp`, `INTERNET`, `ACCESS_NETWORK_STATE` | `URLSession` (ATS enforced) | Enforce HTTPS by default (no cleartext opt-in unless explicitly allowed per domain); inject auth tokens natively from `secure-storage`. |
| `ul-mobile-sqlite` | Ops: `open`, `exec`, `query`, `close`, `begin_tx`, `commit`, `rollback` | `android.database.sqlite` or bundled SQLite (`libsqlite3`) | `SQLite3` system library | Mandatory parameterized bindings (`params` array); resolve DB paths strictly inside app private directory (reject `..`). |
| `ul-mobile-nfc` | Ops: `is_available`, `start_scan`, `stop_scan`, `read_ndef`, `write_ndef`, `transceive`; Events: `tag_discovered`, `session_closed` | `NfcAdapter`, `Ndef`, `NfcA`, `IsoDep`; `NFC`, feature `android.hardware.nfc` | `CoreNFC` (`NFCNDEFReaderSession`, `NFCTagReaderSession`); `NFCReaderUsageDescription`, `com.apple.developer.nfc.readersession.formats` | Validate APDU/NDEF lengths and enforce per-command timeouts; require foreground activity/user intent. |
| `ul-mobile-ble` | Ops: `scan_start`, `scan_stop`, `connect`, `disconnect`, `read_char`, `write_char`, `subscribe`; Events: `device_found`, `char_changed`, `disconnected` | `BluetoothLeScanner`, `BluetoothGatt`; `BLUETOOTH_SCAN`, `BLUETOOTH_CONNECT`, `android.hardware.bluetooth_le` | `CoreBluetooth`; `NSBluetoothAlwaysUsageDescription` | Request runtime permissions with justification; disconnect and release GATT/peripheral handles on lifecycle pause or cancel. |
| `ul-mobile-camera-qr` | Ops: `scan_qr`, `capture_photo`, `stop`; Events: `qr_detected` | CameraX + ML Kit / ZXing; `CAMERA`, feature `android.hardware.camera` | `AVFoundation`; `NSCameraUsageDescription` | Treat decoded QR strings as untrusted input; return temporary app-private URIs or bounded byte previews instead of leaking storage paths. |
| `ul-mobile-notifications` | Ops: `request_permission`, `schedule_local`, `cancel`, `create_channel`; Events: `action_tapped`, `token_refreshed` | `NotificationManagerCompat`; `POST_NOTIFICATIONS` (API 33+) | `UserNotifications` (`UNUserNotificationCenter`) | Never include sensitive secrets in lock-screen notification bodies; validate deep-link targets before routing. |
| `ul-mobile-location` | Ops: `request_permission`, `get_current`, `watch_start`, `watch_stop`; Events: `update` | `LocationManager` / `FusedLocationProviderClient`; `ACCESS_COARSE_LOCATION` / `ACCESS_FINE_LOCATION` | `CoreLocation`; `NSLocationWhenInUseUsageDescription` | Default to approximate / while-in-use permission; throttle update frequency to preserve battery and privacy. |
| `ul-mobile-share-files` | Ops: `share_text`, `share_file`, `pick_document`, `save_document` | `Intent.ACTION_SEND`, `FileProvider`, Storage Access Framework (`ACTION_OPEN_DOCUMENT`) | `UIActivityViewController`, `UIDocumentPickerViewController` | Grant temporary `FLAG_GRANT_READ_URI_PERMISSION` only for explicitly selected files inside allowed `FileProvider` roots; validate MIME types and sizes. |

---

## 5. Rollout Path

1. **Completed here:** `compiler/src/packager/plugin.rs` provides manifest parsing, security validation, and deterministic Android merging (`MergedAndroidPlugins`), exposed as `u_compiler::packager::plugin`.
2. **Next in Phase 3:**
   - Extend `runtime/mobile_entry.c` with the bidirectional request/response/event bus, lifecycle hooks, `onActivityResult`, and runtime permission callbacks.
   - Wire `MergedAndroidPlugins` into `compiler/src/packager/android.rs` (manifest merging, `minSdkVersion`, Maven deps, Java/Kotlin compilation, ProGuard rules, `.so`/`.wasm` packaging).
   - Wire iOS plugin inputs into `compiler/src/packager/apple.rs` (`Info.plist`, entitlements, frameworks, Swift/Obj-C sources).
   - Ship the shared JS IPC helper (`window.ul.invoke` / `window.ul.on`) for Android WebView, `WKWebView`, `WebView2`, and `WebKitGTK`.
