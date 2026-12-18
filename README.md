# U Programming Language (`u-lang`)

[![CI](https://github.com/webcien/u-lang/actions/workflows/test.yml/badge.svg)](https://github.com/webcien/u-lang/actions/workflows/test.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE.txt)
[![Version](https://img.shields.io/badge/version-0.2.0--alpha-orange.svg)](VERSION.md)

**U** is a lightweight, statically typed systems programming language that compiles to portable ISO C99, with a Rust-style CFG borrow/ownership checker and automatic deterministic `drop`/`free` memory management.

> **Status (`0.2.0-alpha`):** The core compiler (`u_compiler` + `ul`), standard library (`stdlib/`), language server (`u-lsp`), VS Code extension, and hardened local registry (`u-registry`) are implemented, warning-free (`RUSTFLAGS="-D warnings"`), and verified by native end-to-end tests compiled with `-std=c99 -Wall -Wextra -Werror -DU_CHECK_LEAKS`.

---

## Key Features (Implemented & Verified)

- **Rust-Style Ownership, Borrowing & Automatic `drop`/`free`:**
  - `Copy` primitives (`i32`, `i64`, `f64`, `bool`, `str`, `ptr`, `&T`) vs `Move` owned types (`String`, `Box<T>`, `Vec<T>`, `HashMap<K, V>`, structs, enums, `&mut T`).
  - Aliasing XOR mutability (`&T` shared borrows vs `&mut T` exclusive borrows), dangling-reference prevention, CFG branch joins (`MaybeMoved`), loop fixed-point checking, and LIFO automatic `drop`/`free` emission on scope exits, overwrites, and `return`/`break`/`continue`.
- **Generics with Monomorphization, Type Inference & Trait Bounds:** Generic functions (`fn render<T: Drawable>(x: &T)`), generic structs (`type Pair<A, B>`), generic enums (`enum Option<T>`, `enum Result<T, E>`), generic `impl<T: Bound>` blocks, call-site type-argument inference (`identity(42)`, `option_unwrap_or(opt, fallback)`), and trait bound checking (`<T: Area + Labelled>`, built-in `Copy`/`Clone`).
- **Algebraic Data Types (`enum`) & Exhaustive `match`:** Tagged unions with typed payloads, exhaustive pattern checking (`E0320`), borrowed (`match &opt`) and consuming (`match opt`) matches with automatic payload dropping.
- **Structs, Traits & `impl`:** `type`/`struct`, `trait`, `impl Trait for Type` (with method signature conformance checking), inherent `impl Type`, `&self`/`&mut self`.
- **Owned Collections & Bounds-Checked Indexing:** `Vec<T>` (`v[i]`, `.push()`, `.pop()`, `.len()`, `.clear()`, `.clone()`) and `HashMap<K, V>` (`.insert()`, `.contains_key()`, `.get_or()`, `.remove()`, `.len()`, `.clone()`).
- **Module System & Standard Library (`stdlib/`):** `import "file.ul";` and `import std.{math, str, collections, core, option, result};`.
- **Actors & C FFI:** Isolated `actor` declarations with per-instance state and `extern "C"` blocks gated behind `unsafe { ... }`.
- **Tooling:**
  - `ul` CLI: `ul build` (supports `ul.toml`), `ul run`, `ul check`, `ul fmt`, `ul lint`, `ul pkg`.
  - `u-lsp`: Language Server built directly on `u_compiler` (in-memory diagnostics, UTF-16 safe positions, AST symbols, hover, go-to-definition, completion, formatting).
  - `editors/vscode/`: VS Code extension with TextMate grammar, snippets, and `ul`/`u-lsp` integration.
  - `u-registry`: Hardened local package registry with Bearer token auth, immutable versions, path-traversal protection, and FIPS 180-4 SHA-256 verification.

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

# Compile to a native executable
cargo run -p u --bin ul -- build examples/hello.ul -o hello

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
├── Cargo.toml           # Unified Rust workspace (compiler, lsp, registry)
├── compiler/            # `u_compiler` library + `ul` CLI + native E2E tests
│   ├── src/             # lexer, ast, parser, module_loader, monomorphize,
│   │                    # type_checker, ownership_checker, concurrency_checker,
│   │                    # optimizer, codegen/c.rs, formatter, linter, package_manager
│   └── tests/e2e.rs     # Native execution & leak-check test suite
├── stdlib/              # Real U standard library (math, str, collections, core, option, result)
├── lsp/                 # `u-lsp` Language Server built directly on `u_compiler`
├── registry/            # `u-registry` hardened HTTP package registry
├── runtime/             # Standalone C runtime sources (actor_runtime, stdlib_runtime)
├── editors/vscode/      # VS Code extension (`u-language`)
├── examples/            # Example U programs
└── docs/                # Specifications and archived historical notes
```

---

## Roadmap (Next Milestones)

- Native GUI / Skia C runtime implementation
- Freestanding WASM browser runtime & JS bindings
- Complete Android / iOS build templates
- Debug Adapter Protocol (`u-dap`)

## License

MIT License — see [LICENSE.txt](LICENSE.txt).
