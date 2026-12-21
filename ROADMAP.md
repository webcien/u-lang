# U-Lang Development Roadmap

**Last Updated**: December 21, 2026  
**Current Status**: Active Development (Core Language, Stdlib, Backends & Tooling Implemented)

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

- **Core types & control flow**: primitives (`i32`, `i64`, `f64`, `bool`, `String`, `char`), structs (`type`), `if`/`else`, `while`, `for`, `break`, `continue`, `const`, compound assignment (`+=`, `-=`, `*=`, `/=`, `%=`), bitwise operators
- **Native tuples**: `(T1, T2, ...)` literals, 1-tuples `(x,)`, `.0`/`.1` and chained `.0.1` indexing, mutable element assignment, generic tuple compatibility, `let (a, b) = ...` destructuring with per-binding `mut`, leading `mut`, type annotations, and zero-leak `_` discard
- **Interpolated strings**: f-strings `f"..."`
- **Functional programming**: closures and first-class functions (`fn(T) -> U`) with capture support and closure factories
- **Generics & abstraction**: generic types/functions with monomorphization, traits & `impl` blocks
- **Algebraic data types & error handling**: enums, `match` expressions, `if let`, and the `?` try operator
- **Conditional compilation**: `#[cfg(...)]` attributes and `[features]` gates
- **Memory safety**: ownership & borrow checker with deterministic drops and `U_CHECK_LEAKS` verification
- **Diagnostics**: structured compiler errors with source spans and suggestions

### Standard Library (✅ Implemented)

All 14 core modules are implemented in `stdlib/`:
- `core` — core helpers and runtime primitives
- `collections` — `Vec<T>` utilities and generic higher-order combinators (`vec_map`, `vec_filter`, `vec_fold`, `vec_any`, `vec_all`, `vec_count`, `vec_find_first`, plus `i32` helpers)
- `math` — integer arithmetic and parity utilities (`abs_i32`/`abs_i64`, `min_i32`, `max_i32`, `clamp_i32`/`clamp_i64`, `pow_i32`/`pow_i64`, `gcd_i32`/`gcd`, `lcm`, `is_even`/`is_odd`, `is_even_i64`/`is_odd_i64`)
- `str` — string manipulation, splitting, trimming, parsing, and casing (`float_to_string`, `str_parse_float`, `str_parse_int`, `str_replace_all`, `str_to_uppercase`, `str_to_lowercase`, `str_split_by`, `str_trim_ws`, `str_join_with`, `str_repeat`, etc.)
- `option` & `result` — `Option<T>` and `Result<T, E>` helpers
- `fs`, `io`, `env`, `time`, `process` — system I/O, filesystem, environment, timing, and subprocess APIs
- `net`, `http`, `json` — TCP networking, HTTP server/client helpers, and JSON utilities

### Runtime & Backends (✅ Implemented)

- **Native C99 backend**: ISO C99 code generation compiled to static/native binaries (Linux, Windows, macOS)
- **WebAssembly backend**: freestanding `wasm32` target via `zig cc`
- **Actor runtime**: FIFO actor mailboxes and actor scheduling
- **Async & concurrency**: stackless async state machines and cooperative thread pool
- **Native GUI DSL**: GUI widget DSL with native platform backends
- **C FFI**: interop with C libraries (e.g., `printf`, `malloc`)

### Tooling & Ecosystem (✅ Implemented)

- **Package management**: `ul.toml` / `ul.lock` manifests and `u-registry`
- **Language server**: `u-lsp`
- **Debugger**: `u-dap` (Debug Adapter Protocol)
- **Code quality**: formatter and static linter
- **Testing**: `ul test` harness and end-to-end compiler test suite
- **Editor support**: VS Code extension

---

## Feature Matrix

| Category | Feature | Status |
|----------|---------|--------|
| **Language** | Basic types, loops, conditionals, operators | ✅ Complete |
| **Language** | `const`, compound assignment, bitwise ops | ✅ Complete |
| **Language** | Tuples `(T1, T2, ...)`, `.0`/`.1`, `let (a, b)` & zero-leak `_` | ✅ Complete |
| **Language** | Nested tuple destructuring & tuple pattern matching | Planned |
| **Language** | f-strings `f"..."` | ✅ Complete |
| **Language** | Closures & first-class functions | ✅ Complete |
| **Language** | Generics & monomorphization | ✅ Complete |
| **Language** | Traits & `impl` | ✅ Complete |
| **Language** | Associated types, default trait impls, `dyn Trait` | Planned |
| **Language** | Enums, `match`, `if let`, `?` operator | ✅ Complete |
| **Language** | `#[cfg]` & `[features]` | ✅ Complete |
| **Language** | Ownership/borrow checker + `U_CHECK_LEAKS` | ✅ Complete |
| **Language** | Macro system | Planned |
| **Stdlib** | `core`, `option`, `result`, `math`, `str`, `collections` | ✅ Complete |
| **Stdlib** | `fs`, `io`, `env`, `time`, `process`, `net`, `http`, `json` | ✅ Complete |
| **Stdlib** | `vec_zip`, `vec_enumerate`, `HashMap` combinators | Planned |
| **Runtime** | ISO C99 native backend | ✅ Complete |
| **Runtime** | WASM32 freestanding backend (`zig cc`) | ✅ Complete |
| **Runtime** | WASM32 growable allocator | Planned |
| **Runtime** | FIFO actor mailboxes & actor runtime | ✅ Complete |
| **Runtime** | Stackless async state machines & cooperative thread pool | ✅ Complete |
| **Runtime** | Native GUI DSL backends | ✅ Complete |
| **Runtime** | Optional LLVM backend | Planned |
| **Tooling** | `ul.toml` / `ul.lock` + `u-registry` | ✅ Complete |
| **Tooling** | `u-lsp`, `u-dap`, VS Code extension | ✅ Complete |
| **Tooling** | Formatter, linter, `ul test` harness | ✅ Complete |
| **Tooling** | `ul doc`, interactive REPL | Planned |
| **Compiler** | Incremental & parallel compilation | Planned |
| **Platforms** | Linux, Windows, macOS, WASM32 | ✅ Complete |
| **Platforms** | Android, iOS, ARM Linux, RISC-V CI maturity | Experimental / Planned |

---

## Upcoming Roadmap

### Near-Term (Language & Stdlib Depth)
- Nested destructuring (e.g., `let ((a, b), c) = ...`) and pattern matching on tuples inside `match`
- Additional collection combinators: `vec_zip`, `vec_enumerate`, and `HashMap` functional helpers
- WASM32 growable heap allocator
- Expanded documentation and runnable examples across language and stdlib features

### Mid-Term (Type System & Tooling)
- Associated types, default trait method implementations, and trait objects (`dyn Trait`)
- Macro system foundation
- `ul doc` documentation generator
- Interactive REPL

### Long-Term (Compiler Performance, Backends & Targets)
- Incremental and parallel compilation
- Optional LLVM backend alongside the ISO C99 backend
- CI maturity for Android, iOS, ARM Linux, and RISC-V targets
- ABI stability guarantee and v1.0 specification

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
