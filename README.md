# U Programming Language (`u-lang`)

[![CI](https://github.com/webcien/u-lang/actions/workflows/test.yml/badge.svg)](https://github.com/webcien/u-lang/actions/workflows/test.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE.txt)
[![Version](https://img.shields.io/badge/version-1.0.0--rc.1-orange.svg)](VERSION.md)

**U** is a lightweight, statically typed systems programming language built for memory safety without a garbage collector, portable native/Web/embedded compilation, and ergonomic multiplatform app delivery—from bare-metal RISC-V microcontrollers to desktop, web, and mobile apps.

### At a Glance — Standout Features

- **Memory safety without GC:** Rust-style ownership/borrowing + deterministic `drop`/`free` (safe-code heap allocation balance tracked with `-DU_CHECK_LEAKS`).
- **Portable native + Web + Embedded compilation:** ISO C99 (with `--cpu`/`--march` tuning such as `x86-64-v3`/`x86-64-v4`, `--debug` `#line` mapping), WebAssembly (`wasm32-freestanding` and `wasm32-wasi` with `#[export]`/`#[no_mangle]`), experimental LLVM IR (`--emit-llvm`), and RISC-V (`riscv64-linux-musl`, `RV32I` bare-metal, `RV32E` with `--profile embedded-no-alloc` and compact types `i8`/`i16`/`u8`/`u16`/`u32`/`u64`/`usize`/`f32`/`char`).
- **Modern systems ergonomics:** Generics with monomorphization & trait bounds, `enum`/`match` (with guards)/`loop`/`while let`/`?`, native tuples, f-strings, `macro_rules!`, `&dyn Trait`, zero-heap closures, module isolation, and ABI/test attributes (`#[export]`, `#[no_mangle]`, `#[repr(C)]`, `#[test]`, `#[ignore]`, `#[allow]`).
- **Fearless concurrency:** Stackless `async`/`await` state machines + bounded cooperative thread pool and thread-safe FIFO actor mailboxes.
- **Multiplatform packaging & GUI:** Unified `ul package` (`android-apk`/`android-aab` with `.so`/`.wasm` compilation & manifest merging, `web`/PWA/Apache, `windows` `.exe`, `linux` `.deb`/`.AppImage`/`.tar.gz`), bidirectional mobile ABI bridge & `ul-plugin.toml` native plugin manifests, native GUI runtime (Win32, Wayland, X11, Cocoa), and **U-Lang Studio** (`ul studio`, offline Simple/Pro UI).
- **Batteries-included tooling & ecosystem:** 22-module stdlib, `ul.toml`/`ul.lock`/`u-registry`, expanded `u-lsp` & `u-dap`, `ul test [file|dir]`, `ul fix` (9 quickfix codes), `ul new` (incl. `android`/`ios` templates), `ul doc`/`ul repl`/`ul profile`, `ul ai` (optional OpenAI-compatible/local Ollama CLI assistant), and VS Code extension.

> **Status (`1.0.0-rc.1`):** Release Candidate 1. The core compiler (`u_compiler` + `ul`), 22-module standard library (`stdlib/` — adding `aead`, `bytes`, `crypto`, `ed25519`, `kv`, `log`, `regex`, and `sync`, alongside upgraded `json`, `http`, `fs`, `net`, `time`, `collections`, `option`, and `result`), `u64`/`char`, `loop`/`while let`/`match` guards, ABI/test attributes (`#[export]`, `#[no_mangle]`, `#[repr(C)]`, `#[test]`, `#[ignore]`, `#[allow]`), module isolation, native tuples, f-strings, `macro_rules!`, traits with default methods / associated types / `&dyn Trait` fat pointers, partial field moves, interprocedural lifetimes, stackless `async`/`await` state machines + bounded cooperative thread pool, thread-safe FIFO actor mailboxes + cancellation/timeouts, freestanding WASM32 backend with coalescing free-list allocator and direct `#[export]` bindings, native GUI runtime (Win32, dynamic Linux Wayland + X11, dynamic macOS Cocoa, headless PPM, reactive `stateSlot`/`syncSlot`, resize/keyboard/clipboard polish), experimental textual LLVM IR emitter (`--emit-llvm`), formal ABI stability specification ([docs/ABI_STABILITY.md](docs/ABI_STABILITY.md)), SemVer + re-hashed `ul.lock` + TLS HTTPS package manager, expanded `u-lsp` and `u-dap`, `ul doc`/`ul repl`/`ul profile`, VS Code extension, hardened `u-registry`, bidirectional mobile ABI bridge (`runtime/mobile_bridge.h`, `runtime/mobile_entry.c`), plugin manifest (`ul-plugin.toml`), and Android/iOS templates are implemented. See [VERSION.md](VERSION.md), [ROADMAP.md](ROADMAP.md), and [docs/proposals/ROBUSTNESS_AND_ECOSYSTEM_ROADMAP.md](docs/proposals/ROBUSTNESS_AND_ECOSYSTEM_ROADMAP.md) for what still requires external infrastructure or hardware (hosted `packages.u-lang.dev`, real Android/iOS/ARM64/RISC-V hardware testing, Linux `WebKitGTK`, native OS TLS/SQLite bindings, native mobile UI widgets, optional `[T; N]`/`&[T]`, and full LLVM parity).

---

## Key Features (Implemented & Verified)

- **Rust-Style Ownership, Borrowing & Automatic `drop`/`free`:**
  - `Copy` primitives (`i32`, `i64`, `u64`, `f64`, `bool`, `char`, `str`, `ptr`, `&T`) vs `Move` owned types (`String`, `Box<T>`, `Vec<T>`, `HashMap<K, V>`, structs, enums, `&mut T`).
  - Aliasing XOR mutability (`&T` shared borrows vs `&mut T` exclusive borrows), dangling-reference prevention, CFG branch joins (`MaybeMoved`), loop fixed-point checking (including `break`/`continue` move tracking), and LIFO automatic `drop`/`free` emission on scope exits, overwrites, and `return`/`break`/`continue`.
- **Generics with Monomorphization, Type Inference & Trait Bounds:** Generic functions (`fn render<T: Drawable>(x: &T)`), generic structs (`type Pair<A, B>`), generic enums (`enum Option<T>`, `enum Result<T, E>`), generic `impl<T: Bound>` blocks, call-site type-argument inference (`identity(42)`, `option_unwrap_or(opt, fallback)`), and trait bound checking (`<T: Area + Labelled>`, built-in `Copy`/`Clone`).
- **Algebraic Data Types (`enum`), Enum & Literal `match`, Block Expressions, and `?` Propagation:** Tagged unions with typed payloads, literal `match` over `i32`/`i64`/`u64`/`bool`/`char`/`str`/`String`/`&String`, *match guards* (`if cond`), exhaustive pattern checking (`E0320`), arm type unification (`E0301`), multi-statement block expressions (`{ let a = ...; a }`) in `if`/`match`/closure arms, ISO C99 `pre_stmts` hoisting, borrowed (`match &opt`) and consuming (`match opt`) matches, automatic payload dropping, and ergonomic `?` error/option propagation (`let x = parse_int(&s)?;`) with LIFO early-exit drops (balanced under `-DU_CHECK_LEAKS` for safe code).
- **First-Class Functions & Zero-Heap Inline-Env Closures:** `fn(A, B) -> R` function types, passing top-level functions as values (`apply(21, double)`), non-capturing and `Copy`-capturing closures (`|| 42`, `|x: i32| x + k`), returning & currying closures (`make_linear(3, 5)(10)`), `Vec<fn(...)>` & struct-field callbacks, `E0410` compile-time rejection of non-`Copy` captures, and zero heap leaks in both native C99 and freestanding WASM32.
- **Modern Ergonomics & Attributes (`const`, `u64`, `char`, `loop`, `while let`, bitwise ops, `+=`/`-=`, `if` expr, `if let`, `for item in vec`, `as`, `pub`):** Compile-time folded top-level `const` declarations (`const PORT: i32 = 8080;`), integer bitwise operators (`&`, `|`, `^`, `<<`, `>>`, `~` with nested generic `>>` disambiguation), compound assignments (`+=`, `-=`, `*=`, `/=`, `%=`), value-producing `if` expressions, `loop`, `if let`/`while let` pattern matching, `for x in &v` / `for x in &mut v` / `for x in v` collection loops, explicit numeric casts, enforced cross-module `pub` visibility (`E0325`), and ABI/test attributes (`#[export]`, `#[no_mangle]`, `#[repr(C)]`, `#[test]`, `#[ignore]`, `#[allow(...)]`).
- **Structs, Traits & `impl`:** `type`/`struct`, `trait`, `impl Trait for Type` (with method signature conformance checking), inherent `impl Type`, `&self`/`&mut self`.
- **Owned Collections & Bounds-Checked Indexing:** `Vec<T>` (`v[i]`, `.push()`, `.pop()`, `.len()`, `.clear()`, `.clone()`) and `HashMap<K, V>` (`.insert()`, `.contains_key()`, `.get_or()`, `.remove()`, `.len()`, `.clone()`).
- **Module System, `ul.toml` Dependencies & Standard Library (`stdlib/` — 22 modules):**
  - `import "file.ul";`, `import std.{bytes, collections, core, crypto, env, fs, http, io, json, kv, log, math, net, option, process, regex, result, str, time};`, namespace-isolated module loading, and automatic `import my_dep;` / `import my_dep.sub;` resolution from `ul.toml` `[dependencies]` (`path`, git, cached registry) and `[target.<triple>.dependencies]`.
  - New & upgraded modules: **`std.bytes`** (binary buffers, endianness, Base64/Hex/percent-encoding), **`std.crypto`** (OS CSPRNG-backed helpers, hashing/HMAC/AEAD), **`std.log`** (structured logging), **`std.regex`**, **`std.kv`** (key-value store), **`std.json`** (real AST parser/serializer with escaping & nested structures), **`std.http`** (headers, status codes, chunked/URL/query handling), **`std.fs`** (binary I/O, directories, paths, large files), **`std.net`** (dual-stack TCP, UDP, DNS, Winsock2/POSIX), **`std.time`** (monotonic clock + ISO-8601), **`std.collections`** (*merge sort*, `HashSet`), and combinators on **`std.option`** / **`std.result`**, alongside `std.io`, `std.env`, `std.process`, `std.str`, `std.math`, and `std.core`.
- **Concurrency (Stackless `async`/`await` State Machines, Thread-Safe FIFO Actor Mailboxes & Multi-Threaded Runtime):**
  - `async fn` / `await` compiling to **stackless continuation-passing C99 state machines** (`u_sm_poll_*` + `u_async_try_suspend` — zero OS-thread blocking on suspension!) backed by a lazy-initialized bounded cooperative OS thread-pool executor (`U_ASYNC_POOL_WORKERS = 4`, Win32 `CRITICAL_SECTION`/`CONDITION_VARIABLE` & POSIX `pthread`), with `Vec<Future<T>>` support, compile-time move-only ownership enforcement (`E0401` on double-await), and automatic await+drop for unawaited futures (heap allocation balance checked under `-DU_CHECK_LEAKS`).
  - Thread-safe FIFO actor mailboxes directly in `codegen/c.rs` (fire-and-forget `void` sends + strict FIFO request-reply value calls serialized on the shared worker pool with automatic shutdown drain & state drops, preventing shared-state races in safe actor code and balancing heap allocations under `-DU_CHECK_LEAKS`) plus standalone C99 actor runtime (`runtime/actor_runtime.{h,c}`) with MPSC mailboxes, `u_actor_call_sync`, worker-pooled `u_async_spawn`, and `u_runtime_get_stats`, alongside `extern "C"` blocks gated behind `unsafe { ... }`.
- **Freestanding WebAssembly (`--target wasm32-freestanding`):** Zero-libc C99 WASM backend (`compiler/src/codegen/wasm.rs`) with full `pre_stmts` hoisting parity (first-class closures, `?`, enum & literal `match`, `if`/block expressions, `for x in vec`, freestanding `str_*` helpers), built-in linear heap allocator, `env.u_host_log` import, `u_main` export, and browser JS glue (`examples/wasm-browser/`).
- **Native GUI Runtime & UI DSL (`runtime/gui/`, `codegen/gui.rs`):** Portable C99 GUI runtime with Win32 HWND/GDI desktop windows, dynamic Linux **Wayland** (`dlopen("libwayland-client.so.0")` + `xdg-shell` + double-buffered POSIX SHM `XRGB8888`) and **X11** (`dlopen("libX11.so.6")`), and dynamic macOS Cocoa (`dlopen` AppKit/CoreGraphics) backends with automatic `Wayland -> X11 -> Headless` fallback, reactive state slots (`stateSlot` on `Text` -> `u_gui_draw_dynamic_text`, `syncSlot` on `TextField` -> `u_gui_sync_textfield_to_state`), interactive `TextField` keyboard input/focus/caret, `ScrollView` clipping + mouse-wheel scrolling, `Button` click callbacks, and software RGB24 framebuffer + P6 PPM headless renderer (`U_GUI_HEADLESS=1`).
- **Mobile Templates, ABI Bridge & Native Plugins (`mobile/`, `runtime/mobile_bridge.h`):** Android AGP 8 / Gradle / CMake / JNI and iOS SwiftPM / `XCFramework` templates, `ul new --template android|ios`, bidirectional request/response + event ABI bridge (`runtime/mobile_bridge.h`, `runtime/mobile_entry.c`), `ul-plugin.toml` plugin manifest merging, and Android `.so`/`.wasm` packaging. See [docs/ANDROID_PLUGIN_QUICKSTART.md](docs/ANDROID_PLUGIN_QUICKSTART.md).
- **Package Ecosystem (`ul pkg`, `semver.rs`, `lockfile.rs`, `u-registry`):**
  - Full `ul.toml` support (`[features]` transitive resolution + optional dependency gating + `#[cfg(feature/target_os/not/all/any)]`, `[build-dependencies]` + `build.ul` pre-build script execution, `[profile.dev]`/`[profile.release]`, `[target.<triple>.dependencies]`, `path`/git/registry deps), SemVer 2.0.0 parser, version range solver (`^`, `~`, `>=`, `<=`, `*`, compound ranges) with backtracking & cycle/conflict detection, deterministic `ul.lock` lockfile with SHA-256 verification, and pure-Rust TLS HTTPS client (`ureq` + `rustls`).
  - Hardened package registry (`u-registry`) with `/health`, `/api/v1/packages`, `/api/v1/search?q=...`, SemVer `latest` ordering, Bearer token auth, immutable versions (`409`), path-traversal protection, and FIPS 180-4 SHA-256 verification.
- **Tooling & Documentation (`docs/README.md`):**
  - `ul` CLI: `ul build` (`--release`/`--debug` with `#line` source mapping, honoring `ul.toml` profiles, `--features`/`--no-default-features`, `--locked` strict `ul.lock` verification, `build.ul` pre-build hooks, native GUI auto-linking, `-pthread`/`-lws2_32` auto-linking, `--target wasm32-freestanding`), `ul run`, `ul test [file|dir]` (auto-discovers & runs `fn test_*()` / `#[test]` / `#[ignore]` across files or directories with `-DU_CHECK_LEAKS`), `ul check`, `ul fmt` (lexer-aware), `ul lint`, `ul fix` (9 diagnostic codes), `ul pkg` (`init`, `install`, `add`, `search`, `publish`, `update`).
  - `u-lsp`: Multi-file import-aware Language Server built directly on `u_compiler` (in-memory diagnostics, UTF-16 safe positions, AST symbols, cross-file go-to-definition & hover, `references`, `workspace/symbol`, `signatureHelp`, `inlayHint`, `semanticTokens/full`, 22-module `import std.*` completions, safe lexer-backed `rename`/`prepareRename`, `codeAction`, formatting).
  - `u-dap`: Multi-debugger Debug Adapter Protocol server over stdio (`Content-Length` framing, `-g -O0` DWARF builds, source/conditional/`hitCondition` breakpoint verification, `attach`, `pause`, `setExceptionBreakpoints`, GDB/MI2 + LLDB-MI auto-selection via `"debugger": "auto"|"gdb"|"lldb"|"direct"`, DAP `"evaluate"` hover/watch expression evaluation, and direct launch fallback).
  - `editors/vscode/`: VS Code extension with updated TextMate grammar (`#[cfg(...)]`, closures, bitwise ops, compound assigns), `1.0.0-rc.1` snippets, `ul` commands (`build`/`run`/`check`/`test`/`lint`/`fmt`), `u-lsp` integration, and built-in `u-dap` F5 debugger registration.

---

## Quick Example

```u
import std.option;
import std.result;

type Pair<A, B> {
    first: A,
    second: B,
}

fn safe_div(a: i32, b: i32) -> Result<i32, String> {
    if b == 0 {
        return Result<i32, String>::Err(string_from("division by zero"));
    }
    return Result<i32, String>::Ok(a / b);
}

fn main() {
    var nums = vec_new<i32>();
    nums.push(10);
    nums.push(20);
    print(nums[0] + nums[1]); // 30

    let res = safe_div(100, 4);
    match res {
        Result::Ok(v) => { print(v); }       // 25
        Result::Err(msg) => { print(msg); }  // automatically freed
    }

    let p = Pair<String, Box<i32>> {
        first: string_from("U-Lang"),
        second: box_new(42),
    };
    print(p.first);
    print(*p.second);
    // `p`, `nums`, and all owned Strings/Boxes are automatically freed here
}
```

---

## AI-Ready & Machine-Readable Tooling

U-Lang ships compact, structured documentation and deterministic CLI output designed for CI pipelines, editors, and automated coding workflows:

- **References:** [llms.txt](llms.txt) · [AGENTS.md](AGENTS.md) · [docs/CHEATSHEET.md](docs/CHEATSHEET.md) · [docs/ERROR_CODES.md](docs/ERROR_CODES.md) · [docs/ul.toml.schema.json](docs/ul.toml.schema.json)
- **Structured CLI output & checks:** `ul check --json`, `ul build --json`, `ul lint --json`, `ul test --json`, `ul doc --format json`
- **Diagnostics & hygiene:** `ul explain <CODE>`, `ul fix <file> [--dry-run] [--json]` (deterministic, non-overlapping `SuggestedEdit` quickfixes for 9 codes: `W0006`, `W0102`, `E0301`, `E0308`, `E0310`, `E0401`, `E0402`, `E0406`, `E0409`; also exposed via `u-lsp` `textDocument/codeAction`), `ul fmt --check`, `ul clean`
- **Project scaffolding:** `ul new <name> --template cli|lib|web-app|gui|embedded|android|ios [--dir <path>] [--json]` — generates valid `ul.toml`, starter `.ul` source, tests (for `cli`/`lib`), mobile manifests/bridge boilerplate (for `android`/`ios`), `.gitignore`, and `README.md`.
- **Built-in MCP server:** `ul mcp` — stdio JSON-RPC 2.0 server (`protocolVersion: "2024-11-05"`) exposing 8 tools (`check`, `build`, `test`, `fmt`, `lint`, `explain_error`, `stdlib_lookup`, `doc`) and 4 embedded resources (`ulang://cheatsheet`, `ulang://error-codes`, `ulang://llms`, `ulang://ul-toml-schema`).

### When to Pick U-Lang

- You want **memory safety without a GC** (ownership, borrowing, and deterministic `drop`/`free`, where `-DU_CHECK_LEAKS` tracks heap allocation balance via an atomic live-alloc counter for safe U-Lang code while `unsafe` / `extern "C"` remains the caller's responsibility) and clean C99 interop (`extern "C"` gated by `unsafe`).
- You need **portable single-binary output** across native desktops, freestanding `wasm32`, and constrained embedded targets (`RV32I`/`RV32E` with `--profile embedded-no-alloc`).
- You want **unified multiplatform packaging** (`ul package` for Windows, Linux, Android APK, and Web/PWA) plus an optional zero-dependency native GUI runtime and `u-lsp`/`u-dap`.

---

## Building & Running

### Prerequisites
- Rust toolchain (`cargo`, `rustc` stable)
- A C99 compiler on `PATH`: `gcc`, `clang`, `cc`, or `zig` (`zig cc`). You can also override with `UL_CC=/path/to/cc`.

### Build Workspace & Run Tests

```bash
# Build compiler (`ul`), language server (`u-lsp`), registry (`u-registry`), and debug adapter (`u-dap`)
cargo build --workspace

# Run all unit tests + native E2E tests (compiled with -Werror and -DU_CHECK_LEAKS)
cargo test --workspace

# Enforce zero warnings across all workspace crates
RUSTFLAGS="-D warnings" cargo check --workspace --all-targets
```

### CLI Usage

```bash
# Run a program directly (with optional runtime leak assertions)
cargo run -p u --bin ul -- run --check-leaks examples/calculator_cli.ul

# Compile to a native executable (with optional --release / --debug)
cargo run -p u --bin ul -- build --release examples/hello.ul -o hello

# Run built-in unit tests (`fn test_*()` / `#[test]`) across a file or directory with leak checking
cargo run -p u --bin ul -- test my_module.ul

# Static check only (lex, parse, monomorphize, type, ownership, concurrency)
cargo run -p u --bin ul -- check examples/traits_example.ul

# Format or lint a file
cargo run -p u --bin ul -- fmt examples/hello.ul
cargo run -p u --bin ul -- lint examples/hello.ul
```

---

## Project Structure

```text
u-lang/
├── Cargo.toml           # Unified Rust workspace (compiler, lsp, registry, dap)
├── compiler/            # `u_compiler` library + `ul` CLI + native/GUI/WASM E2E tests
│   ├── src/             # lexer, ast, parser, module_loader, monomorphize,
│   │                    # type_checker, ownership_checker, concurrency_checker,
│   │                    # optimizer, codegen/{c,gui,llvm,wasm}.rs, formatter, linter, package_manager
│   └── tests/e2e.rs     # Native execution, leak-check, GUI PPM & WASM test suite
├── stdlib/              # Real U standard library (22 modules: aead, bytes, collections,
│                        # core, crypto, ed25519, env, fs, http, io, json, kv, log, math,
│                        # net, option, process, regex, result, str, sync, time)
├── lsp/                 # `u-lsp` Language Server built directly on `u_compiler`
├── dap/                 # `u-dap` Debug Adapter Protocol server (DWARF + GDB/MI + LLDB-MI)
├── registry/            # `u-registry` hardened HTTP package registry
├── runtime/             # C99 runtimes (gui/, actor_runtime, mobile_entry, stdlib_runtime)
├── mobile/              # Android (AGP 8/Gradle/CMake/JNI) & iOS (SwiftPM/XCFramework) templates
├── editors/vscode/      # VS Code extension (`u-language`)
├── examples/            # Example U programs (CLI, FFI, traits, actors, wasm-browser)
└── docs/                # Specs (ABI_STABILITY, CHEATSHEET, ERROR_CODES, ul.toml.schema.json) & archive
```

---

## Roadmap (Future Enhancements)

- Real hardware / SDK validation for mobile (Android/iOS), ARM Linux, and RISC-V targets
- Hosted public package registry service & publishing portal (`packages.u-lang.dev`), package signatures, and binary code-signing
- Linux `WebKitGTK` testing, native OS TLS/SQLite bindings, native Android/iOS UI widgets, optional `[T; N]`/`&[T]`, and full LLVM IR parity

See [ROADMAP.md](ROADMAP.md), [docs/proposals/ROBUSTNESS_AND_ECOSYSTEM_ROADMAP.md](docs/proposals/ROBUSTNESS_AND_ECOSYSTEM_ROADMAP.md), [docs/ANDROID_PLUGIN_QUICKSTART.md](docs/ANDROID_PLUGIN_QUICKSTART.md), [docs/ABI_STABILITY.md](docs/ABI_STABILITY.md), and [docs/STUDIO_AND_MULTIPLATFORM_ROADMAP.md](docs/STUDIO_AND_MULTIPLATFORM_ROADMAP.md) for full details.

## License

MIT License — see [LICENSE.txt](LICENSE.txt).
