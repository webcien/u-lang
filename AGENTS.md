# AGENTS.md — Working Guide for U-Lang

This guide summarizes the preferred verification loop, key language traps, repository layout, and conventions for working in this repository or writing U-Lang (`.ul`) code.

## Preferred Verification Loop

### When writing or editing `.ul` files
1. `ul check --json <file.ul>` — parse, type-check, ownership-check, and concurrency-check with machine-readable diagnostics.
2. `ul explain <CODE>` — inspect offline explanation and remediation for any `E0xxx` / `W0xxx` code (see also [docs/ERROR_CODES.md](docs/ERROR_CODES.md)).
3. `ul fix --dry-run <file.ul>` — preview deterministic, non-overlapping `SuggestedEdit` quickfixes (currently `W0102`, `E0409`, `E0310`); omit `--dry-run` to apply and add `--json` for structured output (also exposed via `u-lsp` `textDocument/codeAction`).
4. `ul fmt --check <file.ul>` — verify canonical formatting before finishing.
5. `ul test [file.ul]` — run all top-level zero-arg void `fn test_*()` functions with runtime heap-leak checking (`-DU_CHECK_LEAKS`).
6. `ul doc stdlib --format json` — inspect standard library API signatures when needed.

- **Scaffolding:** `ul new <name> --template cli|lib|web-app|gui|embedded [--dir <path>] [--json]` generates valid `ul.toml`, starter `.ul` source, tests (for `cli`/`lib`), `.gitignore`, and `README.md`.
- **MCP server:** `ul mcp` runs a built-in stdio JSON-RPC 2.0 server (`protocolVersion: "2024-11-05"`) exposing 8 tools (`check`, `build`, `test`, `fmt`, `lint`, `explain_error`, `stdlib_lookup`, `doc`) and 4 embedded resources (`ulang://cheatsheet`, `ulang://error-codes`, `ulang://llms`, `ulang://ul-toml-schema`).

### When modifying the Rust compiler or tools
- Run `cargo test --workspace` (and verify targeted crate tests, e.g., `cargo test -p u --lib`).
- Ensure generated C99 remains warning-free under `-std=c99 -Wall -Wextra -Werror`.
- Keep changes tightly scoped to the task and avoid introducing unnecessary Cargo dependencies.

## Key Language Invariants & Traps

See [docs/CHEATSHEET.md](docs/CHEATSHEET.md) for the full single-page reference. High-frequency pitfalls:
- `fn main()` is void — omit `return 0;`.
- `String` has no `.len()` and no `==`/`!=`; use `string_len(&s)` and `string_eq(&a, &b)` / `!string_eq(&a, &b)`.
- No `println!` macro — use `print(val)` or `std.io::eprintln(&s)`.
- No `u64`, `u128`, `i128`, `isize`, `f16`, `bf16`, `[T; N]`, or `&[T]` — use `i64`/`usize` and `Vec<T>`/`&Vec<T>`.
- Closures capture **only `Copy`** bindings by value (max 64-byte inline env, `E0410`).
- `extern "C"` calls require `unsafe { ... }` (`E0310`).
- Iterating a `Vec` of non-`Copy` items requires borrowing: `for x in &items` (`E0409`).
- Under `--profile embedded-no-alloc`, heap types, `f"..."`, `async`, actors, and `dyn Trait` are rejected (`E0701`).

## Repository Layout

| Path | Contents |
|---|---|
| `compiler/` | `u` package (`u_compiler` lib & `ul` CLI: lexer, parser, macros, type/ownership/concurrency/embedded checkers, monomorphizer, C99/WASM/GUI/LLVM backends, package manager, AI assistant, Studio backend, and `compiler/src/packager/`). |
| `stdlib/` | The 14 standard library `.ul` modules (`std.*`). |
| `runtime/` | C runtime support: `actor_runtime.{h,c}`, `mobile_entry.c`, and `runtime/gui/` (Win32, X11, Cocoa, headless). |
| `lsp/` | `u-lsp` Language Server Protocol binary. |
| `dap/` | `u-dap` Debug Adapter Protocol binary. |
| `registry/` | `u-registry` HTTP package registry server. |
| `docs/` | Language spec, ABI stability, error codes, cheatsheet, JSON Schema, and platform guides. |
| `examples/` | Runnable `.ul` examples (native, GUI, WASM32, bare-metal RISC-V). |
| `apps/` | Reference multiplatform applications. |

## Conventions

- **Zero unnecessary Cargo dependencies:** Reuse existing workspace crates (`std`, `serde`, `serde_json`, `toml`, `ureq`, `clap`).
- **No AI authorship or collaboration mentions:** Do not credit any AI model or agent as author, designer, or contributor in code, comments, commit messages, or docs.
- **Secrets hygiene:** Never store plaintext API keys or keystore passwords in `ul.toml`, code, or git. Use `api_key_env` or `env:<VAR>` references (enforced by `validate_manifest_secrets`).
- **Keep git clean:** Never commit keystores (`*.keystore`, `*.jks`), `.pdb`, binaries, or build artifacts (`target/`).
- **Push via SSH:** `git push git@github.com:webcien/u-lang.git master`.
