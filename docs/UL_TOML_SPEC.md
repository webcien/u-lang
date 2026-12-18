# `ul.toml` & `ul.lock` Manifest Specification

**Version:** `0.2.0-alpha`  
**Status:** Implemented in `compiler/src/package_manager.rs`, `semver.rs`, `lockfile.rs`, and `module_loader.rs`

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
# Local path dependency
shared = { path = "../shared" }
# Git dependency (tag, branch, or rev)
net-kit = { git = "https://github.com/example/net-kit", tag = "v0.4.0" }

[dev-dependencies]
test-helpers = { path = "../test-helpers" }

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
```

---

## Implemented Sections (`0.2.0-alpha`)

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

### Planned / Future Sections

The following sections are parsed for forward compatibility and planned for future compiler releases:
- `[build-dependencies]` and build scripts
- Conditional compilation driven by `[features]` flags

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
ul build [--debug | --release] [--locked] [--target wasm32-freestanding]
ul run [--check-leaks] [file.ul]
ul test [file.ul] [--filter <pattern>]
ul check <file.ul>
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
