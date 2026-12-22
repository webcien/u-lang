# U-Lang RV32I Bare-Metal Reference Template

Minimal freestanding `RV32I` (`ilp32`, no M/A/F/D/C extensions) board template targeting QEMU's `virt` machine (`-M virt -bios none -nographic`).

## Files

- `hello_rv32.ul` — Pure integer U-Lang program (Fibonacci loop + bitwise checksum + `main()`).
- `crt0.S` — Minimal RV32I startup (`_start`, `gp`, `sp`, `.data` copy, `.bss` zero, `call main`, `wfi` halt loop).
- `link.ld` — Linker script mapping 128 KiB RAM at `0x80000000` and exporting `_stack_top`, `__bss_start`, `__bss_end`, `__data_start`, `__data_end`, `__data_load`, and `__global_pointer$`.

## 1. Emit Bare-Metal Freestanding C99

Use `WasmCGenerator::with_config` with `FreestandingConfig::bare_metal(heap_bytes)` (from `compiler/src/codegen/wasm.rs`):

```rust
use u_compiler::codegen::wasm::{FreestandingConfig, WasmCGenerator};

let c_source = WasmCGenerator::with_config(
    &type_info,
    &drop_plan,
    FreestandingConfig::bare_metal(4096), // pass 0 for zero static SRAM heap
)
.generate(&program);
std::fs::write("hello_rv32.c", c_source)?;
```

Key bare-metal differences from `wasm32-freestanding`:

- `u_host_log` is declared `__attribute__((weak))` and guarded with `if (u_host_log) u_host_log(ptr, len);`, so binaries link and run safely with no UART driver.
- Entry point is `int32_t main(void)` with no WASM `export_name` attribute.
- `U_HEAP_SIZE` defaults to `heap_bytes` and can be overridden with `-DU_HEAP_SIZE=<bytes>u`. Passing `heap_bytes: 0` omits the static heap array completely.
- `U_TRAP()` executes `ebreak` followed by an infinite loop on `__riscv`.
- `enable_float_fmt: false` stubs `u_print_f64`, `u_float_to_string`, and `u_str_parse_f64` to avoid pulling in 64-bit IEEE-754 soft-float routines.

## 2. Cross-Compile & Link

### Option A: Zig CC (`zig cc`)

```sh
zig cc -target riscv32-freestanding -mcpu=baseline_rv32-m-a-f-d-c \
  -Os -ffreestanding -nostdlib -nostartfiles \
  -ffunction-sections -fdata-sections -Wl,--gc-sections \
  -T link.ld crt0.S hello_rv32.c \
  -o hello_rv32.elf
```

To override the heap size at C compile time (when emitted with `heap_bytes > 0`):

```sh
zig cc -target riscv32-freestanding -mcpu=baseline_rv32-m-a-f-d-c \
  -Os -ffreestanding -nostdlib -nostartfiles -DU_HEAP_SIZE=2048u \
  -ffunction-sections -fdata-sections -Wl,--gc-sections \
  -T link.ld crt0.S hello_rv32.c \
  -o hello_rv32.elf
```

### Option B: Clang + LLD (`clang`)

```sh
clang --target=riscv32-unknown-elf -march=rv32i -mabi=ilp32 \
  -Os -ffreestanding -nostdlib -nostartfiles \
  -ffunction-sections -fdata-sections \
  -fuse-ld=lld -Wl,--gc-sections \
  -T link.ld crt0.S hello_rv32.c \
  -o hello_rv32.elf
```

> **Note:** `u_print_i64` uses 64-bit unsigned division/modulo (`/` and `%` by `10`). If your `clang` toolchain links with `-nostdlib` without a bundled `compiler-rt`/`libgcc` runtime for `__udivdi3`/`__umoddi3`, pass `-lclang_rt.builtins-riscv32` or `-lgcc` (or omit `print(...)` calls for zero-dependency integer firmware).

## 3. Run on QEMU

```sh
qemu-system-riscv32 -M virt -bios none -nographic -kernel hello_rv32.elf
```

Exit QEMU with `Ctrl-A` followed by `X`.

## 4. Optional UART Driver Override (`u_host_log`)

To see `print(...)` output over QEMU's `virt` NS16550A UART (`0x10000000`), compile and link a small `uart.c`:

```c
#include <stdint.h>

void u_host_log(const char *ptr, uint32_t len) {
    volatile uint8_t *uart = (volatile uint8_t *)0x10000000u;
    for (uint32_t i = 0u; i < len; i++) {
        *uart = (uint8_t)ptr[i];
    }
    *uart = (uint8_t)'\n';
}
```
