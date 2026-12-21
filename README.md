# U Programming Language (`u-lang`)

[![CI](https://github.com/webcien/u-lang/actions/workflows/test.yml/badge.svg)](https://github.com/webcien/u-lang/actions/workflows/test.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE.txt)
[![Version](https://img.shields.io/badge/version-0.2.0--alpha-orange.svg)](VERSION.md)

**U** is a lightweight, statically typed systems programming language that compiles to portable ISO C99, with a Rust-style CFG borrow/ownership checker and automatic deterministic `drop`/`free` memory management.

> **Status (`0.2.0-alpha`):** The core compiler (`u_compiler` + `ul`), standard library (`stdlib/` including portable TCP `std.net`, pure-U HTTP/1.1 `std.http`, and JSON serialization+parsing `std.json`), first-class functions & inline-env closures (`fn(A) -> B`, `|x: i32| x + k`), bitwise operators (`&`, `|`, `^`, `<<`, `>>`, `~`), `const` declarations, compound assignments (`+=`..`%=`), enum & literal `match`/`if` block expressions, `if let`, `?` propagation, cross-module `pub` enforcement (`E0325`), conditional compilation (`#[cfg(feature/target_os/not/all/any)]`, `ul.toml` `[features]`, optional deps, `[build-dependencies]`/`build.ul`), stackless continuation-passing `async`/`await` state machines + bounded cooperative thread pool + `Future<T>`, thread-safe FIFO actor mailboxes + upgraded `runtime/actor_runtime.c`, full-parity freestanding WASM32 backend, native GUI runtime (`runtime/gui/` with Win32, dynamic Linux Wayland + X11, dynamic macOS Cocoa, headless PPM, and reactive `stateSlot`/`syncSlot`), SemVer + `ul.lock` + TLS HTTPS package manager, language server (`u-lsp`), multi-debugger DAP server (`u-dap`: GDB/MI + LLDB-MI + `evaluate`), VS Code extension (with F5 debugging), hardened registry (`u-registry`), cross-OS CI + release automation, modernized `docs/`, and Android/iOS mobile templates are implemented, warning-free (`RUSTFLAGS="-D warnings"`), and verified by 126 automated tests (including native C99 `-Werror -DU_CHECK_LEAKS`, `#[cfg(...)]` + `[features]` + `build.ul`, stackless `async` state-machine high-fanout, concurrent FIFO actor mailbox race-free tests, C99 `actor_runtime.c` stress test, first-class closures, bitwise ops, literal `match`, multi-statement block expressions, `pub` enforcement, concurrent loopback HTTP/1.1 + JSON server/client, TCP networking, `?` propagation, `for x in vec`, `as` casts, `std.{fs,env,time,process,json,net,http}`, `ul test`, all `examples/*.ul`, cross-file `u-lsp` + stdlib completions + safe rename, live `u-registry` HTTP tests, headless GUI PPM rendering, and real WebAssembly execution in Node.js including closures, `?`, `match`, and `for-each`).

---

## Key Features (Implemented & Verified)

- **Rust-Style Ownership, Borrowing & Automatic `drop`/`free`:**
  - `Copy` primitives (`i32`, `i64`, `f64`, `bool`, `str`, `ptr`, `&T`) vs `Move` owned types (`String`, `Box<T>`, `Vec<T>`, `HashMap<K, V>`, structs, enums, `&mut T`).
  - Aliasing XOR mutability (`&T` shared borrows vs `&mut T` exclusive borrows), dangling-reference prevention, CFG branch joins (`MaybeMoved`), loop fixed-point checking, and LIFO automatic `drop`/`free` emission on scope exits, overwrites, and `return`/`break`/`continue`.
- **Generics with Monomorphization, Type Inference & Trait Bounds:** Generic functions (`fn render<T: Drawable>(x: &T)`), generic structs (`type Pair<A, B>`), generic enums (`enum Option<T>`, `enum Result<T, E>`), generic `impl<T: Bound>` blocks, call-site type-argument inference (`identity(42)`, `option_unwrap_or(opt, fallback)`), and trait bound checking (`<T: Area + Labelled>`, built-in `Copy`/`Clone`).
- **Algebraic Data Types (`enum`), Enum & Literal `match`, Block Expressions, and `?` Propagation:** Tagged unions with typed payloads, literal `match` over `i32`/`i64`/`bool`/`str`/`String`/`&String`, exhaustive pattern checking (`E0320`), arm type unification (`E0301`), multi-statement block expressions (`{ let a = ...; a }`) in `if`/`match`/closure arms, ISO C99 `pre_stmts` hoisting, borrowed (`match &opt`) and consuming (`match opt`) matches, automatic payload dropping, and ergonomic `?` error/option propagation (`let x = parse_int(&s)?;`) with LIFO early-exit drops (0 leaks).
- **First-Class Functions & Zero-Heap Inline-Env Closures:** `fn(A, B) -> R` function types, passing top-level functions as values (`apply(21, double)`), non-capturing and `Copy`-capturing closures (`|| 42`, `|x: i32| x + k`), returning & currying closures (`make_linear(3, 5)(10)`), `Vec<fn(...)>` & struct-field callbacks, `E0410` compile-time rejection of non-`Copy` captures, and zero heap leaks in both native C99 and freestanding WASM32.
- **Modern Ergonomics (`const`, bitwise ops, `+=`/`-=`, `if` expr, `if let`, `for item in vec`, `as`, `pub`):** Compile-time folded top-level `const` declarations (`const PORT: i32 = 8080;`), integer bitwise operators (`&`, `|`, `^`, `<<`, `>>`, `~` with nested generic `>>` disambiguation), compound assignments (`+=`, `-=`, `*=`, `/=`, `%=`), value-producing `if` expressions, `if let` pattern matching, `for x in &v` / `for x in &mut v` / `for x in v` collection loops, explicit numeric casts, and enforced cross-module `pub` visibility (`E0325`).
- **Structs, Traits & `impl`:** `type`/`struct`, `trait`, `impl Trait for Type` (with method signature conformance checking), inherent `impl Type`, `&self`/`&mut self`.
- **Owned Collections & Bounds-Checked Indexing:** `Vec<T>` (`v[i]`, `.push()`, `.pop()`, `.len()`, `.clear()`, `.clone()`) and `HashMap<K, V>` (`.insert()`, `.contains_key()`, `.get_or()`, `.remove()`, `.len()`, `.clone()`).
- **Module System, `ul.toml` Dependencies & Standard Library (`stdlib/`):**
  - `import "file.ul";`, `import std.{math, str, collections, core, option, result, fs, io, env, time, process, json, net, http};`, and automatic `import my_dep;` / `import my_dep.sub;` resolution from `ul.toml` `[dependencies]` (`path`, git, cached registry) and `[target.<triple>.dependencies]`.
  - Safe, owned, zero-leak system I/O, JSON & networking (`std.fs`, `std.env`, `std.io`, `std.time`, `std.process` with CLI `args()`, `std.json` builders + `json_get_string`/`json_get_int`/`json_get_bool` field parsers, portable Winsock2/POSIX `std.net` `TcpListener`/`TcpStream` with automatic `-lws2_32` linking on Windows, pure-U HTTP/1.1 `std.http` client/server helpers, and extended `std.str` search/trim/split/int parsing).
- **Concurrency (Stackless `async`/`await` State Machines, Thread-Safe FIFO Actor Mailboxes & Multi-Threaded Runtime):**
  - `async fn` / `await` compiling to **stackless continuation-passing C99 state machines** (`u_sm_poll_*` + `u_async_try_suspend` — zero OS-thread blocking on suspension!) backed by a lazy-initialized bounded cooperative OS thread-pool executor (`U_ASYNC_POOL_WORKERS = 4`, Win32 `CRITICAL_SECTION`/`CONDITION_VARIABLE` & POSIX `pthread`), with `Vec<Future<T>>` support, compile-time move-only ownership enforcement (`E0401` on double-await), and automatic await+drop for unawaited futures (0 leaks under `-DU_CHECK_LEAKS`).
  - Thread-safe FIFO actor mailboxes directly in `codegen/c.rs` (fire-and-forget `void` sends + strict FIFO request-reply value calls serialized on the shared worker pool with automatic shutdown drain & state drops -> 0 races, 0 leaks) plus standalone C99 actor runtime (`runtime/actor_runtime.{h,c}`) with MPSC mailboxes, `u_actor_call_sync`, worker-pooled `u_async_spawn`, and `u_runtime_get_stats`, alongside `extern "C"` blocks gated behind `unsafe { ... }`.
- **Freestanding WebAssembly (`--target wasm32-freestanding`):** Zero-libc C99 WASM backend (`compiler/src/codegen/wasm.rs`) with full `pre_stmts` hoisting parity (first-class closures, `?`, enum & literal `match`, `if`/block expressions, `for x in vec`, freestanding `str_*` helpers), built-in linear heap allocator, `env.u_host_log` import, `u_main` export, and browser JS glue (`examples/wasm-browser/`).
- **Native GUI Runtime & UI DSL (`runtime/gui/`, `codegen/gui.rs`):** Portable C99 GUI runtime with Win32 HWND/GDI desktop windows, dynamic Linux **Wayland** (`dlopen("libwayland-client.so.0")` + `xdg-shell` + double-buffered POSIX SHM `XRGB8888`) and **X11** (`dlopen("libX11.so.6")`), and dynamic macOS Cocoa (`dlopen` AppKit/CoreGraphics) backends with automatic `Wayland -> X11 -> Headless` fallback, reactive state slots (`stateSlot` on `Text` -> `u_gui_draw_dynamic_text`, `syncSlot` on `TextField` -> `u_gui_sync_textfield_to_state`), interactive `TextField` keyboard input/focus/caret, `ScrollView` clipping + mouse-wheel scrolling, `Button` click callbacks, and software RGB24 framebuffer + P6 PPM headless renderer (`U_GUI_HEADLESS=1`).
- **Mobile Templates (`mobile/`):** Complete Android AGP 8 / Gradle / CMake / JNI (background thread) and iOS SwiftPM / `XCFramework` build templates backed by idempotent `runtime/mobile_entry.c`.
- **Package Ecosystem (`ul pkg`, `semver.rs`, `lockfile.rs`, `u-registry`):**
  - Full `ul.toml` support (`[features]` transitive resolution + optional dependency gating + `#[cfg(feature/target_os/not/all/any)]`, `[build-dependencies]` + `build.ul` pre-build script execution, `[profile.dev]`/`[profile.release]`, `[target.<triple>.dependencies]`, `path`/git/registry deps), SemVer 2.0.0 parser, version range solver (`^`, `~`, `>=`, `<=`, `*`, compound ranges) with backtracking & cycle/conflict detection, deterministic `ul.lock` lockfile with SHA-256 verification, and pure-Rust TLS HTTPS client (`ureq` + `rustls`).
  - Hardened package registry (`u-registry`) with `/health`, `/api/v1/packages`, `/api/v1/search?q=...`, SemVer `latest` ordering, Bearer token auth, immutable versions (`409`), path-traversal protection, and FIPS 180-4 SHA-256 verification.
- **Tooling & Documentation (`docs/README.md`):**
  - `ul` CLI: `ul build` (`--release`/`--debug` honoring `ul.toml` profiles, `--features`/`--no-default-features`, `--locked` strict `ul.lock` verification, `build.ul` pre-build hooks, native GUI auto-linking, `-pthread`/`-lws2_32` auto-linking, `--target wasm32-freestanding`), `ul run`, `ul test` (auto-discovers & runs `fn test_*()` with `-DU_CHECK_LEAKS`), `ul check`, `ul fmt`, `ul lint`, `ul pkg` (`init`, `install`, `add`, `search`, `publish`, `update`).
  - `u-lsp`: Multi-file import-aware Language Server built directly on `u_compiler` (in-memory diagnostics, UTF-16 safe positions, AST symbols, cross-file go-to-definition & hover, 14-module `import std.*` completions, expanded built-in hover docs, safe lexer-backed `rename`/`prepareRename`, formatting).
  - `u-dap`: Multi-debugger Debug Adapter Protocol server over stdio (`Content-Length` framing, `-g -O0` DWARF builds, source breakpoint verification, GDB/MI2 + LLDB-MI auto-selection via `"debugger": "auto"|"gdb"|"lldb"|"direct"`, DAP `"evaluate"` hover/watch expression evaluation, and direct launch fallback).
  - `editors/vscode/`: VS Code extension with updated TextMate grammar (`#[cfg(...)]`, closures, bitwise ops, compound assigns), `0.2.0-alpha` snippets, `ul` commands (`build`/`run`/`check`/`test`/`lint`/`fmt`), `u-lsp` integration, and built-in `u-dap` F5 debugger registration.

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

## Building & Running

### Prerequisites
- Rust toolchain (`cargo`, `rustc` stable)
- A C99 compiler on `PATH`: `gcc`, `clang`, `cc`, or `zig` (`zig cc`). You can also override with `UL_CC=/path/to/cc`.

### Build Workspace & Run Tests

```bash
# Build compiler (`ul`), language server (`u-lsp`), and registry (`u-registry`)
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

# Run built-in unit tests (`fn test_*()`) with automatic heap-leak checking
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
│   │                    # optimizer, codegen/{c,gui,wasm}.rs, formatter, linter, package_manager
│   └── tests/e2e.rs     # Native execution, leak-check, GUI PPM & WASM test suite
├── stdlib/              # Real U standard library (math, str, collections, core, option, result)
├── lsp/                 # `u-lsp` Language Server built directly on `u_compiler`
├── dap/                 # `u-dap` Debug Adapter Protocol server (DWARF + GDB/MI)
├── registry/            # `u-registry` hardened HTTP package registry
├── runtime/             # C99 runtimes (gui/, actor_runtime, mobile_entry, stdlib_runtime)
├── mobile/              # Android (AGP 8/Gradle/CMake/JNI) & iOS (SwiftPM/XCFramework) templates
├── editors/vscode/      # VS Code extension (`u-language`)
├── examples/            # Example U programs (CLI, FFI, traits, actors, wasm-browser)
└── docs/                # Specifications and archived historical notes
```

---

## Roadmap (Future Enhancements)

- Work-stealing `async` task executor (single-thread / thread-pool state-machine lowering in addition to OS-thread futures)
- Native macOS Cocoa / Linux Wayland windowing backends in `runtime/gui/`
- Hosted public package registry service & publishing portal (`packages.u-lang.dev`)

## License

MIT License — see [LICENSE.txt](LICENSE.txt).
