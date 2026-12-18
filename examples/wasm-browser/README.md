# U-Lang WebAssembly Browser Example (`wasm32-freestanding`)

This example compiles a U-Lang program (`hello.ul`) into a standalone, zero-libc WebAssembly binary (`hello.wasm`) and runs it in the browser using a tiny ES module host shim (`u-wasm-glue.js`).

## Build

From the repository root:

```sh
ul build examples/wasm-browser/hello.ul --target wasm32-freestanding -o examples/wasm-browser/hello.wasm
```

## Run in Browser

Because browsers restrict `fetch()` on `file://` URLs, serve the `examples/wasm-browser` directory with any static HTTP server:

```sh
python -m http.server 8080 --directory examples/wasm-browser
```

(or with Node.js: `npx serve examples/wasm-browser`)

Then open `http://localhost:8080` in your browser.

## Expected Output

```text
Hello from U-Lang on WebAssembly!
Computing Fibonacci numbers in freestanding WASM:
1
1
2
3
5
8
13
Sum of fib(1..8):
33
```

## Freestanding WASM ABI

Modules built with `--target wasm32-freestanding` require no WASI or libc runtime:

- **Import**: `env.u_host_log(ptr: i32, len: i32)` — receives UTF-8 byte slices in linear `memory` for `print(...)`.
- **Exports**:
  - `u_main() -> i32` — program entry point.
  - `u_alloc(size: i32) -> i32` / `u_dealloc(ptr: i32)` / `u_heap_reset()` — built-in linear heap allocator helpers.
  - `memory` — WebAssembly linear memory.
