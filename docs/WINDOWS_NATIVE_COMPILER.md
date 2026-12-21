# Building & Running U-Lang on Windows (and Linux / macOS)

**Version:** `0.2.0-alpha`

U-Lang compiles directly to strict ISO C99 (`-std=c99 -Wall -Wextra`) and invokes a host C99 compiler to produce native executables with zero runtime dependencies. Windows is a first-class native target — no WSL, Skia SDK, or external GUI frameworks are required.

---

## 1. Prerequisites

| Tool | Windows | Linux | macOS |
|---|---|---|---|
| **Rust toolchain** (`cargo`, `rustc` 1.75+) | [rustup.rs](https://rustup.rs/) | `rustup` or distro package | `rustup` or Homebrew |
| **C99 compiler** (any one of these) | `gcc` (MSYS2 / MinGW64 / UCRT64), `clang`, or `zig cc` | `gcc`, `clang`, or `zig cc` | Apple `clang` (Xcode CLI Tools) or `zig cc` |
| **Optional: Zig** (for cross-compiling & WASM) | `zig` on `PATH`, `ZIG_EXE`, or repo-local `zig/zig-*/zig.exe` | `zig` on `PATH` or `ZIG_EXE` | `zig` on `PATH` or `ZIG_EXE` |
| **Optional: Debugger** (for `u-dap` breakpoints) | `gdb` (MinGW64/MSYS2) or `lldb-mi` | `gdb` or `lldb-mi` | `lldb-mi` or `gdb` |

### C Compiler Discovery Order

When `ul build`, `ul run`, or `ul test` invokes the C backend (`compiler/src/main.rs`), it selects a C99 toolchain in this exact order:

1. **`UL_CC` environment variable** — explicit override (e.g., `$env:UL_CC = "gcc"` or `UL_CC=clang`).
2. **`zig cc`** — checked via `ZIG_EXE`, `zig` on `PATH`, or a repo-local `zig/zig-*/zig(.exe)`. Required for cross-compilation (`--target <triple>`), including `wasm32-freestanding`, unless `UL_CC` points to a custom cross compiler.
3. **Host system compiler fallback** — `gcc`, then `clang`, then `cc` on `PATH`.

> **Note for Windows MSVC users:** `ul` passes GNU/Clang-style flags (`-std=c99`, `-O0`..`-O3`, `-Wall`, `-Wextra`, `-g`, `-o`). On Windows, use MinGW64/UCRT64 `gcc`, `clang`, or `zig cc` (not `cl.exe`).

---

## 2. Building the U-Lang Workspace

Clone the repository and build all four workspace crates (`u` / `ul` CLI, `u-lsp`, `u-registry`, and `u-dap`):

```powershell
git clone https://github.com/webcien/u-lang.git
cd u-lang

# Debug workspace build (fast incremental builds)
cargo build --workspace

# Or optimized release build
cargo build --workspace --release
```

This produces the following executables in `target\debug\` (or `target\release\`):

- `ul.exe` (`ul` on Linux/macOS) — compiler & package manager CLI
- `u-lsp.exe` (`u-lsp`) — import-aware Language Server Protocol server
- `u-dap.exe` (`u-dap`) — Debug Adapter Protocol server
- `u-registry.exe` (`u-registry`) — self-hostable HTTP package registry server

Add the output directory to your `PATH` for the current session:

```powershell
# PowerShell (Windows)
$env:Path = "$PWD\target\release;$env:Path"
```

```bash
# bash / zsh (Linux / macOS)
export PATH="$PWD/target/release:$PATH"
```

---

## 3. Core `ul` CLI Workflow

All commands work identically on Windows, Linux, and macOS. When `file` is omitted, `ul build`, `ul run`, and `ul test` automatically read the entry point from `ul.toml` (falling back to `src/main.ul` or `src/lib.ul`).

### Build Native Binaries (`ul build`)

```powershell
# Compile a standalone .ul file (produces hello.exe on Windows, hello on Unix)
ul build examples\hello.ul

# Compile the current ul.toml project in debug or release mode
ul build --debug
ul build --release

# Enforce strict ul.lock SHA-256 verification (for CI / reproducible builds)
ul build --release --locked

# Enable runtime heap-leak assertions (-DU_CHECK_LEAKS)
ul build examples\collections_demo.ul --check-leaks

# Emit generated C99 without linking, or save a copy alongside the binary
ul build examples\hello.ul --no-link -o hello.c
ul build examples\hello.ul --emit-c

# Cross-compile (requires zig cc or a cross-compiler in UL_CC)
ul build examples\wasm-browser\hello.ul --target wasm32-freestanding -o hello.wasm
```

`--debug` and `--release` honor `[profile.dev]` and `[profile.release]` (`opt-level`, `debug`) defined in `ul.toml` (see [UL_TOML_SPEC.md](UL_TOML_SPEC.md)).

### Compile and Run (`ul run`)

```powershell
ul run examples\hello.ul
ul run examples\collections_demo.ul --check-leaks
```

Intermediate C files and temporary binaries are created in the OS temp directory and cleaned up automatically.

### Unit Tests (`ul test`)

Auto-discovers and runs all `fn test_*()` functions in a file or project with `-DU_CHECK_LEAKS` enabled by default:

```powershell
ul test src\lib.ul
ul test src\lib.ul --filter math
ul test src\lib.ul --no-check-leaks
```

### Static Checks, Formatting & Linting

```powershell
ul check examples\http_json_server.ul   # Lex, parse, type-, ownership-, & concurrency-check
ul fmt examples\hello.ul                # Print formatted source to stdout
ul fmt examples\hello.ul --write        # Format in place (operator/comment-safe)
ul lint examples\hello.ul               # Style & lint checks
```

### Package Management (`ul pkg`)

```powershell
ul pkg init my_app
ul pkg add <package> [version]
ul pkg install <package> [version]
ul pkg search <query>
ul pkg update
ul pkg publish
```

---

## 4. Platform-Specific Linking & Runtime Details

The `ul` driver automatically adds required platform libraries based on features detected in the compiled program:

| Program Feature | Windows Target | Linux / macOS Target |
|---|---|---|
| **`std.net` / `std.http`** (TCP & HTTP/1.1) | Automatically links `-lws2_32` (Winsock2) | Standard POSIX sockets (no extra flag) |
| **Native GUI (`ui` blocks)** | Compiles `runtime/gui/u_gui_native.c` and links `-lgdi32 -luser32` (Win32 HWND/GDI) | Compiles `runtime/gui/u_gui_native.c` and links `-ldl` (dynamic Wayland/X11/Cocoa via `dlopen`) |
| **`async` / `await` & `actor`s** | Uses Win32 `CRITICAL_SECTION` / `CONDITION_VARIABLE` + threads (no extra flag) | Automatically links `-pthread` |

### Runtime Leak Detection (`-DU_CHECK_LEAKS`)

Passing `--check-leaks` to `ul build` or `ul run` (or running `ul test`) compiles the generated C99 with `-DU_CHECK_LEAKS`. At program exit, the runtime verifies that every heap allocation made for owned `String`, `Box<T>`, `Vec<T>`, `HashMap<K, V>`, and async/actor structures has been deterministically freed, failing with a non-zero exit code if any allocation leaked.

### Relocating the GUI Runtime (`UL_RUNTIME_DIR`)

When compiling programs containing `ui` blocks, `ul` searches ancestors of its executable path for `runtime/gui/u_gui.h` and `runtime/gui/u_gui_native.c`. If you copy `ul.exe` outside the repository tree, set `UL_RUNTIME_DIR` to the path of the `runtime/` directory:

```powershell
$env:UL_RUNTIME_DIR = "D:\path\to\u-lang\runtime"
```

---

## 5. Debugging with `u-dap` and VS Code

`u-dap` implements the Debug Adapter Protocol over stdio (`Content-Length` framing):

1. Compiles the target `.ul` file with unoptimized DWARF debug symbols (`-g -O0`) using the detected C99 toolchain (`UL_CC`, `zig cc`, `gcc`, or `clang`).
2. Attaches `gdb --interpreter=mi2` (or `lldb-mi`) when available on `PATH`, providing breakpoints, stepping, stack frames, local/argument inspection, and DAP `"evaluate"` hover/watch expressions.
3. If neither `gdb` nor `lldb-mi` is installed on `PATH`, `u-dap` cleanly falls back to running the compiled debug binary directly and streaming its output and exit code.

To debug from VS Code, use the extension in `editors/vscode/` (which registers the `u` debugger type, F5 launch configuration provider, and the `u.dap.path` setting pointing to `u-dap.exe`).

---

## 6. Troubleshooting

- **`no C compiler found: install 'zig', 'gcc', or 'clang' (or set UL_CC)`**
  Install MSYS2/MinGW64 (`gcc`), LLVM (`clang`), or Zig (`zig`), add it to `PATH`, or set `$env:UL_CC = "C:\path\to\gcc.exe"`.
- **`GUI runtime not found (expected runtime/gui/u_gui.h & u_gui_native.c; set UL_RUNTIME_DIR)`**
  Run `ul` from the repository's `target/` directory or set `UL_RUNTIME_DIR` to your `u-lang/runtime` folder.
- **Headless / CI GUI testing on Windows or Linux without a display**
  Run the compiled GUI binary with `$env:U_GUI_HEADLESS = "1"` (and optionally `$env:U_GUI_OUTPUT_PPM = "frame.ppm"`). See [FFI_AND_GUI_GUIDE.md](FFI_AND_GUI_GUIDE.md) for full GUI details.

---

## Related Documentation

- [SPEC.md](SPEC.md) — Language specification (`0.2.0-alpha`)
- [UL_TOML_SPEC.md](UL_TOML_SPEC.md) — Manifest and lockfile specification
- [FFI_AND_GUI_GUIDE.md](FFI_AND_GUI_GUIDE.md) — C FFI (`extern "C"`) and Native GUI DSL reference
- [MOBILE_AND_WASM_GUIDE.md](MOBILE_AND_WASM_GUIDE.md) — Freestanding WebAssembly and Android/iOS templates
