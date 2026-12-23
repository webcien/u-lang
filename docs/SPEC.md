# U-Lang Specification (`1.0.0-rc.1` + Unreleased)

This document specifies the implemented syntax, type system, ownership and borrow-checking rules, module/package system, concurrency model, and compilation targets of **U-Lang `1.0.0-rc.1`** (including `[Unreleased]` additions on `main`).

---

## 1. Overview & Design Goals

- **Memory safety without garbage collection:** Static `Copy` vs `Move` ownership, aliasing-XOR-mutability borrowing (`&T` / `&mut T`), and deterministic LIFO `drop`/`free` elaboration.
- **Static typing with local inference:** Strong nominal types, algebraic `enum`s with exhaustive `match`, monomorphized generics with trait bounds, and explicit `as` casts.
- **Safe concurrency:** Cooperative thread-pool `async`/`await` (`Future<T>`) and isolated message-passing `actor`s, plus explicit `unsafe` boundaries for C FFI.
- **Portable ISO C99, WebAssembly, RISC-V & LLVM IR backends:** Compiles to strict `-std=c99 -Wall -Wextra -Werror` native binaries (with `--cpu`/`--march` tuning), hosted `wasm32-wasi`, zero-libc `wasm32-freestanding` / bare-metal RISC-V (`riscv32-unknown-none-elf`), `riscv64-linux-musl`, experimental textual LLVM IR (with 32/64-bit `TargetLayout`), and native desktop GUI apps via the built-in `ui` DSL.

---

## 2. Lexical Structure & Syntax

### 2.1 Source Encoding & Comments

- Source files use UTF-8 encoding and the `.ul` extension.
- Single-line comments start with `//` and extend to end of line.
- Block comments use `/* ... */` and support arbitrary nesting.

### 2.2 Literals & Identifiers

- **Identifiers:** `[A-Za-z_][A-Za-z0-9_]*`.
- **Integer literals (`i8`, `i16`, `i32`, `i64`, `u8`, `u16`, `u32`, `usize`):** Decimal (`42`, `1_000_000`), hexadecimal (`0xFF_00`), and binary (`0b1010_0101`) with optional `_` separators; typed via annotations or explicit `as` casts.
- **Floating-point literals (`f32`, `f64`):** Decimal digits with fractional part (`3.14`, `1_000.5`) and scientific notation (`1.0e-15`, `6.022E23`).
- **String literals (`str`):** Double-quoted UTF-8 strings (`"hello\n"`) supporting escapes `\n`, `\r`, `\t`, `\0`, `\\`, and `\"`.
- **Format strings / F-strings (`String`):** Prefixed with `f"..."`, supporting `{expr}` interpolation (including direct tuple formatting `f"{t}"`) and literal brace escapes `{{` and `}}`. Produces an owned `String` with deterministic cleanup of intermediate temporaries (zero leaks).
- **Boolean & null literals:** `true`, `false`, `null` (alias `nil`).

### 2.3 Keywords

| Category | Keywords |
|---|---|
| **Control flow** | `if`, `else`, `match`, `while`, `for`, `in`, `return`, `break`, `continue`, `await` |
| **Declarations** | `fn`, `let`, `var`, `const`, `type`, `struct`, `enum`, `trait`, `impl`, `actor`, `extern`, `ui`, `import` |
| **Modifiers & ops** | `pub`, `mut`, `as`, `async`, `spawn`, `unsafe` |
| **Values & receiver** | `true`, `false`, `null` (`nil`), `self` |

### 2.4 Operators

| Category | Operators | Notes |
|---|---|---|
| **Arithmetic** | `+`, `-`, `*`, `/`, `%` | Numeric types (`i8`, `i16`, `i32`, `i64`, `u8`, `u16`, `u32`, `usize`, `f32`, `f64`; `%` integers) |
| **Bitwise** | `&`, `\|`, `^`, `~`, `<<`, `>>` | Integer types (`i8`, `i16`, `i32`, `i64`, `u8`, `u16`, `u32`, `usize`); unary `~` is bitwise NOT |
| **Comparison** | `==`, `!=`, `<`, `<=`, `>`, `>=` | Produce `bool` |
| **Logical** | `&&`, `\|\|`, `!` | Short-circuiting `&&` / `\|\|` on `bool` |
| **Assignment** | `=`, `+=`, `-=`, `*=`, `/=`, `%=` | Requires mutable binding (`var` / `let mut`) or mutable field/deref |
| **Borrow & deref** | `&expr`, `&mut expr`, `*expr` | Immutable/mutable borrows and dereference |
| **Cast & try** | `expr as Type`, `expr?` | Explicit scalar/pointer cast; `?` propagates `Option::None` / `Result::Err` |
| **Paths & ranges** | `::`, `..`, `...`, `->`, `=>` | Enum/type path, exclusive range `a..b`, `extern "C"` variadics, return/match arrows |

### 2.5 Core Statements & Expressions

- **Constants:** `pub const MAX_CONN: i32 = 128;` (compile-time constant expressions).
- **Bindings:** Immutable `let x = 10;` or mutable `var count: i32 = 0;` / `let mut count = 0;`.
- **Value-producing `if`, `match`, and block expressions:** Both statements and expressions, supporting multi-statement blocks `{ let t = ...; t }` in branches/arms and literal patterns (`i32`, `i64`, `bool`, `str`, `String`/`&String`) in addition to enum variants:
  ```u
  let label = if score >= 50 {
      let tag = "pass";
      tag
  } else {
      "fail"
  };
  let code = match status {
      Status::Ok(v) => v,
      Status::Err(_) => -1,
  };
  let http_msg = match code {
      200 => "ok",
      404 => "not found",
      _ => "other",
  };
  ```
- **First-class functions & closures:** Function types `fn(A, B) -> R` accept top-level functions or inline closures (`|| 42`, `|x: i32| x + 1`, `|x: i32| -> i32 { ... }`). Closures capture outer `Copy` bindings by value in a zero-heap inline environment (`E0410` on non-`Copy` capture) and can be returned, curried, stored in structs/`Vec<fn(...)>`, and invoked directly (`make_adder(10)(5)`).
- **Pattern matching & `if let`:** Matches enum variants (`Enum::Variant(binding)`), literal values (`i32`, `i64`, `bool`, `str`), tuple patterns (`(0, x)`, `(a, _)`, `((a, b), c)`), identifier bindings inside tuple patterns, and `_` wildcards (`E0320` on non-exhaustive `match`).
- **F-Strings (`f"..."`):** Interpolated string literals evaluate embedded `{expr}` expressions (primitives, `str`/`String`, and native tuples directly via `f"{t}"`), escape literal braces with `{{` / `}}`, return an owned `String`, and deterministically drop any intermediate owned temporaries generated during formatting.
- **Native Tuples:** Heterogeneous fixed-size product types `(T1, T2, ...)` and 1-tuples `(T,)` with trailing comma.
  - Element indexing with `.0`, `.1`, and chained nested indexing `.0.1`.
  - Flat and nested destructuring in `let` bindings (`let (a, b) = t;`, `let ((a, b), _) = nested;`) and function parameters (`fn f((a, b): (i32, i32)) -> i32`).
  - Supported directly in `match` and `if let` patterns.
  - `Copy` if and only if all element types are `Copy`; otherwise `Move` with automatic field-by-field drop.
- **Loops:** `while cond { ... }`, `for i in start..end { ... }` (exclusive upper bound), and `for item in vec { ... }` (collection iteration), with `break` and `continue`.
- **Error propagation (`?`):** Suffix `?` on `Option<T>` or `Result<T, E>` unwraps `Some`/`Ok` or returns `None`/`Err` from the enclosing function.
- **Declarative Macros (`macro_rules!`):** Supports pattern-based expansion with fragment specifiers `expr`, `ident`, `lit`, `ty`, and `tt`.
- **Cross-module visibility (`pub`):** `pub` exports functions, constants, structs/types, enums, traits, and actors across modules; accessing a non-`pub` item from another module is a compile-time error (`E0325`).

### 2.6 Conditional Compilation (`#[cfg(...)]`)

Items may be gated with `#[cfg(...)]` predicates supporting:
- Key-value matchers: `feature`, `target_os`, `target_arch`, `target_pointer_width`, and `target_env`.
- Boolean combinators: `not(...)`, `all(...)`, and `any(...)`.

---

## 3. Type System

### 3.1 `Copy` vs `Move` Classification

| Semantics | Built-in & Composite Types | Behavior |
|---|---|---|
| **`Copy`** | `i8`, `i16`, `i32`, `i64`, `u8`, `u16`, `u32`, `usize`, `f32`, `f64`, `bool`, `void`, `str`, `ptr`, `&T`, `Actor<A>`, `fn(...) -> R` | Trivially bitwise-copied on assignment and argument passing; source remains usable. |
| **`Move`** | `String`, `Box<T>`, `Vec<T>`, `HashMap<K, V>`, `Future<T>`, `&mut T`, user `struct`/`type`, user `enum` | Ownership transfers on assignment, call, or return; source becomes moved unless explicitly cloned via `.clone()`. |

**Compact Primitive Type Lowering:**

| U Type | ISO C99 (`codegen/c.rs`) | LLVM IR (`codegen/llvm.rs`) |
|---|---|---|
| `i8` / `i16` | `int8_t` / `int16_t` | `i8` / `i16` |
| `u8` / `u16` / `u32` | `uint8_t` / `uint16_t` / `uint32_t` | `i8` / `i16` / `i32` |
| `usize` | `size_t` | `TargetLayout::size_ty()` (`i32` or `i64`) |
| `f32` | `float` | `float` |

All compact primitive types support explicit `as` casts, `print` / `f"..."` formatting, `Vec<T>`, and `HashMap<K, V>` hashing/equality helpers.

- `str` is a borrowed/static string slice (`const char*`), whereas `String` is a heap-allocated owned UTF-8 string automatically freed on drop.
- `ptr` is a raw C pointer (`void*`); FFI interop using `extern "C"` or raw pointer operations requires an `unsafe` block.
- `Box<T>`, `Vec<T>`, and `HashMap<K, V>` provide owned heap allocation and dynamic collections (supporting `v[i]` indexing, `.len()`, `.push()`, `.get()`, `.insert()`, etc.).
- `Future<T>` is a single-consumption owned handle returned by `async fn` (cannot be `.clone()`d).

### 3.2 User-Defined Types, Traits & Generics

- **Structs:** Declared with `type Point { x: f64, y: f64 }` or `struct Point { x: f64, y: f64 }`.
- **Enums (Tagged Unions):** Declared with unit or single-payload variants:
  ```u
  pub enum Result<T, E> {
      Ok(T),
      Err(E),
  }
  ```
- **Traits & Implementations:**
  - `trait Display { fn format(&self) -> String; }`
  - Default trait method implementations directly inside `trait` blocks.
  - Associated types (`type Item;`, referenced as `Self::Item`).
  - Trait objects (`&dyn Trait` / `&mut dyn Trait`) lowered as fat pointers with vtables.
  - Inherent blocks: `impl Point { pub fn norm(&self) -> f64 { ... } }`
  - Trait implementations: `impl Display for Point { ... }`
- **Generics & Trait Bounds:**
  - Functions, structs, enums, and `impl` blocks accept type parameters with optional bounds: `fn show<T: Display + Clone>(x: &T)`.
  - Built-in marker bounds `Copy` and `Clone` are enforced by the compiler (`E0221` / `E0222`).
  - Generic definitions are lowered via worklist-based **monomorphization** with call-site type-argument unification (e.g., `identity(42)` infers `T = i32`).

---

## 4. Ownership, Borrowing & Deterministic Drop

The compiler performs a control-flow-graph (CFG) ownership and borrow-checking pass after type checking:

1. **Single Owner, Move Tracking & Partial Field Moves:** Moving a non-`Copy` value invalidates the source binding. Using a moved variable is a compile-time error (`E0401`). Moving an individual field out of a struct or tuple (`let s = t.0;`, `let name = u.name;`) performs a partial move tracked with per-field drop guards so remaining fields are dropped without double-frees or leaks.
2. **Aliasing XOR Mutability:**
   - Any number of immutable borrows (`&T`) may coexist while the owner is not mutated.
   - An exclusive mutable borrow (`&mut T`) forbids any other active `&T` or `&mut T` borrow, as well as direct reads/writes to the owner.
   - Conflicting borrows within the same call expression (e.g., `f(&mut x, &x)`) are rejected.
3. **Lexical Lifetimes:** Borrows are scoped to their lexical block; returning a reference to a local variable (`return &local`) is rejected at compile time.
4. **Branch Joins & Loops:**
   - If a variable is moved on only one branch of an `if`/`else`, its post-branch state becomes `MaybeMoved`, tracked via a runtime drop flag (`__drop_<var>`) so it is neither double-freed nor leaked.
   - Loop bodies are checked to a fixed point, preventing a value owned outside a loop from being moved repeatedly across iterations.
5. **Re-initialization & Overwrite Drop:** Assigning a new value to a mutable `var` drops its previous owned value (if initialized) before overwriting.
6. **Deterministic LIFO Drop Elaboration:** Owned values (`String`, `Box<T>`, `Vec<T>`, `HashMap<K, V>`, `Future<T>`, and structs/enums containing owned fields) are dropped in strict reverse declaration order (LIFO) at block exit and before `return`, `break`, or `continue`. Leak-freedom can be asserted at runtime with `--check-leaks` (`-DU_CHECK_LEAKS`).

---

## 5. Modules, Packages & Standard Library

### 5.1 Module Imports & `ul.toml` Resolution

```u
import "utils.ul";        // Relative file import
import std.http;          // Standard library module
import my_pkg.client;     // Dependency declared in ul.toml
```

- Imports are loaded transitively with cycle detection and deduplication.
- Project manifests (`ul.toml`) resolve `path`, `git`, registry, and target-specific (`[target.<triple>.dependencies]`) dependencies using SemVer 2.0.0 ranges (`^`, `~`, `>=`, `*`) and deterministic `ul.lock` SHA-256 verification (`ul build --locked`).
- Manifests also support `[app]` (`display_name`, `id`, `icon`, `entry`, and per-platform tables `android`, `ios`, `web`, `windows`, `linux`, `harmonyos`) and `[ai]` (`provider`, `endpoint`, `model`, `api_key_env`). Plaintext API keys and raw keystore passwords in `[ai]` or `[app.android]` are rejected by `validate_manifest_secrets`; only `api_key_env` / `env:<VAR>` references are permitted.

### 5.2 Standard Library Inventory (`stdlib/`)

| Module | Summary |
|---|---|
| `std.core` | Core runtime assertions (`assert_true`, etc.) |
| `std.math` | Integer and floating-point math helpers (`abs_i32`, `min_i32`, `max_i32`, etc.) |
| `std.str` | Owned `String` manipulation (`str_is_empty`, `str_join_with`, `str_repeat`, splitting/searching) |
| `std.collections` | Generic/typed `Vec` and `HashMap` helper routines |
| `std.option` | Generic `Option<T>` (`Some(T)` / `None`) with `is_some`, `is_none`, `unwrap_or` |
| `std.result` | Generic `Result<T, E>` (`Ok(T)` / `Err(E)`) with `is_ok`, `is_err`, `unwrap_or` |
| `std.fs` | File-system I/O returning `Result` (`read_to_string`, `write_string`, existence/removal) |
| `std.io` | Standard input/output helpers (`read_line`, `eprintln`) |
| `std.env` | Environment variable access (`env_var`, `env_var_or`) |
| `std.time` | Monotonic millisecond timestamps and sleep (`now_ms`, `elapsed_ms`, `sleep_ms`) |
| `std.process` | CLI argument inspection and subprocess execution (`args`, `arg_count`, `run_command`) |
| `std.json` | JSON encoding and field-extraction helpers (`json_string`, `json_int`, etc.) |
| `std.net` | Portable TCP networking (`TcpListener`, `TcpStream`) over Winsock2 / POSIX sockets |
| `std.http` | Pure-U HTTP/1.1 request/response parsing, status constants, and client/server helpers |

### 5.3 Standard Library Additions (Olas A & B + Combinators)

- **`std.collections` (generic `Vec` combinators):**
  - `vec_map<T: Copy, U>(v: &Vec<T>, f: fn(T) -> U) -> Vec<U>`
  - `vec_filter<T: Copy>(v: &Vec<T>, pred: fn(T) -> bool) -> Vec<T>`
  - `vec_fold<T: Copy, A>(v: &Vec<T>, init: A, f: fn(A, T) -> A) -> A`
  - `vec_any<T: Copy>(v: &Vec<T>, pred: fn(T) -> bool) -> bool`
  - `vec_all<T: Copy>(v: &Vec<T>, pred: fn(T) -> bool) -> bool`
  - `vec_count<T: Copy>(v: &Vec<T>, pred: fn(T) -> bool) -> i64`
  - `vec_find_first<T: Copy>(v: &Vec<T>, pred: fn(T) -> bool) -> Option<T>`
  - `vec_zip<T: Copy, U: Copy>(a: &Vec<T>, b: &Vec<U>) -> Vec<(T, U)>`
  - `vec_enumerate<T: Copy>(v: &Vec<T>) -> Vec<(i64, T)>`
  - `vec_flat_map<T: Copy, U: Copy>(v: &Vec<T>, f: fn(T) -> Vec<U>) -> Vec<U>`
  - `vec_sort_by<T: Copy>(v: &mut Vec<T>, less: fn(T, T) -> bool)`
- **`std.math`:**
  - `gcd(a: i64, b: i64) -> i64`, `lcm(a: i64, b: i64) -> i64`
  - `pow_i64(base: i64, exp: i32) -> i64`, `clamp_i64(x: i64, lo: i64, hi: i64) -> i64`
  - `is_even(n: i32) -> bool`, `is_odd(n: i32) -> bool`
  - `is_even_i64(n: i64) -> bool`, `is_odd_i64(n: i64) -> bool`
- **`std.str`:**
  - `float_to_string(v: f64) -> String` (built-in wrapped by `f64_to_string`)
  - `str_parse_float(s: &String) -> Result<f64, String>`
  - `str_replace_all(s: &String, from: &String, to: &String) -> String`
  - `str_to_uppercase(s: &String) -> String`, `str_to_lowercase(s: &String) -> String`
  - UTF-8 helpers: `str_utf8_len` and `str_byte_at`
- **`std.collections` (`HashMap` helpers):**
  - `HashMap::keys()` and `HashMap::entries()` (plus functional combinators)

---

## 6. Concurrency & FFI

### 6.1 Structured `async` / `await`

- Functions declared `async fn f(...) -> T` return a `Future<T>`.
- Calling `await fut` consumes `fut` (move semantics; double-awaiting triggers `E0401`) and yields `T`. Unawaited futures are automatically dropped at scope exit with zero leaks.
- `Vec<Future<T>>` supports spawning and awaiting batches of concurrent tasks.
- **Runtime:** Backed by a bounded cooperative OS thread-pool executor (Win32 `CRITICAL_SECTION`/`CONDITION_VARIABLE` on Windows, `pthread` on Unix) featuring help-while-waiting task execution to prevent thread-pool starvation on nested `await`s.

### 6.2 Actors

- Declared with `actor Name { var state = ...; fn method(&self, ...) { ... } }` and instantiated via `let a = spawn Name;`.
- **Static Isolation Checks:**
  - `E0501`: Actor state variables must own their data (cannot store `&T`, `&mut T`, or raw `ptr`).
  - `E0502`: Actor methods cannot return references to internal actor state.
  - `E0503`: Actor methods cannot accept `&mut T` parameters.
- **Runtime (`runtime/actor_runtime.{h,c}`):** Thread-safe MPSC mailboxes, slot recycling, and multi-threaded worker pool.

### 6.3 Foreign Function Interface (`extern "C"` & `unsafe`)

```u
extern "C" {
    fn puts(s: str) -> i32;
    fn printf(fmt: str, ...) -> i32;
}

fn main() -> i32 {
    unsafe {
        puts("Hello from C FFI");
    }
    return 0;
}
```

Calling any `extern "C"` function or performing unchecked raw pointer (`ptr`) operations is restricted to `unsafe { ... }` blocks.

---

## 7. Compilation Targets & Tooling

### 7.1 ISO C99 Native, WASI & LLVM IR (`codegen/c.rs`, `codegen/llvm.rs`)

- Translates the monomorphized, borrow-checked AST into self-contained ISO C99 that builds cleanly under `-std=c99 -Wall -Wextra -Werror` (using `U_MAYBE_UNUSED` / `__attribute__((unused))` on generated helpers for cross-target warning cleanliness).
- Supports `--release` (`-O3`), `--debug` (`-g` DWARF symbols), `--check-leaks` (`-DU_CHECK_LEAKS`), `--emit-c`, `--emit-llvm` (textual LLVM IR `.ll`), `--no-cache` (bypass `target/u-cache/`), `--no-link`, and `--cpu` / `--march` (e.g., `x86-64-v3`, `x86-64-v4`, `native`). CPU values are validated against flag injection (`validate_cpu_flag`) and normalized to `-mcpu=` for Zig or `-march=` for GCC/Clang.
- **WebAssembly WASI (`--target wasm32-wasi`):** Uses the hosted C99 backend with `wasi-libc` (normalized to `wasm32-wasi-musl` for Zig), guarding `system()`, POSIX BSD sockets, and the async executor (single-threaded cooperative queue) with `#if defined(__wasi__)`. Verified in CI under `wasmtime`.
- **RISC-V64 Linux (`riscv64-linux-musl`):** Tier-1 cross-target with Linux packager support and strict CI compilation of `runtime/actor_runtime.c`; `hello`, `arithmetic`, `tuples_demo`, and `functional_closures` are executed under `qemu-riscv64` with `-DU_CHECK_LEAKS`.
- **LLVM IR (`codegen/llvm.rs`):** Emits textual `.ll` IR parameterized by `TargetLayout` (32-bit and 64-bit `triple`, `datalayout`, `ptr_bits`, and `size_ty()`), verified in CI with Clang/`llc`.
- Uses an incremental build cache (`target/u-cache/`, keyed on `BuildCacheInput` including `cpu`) and parallel C translation-unit compilation (`std::thread::scope`).
- Honors `[profile.dev]` and `[profile.release]` sections in `ul.toml`.

### 7.2 Freestanding C99: WASM32 & Bare-Metal RISC-V (`codegen/wasm.rs`)

- Selected via `ul build --target wasm32-freestanding` (`FreestandingTarget::Wasm32`) or bare-metal triples such as `riscv32-unknown-none-elf` (`FreestandingTarget::BareMetal`).
- Configured by `FreestandingConfig`:
  - `--heap-bytes <N>`: sets static heap size (e.g., `4096` or `0`).
  - `--closure-env-bytes <N>`: overrides `U_CLOSURE_ENV_BYTES` (default `64u` on `wasm32-freestanding`; e.g., `16` for constrained RV32E targets).
  - `enable_float_fmt`: toggles floating-point string formatting (`true` on `Wasm32`, `false` on `BareMetal`).
- Emits libc-free C99 using only `<stdint.h>`, `<stdbool.h>`, and `<stddef.h>`. On `Wasm32`, logging uses the `env.u_host_log(ptr, len)` import; on `BareMetal`, it emits a weak `u_host_log(const char *ptr, uint32_t len)` hook and defines `U_TRAP()` with `ebreak`.
- **`--profile embedded-no-alloc`:** Runs `compiler/src/embedded.rs` static checks and rejects heap allocations, `async`, and actors with diagnostic `E0701`.
- Reference bare-metal project: `examples/riscv32-baremetal/` (`crt0.S`, `link.ld`, `hello_rv32.ul`, `rv32e_no_alloc.ul`, `README.md`).

### 7.3 Native GUI DSL (`ui` Blocks, `codegen/gui.rs`, `runtime/gui/`)

- Declarative `ui App { Window { ... } }` blocks lower directly into C99 render/launch functions targeting `runtime/gui/u_gui.h`.
- Built-in widgets: `Window`, `Container`, `Column`, `Row`, `ScrollView`, `Text` (including reactive `stateSlot`), `Button` (wired to zero-arg U functions), and interactive `TextField` (focus, keyboard input, caret, `syncSlot`).
- Backends: Win32 HWND/GDI (double-buffered painting, UTF-8 text, `readonly` `TextField`, `onChange` callback), dynamic Linux X11 (`libX11.so.6`), dynamic macOS Cocoa (`AppKit`/`CoreGraphics`), and headless software RGB24/PPM framebuffer rendering (`U_GUI_HEADLESS=1`).
- Optional one-shot initialization hook: declaring a zero-arg void `fn ui_init()` runs once before the first `u_render_ui_*` clear call.
- Active-context GUI builtins (`u_gui_active_*`):
  - `ui_get_state(slot: i32) -> String` / `ui_set_state(slot: i32, text: str | String | &String)`
  - `ui_get_textfield(id: i32) -> String` / `ui_set_textfield(id: i32, text: str | String | &String)`
  - `ui_set_textfield_readonly(id: i32, readonly: bool)`
  - `ui_on_change(cb: fn() -> void)` (top-level zero-arg `void` callback)

### 7.4 Ecosystem Tools

- **`ul` CLI:** `build`, `run`, `test` (discovers `fn test_*()` with `-DU_CHECK_LEAKS`), `check`, `fmt` (`--check`), `lint`, `fix` (`--dry-run`, `--json`), `clean`, `explain` (`<CODE>`), `new` (`--template cli|lib|web-app|gui|embedded`), `mcp` (stdio JSON-RPC 2.0 server: 8 tools + 4 embedded `ulang://` resources), `doc` (Markdown/HTML/`--format json`; `14/14` stdlib modules, `150/150` items with `///` doc comments), `repl`, `profile`, `pkg` (`init`, `install`, `add`, `search`, `publish`, `update`), `app doctor`, `keystore` (`create`, `info`), `package`, `deploy`, `dev`, `ai` (`explain`, `fix`, `gen`, `test`), and `studio`.
- **Diagnostics & quickfixes:** `--json` / `--message-format=json` is supported on `check`, `build`, `lint`, `test`, `fmt`, `fix`, `new`, `clean`, and `explain`. Offline lookup covers 87 cataloged `E0xxx`/`W0xxx` codes (`docs/ERROR_CODES.md`, zero uncoded frontend sites), and deterministic non-overlapping `SuggestedEdit` quickfixes cover `W0102`, `E0409`, and `E0310`.
- **`u-lsp`:** Import-aware Language Server (diagnostics, `textDocument/codeAction` quickfixes for `W0102`/`E0409`/`E0310`, hover, go-to-definition, completion including tuple `.0`/`.1`, rename, formatting).
- **`u-dap`:** Debug Adapter Protocol server (DWARF + GDB/MI2 & LLDB-MI, tuple/enum pretty formatting) integrated with the VS Code extension (`editors/vscode/`).

### 7.5 Multiplatform Packaging, `ul ai` & U-Lang Studio

- **Toolchain Diagnostics (`ul app doctor`):** Reports availability of external tools including Java, Android SDK, local `zig`, `node`, `qemu-riscv64`, `riscv64-gcc`, and `riscv32-elf-gcc`.
- **Signing & Packaging:** `ul keystore {create, info}` manages Android signing keystores (reading passwords from `--pass-env` / `UL_ANDROID_STORE_PASS`). `ul package --target {android-apk, web, windows, linux}` builds distributables (supporting `--pwa`, `--htaccess`, `--deb`, `--appimage`, `--tar-gz`, `--zip`, and `--sign-pfx`). `ul deploy --target android` installs and launches APKs, and `ul dev --target web` serves web builds with live reload. Reference Android app: `apps/percentage-calc-android/`.
- **CLI AI Assistant (`ul ai {explain, fix, gen, test}`):** Connects to OpenAI-compatible cloud endpoints or local Ollama/LM Studio instances, validates generated/fixed code with `ul check` before writing or applying, and strips secret environment variables from child processes via `sanitize_child_command`.
- **U-Lang Studio (`ul studio`, Phase 6 MVP):** Starts a local JSON-RPC backend bound strictly to `127.0.0.1`, enforces a per-session `X-UL-Studio-Token` header on `POST /rpc`, and serves an embedded offline Simple/Pro WebView UI with zero secrets exposed in JavaScript.
