# U-Lang Version & Real Status

**Current Version:** `0.2.0-alpha` (unified Cargo workspace: `u` / `u_compiler`, `u-lsp`, `u-registry`, `u-dap`)

## Implemented & Verified (All Core & Ecosystem Milestones)

- **Workspace & Library (`u_compiler` + `ul` CLI):** Unified Cargo workspace with zero compiler warnings across all targets (`RUSTFLAGS="-D warnings"`).
- **Lexer & Parser (`lexer.rs`, `parser.rs`, `ast.rs`):** O(N) UTF-8 byte-safe lexer + spanned AST supporting `import` modules, generic functions/structs/enums/impls (`<T, U>`), `enum` + `match` + `::`, traits, `impl Trait for Type`, inherent `impl`, actors, `extern "C"`, `unsafe`, `&T`/`&mut T`/`*`, `Vec<T>`, `HashMap<K, V>`, `Box<T>`, `v[i]` indexing, `else if`, `for i in a..b`, chained method calls, and field mutation.
- **Generics, Inference & Trait Bounds (`monomorphize.rs`):** Worklist-based monomorphization with call-site type-argument unification (`identity(42)`, `option_unwrap_or(opt, fallback)`) and trait bound enforcement (`<T: Trait1 + Trait2>`, built-in `Copy`/`Clone`, `E0221`/`E0222`).
- **Module System & Real Standard Library (`module_loader.rs`, `stdlib/`):** Transitive `import` loader with cycle detection, deduplication, and automatic `ul.toml` dependency resolution (`path`, git, cached registry, `[target.<triple>.dependencies]`); real compiling U stdlib modules (`std.math`, `std.str`, `std.collections`, `std.core`, `std.option`, `std.result`, `std.fs`, `std.io`, `std.env`, `std.time`).
- **2-Pass Type Checker (`type_checker.rs`):** Full global symbol validation, trait conformance, lexical block scoping, return-path checking, mutability, `unsafe` FFI enforcement, and collection method/index typing.
- **CFG Rust-Style Borrow Checker & Drop Elaboration (`ownership_checker.rs`):** `Copy` vs `Move`, `&T`/`&mut T` aliasing-XOR-mutability, call-argument conflict checks, dangling-reference prevention, branch-sensitive `if`/`else` joins (`MaybeMoved`), loop fixed-point checking, re-initialization, and LIFO drop plans for scope exits, overwrites, and `return`/`break`/`continue`.
- **ISO C99 Codegen (`codegen/c.rs`):** Compiles cleanly under `-std=c99 -Wall -Wextra -Werror` with automatic `drop`/`free` for `String`, `Box<T>`, `Vec<T>`, `HashMap<K, V>`, and structs with owned fields, verified leak-free at runtime via `-DU_CHECK_LEAKS`.
- **CLI (`ul`):** `ul build` (`--release`/`--debug` honoring `[profile.dev]`/`[profile.release]` in `ul.toml`), `ul run`, `ul test` (auto-discovers & executes `fn test_*()` with `-DU_CHECK_LEAKS`), `ul check`, `ul fmt` (operator/comment-safe), `ul lint`, `ul pkg`.
- **Language Server (`u-lsp`):** Built directly on `u_compiler` (single `initialize()` handshake, UTF-8 <-> UTF-16 safe offsets, real in-memory diagnostics, AST symbols, hover, go-to-definition, completion, safe formatting, unit tests).
- **Async/Await & Multi-Threaded Concurrency (`codegen/c.rs`, `runtime/actor_runtime.{h,c}`):** Full `async fn` / `await` / `Future<T>` support across lexer, parser, monomorphizer, type checker, CFG borrow checker (`E0401` on double-await, automatic join+drop for unawaited futures, 0 leaks under `-DU_CHECK_LEAKS`), and portable C99 OS-thread codegen (Win32 / POSIX `pthread`); upgraded `runtime/actor_runtime.c` with thread-safe MPSC mailboxes, slot recycling, multi-threaded worker pool (`u_runtime_init_threads`/`u_runtime_drain`/`u_runtime_shutdown`), and `u_future_t`/`u_async_spawn`.
- **SemVer Solver, Lockfile & Native TLS (`semver.rs`, `lockfile.rs`, `package_manager.rs`, `u-registry`):** Pure-Rust SemVer 2.0.0 parser + range solver (`^`, `~`, `>=`, `*`, backtracking, cycle/conflict detection), deterministic `ul.lock` with SHA-256 integrity checks, pure-Rust TLS HTTPS (`ureq` + `rustls`), path-traversal protection, git option-injection fix (`--`), CRLF blocking, Bearer token auth (constant-time compare), immutable versions (`409`), body caps (`413`), and timeouts.
- **Native GUI Runtime & UI Codegen (`runtime/gui/`, `codegen/gui.rs`):** Win32 HWND/GDI + dynamic Linux X11 (`dlopen("libX11.so.6")` with headless fallback) + software RGB24 framebuffer + P6 PPM headless renderer (`U_GUI_HEADLESS=1`), Container/Column/Row/`ScrollView` layout & clipping, `Text`/`Button`/interactive `TextField` (focus, keyboard input, caret), and callback wiring.
- **VS Code Extension & DAP (`editors/vscode/`, `dap/`):** `u-dap` stdio DAP server (`-g -O0` DWARF + GDB/MI) wired directly into VS Code (`contributes.debuggers`, `contributes.breakpoints`, `u.dap.path`, F5 auto-launch configuration provider), alongside `u-lsp` and TextMate grammar (`async`/`await`/`Future`).
- **Mobile Templates & WASM32 (`mobile/`, `codegen/wasm.rs`):** Zero-libc freestanding WASM32 backend verified in Node.js; complete Android AGP 8/Gradle/CMake/JNI and iOS SwiftPM/`XCFramework` templates backed by idempotent `runtime/mobile_entry.c`.
- **CI Gate & Examples:** Linux + Windows matrix enforcing `RUSTFLAGS="-D warnings"` and 89 automated tests across all 4 workspace crates (including live HTTP `u-registry` tests and static/runtime verification of all `examples/*.ul`).

## Remaining Future Work

- State-machine / work-stealing `async` executor optimization
- Native macOS Cocoa & Linux Wayland backends in `runtime/gui/`
- Public hosted registry deployment (`packages.u-lang.dev`)
