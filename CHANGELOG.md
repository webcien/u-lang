# Changelog

All notable changes to the U programming language will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- **Compact Primitive Types:** Added `i8`, `i16`, `u8`, `u16`, `u32`, `usize`, and `f32` (all `Copy`) with ISO C99 lowering (`int8_t`, `int16_t`, `uint8_t`, `uint16_t`, `uint32_t`, `size_t`, `float`), LLVM IR lowering (`i8`, `i16`, `i32`, `size_ty`, `float`), explicit `as` casts, `print`/`f"..."` formatting, `Vec<T>`, and `HashMap<K, V>` hashing/equality helpers.
- **Target-Aware `#[cfg(...)]`:** Extended conditional compilation predicates with `target_arch`, `target_pointer_width`, and `target_env` alongside `feature`, `target_os`, `not`, `all`, and `any`.
- **RISC-V & Embedded Targets (`RV-A`–`RV-D`):**
  - Added `riscv64-linux-musl` Tier-1 Linux packager support and strict CI compilation of `runtime/actor_runtime.c`, plus `qemu-riscv64` execution of `hello`, `arithmetic`, `tuples_demo`, and `functional_closures` under `-DU_CHECK_LEAKS`.
  - Added LLVM `TargetLayout` supporting 32-bit and 64-bit targets (`triple`, `datalayout`, `ptr_bits`, `size_ty()`).
  - Added `FreestandingConfig` (`FreestandingTarget::Wasm32` / `FreestandingTarget::BareMetal`) with `--heap-bytes`, `--closure-env-bytes` (`U_CLOSURE_ENV_BYTES`), weak bare-metal `u_host_log`, `ebreak` trap (`U_TRAP`), and optional `enable_float_fmt`.
  - Added `--profile embedded-no-alloc` (`compiler/src/embedded.rs`, diagnostic `E0701`) rejecting heap allocation, `async`, and actors on zero-heap/RV32E targets.
  - Added `examples/riscv32-baremetal/` (`crt0.S`, `link.ld`, `hello_rv32.ul`, `rv32e_no_alloc.ul`, `README.md`) and CI build checks for `riscv32-unknown-none-elf`.
- **WebAssembly WASI & CPU Microarchitecture Tuning:**
  - Added native `--target wasm32-wasi` support using hosted `codegen/c.rs` + `wasi-libc` (normalized to `wasm32-wasi-musl` for Zig) with `__wasi__` guards for `system()`, POSIX sockets, and a single-threaded cooperative async queue executor, verified under `wasmtime` in CI (`wasi-verify`).
  - Added `--cpu` / `--march` (e.g., `x86-64-v3`, `x86-64-v4`, `native`), validated against flag injection (`validate_cpu_flag`) and normalized to `-mcpu=` for Zig and `-march=` for GCC/Clang.
- **Multiplatform CLI & Ecosystem (Phases 0–3, 5, 6 MVP):**
  - Added `[app]` (`android`, `ios`, `web`, `windows`, `linux`, `harmonyos`) and `[ai]` (`provider`, `endpoint`, `model`, `api_key_env`) sections in `ul.toml` with `validate_manifest_secrets` rejecting plaintext API keys and keystore passwords.
  - Added `ul app doctor` (detecting local `zig`, `node`, `qemu-riscv64`, `riscv64-gcc`, `riscv32-elf-gcc`, Java, and Android SDK tools), `ul keystore {create, info}`, `ul package --target {android-apk, web, windows, linux}`, `ul deploy --target android`, and `ul dev --target web`.
  - Added `ul ai {explain, fix, gen, test}` (OpenAI-compatible APIs or local Ollama/LM Studio) with `sanitize_child_command` secret environment variable stripping and `ul check` validation prior to writing/applying output.
  - Added `ul studio` (Phase 6 MVP): local JSON-RPC backend bound strictly to `127.0.0.1` with per-session `X-UL-Studio-Token` authentication and an embedded offline Simple/Pro WebView UI with zero secrets exposed in JS.
  - Added `apps/percentage-calc-android/` (`calc_core.ul`, `AndroidManifest.xml`, `MainActivity.java`, `assets/index.html`, `build_apk.ps1`).
- **LLVM IR & Emulation CI:** Completed LLVM IR lowering for examples verified with Clang/`llc` in CI, and added `qemu-riscv64` and iOS Simulator SDK CI verification jobs.
- **Registry Deployment Kit, Studio v3 & C99 Warning Hygiene:**
  - Added turnkey self-hosted `u-registry` deployment configs in `registry/` (`Dockerfile`, `.dockerignore`, `docker-compose.yml`, `fly.toml`, `README.md`) with `rust:slim-bookworm` (`Cargo.lock` v4), persistent `/data` volume, non-root `uregistry` user, `/health` check, and zero committed secrets.
  - Upgraded `ul studio` (v3): live `stdlib/*.ul` `///` docs for completion/hover (with graceful fallback), `diagnostics.explain`, `diagnostics.fix` (dry-run & apply), and `project.new` scaffolding wired to pure-DOM offline UI controls (`Auto-Fix`, `Explain`, `+ Project`).
  - Eliminated Clang/Zig `-Werror,-Wparentheses-equality` and `-Werror,-Wunused-but-set-global` warnings in `compiler/src/codegen/c.rs` (hardened `strip_outer_parens` across `if`/`while`/`match`, marked `u__argc`/`u__argv` with `U_MAYBE_UNUSED`); 36/36 compilable examples pass `zig cc`, `gcc`, and `clang -D_CRT_SECURE_NO_WARNINGS` under `-std=c99 -Wall -Wextra -Werror`.
- **Actor Timeout Builtins & Automation CI:**
  - Added `actor_send_timeout(actor, timeout_ms) -> bool` and `actor_call_timeout(actor, timeout_ms) -> bool` backed by portable C99 condvar timed waits (`SleepConditionVariableCS` on Win32, `pthread_cond_timedwait` on POSIX, cooperative WASM stubs), mailbox capacity backpressure (`U_ACTOR_MBOX_CAPACITY`), safe abandoned-reply cleanup, and `-Wall -Wextra -Werror -DU_CHECK_LEAKS` E2E verification (`e2e_actor_timeout_builtins_zero_leaks`, `e2e_c99_actor_runtime_timeout_api`).
  - Added the `ai-tooling-verify` CI job in `.github/workflows/test.yml` checking `docs/ul.toml.schema.json`, relative doc links, `ul explain`, `ul doc stdlib --format json`, `ul mcp`, all 5 `ul new` templates, `ul fix`, and `ul clean`.
- **CLI Scaffolding, Quickfixes & MCP Server (`4d7a089`):**
  - Added `ul new <name> --template cli|lib|web-app|gui|embedded [--dir <path>] [--json]` generating valid `ul.toml`, starter `.ul` source, tests (for `cli`/`lib`), `.gitignore`, and `README.md`.
  - Added deterministic, non-overlapping `SuggestedEdit` quickfixes, `ul fix <file> [--dry-run] [--json]`, and `u-lsp` `textDocument/codeAction` integration (currently `W0102`, `E0409`, `E0310`).
  - Added built-in stdio JSON-RPC 2.0 MCP server (`ul mcp`, `protocolVersion: "2024-11-05"`) exposing 8 tools (`check`, `build`, `test`, `fmt`, `lint`, `explain_error`, `stdlib_lookup`, `doc`) and 4 embedded resources (`ulang://cheatsheet`, `ulang://error-codes`, `ulang://llms`, `ulang://ul-toml-schema`).
- **JSON Diagnostics, Offline Error Reference & Stdlib Docs (`7bd39df`):**
  - Added `--json` / `--message-format=json` output on `ul check`, `build`, `lint`, `test`, `fmt`, `clean`, and `explain`.
  - Added `ul explain <CODE>` backed by 87 cataloged `E0xxx`/`W0xxx` codes in `compiler/src/error_codes.rs` (zero uncoded frontend sites), plus `ul fmt --check` and `ul clean`.
  - Added `ul doc <path> --format json` and `///` doc comments across `14/14` stdlib modules (`150/150` indexed items).
  - Added machine-readable references: `AGENTS.md`, `llms.txt`, `docs/CHEATSHEET.md`, `docs/ERROR_CODES.md`, and `docs/ul.toml.schema.json`.
- **GUI Callback Builtins & Windows Calculators (`bd192e0`):**
  - Added the optional one-shot zero-arg void `fn ui_init()` render hook and GUI builtins (`ui_get_state`, `ui_set_state`, `ui_get_textfield`, `ui_set_textfield`, `ui_set_textfield_readonly`, `ui_on_change`) backed by `u_gui_active_*` runtime helpers.
  - Added `apps/percentage-calc-windows/` (`calc_native.ul`, `app.ico`) and `apps/percentage-calc-windows-webview2/`.

### Changed
- **Build Cache & C99 Warning Hygiene:** Keyed `BuildCacheInput.cpu` into incremental build cache hashes (`compiler/src/build_cache.rs`) so `--cpu`/`--march` changes invalidate cached builds, and added `U_MAYBE_UNUSED` (`__attribute__((unused))`) annotations in generated C99 (`compiler/src/codegen/c.rs`) for clean `-Wall -Wextra -Werror` compilation across host, `wasm32-wasi`, and cross-targets.

### Fixed
- **Win32 GUI & Codegen (`bd192e0`):** Added Win32 double-buffered painting, UTF-8 text handling, `readonly` `TextField`, and `onChange` callback dispatch in `runtime/gui/u_gui_native.c`; made `String` cloning binary-safe in `codegen/c.rs` and `codegen/wasm.rs`; and added missing compact-type `HashMap` hash/equality helpers.

## [1.0.0-rc.1] - 2026-12-21

### Release Candidate 1 (commits `59e551f`..`049907c` + P0 release prep)

Synchronized workspace version to `1.0.0-rc.1` across `Cargo.toml`, `editors/vscode/package.json`, `.github/workflows/release.yml`, and project documentation, and formalized the v1.0 ABI stability specification in `docs/ABI_STABILITY.md`.

### Added
- **Language, Types & Macros:** Native tuples (`.0`/`.1`, 1-tuples `(x,)`, flat & nested destructuring, function parameter & `match`/`if let` patterns, zero-leak `_` discard), direct tuple formatting in f-strings (`f"{t}"`), scientific notation float literals (`1.0e-15`), declarative `macro_rules!` (`expr`/`ident`/`lit`/`ty`/`tt` fragments, `$(...),*`/`+` repetitions, hygiene), default trait method implementations, associated types (`type Item;`, `Self::Item`), and trait objects (`&dyn Trait` / `&mut dyn Trait` fat pointers & `u_vtbl_*` vtables).
- **Ownership, Lifetimes & Diagnostics:** Partial field moves (`let s = t.0;`, `let name = u.name;`) with per-field drop guards, interprocedural lifetime checks (`fn_ref_param_returns`, `E0407` across calls), and richer ownership error hints.
- **Standard Library (`stdlib/`, 14 modules):** Generic `Vec`/tuple combinators (`vec_map`, `vec_filter`, `vec_fold`, `vec_any`, `vec_all`, `vec_count`, `vec_find_first`, `vec_zip`, `vec_enumerate`, `vec_flat_map`, `vec_sort_by`), `HashMap` combinators including `keys()`/`entries()`, `std.math` `f64` functions (`trig`, `sqrt`, `exp`, `ln`, `pow`), and `std.str` UTF-8 helpers (`str_utf8_len`, `str_byte_at`).
- **Compiler Performance & Backends:** Incremental build cache (`target/u-cache/`, `--no-cache`), parallel C TU compilation (`std::thread::scope`), experimental textual LLVM IR emitter (`--emit-llvm`, `.ll`) with `llvm-ir-verify` CI job (`continue-on-error: true`; 25 `; unsupported:` lowering sites remaining), and a WASM32 coalescing free-list allocator with `__builtin_wasm_memory_grow`.
- **Actor Runtime & Cross-Target CI:** C runtime actor cancellation and timeout APIs (`u_actor_cancel`, `u_actor_is_cancelled`, `u_actor_send_timeout_ms`, `u_actor_call_timeout_ms`), U-Lang actor cancellation builtins (`actor_cancel`, `actor_is_cancelled`), WASM32 > 1 MiB allocator stress test, plus cross-target CI workflow covering `wasm32-freestanding`, `aarch64-linux-musl`, `riscv64-linux-musl`, and `aarch64-linux-android`.
- **Tooling, Specs & Verification:** `ul doc` (Markdown/HTML), `ul repl`, `ul profile`, `u-lsp` tuple `.0`/`.1` completions, `u-dap` tuple/enum pretty formatting, VS Code `.vsix` packaging script (`npm run package` via `npx --yes @vscode/vsce package --no-dependencies`), deterministic lexer/parser fuzzing, cross-feature regression suite, and formal ABI spec (`docs/ABI_STABILITY.md`).

### Changed
- **Documentation & Repository Hygiene (P2):** Documented `wasm32-freestanding` vs Native C99 parity and limitations in `docs/MOBILE_AND_WASM_GUIDE.md` (no `async`/`await` thread pool or actors; coalescing 8-byte-aligned free-list allocator with 1 MiB initial pool + `__builtin_wasm_memory_grow`; `env.u_host_log(ptr, len)` import; `u_main`/`u_alloc`/`u_dealloc`/`u_heap_reset` exports), added the `v1.0.0-rc.1` -> `v1.0.0` real hardware/SDK validation checklist (Android NDK `arm64-v8a`, iOS `arm64` simulator & device, `aarch64-linux-musl`, `riscv64-linux-musl`), removed stale sub-crate lockfiles, and cleaned up legacy example names.
- **Release History Hygiene:** Archived the pre-reset `2025-12-17 [1.0.0]` prototype entry below `[0.2.0-alpha]` to preserve chronological SemVer history.

## [0.2.0-alpha] - 2026-12-18

### Ground-Up Core Compiler, Memory Safety, Tooling & Security Overhaul

Reset workspace versioning to an honest `0.2.0-alpha` across `u` (`u_compiler` + `ul`), `u-lsp`, `u-registry`, and `editors/vscode` after a full quality and security audit.

### Added
- **Cargo Workspace & Library (`u_compiler`):** Exposed the compiler pipeline as a shared library crate consumed by `ul`, `u-lsp`, `u-registry`, and integration tests.
- **Module System & Real Standard Library (`stdlib/`):** Implemented `import "path.ul";` and `import std.<mod>;` with cycle detection and deduplication, plus real compiling stdlib modules (`std.math`, `std.str`, `std.collections`, `std.core`, `std.option`, `std.result`).
- **User-Defined Generics, Call-Site Inference & Trait Bounds (`monomorphize.rs`):** Full worklist monomorphization for generic functions, structs, enums, and impl blocks, with recursive call-site type unification (`identity(42)`, `option_unwrap_or(opt, default)`), trait bound enforcement (`<T: Trait1 + Trait2>`, `Copy`/`Clone`, `E0221`/`E0222`), topological C99 type ordering, and C99 keyword escaping (`c_ident`).
- **Algebraic Data Types (`enum`) & Exhaustive `match`:** Tagged unions with payloads, exhaustiveness checking (`E0320`), borrowed & consuming matches, and automatic C99 `drop`/`free` for enum payloads.
- **Rust-Style CFG Ownership, Borrow & Drop Checker:** Enforces `Copy` vs `Move`, `&T`/`&mut T` aliasing-XOR-mutability, call-argument borrow conflicts, dangling-reference prevention, branch-sensitive `if`/`else` joins (`MaybeMoved`), loop fixed-point checking, re-initialization, and LIFO drop elaboration for scope exits, overwrites, and `return`/`break`/`continue`.
- **Owned Heap Types & Generic Collections:** `String`, `Box<T>`, `Vec<T>`, `HashMap<K, V>`, bounds-checked indexing `v[i]`, deep `.clone()`, and automatic recursive C99 `drop`/`free` emission verified leak-free via `-DU_CHECK_LEAKS`.
- **Native End-to-End Test Suite (`compiler/tests/e2e.rs`):** Compiles `.ul` programs to ISO C99, builds native executables with `-std=c99 -Wall -Wextra -Werror -DU_CHECK_LEAKS`, runs them, and asserts stdout, exit codes, and zero memory leaks.
- **CLI `ul run`, WASM32 & Native GUI Auto-Linking:** Added `ul run`, isolated temporary-directory builds, `ul.toml` auto-discovery, `--target wasm32-freestanding` (`codegen/wasm.rs` + `examples/wasm-browser/`), and native GUI runtime (`runtime/gui/{u_gui.h, u_gui_native.c}` + `codegen/gui.rs`).
- **Debug Adapter Protocol (`dap/` -> `u-dap`) & VS Code F5 Debugging:** Added real stdio DAP server with `Content-Length` framing, `-g -O0` DWARF compilation, breakpoint verification, GDB/MI support, and registered `u-dap` directly in `editors/vscode` (`contributes.debuggers`, `u.dap.path`, F5 `DebugConfigurationProvider`).
- **`async`/`await` + `Future<T>` & Multi-Threaded Actor Runtime:** Implemented `async fn`, `await`, and move-only `Future<T>` across the full compiler pipeline (with compile-time `E0401`/`E0322` safety and zero-leak OS-thread C99 codegen), and upgraded `runtime/actor_runtime.{h,c}` with thread-safe MPSC mailboxes, slot recycling, a portable Win32/POSIX multi-threaded worker pool, and `u_future_t`/`u_async_spawn`.
- **Interactive GUI (`TextField`, `ScrollView`, Linux X11):** Added interactive `TextField` focus/typing/caret, `ScrollView` clipping & mouse-wheel scrolling in `runtime/gui/` and `codegen/gui.rs`, plus a dynamic Linux X11 backend (`dlopen("libX11.so.6")`) with graceful headless fallback.
- **SemVer Solver, `ul.lock` Lockfile & Native TLS HTTPS:** Added pure-Rust SemVer 2.0.0 parser + backtracking `DependencySolver` (`semver.rs`), deterministic `ul.lock` lockfile with SHA-256 verification (`lockfile.rs`), and native pure-Rust TLS HTTPS (`ureq` + `rustls`) in `package_manager.rs`.
- **Conditional Compilation (`#[cfg(...)]`), `[features]`, & `[build-dependencies]` / `build.ul`:** Added `#[cfg(feature/target_os/not/all/any)]` attribute parsing and filtering across `lexer.rs`, `ast.rs`, `parser.rs`, `module_loader.rs`, and `lib.rs`; transitive `[features]` resolution with optional dependency gating and cycle/unknown-feature checks in `package_manager.rs`; `[build-dependencies]` and `build.ul` pre-build script execution (`UL_PACKAGE_NAME`, `UL_PACKAGE_VERSION`, `UL_MANIFEST_DIR`) plus `--features` / `--no-default-features` CLI flags in `main.rs`; updated `docs/UL_TOML_SPEC.md`.
- **Documentation Modernization & Developer Tooling Polish (`docs/`, `editors/vscode/`, `lsp/`):** Archived legacy v0.9/Skia docs into `docs/archive/`, rewrote `docs/WINDOWS_NATIVE_COMPILER.md`, and created `docs/README.md`, `docs/FFI_AND_GUI_GUIDE.md`, and `docs/MOBILE_AND_WASM_GUIDE.md`; added `#[cfg(...)]` highlighting, `0.2.0-alpha` snippets, and `u.testFile`/`u.lintFile` commands to `editors/vscode/` (`tsc` verified); added 14-module `import std.*` completions and expanded built-in hover docs to `u-lsp`.
- **Stackless Continuation-Passing Async State Machines & Thread-Safe FIFO Actor Mailboxes (`codegen/c.rs`, `runtime/actor_runtime.{h,c}`):** Lowered eligible multi-`await` `async fn`s into non-blocking stackless C99 state machines (`u_sm_poll_*` + `u_async_try_suspend`, zero OS-thread blocking on suspension); upgraded `actor` C99 codegen to thread-safe FIFO mailboxes (`u_actor_post` fire-and-forget + `u_actor_call` request-reply serialized on the shared worker pool with automatic drain & state drops -> 0 races, 0 leaks); upgraded `runtime/actor_runtime.{h,c}` with `u_actor_call_sync`, worker-pooled `u_async_spawn`, and `u_runtime_get_stats`, permanently covered by `e2e_c99_actor_runtime_library_stress_test`.
- **Dynamic Pure-C99 Linux Wayland GUI Backend (`runtime/gui/u_gui_native.c`):** Added zero-header dynamic `dlopen("libwayland-client.so.0")` Wayland support (`xdg-shell` stable v1, double-buffered POSIX SHM `XRGB8888`, pointer/scroll & keyboard input) with graceful `Wayland -> X11 -> Headless` fallback, verified under strict `-std=c99 -Wall -Wextra -Werror` on both Win32 and `x86_64-linux-gnu`.
- **First-Class Functions & Zero-Heap Inline-Env Closures (`codegen/{c,wasm}.rs`):** Added `fn(A, B) -> R` function types, top-level function values (`apply(21, double)`), non-capturing and `Copy`-capturing closures (`|| 42`, `|x: i32| x + k`, returned/curried closures, `Vec<fn(...)>`, struct-field callbacks, `E0410` on non-`Copy` capture) lowered to 64-byte inline-env value structs with zero heap leaks in both native C99 and freestanding WASM32.
- **Bitwise Operators, Literal `match`, Block Expressions & Cross-Module `pub` Enforcement:** Added integer bitwise operators (`&`, `|`, `^`, `<<`, `>>`, `~`) with `pending_gt` disambiguation for nested generics (`Vec<Box<Option<i32>>>`), literal `match` patterns (`i32`/`i64`/`bool`/`str`/`String`/`&String`), multi-statement block expressions (`ExprKind::Block`) in `if`/`match`/closure arms, and real cross-module `pub` visibility checking (`E0325`) across `stdlib/` and user modules.
- **Freestanding WASM32 Feature Parity & Tooling Sync (`codegen/wasm.rs`, `editors/vscode/`, `docs/SPEC.md`):** Ported `pre_stmts` hoisting (`?`, enum & literal `match`, `if`/block expressions, closures), `for x in vec`, and zero-libc `str_*` helpers to `wasm32-freestanding` (verified end-to-end in Node.js with `zig cc -Werror`); updated VS Code TextMate grammar (`u.tmLanguage.json`) and rewrote `docs/SPEC.md` for `0.2.0-alpha`.
- **Ergonomic Language Features (`const`, `+=`/`-=`, `if`/`match` expressions, `if let`, `?`, `for x in vec`, `as`, `pub`):** Added compile-time folded top-level `const` declarations (`Declaration::Const` + `u-lsp` symbols/hover/completion), compound assignments (`+=`, `-=`, `*=`, `/=`, `%=`), value-producing `if` (`ExprKind::If`) and `match` (`ExprKind::Match`) expressions with exhaustiveness (`E0320`), arm type unification (`E0301`), CFG ownership/drop safety, and ISO C99 `pre_stmts` hoisting, `if let` pattern matching, `?` error/option propagation with LIFO early-exit drops (0 leaks), `for x in &v`/`&mut v`/`v` iteration, explicit numeric `as` casts, and `pub` visibility modifiers.
- **Bounded Cooperative Thread-Pool Async Executor (`codegen/c.rs`):** Upgraded `async fn`/`await` C99 codegen from thread-per-task to a lazy-initialized bounded cooperative OS worker pool (`U_ASYNC_POOL_WORKERS = 4`) with help-while-waiting deadlock prevention for nested `await`s, thread-local `u__io_last_ok`, and fixed `Vec<Future<T>>` C99 forward declaration order (0 leaks under `-DU_CHECK_LEAKS`).
- **Pure-U HTTP/1.1 (`stdlib/http.ul`), JSON Field Parser (`stdlib/json.ul`), & TCP Networking (`stdlib/net.ul`):** Added `str_find`/`str_index_of`, pure-U `std.http` (`HttpRequest`, `HttpResponse`, `http_get`, `http_post`, `http_parse_request`, `http_parse_response`, `http_format_response`), pure-U `std.json` extraction (`json_get_string`, `json_get_int`, `json_get_bool`), portable Winsock2/POSIX `std.net`, and concurrent loopback showcases `examples/net_tcp_echo.ul` and `examples/http_json_server.ul`; aligned `docs/UL_TOML_SPEC.md` with the real `0.2.0-alpha` manifest and CLI implementation.
- **Multi-Debugger `u-dap` (GDB/MI2 + LLDB-MI + `evaluate`):** Added LLDB-MI support (`"debugger": "auto"|"gdb"|"lldb"|"direct"`, preferring `lldb-mi` on macOS and `gdb` on Linux/Windows) and DAP `"evaluate"` (`supportsEvaluateForHovers: true`) via `-data-evaluate-expression`.
- **Reactive GUI DSL Bindings, Formatter/Linter & Cross-OS CI/Release:** Wired UI DSL `Text { stateSlot: N }` -> `u_gui_draw_dynamic_text` and `TextField { syncSlot: N }` -> `u_gui_sync_textfield_to_state`; added bracket indentation to `ul fmt` and AST empty-block/enum/trait naming warnings (`W0006`/`W0007`) to `ul lint`; expanded `.github/workflows/test.yml` to Linux/Windows/macOS with strict C99 `-Werror` runtime checks and added automated multi-OS release packaging in `.github/workflows/release.yml`.
- **Process, Args, JSON & String Parsing Stdlib (`stdlib/{process,json,str}.ul`):** Added `std.process` (`args()`, `arg_count()`, `run_command()`, `exit_process()`), `std.json` builders, and `str_trim_ws`/`str_split_by`/`str_parse_int` (returning `Result<i64, String>`).
- **CLI Package Workflow (`ul pkg search`, `ul pkg add`, `ul build --locked`):** Added registry search with RFC 3986 percent-encoding, atomic `ul pkg add` updating `ul.toml` + `ul.lock`, and strict `--locked` SHA-256 + SemVer lockfile enforcement.
- **Multi-File Workspace `u-lsp` & Safe Rename:** Upgraded `u-lsp` with cross-file go-to-definition, hover, and completion across relative, `std.*`, and `ul.toml` imports, plus lexer-backed `textDocument/rename` & `prepareRename`.
- **Reactive GUI State & Dynamic macOS Cocoa Backend (`runtime/gui/`):** Added 32-slot reactive state (`u_gui_set_state_*`, `u_gui_draw_dynamic_text`, `u_gui_sync_textfield_to_state`) and dynamic pure-C99 macOS Cocoa backend (`dlopen` AppKit/CoreGraphics with graceful headless fallback).
- **System I/O Standard Library (`stdlib/{fs,io,env,time,str}.ul`):** Added safe, owned, zero-leak built-ins and stdlib modules (`std.fs` with `Result`, `std.env` with `Option`, `std.io`, `std.time`, plus `std.str` substring/prefix/suffix/slice/int formatting).
- **`ul test` Runner & Full `ul.toml` Profiles/Dependencies:** Added `ul test [file] [--filter ...]` discovering and executing `fn test_*()` with `-DU_CHECK_LEAKS`, `--release`/`--debug` honoring `[profile.dev]`/`[profile.release]`, `[target.<triple>.dependencies]`, and automatic `import my_dep;` resolution in `module_loader.rs`.
- **Production `u-registry` Endpoints & Live HTTP Tests:** Added `GET /health`, `GET /api/v1/packages`, `GET /api/v1/search?q=...`, SemVer-sorted `latest` versions, and live TCP end-to-end integration tests.
- **Modernized `examples/` Suite:** Audited and fixed all legacy `.ul` examples so every non-negative example passes `ul check`, and added `async_concurrent.ul`, `generics_adt.ul`, `collections_demo.ul`, and `gui_interactive.ul`.
- **Mobile Templates (`mobile/`):** Complete Android AGP 8/Gradle/CMake/JNI (off-UI-thread) and iOS SwiftPM/`XCFramework` templates with fixed `runtime/mobile_entry.c` (`TARGET_OS_IPHONE` + idempotent re-entry guard).

### Fixed
- **Lexer & Parser:** Replaced O(N²) UTF-8 char-vs-byte slicing with an O(N) byte-safe scanner with spans; fixed `trait`, `type`/`struct`, `impl Trait for Type`, booleans (`true`/`false`), `else if`, `self`/`&self`/`&mut self`, typed `let`/`var`, and chained method/field expressions.
- **Type Checker & Optimizer:** Replaced the hollow type checker with a real 2-pass static type checker; fixed the optimizer bug that deleted `if true`/`if false` branches and replaced unchecked `u32` arithmetic with checked signed folding.
- **C Codegen & Runtime:** Eliminated hardcoded `int` returns, broken actor method hijacking, and memory corruption; fixed `runtime/actor_runtime.c` scheduler infinite loop and double-pop bug; fixed `ul fmt` so it preserves operators (`->`, `==`, `!=`, `&&`, `||`) and comments.
- **LSP (`u-lsp`) & VS Code Extension:** Rewrote `u-lsp` on top of `u_compiler` (fixing the fatal double-`initialize()` bug, UTF-8/UTF-16 panics, and destructive line-deleting code action); fixed VS Code `.vscodeignore`, PowerShell quoting, save-before-run, and hex/binary TextMate grammar.
- **Security (`package_manager.rs`, `u-registry`):** Blocked client/server path traversal, fixed `git clone` option injection (`--`), blocked HTTP CRLF smuggling, added FIPS 180-4 SHA-256 verification, Bearer token auth with constant-time comparison, immutable published versions (`409`), body size caps (`413`), and socket timeouts.
- **Repository Hygiene & CI:** Removed 526 tracked `lsp/target/` build artifacts, compiled junk binaries, fake `PNG_PLACEHOLDER` files, dead stub modules, and duplicate broken `std/` and `registry-deploy/`; fixed `.github/workflows/test.yml` for Linux + Windows with `RUSTFLAGS="-D warnings"`.

## [1.0.0] - 2025-12-17 (Archived Pre-Reset Prototype)

> **Note:** This entry documents an earlier pre-reset prototype release prior to the `0.2.0-alpha` ground-up compiler reset and SemVer realignment. It is retained here strictly as a historical archive and does not supersede `[0.2.0-alpha]` or `[1.0.0-rc.1]`.

### 🎉 Initial Prototype Release (Pre-Reset Archive)

This is the first stable release of the U programming language, marking a significant milestone in the development of a modern, safe, and lightweight systems programming language with native GUI capabilities.

### Added

#### Core Language Features
- **Complete Compiler Pipeline:** Lexer, parser, type checker, and C code generator fully functional
- **Type System:** Strong static typing with type inference
- **Memory Safety:** Explicit `unsafe` blocks for low-level operations
- **Functions:** First-class functions with return types and parameters
- **Control Flow:** `if`, `while`, `for`, `match` statements
- **Variables:** Mutable (`var`) and immutable (`let`) bindings
- **Operators:** Arithmetic, logical, comparison, and bitwise operators
- **Comments:** Single-line (`//`) and multi-line (`/* */`) comments

#### FFI (Foreign Function Interface)
- **C Interoperability:** Full support for calling C functions via `extern "C"` blocks
- **Variadic Functions:** Support for C variadic functions (e.g., `printf`)
- **Pointer Types:** `ptr` type for raw pointer manipulation
- **Type Mapping:** Automatic mapping between U types and C types

#### GUI DSL (Domain-Specific Language)
- **Declarative UI Syntax:** Flutter/SwiftUI-inspired syntax for building user interfaces
- **Widget System:** Comprehensive set of built-in widgets
  - `Container`: Layout container with background color
  - `Text`: Text rendering with font size and color
  - `Button`: Interactive button with onClick events
  - `TextField`: Text input with placeholder
  - `Image`: Image display (placeholder in POC)
  - `Row`: Horizontal layout container
  - `Column`: Vertical layout container
  - `ScrollView`: Scrollable content (base implementation)
- **Event Handling:** `onClick`, `onHover`, `onChange` event properties
- **Theming:** Theme system with standardized colors and sizes (`stdlib/theme.ul`)
- **Code Generation:** Automatic translation of UI DSL to Skia rendering calls

#### Runtime Systems
- **Skia Integration:** Graphics rendering via Skia library (POC wrapper included)
- **Event Loop:** Event dispatch system for handling user input (`runtime/event_loop.c`)
- **Layout Engine:** Flexbox-based layout system (`runtime/layout.c`)
  - Row and column layouts
  - Flex grow/shrink/basis properties
  - Gap, padding, and margin support
  - Justify content and align items

#### Mobile Support
- **Android NDK:** Build scripts and integration guide for Android arm64
- **iOS SDK:** Build instructions for iOS arm64 with Xcode
- **Cross-Platform Runtime:** Unified runtime that compiles for desktop and mobile

#### Standard Library
- **Core Functions:** Basic I/O and utility functions
- **Theme Module:** Standardized UI theme (`stdlib/theme.ul`)

#### Developer Tools
- **CLI Compiler:** `ul` command-line tool with `build` subcommand
- **Error Messages:** Clear error reporting with line numbers
- **Code Generation:** Optimized C code output
- **Build Flags:** `--no-link` for C-only output

#### Documentation
- **Language Guide:** Comprehensive documentation (`U_LANG_v1.0_DOCUMENTATION.md`)
- **DSL Specification:** UI DSL syntax reference (`docs/DSL_SPECIFICATION_v0.9.md`)
- **Mobile Architecture:** Integration guide for Android/iOS (`docs/MOBILE_ARCHITECTURE_v0.9.md`)
- **Skia Integration:** Production integration guide (`docs/SKIA_INTEGRATION.md`)
- **Examples:** Multiple example programs demonstrating language features
  - `hello.ul`: Basic hello world
  - `ffi_printf.ul`: FFI demonstration
  - `ui_minimal.ul`: Minimal UI example
  - `widgets_demo.ul`: Widget showcase
  - `todo_app.ul`: Complete application demo

### Technical Details

**Compiler:**
- Written in Rust 2021 edition
- Optimized release builds with LTO
- Zero-cost abstractions
- Comprehensive test suite

**Code Generation:**
- Generates clean, readable C code
- Minimal runtime overhead
- Direct Skia API calls (no abstraction penalty)
- Supports both static and dynamic linking

**Platform Support:**
- Linux x86_64 (primary)
- Android arm64 (via NDK)
- iOS arm64 (via Xcode)
- macOS (untested but should work)

**Dependencies:**
- Rust toolchain (for compiler)
- C compiler (GCC or Clang)
- Skia library (for GUI applications)

### Known Limitations

- **Skia POC:** Current runtime uses a proof-of-concept Skia wrapper; production use requires real Skia integration
- **Event Loop:** Basic event system implemented; full event loop requires platform-specific integration
- **Layout:** Flexbox layout engine is functional but not fully optimized
- **Mobile:** Build scripts provided but require manual integration into native projects
- **Standard Library:** Minimal stdlib; will be expanded in future releases

### Breaking Changes

N/A (initial release)

### Deprecated

N/A (initial release)

### Security

- All pointer operations require explicit `unsafe` blocks
- Type system prevents common memory errors
- No null pointer dereferences in safe code

### Performance

- Compiles to native C code
- Zero-cost abstractions
- Direct Skia API calls
- Optimized release builds

### Contributors

- U Language Team
- Webcien Organization

### License

MIT License - Copyright (c) 2025 Webcien and U contributors

---

[1.0.0]: https://github.com/webcien/u-lang/releases/tag/v1.0.0
