# `ul.toml` & `ul.lock` Manifest Specification

**Version:** `1.0.0-rc.1`  
**Status:** Implemented in `compiler/src/package_manager.rs`, `semver.rs`, `lockfile.rs`, `parser.rs`, `module_loader.rs`, `ai_assistant.rs`, and `main.rs`  
**JSON Schema:** [ul.toml.schema.json](ul.toml.schema.json)

---

## Overview

`ul.toml` is the package manifest format for U-Lang projects (inspired by Rust's `Cargo.toml`). Alongside `ul.toml`, U-Lang generates a deterministic `ul.lock` lockfile recording exact resolved SemVer versions and SHA-256 integrity checksums.

---

## Complete Example (`ul.toml`)

```toml
[package]
name = "my-app"
version = "0.2.0"
authors = ["Alice <alice@example.com>"]
edition = "2025"
description = "Example U-Lang application"
license = "MIT"
repository = "https://github.com/example/my-app"

[dependencies]
# Registry SemVer requirement (default caret `^` semantics)
http-utils = "^1.2.0"
# Detailed registry dependency
metrics = { version = ">=1.0.0, <2.0.0", optional = false }
# Optional local path dependency (enabled via `[features]`)
tls-extra = { path = "../tls-extra", optional = true }
# Local path dependency
shared = { path = "../shared" }
# Git dependency (tag, branch, or rev)
net-kit = { git = "https://github.com/example/net-kit", tag = "v0.4.0" }

[dev-dependencies]
test-helpers = { path = "../test-helpers" }

[build-dependencies]
codegen-tools = { path = "../codegen-tools" }

[features]
default = ["logging"]
logging = []
tls = ["dep:tls-extra"]
full = ["logging", "tls"]

[profile.dev]
opt-level = 0
debug = true

[profile.release]
opt-level = 3
debug = false

[lib]
name = "my_app"
path = "src/lib.ul"

[[bin]]
name = "my-app"
path = "src/main.ul"

[target.'x86_64-pc-windows-gnu'.dependencies]
win-extra = { path = "../win-extra" }

[target.'x86_64-unknown-linux-gnu'.dependencies]
linux-extra = { path = "../linux-extra" }

[app]
display_name = "My App"
id = "com.example.myapp"
icon = "assets/icon.png"
entry = "src/main.ul"

[app.android]
min_sdk = 24
target_sdk = 34
version_code = 1
keystore = "env:UL_ANDROID_KEYSTORE"
alias = "env:UL_ANDROID_KEY_ALIAS"

[app.ios]
bundle_id = "com.example.myapp"
min_ios = "15.0"

[app.web]
base_path = "/"
pwa = true
mode = "wasm-ui"

[app.windows]
icon = "assets/icon.ico"
subsystem = "windows"

[app.linux]
categories = "Utility;"
appimage = false

[app.harmonyos]
bundle_name = "com.example.myapp"
api_version = 12

[ai]
provider = "openai-compatible"
endpoint = "https://api.openai.com/v1"
model = "gpt-4o-mini"
api_key_env = "UL_AI_API_KEY"
```

---

## Implemented Sections (`1.0.0-rc.1`)

### `[package]`

| Field | Type | Required | Description |
|:---|:---|:---:|:---|
| `name` | String | Yes | Package identifier (ASCII alphanumeric, `-`, `_`; validated against path traversal) |
| `version` | String | Yes | Strict SemVer 2.0.0 version (e.g. `"0.2.0"`, `"1.0.0-alpha.1"`) |
| `authors` | `Array<String>` | No | Package authors |
| `edition` | String | No | U-Lang edition (e.g. `"2025"`) |
| `description` | String | No | Short package summary |
| `license` | String | No | SPDX license identifier |
| `repository` | String | No | Source repository URL |
| `homepage` | String | No | Project homepage URL |
| `documentation` | String | No | Documentation URL |
| `keywords` | `Array<String>` | No | Registry search keywords |
| `categories` | `Array<String>` | No | Package categories |

### `[dependencies]` & `[dev-dependencies]`

Supported dependency forms:
- **Simple registry requirement:** `foo = "1.2.0"` or `foo = "^1.2.0"`
- **Table registry requirement:** `foo = { version = ">=1.0.0, <2.0.0", features = [...], optional = false }`
- **Local path dependency:** `local_lib = { path = "../local_lib" }`
- **Git dependency:** `git_lib = { git = "https://...", tag = "v1.0.0" }` (supports `tag`, `branch`, or `rev`; uses safe `--` argument separation to prevent git option injection)

Dependencies declared in `[dependencies]` and matching `[target.<triple>.dependencies]` are automatically resolved by `compiler/src/module_loader.rs` when compiling `import dep_name;` or `import dep_name.submod;`.

### `[profile.dev]` & `[profile.release]`

Honored directly by `ul build` / `ul build --debug` / `ul build --release`:

| Field | Type | `dev` Default | `release` Default | Effect on C99 Backend |
|:---|:---|:---:|:---:|:---|
| `opt-level` | Integer (`0`–`3`) | `0` | `3` | Maps to `-O0`, `-O1`, `-O2`, `-O3` |
| `debug` | Boolean | `true` | `false` | Emits `-g` DWARF debug info when `true` |

### `[target.<triple>.dependencies]`

Target-specific dependencies merged automatically when compiling for a matching host/target triple (e.g., `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-gnu`, `aarch64-apple-darwin`, `wasm32-freestanding`).

### `[lib]` & `[[bin]]`

Defines library root (`src/lib.ul` default) and binary targets (`src/main.ul` default) discovered automatically when running `ul build` or `ul run` inside a package directory.

### `[features]` & Conditional Compilation (`#[cfg(...)]`)

Packages may declare named Cargo-style features in `[features]` and gate optional dependencies (`optional = true`) or top-level U declarations with `#[cfg(...)]`:

- **`default` feature:** Activated automatically unless `--no-default-features` is passed.
- **Transitive expansion:** Feature arrays may reference other features in `[features]`, optional dependency names, or explicit `"dep:<name>"` entries. Unknown feature names and feature dependency cycles are rejected with clear errors.
- **Optional dependency gating:** Dependencies with `optional = true` are only exposed to `ModuleLoader` when activated by an enabled feature (or requested directly via `--features <dep_name>`).
- **CLI flags:** `--features <f1,f2>` (or `--features=<f1,f2>`) and `--no-default-features` are supported across `ul build`, `ul run`, `ul check`, and `ul test`.
- **Supported `#[cfg(...)]` predicates on top-level declarations (including `import`):**
  - `#[cfg(feature = "name")]`
  - `#[cfg(target_os = "windows" | "linux" | "macos" | "wasm" | "unix")]`
  - `#[cfg(not(<expr>))]`
  - `#[cfg(all(<expr>, ...))]`
  - `#[cfg(any(<expr>, ...))]`

Inactive declarations are still parsed for syntax validity, and inactive `#[cfg(...)] import ...;` statements are dropped before module resolution so platform- or feature-specific imports never fail when disabled. When compiling for `wasm32-freestanding`, `target_os` defaults to `"wasm"`.

### `[build-dependencies]` & `build.ul` Build Scripts

If a `build.ul` file exists alongside `ul.toml`, `ul build` automatically compiles and executes it on the host before compiling the main package:

- `build.ul` imports are resolved exclusively against `[build-dependencies]` (via `resolve_build_dependency_roots`) and `std.*`.
- The build script runs with its working directory set to the manifest directory and receives the environment variables `UL_PACKAGE_NAME`, `UL_PACKAGE_VERSION`, and `UL_MANIFEST_DIR`.
- If `build.ul` fails to compile or exits with a non-zero status code, the main build aborts cleanly with an error.

### `[app]` & Platform Subtables (`[app.*]`)

Optional multiplatform application packaging metadata (see `AppConfig` and sub-structs in `compiler/src/package_manager.rs` and [ul.toml.schema.json](ul.toml.schema.json)).

#### `[app]`

| Field | Type | Required | Description |
|:---|:---|:---:|:---|
| `display_name` | String | No | Human-readable application display name |
| `id` | String | No | Reverse-DNS application identifier (e.g. `"com.example.app"`) |
| `icon` | String | No | Path to application icon asset |
| `entry` | String | No | Entry `.ul` source file for packaging |

#### `[app.android]`

| Field | Type | Required | Description |
|:---|:---|:---:|:---|
| `min_sdk` | Integer | No | Minimum Android SDK API level |
| `target_sdk` | Integer | No | Target Android SDK API level |
| `version_code` | Integer | No | Android integer `versionCode` |
| `keystore` | String | No | Keystore path or `env:<VAR_NAME>` reference |
| `alias` | String | No | Key alias or `env:<VAR_NAME>` reference |
| `ul_mode` | String | No | U-Lang payload mode: `"none"`, `"wasm"`, or `"native-so"` |
| `wasm_out` | String | No | Safe relative path for the compiled WASM module (e.g. `"assets/app.wasm"`) |
| `heap_bytes` | Integer | No | Optional WASM heap pool size in bytes |
| `abis` | `Array<String>` | No | Optional ABI list for `native-so` (`"arm64-v8a"`, `"armeabi-v7a"`, `"x86_64"`) |
| `permissions` | `Array<String>` | No | Dotted Android `<uses-permission>` names (e.g. `"android.permission.NFC"`) |
| `features` | `Array<String>` | No | Dotted Android `<uses-feature>` names (e.g. `"android.hardware.nfc"`) |
| `plugins` | `Array<String>` | No | Safe relative paths to plugin directories containing `ul-plugin.toml` or direct `.toml` manifest paths |

`AndroidAppConfig::validate()` rejects unknown `ul_mode` or ABI values, absolute/drive-prefixed/traversal (`..`)/control-character paths in `wasm_out` and `plugins`, and non-dotted or malformed `permissions`/`features` entries.

Example Android orchestration configuration (NFC app using WASM mode):

```toml
[app.android]
min_sdk = 26
target_sdk = 34
version_code = 1
keystore = "env:UL_ANDROID_KEYSTORE"
alias = "env:UL_ANDROID_KEY_ALIAS"
ul_mode = "wasm"
wasm_out = "assets/app.wasm"
heap_bytes = 262144
permissions = ["android.permission.NFC", "android.permission.INTERNET"]
features = ["android.hardware.nfc"]
plugins = ["plugins/nfc"]
```

#### `[app.ios]`

| Field | Type | Required | Description |
|:---|:---|:---:|:---|
| `bundle_id` | String | No | iOS bundle identifier |
| `min_ios` | String | No | Minimum iOS deployment version (e.g. `"15.0"`) |

#### `[app.web]`

| Field | Type | Required | Description |
|:---|:---|:---:|:---|
| `base_path` | String | No | Public URL base path (e.g. `"/"`) |
| `pwa` | Boolean | No | Generate PWA manifest and offline service worker |
| `mode` | String | No | Web packaging mode (e.g. `"wasm-ui"` or `"static-site"`) |

#### `[app.windows]`

| Field | Type | Required | Description |
|:---|:---|:---:|:---|
| `icon` | String | No | Path to Windows `.ico` icon |
| `subsystem` | String | No | Windows subsystem (e.g. `"console"` or `"windows"`) |

#### `[app.linux]`

| Field | Type | Required | Description |
|:---|:---|:---:|:---|
| `categories` | String | No | FreeDesktop `.desktop` categories string |
| `appimage` | Boolean | No | Generate an AppImage bundle |

#### `[app.harmonyos]`

| Field | Type | Required | Description |
|:---|:---|:---:|:---|
| `bundle_name` | String | No | HarmonyOS bundle name |
| `api_version` | Integer | No | Target HarmonyOS API version |

> **Note:** The manifest section name is `[app.harmonyos]` (matching `AppConfig.harmonyos` and `docs/ul.toml.schema.json`). It is currently parsed and validated as metadata only; no HarmonyOS packager or runtime is implemented yet.

### `[ai]`

Optional OpenAI-compatible provider configuration for `ul ai` commands (see `AiConfig` in `compiler/src/package_manager.rs` and defaults in `compiler/src/ai_assistant.rs`):

| Field | Type | Default | Description |
|:---|:---|:---|:---|
| `provider` | String | `"openai-compatible"` | Provider identifier |
| `endpoint` | String | `"https://api.openai.com/v1"` | Base API endpoint URL |
| `model` | String | `"gpt-4o-mini"` | Model name |
| `api_key_env` | String | `"UL_AI_API_KEY"` | Environment variable name holding the API key |

### Secrets Hygiene (`validate_manifest_secrets`)

Never store plaintext API keys, tokens, or keystore passwords in `ul.toml`. `validate_manifest_secrets()` in `compiler/src/package_manager.rs` rejects:

- Plaintext `api_key`, `api-key`, `secret`, or `password` entries in `[ai]` — use `api_key_env = "VAR_NAME"` (or an `env:<VAR_NAME>` reference).
- Plaintext `store_pass`, `store_password`, `key_pass`, or `key_password` entries in `[app.android]` — use an `env:<VAR_NAME>` reference (these keys are checked for safety; they are not deserialized into `AndroidAppConfig`).

---

## SemVer Version Requirements (`compiler/src/semver.rs`)

Supported by the backtracking `DependencySolver` (with cycle and diamond-conflict detection):

| Operator | Example | Meaning |
|:---|:---|:---|
| `^` (default) | `^1.2.3` | Compatible (`>=1.2.3, <2.0.0`; handles `0.x.y` and `0.0.z` per Cargo/SemVer rules) |
| `~` | `~1.2.3` | Patch-compatible (`>=1.2.3, <1.3.0`) |
| `=` | `=1.2.3` | Exact version |
| `>`, `>=`, `<`, `<=` | `>=1.0.0, <2.0.0` | Compound range bounds |
| `*` | `*`, `1.*`, `1.2.*` | Wildcard matching |

---

## Lockfile (`ul.lock`)

Generated and verified by `compiler/src/lockfile.rs`:
- Deterministic sorted entries by `(name, version)`.
- Stores `source` (`registry+...`, `path+...`, `git+...`) and FIPS 180-4 SHA-256 `checksum`.
- Enforced strictly when building with `ul build --locked`.

---

## CLI Commands (`ul`)

```bash
# Package management
ul pkg init my-package                # Create a new package with ul.toml
ul pkg search <query>                 # Search registry (/api/v1/search?q=...)
ul pkg add <name>[@<ver>]             # Add dependency to ul.toml and update ul.lock
ul pkg install [name[@ver]]           # Install & verify dependencies
ul pkg update                         # Refresh dependencies & regenerate ul.lock
ul pkg publish                        # Package tarball + SHA-256 and publish via Bearer token

# Build, run, and test
ul build [--debug | --release] [--locked] [--target wasm32-freestanding] [--features <f1,f2>] [--no-default-features]
ul run [--check-leaks] [--features <f1,f2>] [--no-default-features] [file.ul]
ul test [file.ul] [--filter <pattern>] [--features <f1,f2>] [--no-default-features]
ul check <file.ul> [--features <f1,f2>] [--no-default-features]
ul fmt <file.ul>
ul lint <file.ul>
```

---

## Registry Protocol (`u-registry`)

Implemented in `registry/src/main.rs` and consumed via pure-Rust TLS (`ureq` + `rustls`):

- `GET /health` — liveness & package count check
- `GET /api/v1/packages` — list published packages (SemVer-sorted `latest`)
- `GET /api/v1/search?q=<query>` — case-insensitive search over names, descriptions, and keywords
- `GET /api/v1/packages/{name}` — package metadata and available versions
- `GET /api/v1/packages/{name}/{version}` — download package tarball + SHA-256 verification
- `PUT /api/v1/packages/{name}/{version}` — publish immutable version (Bearer token auth, `409 Conflict` on overwrite, `413 Payload Too Large` cap)

Override the registry base URL with `UL_REGISTRY_URL` (for local or private registries).

---

## License

MIT License — see [LICENSE.txt](../LICENSE.txt).
