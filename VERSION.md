# U-Lang Version & Real Status

**Current Version:** `0.2.0-alpha` (unified Cargo workspace: `u` / `u_compiler`, `u-lsp`, `u-registry`)

## Implemented & Verified (Phases 0–4)

- **Workspace & Library (`u_compiler` + `ul` CLI):** Unified Cargo workspace with zero compiler warnings across all targets (`RUSTFLAGS="-D warnings"`).
- **Lexer & Parser (`lexer.rs`, `parser.rs`, `ast.rs`):** O(N) UTF-8 byte-safe lexer + spanned AST supporting `import` modules, generic functions/structs/enums/impls (`<T, U>`), `enum` + `match` + `::`, traits, `impl Trait for Type`, inherent `impl`, actors, `extern "C"`, `unsafe`, `&T`/`&mut T`/`*`, `Vec<T>`, `HashMap<K, V>`, `Box<T>`, `v[i]` indexing, `else if`, `for i in a..b`, chained method calls, and field mutation.
- **Generics & Monomorphization (`monomorphize.rs`):** Worklist-based monomorphization specializing generic structs, enums, impl blocks, and functions into concrete typed AST nodes before type/borrow checking and C99 codegen.
- **Module System & Real Standard Library (`module_loader.rs`, `stdlib/`):** Transitive `import` loader with cycle detection and deduplication; real compiling U stdlib modules (`std.math`, `std.str`, `std.collections`, `std.core`, `std.option`, `std.result`).
- **2-Pass Type Checker (`type_checker.rs`):** Full global symbol validation, trait conformance, lexical block scoping, return-path checking, mutability, `unsafe` FFI enforcement, and collection method/index typing.
- **CFG Rust-Style Borrow Checker & Drop Elaboration (`ownership_checker.rs`):** `Copy` vs `Move`, `&T`/`&mut T` aliasing-XOR-mutability, call-argument conflict checks, dangling-reference prevention, branch-sensitive `if`/`else` joins (`MaybeMoved`), loop fixed-point checking, re-initialization, and LIFO drop plans for scope exits, overwrites, and `return`/`break`/`continue`.
- **ISO C99 Codegen (`codegen/c.rs`):** Compiles cleanly under `-std=c99 -Wall -Wextra -Werror` with automatic `drop`/`free` for `String`, `Box<T>`, `Vec<T>`, `HashMap<K, V>`, and structs with owned fields, verified leak-free at runtime via `-DU_CHECK_LEAKS`.
- **CLI (`ul`):** `ul build` (with `ul.toml` auto-discovery), `ul run`, `ul check`, `ul fmt` (operator/comment-safe), `ul lint`, `ul pkg`.
- **Language Server (`u-lsp`):** Built directly on `u_compiler` (single `initialize()` handshake, UTF-8 <-> UTF-16 safe offsets, real in-memory diagnostics, AST symbols, hover, go-to-definition, completion, safe formatting, unit tests).
- **VS Code Extension (`editors/vscode/`):** Clean packaging (`.vscodeignore` includes runtime dependencies), PowerShell-safe `ul run`, save-before-run, fixed TextMate hex/binary number grammar, synced to `0.2.0`.
- **Hardened Package Manager & Registry (`package_manager.rs`, `u-registry`):** Path-traversal protection (`safe_join_relative`), git option-injection fix (`--`), CRLF/HTTP smuggling blocks, FIPS 180-4 SHA-256 checksums, Bearer token auth (constant-time compare), immutable versions (`409`), body size caps (`413`), and socket timeouts.
- **Runtime & CI:** Fixed `runtime/actor_runtime.c` scheduler busy-loop and double-pop; Linux + Windows CI matrix running `-D warnings` and native E2E leak-checked tests across the entire workspace.

## Remaining Future Work (Separate Milestones)

- Real native GUI / Skia runtime (`runtime/skia_*.c` does not yet exist)
- WASM browser freestanding runtime & glue
- Standalone Android (`gradlew`) & iOS (`.xcodeproj`) project templates
- Generic call-site type inference & trait bounds (`<T: Display>`)
- Debug Adapter Protocol (`u-dap`)
