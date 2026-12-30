# U-Lang Cheat Sheet (`1.0.0-rc.1`)

Use **only** valid U-Lang syntax and builtins listed here.

## Core Syntax

- Entry point: `fn main() { ... }` (void return; do not declare `-> i32` unless explicitly returning an exit code).
- Functions: `fn add(a: i32, b: i32) -> i32 { return a + b; }` (omit `-> ...` for void).
- Bindings: immutable `let x = 1;`, mutable `var count = 0;` (or `let mut count = 0;`).
- Constants: `pub const MAX_ITEMS: i32 = 64;`.
- Control flow: `if cond { ... } else { ... }`, `while cond { ... }`, `while let Option::Some(v) = opt { ... }`, `loop { ... }`, `for i in 0..n { ... }`, `for x in &items { ... }`, `match expr { pat if cond => expr, _ => expr }`, `if let Option::Some(v) = opt { ... }`.
- `if`, `match`, and blocks can produce values: `let label = if ok { "yes" } else { "no" };`.
- F-strings: `f"x={x}, pair={t}"` returns owned `String` (escape braces as `{{` / `}}`; intermediate temporaries are auto-dropped).
- Printing: `print(val);` (single arg: numeric, `bool`, `str`, `String`, `&String`, `ptr`). Use `eprintln(&s)` from `std.io` for stderr. There is **no** `println!` macro.

## Types

| Category | Types | Notes |
|---|---|---|
| Signed integers | `i8`, `i16`, `i32`, `i64` | Default integer literal infers from context / `i32` |
| Unsigned integers | `u8`, `u16`, `u32`, `u64`, `usize` | `usize` lowers to `size_t` (C99) / target ptr width (LLVM) |
| Floating-point | `f32`, `f64` | Explicit `as` casts required between numeric types |
| Other primitives | `bool`, `char`, `str`, `ptr`, `void` | `char` literals: `'a'`, `'\n'`, `'\u{...}'`; `str` is borrowed `const char*`; `ptr` is raw `void*` |
| Owned heap | `String`, `Box<T>`, `Vec<T>`, `HashMap<K, V>`, `Future<T>` | Automatically dropped LIFO at scope exit |
| References | `&T`, `&mut T` | Lexical lifetimes; aliasing XOR mutability |
| Composites | `(T1, T2)`, `type`/`struct`, `enum`, `Actor<A>` | 1-tuple uses trailing comma: `(T,)` |
| Callable & dyn | `fn(A, B) -> R`, `&dyn Trait`, `&mut dyn Trait` | `fn(...)` uses a fixed 64-byte inline capture env |

**Unsupported types (do NOT generate):** `u128`, `i128`, `isize`, `f16`, `bf16`, fixed-size arrays `[T; N]`, and slices `&[T]`. Use `i64`/`u64`/`usize` and `Vec<T>`/`&Vec<T>` instead.

## Ownership, Borrowing & Closures

- **`Copy`:** `i8`, `i16`, `i32`, `i64`, `u8`, `u16`, `u32`, `u64`, `usize`, `f32`, `f64`, `bool`, `char`, `void`, `str`, `ptr`, `&T`, `Actor<A>`, `fn(...) -> R`, and tuples whose elements are all `Copy`.
- **`Move`:** `String`, `Box<T>`, `Vec<T>`, `HashMap<K, V>`, `Future<T>`, `&mut T`, user `struct`/`type`, user `enum`, `dyn Trait`, and tuples containing any `Move` element.
- Use `.clone()` to duplicate cloneable owned values (`Future<T>` cannot be cloned, `E0323`).
- Partial field moves (`let a = t.0;` or `let s = u.name;`) track moved fields individually; reading the whole aggregate afterward triggers `E0401`/`E0402`.
- Non-`Copy` `Vec` iteration must borrow: `for item in &items { ... }` (`E0409` if moved by value).
- Closures (`|| 42`, `|x: i32| x + 1`, `|x: i32| -> i32 { ... }`) capture outer variables **only if `Copy`**, by value, up to 64 bytes total, and cannot mutate captured outer variables (`E0410`).

## Constructors & Core Builtins

```ul
let s = string_from("hello");         // String
let n = string_len(&s);               // i64 (NOT s.len())
let same = string_eq(&s, &s);         // bool (NOT a == b on String)
let trimmed = str_trim(&s);           // String
let num = str_parse_f64(&trimmed);    // f64 (check io_last_ok(), or use std.str::str_parse_float)
let text = float_to_string(num);      // String

var v = vec_new<i32>();               // Vec<i32>
v.push(10);
var m = hashmap_new<String, i32>();   // HashMap<String, i32>
m.insert(string_from("k"), 1);
let b = box_new(42);                  // Box<i32>
```

Other string builtins: `string_concat(&a, &b)`, `int_to_string(n)`, `str_slice(&s, start, end)`, `str_find(&s, &needle)`, `str_contains(&s, &needle)`, `str_starts_with(&s, &p)`, `str_ends_with(&s, &p)`, `str_replace(&s, &from, &to)`, `str_split(&s, &sep)`, `str_to_upper(&s)`, `str_to_lower(&s)`, `str_parse_i64(&s)`, `io_last_ok()`.

## Language Constructs

```ul
pub type Point { x: f64, y: f64 }     // `struct` is also accepted

pub trait Shape {
    fn area(&self) -> f64;
}

impl Shape for Point {
    fn area(&self) -> f64 {
        return self.x * self.y;
    }
}

pub enum Result<T, E> { Ok(T), Err(E) }
pub enum Option<T> { Some(T), None }

fn parse_pos(raw: &String) -> Result<i64, String> {
    let n = str_parse_int(raw)?;      // `?` propagates Err / None
    return Result<i64, String>::Ok(n);
}

extern "C" {
    fn puts(s: str) -> i32;
}

fn call_c() {
    unsafe { puts("hello"); }         // extern "C" requires unsafe (E0310)
}
```

- **Visibility:** `pub` exports items across modules; private access triggers `E0325`.
- **Dynamic dispatch:** `&dyn Trait` / `&mut dyn Trait` require object-safe traits (`self` receiver, no `Self` in params/return, `E0326`).
- **Tuples:** `let t = (1, "ok");`, index `t.0`, `t.1`, nested `t.0.1`, destructure `let (a, b) = t;`.
- **Macros:** `macro_rules! name { ($x:expr) => { ... }; }` with `expr`, `ident`, `lit`, `ty`, `tt`.
- **Concurrency:** `async fn f() -> T` returns `Future<T>`, consumed by `await fut`. Isolated `actor Name { var count: i32 = 0; fn inc(&self) { ... } }` instantiated via `let a = spawn Name;` (`E0501`–`E0503`), with `actor_cancel`, `actor_is_cancelled`, `actor_send_timeout(a, ms) -> bool`, and `actor_call_timeout(a, ms) -> bool`.
- **Attributes:** `#[export]`, `#[export("name")]`, `#[no_mangle]`, `#[repr(C)]`, `#[test]`, `#[ignore]`, `#[allow(...)]`, and `#[cfg(...)]` (`feature = "..."`, `target_os = "..."`, `target_arch = "..."`, `target_pointer_width = "..."`, `target_env = "..."`, `not(...)`, `all(...)`, `any(...)`).

## Testing & Native GUI DSL

- **Unit tests (`ul test [file|dir]`):** Top-level, non-async, zero-arg, void functions named `test_*()` or annotated with `#[test]` (skip with `#[ignore]`). Leak checking (`-DU_CHECK_LEAKS`) is enabled by default.
  ```ul
  import std.core;

  fn test_math() {
      assert_eq_i32(2 + 2, 4, "addition");
  }
  ```
- **GUI DSL (`ui` block):** Widgets include `Container`, `Column`, `Row`, `ScrollView`, `Text` (`stateSlot`), `TextField` (`syncSlot`), and `Button` (`onClick`). Optional `fn ui_init()` runs once before rendering.
  ```ul
  fn on_click() {
      ui_set_state(0, "updated");
  }

  ui my_app {
      Container {
          title: "App",
          width: 400,
          height: 300,
          child: Button { label: "Go", onClick: on_click }
      }
  }
  ```
- **GUI reactive builtins:** `ui_get_state(slot: i32) -> String`, `ui_set_state(slot: i32, val: str | String | &String)`, `ui_get_textfield(slot: i32) -> String`, `ui_set_textfield(slot: i32, val: str | String | &String)`, `ui_set_textfield_readonly(slot: i32, ro: bool)`, `ui_on_change(cb: fn() -> void)` (top-level zero-arg void fn).

## Standard Library (`import std.<name>;` — 19 modules)

- `std.core`: Test/runtime assertions (`assert_true`, `assert_eq_i32`, `assert_eq_i64`, `assert_eq_bool`, `assert_eq_str`, `assert_approx_f64`).
- `std.math`: Integer math (`abs_i32`, `gcd`, `lcm`, `pow_i64`, `clamp_i64`, `is_even`/`is_odd`) and zero-libc `f64` math (`sqrt_f64`, `sin_f64`, `cos_f64`, `tan_f64`, `exp_f64`, `ln_f64`, `pow_f64`).
- `std.str`: `String` helpers (`str_is_empty`, `str_join_with`, `str_repeat`, `str_trim_ws`, `str_split_by`, `str_parse_int`, `str_parse_float`, `f64_to_string`, `str_replace_all`, case conversion, padding).
- `std.collections`: `Vec`/`HashMap`/`HashSet` helpers and generic combinators (`vec_map`, `vec_filter`, `vec_fold`, `vec_any`, `vec_all`, `vec_count`, `vec_find_first`, `vec_zip`, `vec_enumerate`, `vec_flat_map`, `vec_sort_by`, `vec_merge_sort_by`, `hm_from_pairs`, `hashmap_get_opt`, `hashset_new`).
- `std.option`: Generic `Option<T>` (`Some(T)`, `None`, `option_unwrap_or`, `option_map`, `option_and_then`, `option_or`, `option_or_else`, `option_filter`).
- `std.result`: Generic `Result<T, E>` (`Ok(T)`, `Err(E)`, `result_unwrap_or`, `result_map`, `result_map_err`, `result_and_then`, `result_or`, `result_ok`, `result_err`).
- `std.bytes`: Binary buffers, endianness (`bytes_read_*`/`bytes_write_*`), `hex_encode`/`hex_decode`, `base64_encode`/`base64_decode`, `base64url_*`, `percent_encode`/`percent_decode`.
- `std.crypto`: Constant-time compare (`ct_eq_bytes`, `ct_eq_str`), `sha256`/`sha512`, `hmac_sha256`, `pbkdf2_hmac_sha256`; OS CSPRNG `random_bytes`/`random_hex` (non-WASM).
- `std.regex`: Pure-U bounded backtracking regex VM (`regex_is_match`, `regex_find`, `regex_find_all`, `regex_replace`, `regex_replace_all`, `regex_split`).
- `std.json`: JSON DOM (`JsonValue`, `JsonField`, `json_parse`, `json_stringify`, `json_escape_string`/`json_unescape_string`, `json_obj_get`, `json_arr_len`/`json_arr_get`) plus builders and extractors (`json_string`, `json_int`, `json_bool`, `json_object`, `json_array`, `json_get_string`, `json_get_int`, `json_get_bool`).
- `std.fs`: File/dir/path I/O returning `Result` (`read_to_string`, `write_string`, `read_bytes`, `write_bytes`, `append_string`, `create_dir`, `remove_dir`, `read_dir`, `rename_file`, `is_dir`, `is_file`, `file_size`, `last_io_errno`, `path_join`/`path_parent`/`path_file_name`/`path_extension`).
- `std.io`: Stdin/stderr helpers (`read_line`, `eprintln`, `prompt_line`, `eprint_kv`, `print_divider`).
- `std.log`: Structured UTC stderr logging (`LOG_DEBUG`..`LOG_ERROR`, `log_event`, `log_event_if`, `log_debug`/`log_info`/`log_warn`/`log_error`, `log_kv`).
- `std.kv`: Persistent JSON object key-value store (`KvStore`, `kv_open`, `kv_get`, `kv_get_or`, `kv_set`, `kv_remove`, `kv_contains`, `kv_keys`, `kv_save`).
- `std.env`: Environment variables (`env_var`, `env_var_or`, `has_env_var`).
- `std.time`: Wall & monotonic ms clocks, sleep, and UTC ISO-8601 (`now_ms`, `monotonic_ms`, `elapsed_ms`, `sleep_ms`, `deadline_ms`, `has_elapsed_ms`, `DateTime`, `format_iso8601_utc`, `parse_iso8601_utc`, `now_iso8601_utc`).
- `std.process`: CLI args and subprocesses (`args`, `arg_count`, `run_command`, `exit_process`).
- `std.net`: Portable TCP/UDP sockets and DNS (`TcpListener`, `TcpStream`, `tcp_listen`, `tcp_connect`, `dns_resolve`, `UdpSocket`, `udp_bind`).
- `std.http`: Pure-U HTTP/1.1 client/server helpers (`HttpHeader`, `HttpRequest`, `HttpResponse`, `ParsedUrl`, `MultipartField`, `http_parse_request`/`http_parse_response`, `http_parse_headers`/`http_get_header`, `http_decode_chunked`, `http_parse_url`/`http_parse_query`, `http_build_multipart`, `http_get`, `http_post`, `http_request`).

## CLI Targets & Flags

- Targets: `--target wasm32-freestanding`, `--target wasm32-wasi`, `--target riscv32-unknown-none-elf`, `--target riscv64-linux-musl`.
- Freestanding / embedded flags: `--profile embedded-no-alloc` (forbids heap/`async`/actors, `E0701`), `--heap-bytes <N>`, `--closure-env-bytes <N>`.
- Tuning / backend flags: `--cpu <arch>` / `--march <arch>` (e.g. `x86-64-v3`, `x86-64-v4`, `native`), `--release`, `--debug`, `--check-leaks`, `--emit-c`, `--emit-llvm`, `--no-cache`, `--no-link`, `--locked`, `--features <f1,f2>`, `--no-default-features`.
- Diagnostics & tooling: `ul check --json <file>`, `ul explain <CODE>`, `ul fmt --check <file>`, `ul lint <file>`, `ul test [file|dir]`, `ul clean`, `ul doc <path> --format json|md|html`.
- Mobile packaging & deploy: `ul package --target android-apk|android-aab|web|windows|linux|macos|ios-sim|ios`, `ul deploy --target android --apk <file>`. See [ANDROID_PLUGIN_QUICKSTART.md](ANDROID_PLUGIN_QUICKSTART.md).
- Automation & scaffolding: `ul mcp` (stdio JSON-RPC 2.0, `protocolVersion: "2024-11-05"`: 8 tools, 4 `ulang://` resources), `ul new <name> --template cli|lib|web-app|gui|embedded|android|ios [--dir <path>] [--json]`, `ul fix <file> [--dry-run] [--json]` (`W0102`, `W0006`, `E0301`, `E0308`, `E0310`, `E0401`, `E0402`, `E0406`, `E0409`; also in `u-lsp` code actions).

## Common Rust-vs-U-Lang Traps

| Mistake (Rust habit) | Valid U-Lang |
|---|---|
| `fn main() { return 0; }` | `fn main() { ... }` (omit `return 0;`) |
| `s.len()` on `String` | `string_len(&s)` (returns `i64`; `.len()` is only on `Vec`/`HashMap`) |
| `a == b` or `a != b` on `String` | `string_eq(&a, &b)` / `!string_eq(&a, &b)` |
| `println!("x = {}", x);` | `print(f"x = {x}");` or `print(x);` |
| Capturing `String`/`Vec` in a closure | Capture `Copy` values only (`E0410`), or pass as a parameter |
| Using `[T; N]` / `&[T]` / `u128` / `i128` | Use `Vec<T>` / `&Vec<T>` and `i64` / `u64` / `usize` |
| Calling `extern "C"` directly | Wrap in `unsafe { ... }` (`E0310`) |
| `for x in vec_of_strings` | `for x in &vec_of_strings` (`E0409`) |
