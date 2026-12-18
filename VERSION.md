# U-Lang Version & Real Status

**Current Version:** `0.2.0-alpha` (unified Cargo workspace: `u` / `u_compiler`, `u-lsp`, `u-registry`, `u-dap`)

## Implemented & Verified (All Core & Ecosystem Milestones)

- **Workspace & Library (`u_compiler` + `ul` CLI):** Unified Cargo workspace with zero compiler warnings across all targets (`RUSTFLAGS="-D warnings"`).
- **Lexer & Parser (`lexer.rs`, `parser.rs`, `ast.rs`):** O(N) UTF-8 byte-safe lexer + spanned AST supporting `import` modules, generic functions/structs/enums/impls (`<T, U>`), `enum` + `match` + `::`, traits, `impl Trait for Type`, inherent `impl`, actors, `extern "C"`, `unsafe`, `&T`/`&mut T`/`*`, `Vec<T>`, `HashMap<K, V>`, `Box<T>`, `v[i]` indexing, `else if`, `for i in a..b`, chained method calls, and field mutation.
- **Generics, Inference & Trait Bounds (`monomorphize.rs`):** Worklist-based monomorphization with call-site type-argument unification (`identity(42)`, `option_unwrap_or(opt, fallback)`) and trait bound enforcement (`<T: Trait1 + Trait2>`, built-in `Copy`/`Clone`, `E0221`/`E0222`).
- **Module System & Real Standard Library (`module_loader.rs`, `stdlib/`):** Transitive `import` loader with cycle detection and deduplication; real compiling U stdlib modules (`std.math`, `std.str`, `std.collections`, `std.core`, `std.option`, `std.result`).
- **2-Pass Type Checker (`type_checker.rs`):** Full global symbol validation, trait conformance, lexical block scoping, return-path checking, mutability, `unsafe` FFI enforcement, and collection method/index typing.
- **CFG Rust-Style Borrow Checker & Drop Elaboration (`ownership_checker.rs`):** `Copy` vs `Move`, `&T`/`&mut T` aliasing-XOR-mutability, call-argument conflict checks, dangling-reference prevention, branch-sensitive `if`/`else` joins (`MaybeMoved`), loop fixed-point checking, re-initialization, and LIFO drop plans for scope exits, overwrites, and `return`/`break`/`continue`.
- **ISO C99 Codegen (`codegen/c.rs`):** Compiles cleanly under `-std=c99 -Wall -Wextra -Werror` with automatic `drop`/`free` for `String`, `Box<T>`, `Vec<T>`, `HashMap<K, V>`, and structs with owned fields, verified leak-free at runtime via `-DU_CHECK_LEAKS`.
- **CLI (`ul`):** `ul build` (with `ul.toml` auto-discovery), `ul run`, `ul check`, `ul fmt` (operator/comment-safe), `ul lint`, `ul pkg`.
- **Language Server (`u-lsp`):** Built directly on `u_compiler` (single `initialize()` handshake, UTF-8 <-> UTF-16 safe offsets, real in-memory diagnostics, AST symbols, hover, go-to-definition, completion, safe formatting, unit tests).
- **VS Code Extension (`editors/vscode/`):** Clean packaging (`.vscodeignore` includes runtime dependencies), PowerShell-safe `ul run`, save-before-run, fixed TextMate hex/binary number grammar, synced to `0.2.0`.
- **Hardened Package Manager & Registry (`package_manager.rs`, `u-registry`):** Path-traversal protection (`safe_join_relative`), git option-injection fix (`--`), CRLF/HTTP smuggling blocks, FIPS 180-4 SHA-256 checksums, Bearer token auth (constant-time compare), immutable versions (`409`), body size caps (`413`), and socket timeouts.
- **Freestanding WASM32 Backend (`codegen/wasm.rs`, `examples/wasm-browser/`):** Zero-libc C99 WASM codegen with linear heap allocator, `env.u_host_log`, `u_main` export, and working JS glue (`--target wasm32-freestanding`), verified via `zig cc` + Node.js `WebAssembly.instantiate`.
- **Native GUI Runtime & UI Codegen (`runtime/gui/`, `codegen/gui.rs`):** Real Win32 HWND/GDI windowing + software RGB24 framebuffer + P6 PPM headless renderer (`U_GUI_HEADLESS=1`), Container/Column/Row layout, Text/Button/TextField rendering, and callback wiring.
- **Debug Adapter Protocol (`dap/` -> `u-dap`):** Real stdio DAP server with `Content-Length` framing, `-g -O0` DWARF builds, source breakpoint verification, GDB/MI integration + direct launch fallback, and 9 unit tests.
- **Mobile Templates (`mobile/`, `runtime/mobile_entry.c`):** Complete Android AGP 8/Gradle/CMake/JNI (off-UI-thread) and iOS SwiftPM/`XCFramework` templates with fixed `TARGET_OS_IPHONE` guard and re-entry idempotency.
- **Runtime & CI:** Fixed `runtime/actor_runtime.c` scheduler busy-loop and double-pop; Linux + Windows CI matrix running `-D warnings` and 68 automated tests across all 4 workspace crates.

## Remaining Future Work

- Multi-threaded actor scheduler & `async`/`await`
- SemVer range solver & lockfile (`ul.lock`) + native TLS in `ul pkg`
- Linux X11/Wayland interactive window backend for `runtime/gui/`
