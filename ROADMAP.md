# U-Lang Development Roadmap

**Version**: `1.0.0-rc.1`  
**Last Updated**: December 22, 2026  
**Current Status**: Release Candidate 1 (`1.0.0-rc.1`) — Core Language, Stdlib, C99/WASM32 Backends, ABI Spec & Tooling Implemented

---

## Vision

U-Lang is a modern systems programming language combining:
- **Zero-cost safety** — No garbage collection, ownership & borrow checking, optional runtime leak verification (`U_CHECK_LEAKS`)
- **Human-first syntax** — Clean, readable syntax with static typing and local inference
- **Native everywhere** — Compiles to standalone native binaries via C99 and freestanding WebAssembly via `zig cc`
- **100% original** — Built from scratch with modular compiler, runtime, and tooling architecture

---

## Current State & Completed Milestones

### Language & Compiler (✅ Implemented)

- **Core types & control flow**: primitives (`i32`, `i64`, `f64`, `bool`, `String`, `char`), scientific notation float literals (`1.0e-15`), structs (`type`), `if`/`else`, `while`, `for`, `break`, `continue`, `const`, compound assignment (`+=`, `-=`, `*=`, `/=`, `%=`), bitwise operators
- **Native tuples**: `(T1, T2, ...)` literals, 1-tuples `(x,)`, `.0`/`.1` and chained `.0.1` indexing, mutable element assignment, generic tuple compatibility, flat and nested `let` destructuring (`let (a, b) = ...`, `let ((a, b), _) = ...`), tuple destructuring in function parameters, tuple patterns in `match`/`if let`, and zero-leak `_` discard
- **Interpolated strings**: f-strings `f"..."` (including direct tuple formatting `f"{t}"`)
- **Functional programming**: closures and first-class functions (`fn(T) -> U`) with capture support and closure factories
- **Generics & traits**: generic types/functions with monomorphization, traits & `impl` blocks, default trait method implementations, associated types (`type Item;`, `Self::Item`), and trait objects (`&dyn Trait` / `&mut dyn Trait` fat pointers/vtables)
- **Declarative macros**: `macro_rules!` with `expr`, `ident`, `lit`, `ty`, and `tt` fragment specifiers
- **Algebraic data types & error handling**: enums, `match` expressions, `if let`, and the `?` try operator
- **Conditional compilation**: `#[cfg(...)]` attributes and `[features]` gates
- **Memory safety**: ownership & borrow checker with partial field moves (`let s = t.0;`, `let name = u.name;`) and per-field drop guards, deterministic LIFO drops, rich ownership diagnostics/hints, and `U_CHECK_LEAKS` verification
- **Compiler performance**: incremental build cache (`target/u-cache/`, `--no-cache`) and parallel C TU compilation (`std::thread::scope`)
- **Diagnostics & verification**: structured compiler errors with source spans and suggestions, deterministic lexer/parser fuzzing, and cross-feature regression suite

### Standard Library (✅ Implemented)

All 14 core modules are implemented in `stdlib/`:
- `core` — core helpers and runtime primitives
- `collections` — `Vec<T>` utilities, generic higher-order & tuple combinators (`vec_map`, `vec_filter`, `vec_fold`, `vec_any`, `vec_all`, `vec_count`, `vec_find_first`, `vec_zip`, `vec_enumerate`, `vec_flat_map`, `vec_sort_by`), and `HashMap` combinators (`keys()`, `entries()`, etc.)
- `math` — integer arithmetic/parity utilities (`abs_i32`/`abs_i64`, `min_i32`, `max_i32`, `clamp_i32`/`clamp_i64`, `pow_i32`/`pow_i64`, `gcd_i32`/`gcd`, `lcm`, `is_even`/`is_odd`, `is_even_i64`/`is_odd_i64`) and `f64` math (`trig`, `sqrt`, `exp`, `ln`, `pow`)
- `str` — string manipulation, splitting, trimming, parsing, casing, and UTF-8 helpers (`float_to_string`, `str_parse_float`, `str_parse_int`, `str_replace_all`, `str_to_uppercase`, `str_to_lowercase`, `str_split_by`, `str_trim_ws`, `str_join_with`, `str_repeat`, `str_utf8_len`, `str_byte_at`, etc.)
- `option` & `result` — `Option<T>` and `Result<T, E>` helpers
- `fs`, `io`, `env`, `time`, `process` — system I/O, filesystem, environment, timing, and subprocess APIs
- `net`, `http`, `json` — TCP networking, HTTP server/client helpers, and JSON utilities

### Runtime & Backends (✅ Implemented)

- **Native C99 backend**: ISO C99 code generation compiled to static/native binaries (Linux, Windows, macOS)
- **LLVM IR backend**: textual LLVM IR emitter (`--emit-llvm`, `.ll`) with lowering for functions, control flow, `const` folding, structs, tuples, enums/`match`, `FormatString`, `Index` (read/assign), `for-each`, `?`, `UnaryOp::Deref`, `SelfValue`, heap/`String`, closures, `dyn Trait`, `actor`/`spawn`, `await`, `ui` init stub, and builtins (`box_new`/`vec_new`/`hashmap_new`/`int_to_string`/`float_to_string`/`drop`). Verified 10/10 examples compiling to native `.o` with **Clang 23.1.7**; strict `llc -filetype=obj` check enabled in CI
- **WebAssembly backend**: freestanding `wasm32` target via `zig cc` with coalescing free-list allocator and `__builtin_wasm_memory_grow`
- **Actor runtime**: FIFO actor mailboxes, actor scheduling, and cancellation/timeout APIs (`u_actor_cancel`, `u_actor_is_cancelled`, `u_actor_send_timeout_ms`, `u_actor_call_timeout_ms`) plus U-Lang builtins (`actor_cancel`, `actor_is_cancelled`, `actor_send_timeout`, `actor_call_timeout`)
- **Async & concurrency**: stackless async state machines and cooperative thread pool
- **Native GUI DSL**: GUI widget DSL with native platform backends (including Win32 double-buffered rendering, UTF-8 text, `readonly` `TextField`, `onChange`, and `ui_init()` hook) and reference Windows calculators (`apps/percentage-calc-windows/`, `apps/percentage-calc-windows-webview2/`)
- **C FFI**: interop with C libraries (e.g., `printf`, `malloc`)
- **ABI Stability Specification**: formal v1.0 ABI spec completed in [docs/ABI_STABILITY.md](docs/ABI_STABILITY.md)

### Tooling & Ecosystem (✅ Implemented)

- **Package management**: `ul.toml` / `ul.lock` manifests and `u-registry`
- **Language server**: `u-lsp` (including tuple `.0`/`.1` completions and `textDocument/codeAction` quickfixes for `W0102`, `E0409`, `E0310`)
- **Debugger**: `u-dap` (Debug Adapter Protocol, including tuple/enum pretty formatting)
- **Diagnostics & quickfixes**: JSON diagnostics (`--json` / `--message-format=json`) on `ul check`/`build`/`lint`/`test`/`fmt`/`clean`/`explain`, offline `ul explain <CODE>` (87 `E0xxx`/`W0xxx` codes, zero uncoded frontend sites), and `SuggestedEdit` quickfixes via `ul fix [--dry-run] [--json]` (`W0102`, `E0409`, `E0310`)
- **Docs, REPL & profiling**: `ul doc` (Markdown/HTML and `--format json` covering `14/14` stdlib modules, `150/150` indexed items with `///` doc comments), `ul repl`, and `ul profile`
- **Scaffolding & MCP**: `ul new <name> --template cli|lib|web-app|gui|embedded [--dir <path>] [--json]` and built-in stdio JSON-RPC 2.0 MCP server (`ul mcp`: 8 tools + 4 embedded `ulang://` resources)
- **Studio (`ul studio`)**: offline pure-DOM Simple/Pro UI with LSP/DAP bridge, live `stdlib/*.ul` `///` docs, `diagnostics.explain`, `diagnostics.fix` (Auto-Fix), and `project.new` scaffolding (`cli|lib|web-app|gui|embedded`)
- **Code quality**: formatter (`ul fmt --check`), `ul clean`, and static linter
- **Testing**: `ul test` harness, deterministic lexer/parser fuzzing, and cross-feature e2e regression suite
- **Machine-readable references**: `llms.txt`, `AGENTS.md`, `docs/CHEATSHEET.md`, `docs/ERROR_CODES.md`, and `docs/ul.toml.schema.json`
- **Editor support**: VS Code extension with `.vsix` packaging script (`npm run package`)

---

## Feature Matrix

| Category | Feature | Status |
|----------|---------|--------|
| **Language** | Basic types, loops, conditionals, operators | ✅ Complete |
| **Language** | `const`, compound assignment, bitwise ops, scientific float literals | ✅ Complete |
| **Language** | Tuples `(T1, T2, ...)`, `.0`/`.1`, flat & nested destructuring, `match`/`if let`, zero-leak `_` | ✅ Complete |
| **Language** | f-strings `f"..."` (including direct tuple formatting) | ✅ Complete |
| **Language** | Closures & first-class functions | ✅ Complete |
| **Language** | Generics & monomorphization | ✅ Complete |
| **Language** | Traits, `impl`, default trait methods, associated types, `dyn Trait` | ✅ Complete |
| **Language** | Enums, `match`, `if let`, `?` operator | ✅ Complete |
| **Language** | `#[cfg]` & `[features]` | ✅ Complete |
| **Language** | Ownership/borrow checker, partial field moves, per-field drop guards, `U_CHECK_LEAKS` | ✅ Complete |
| **Language** | Interprocedural lifetimes (`fn_ref_param_returns`, `E0407` across calls) | ✅ Complete |
| **Language** | Declarative macros (`macro_rules!`: `expr`/`ident`/`lit`/`ty`/`tt`, `$(...),*`/`+`, hygiene) | ✅ Complete |
| **Stdlib** | `core`, `option`, `result`, `math` (`f64` trig/sqrt/exp/ln/pow), `str` (UTF-8 helpers), `collections` | ✅ Complete |
| **Stdlib** | `fs`, `io`, `env`, `time`, `process`, `net`, `http`, `json` | ✅ Complete |
| **Stdlib** | `vec_zip`, `vec_enumerate`, `vec_flat_map`, `vec_sort_by`, `HashMap` combinators (`keys()`/`entries()`) | ✅ Complete |
| **Stdlib** | Actor cancellation U-Lang builtins (`actor_cancel`, `actor_is_cancelled`) | ✅ Complete |
| **Stdlib** | U-Lang wrappers for actor timeouts (`actor_send_timeout`, `actor_call_timeout`) | ✅ Complete |
| **Runtime** | ISO C99 native backend | ✅ Complete |
| **Runtime** | WASM32 freestanding backend (`zig cc`) & coalescing free-list growable allocator | ✅ Complete |
| **Runtime** | WASM32 > 1 MiB allocator stress test | ✅ Complete |
| **Runtime** | FIFO actor mailboxes, cancellation & timeouts (C runtime API) | ✅ Complete |
| **Runtime** | Stackless async state machines & cooperative thread pool | ✅ Complete |
| **Runtime** | Native GUI DSL backends (Win32 double-buffer/UTF-8/`readonly`/`onChange` + Windows calculators) | ✅ Complete |
| **Runtime** | Textual LLVM IR backend (`--emit-llvm`, `.ll`) | ✅ Complete (10/10 examples verified with Clang 23.1.7; strict `llc -filetype=obj` CI check enabled) |
| **Runtime** | Formal v1.0 ABI stability specification ([docs/ABI_STABILITY.md](docs/ABI_STABILITY.md)) | ✅ Complete |
| **Tooling** | `ul.toml` / `ul.lock` + `u-registry` | ✅ Complete |
| **Tooling** | `u-lsp` (tuple `.0`/`.1` completions, `textDocument/codeAction` quickfixes), `u-dap` (tuple/enum pretty formatting), VS Code extension | ✅ Complete |
| **Tooling** | JSON diagnostics (`--json` / `--message-format=json`) on `check`/`build`/`lint`/`test`/`fmt`/`clean`/`explain` + `ul explain <CODE>` (87 codes, zero uncoded frontend sites) | ✅ Complete |
| **Tooling** | `SuggestedEdit` + `ul fix [--dry-run] [--json]` quickfixes (`W0102`, `E0409`, `E0310`) | ✅ Complete |
| **Tooling** | `ul new <name> --template cli\|lib\|web-app\|gui\|embedded` scaffolding | ✅ Complete |
| **Tooling** | `ul mcp` stdio JSON-RPC 2.0 MCP server (8 tools + 4 `ulang://` resources) | ✅ Complete |
| **Tooling** | `ul doc` (Markdown/HTML, `--format json`: `14/14` stdlib modules, `150/150` items with `///` docs), `ul repl`, `ul profile` | ✅ Complete |
| **Tooling** | Formatter (`ul fmt --check`), `ul clean`, linter, `ul test`, deterministic lexer/parser fuzzing & regression suite | ✅ Complete |
| **Tooling** | VS Code `.vsix` & release archive publishing (`.github/workflows/release.yml` on `v*` tags) | ✅ Complete |
| **Compiler** | Incremental build cache (`target/u-cache/`, `--no-cache`) & parallel C TU compilation | ✅ Complete |
| **Platforms** | Linux, Windows, macOS, WASM32 | ✅ Complete |
| **Platforms** | Cross-target CI (`wasm32-freestanding`, `aarch64-linux-musl`, `riscv64-linux-musl`, `aarch64-linux-android`) | ✅ Complete |
| **Platforms** | Real hardware/SDK validation for mobile (Android/iOS), ARM Linux & RISC-V | Pending (v1.0.0 blocker — checklist in [docs/MOBILE_AND_WASM_GUIDE.md](docs/MOBILE_AND_WASM_GUIDE.md)) |
| **Docs & Hygiene** | Machine-readable references (`llms.txt`, `AGENTS.md`, `docs/CHEATSHEET.md`, `docs/ERROR_CODES.md`, `docs/ul.toml.schema.json`) | ✅ Complete |
| **Docs & Hygiene** | `wasm32-freestanding` limitations documented, hardware/SDK validation checklist, stale sub-crate lockfiles removed, legacy example names cleaned up | ✅ Complete |

---

## Upcoming Roadmap

### Near-Term (Registry Hosting)
- Deploy public package registry (`packages.u-lang.dev`) using the self-hosted `registry/` kit (`Dockerfile`, `docker-compose.yml`, `fly.toml`)

### Long-Term (Targets & Final v1.0.0 Release)
- Real hardware/SDK validation for mobile (Android/iOS), ARM Linux, and RISC-V targets (follow checklist in [docs/MOBILE_AND_WASM_GUIDE.md](docs/MOBILE_AND_WASM_GUIDE.md))
- Hosted public package registry service & publishing portal (`packages.u-lang.dev`) — container & Fly.io deployment kit ready in `registry/` (deployment pending)
- Final `v1.0.0` release (ABI stability specification completed in [docs/ABI_STABILITY.md](docs/ABI_STABILITY.md))
- Post-1.0 ecosystem plan for multiplatform CLI packaging, AI integration & U-Lang Studio: [docs/STUDIO_AND_MULTIPLATFORM_ROADMAP.md](docs/STUDIO_AND_MULTIPLATFORM_ROADMAP.md)

---

## Risk Mitigation

| Risk | Mitigation |
|------|-----------|
| Parser & type-checker complexity | Modular architecture with comprehensive e2e regression tests |
| Memory leaks in new constructs | Mandatory ownership checks and `U_CHECK_LEAKS` in e2e tests |
| Cross-platform drift | Standardized C99 backend, Zig toolchain, and automated CI |
| Scope creep | Phased delivery with clear boundaries between implemented and planned items |

---

**U-Lang: Making systems programming safe, simple, and fun.**
