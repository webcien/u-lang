# C FFI & Native GUI Guide

**Version:** `0.2.0-alpha`

This guide documents U-Lang's implemented C Foreign Function Interface (`extern "C"`) and zero-dependency Native GUI DSL (`ui` blocks).

---

## Part 1: C Foreign Function Interface (FFI)

U-Lang compiles to ISO C99, making C interoperability direct and zero-overhead.

### Declaring External C Functions (`extern "C"`)

Declare C symbols inside an `extern "C" { ... }` block. Raw C pointers use the built-in `ptr` (`void*`) type, and C variadic functions are declared with a trailing `...`:

```u
extern "C" {
    fn malloc(size: i32) -> ptr;
    fn free(p: ptr);
    fn printf(format: ptr, ...) -> i32;
}

fn main() {
    unsafe {
        var buffer = malloc(100);
        printf("Allocated buffer at: %p\n", buffer);
        free(buffer);
    }
    return 0;
}
```

Key type rules enforced by `compiler/src/type_checker.rs`:

- **`ptr` and `str` compatibility:** String literals / `str` values (`const char*`) are accepted directly for `ptr` parameters in `extern "C"` calls.
- **`ptr` is `Copy`:** Raw pointers are trivially copied without move tracking; memory management for pointers returned from C (such as `malloc`/`free`) is the caller's responsibility.
- **No first-class `extern`/variadic values:** Attempting to use an `extern` or variadic function as a first-class `fn(...)` function value is rejected with diagnostic `E0301`.
- **Duplicate declarations:** Declaring the same `extern` symbol twice is rejected with `E0207`.

### `unsafe { ... }` Enforcement (`E0310`)

Every call to an `extern "C"` function must appear inside an `unsafe { ... }` block (or a closure enclosed in an `unsafe` block). Calling an `extern` function outside `unsafe` is a compile-time error (**`E0310`**):

```u
extern "C" {
    fn puts(s: ptr) -> i32;
}

fn main() {
    puts("missing unsafe"); // Error E0310: call to extern function 'puts' requires an 'unsafe { ... }' block
}
```

### Linking Standard & Third-Party C Libraries

- **Standard C library (`libc`):** Common standard library symbols (`printf`, `fprintf`, `sprintf`, `snprintf`, `puts`, `putchar`, `malloc`, `calloc`, `realloc`, `free`, `strlen`, `strcmp`, `strncmp`, `strcpy`, `memcpy`, `memmove`, `memset`, `exit`, `abort`) are already provided by the generated C99 headers, so `ul build` compiles and links them automatically with zero extra flags.
- **External C libraries:** Emit the generated C99 source with `--no-link` (or `--emit-c`) and link with your C99 compiler:

```bash
ul build app.ul --no-link -o app.c
gcc -std=c99 -O2 app.c -lsqlite3 -o app
```

See working examples in `examples/ffi_printf.ul` and `examples/ffi_malloc.ul`.

---

## Part 2: Native GUI DSL (`ui` Blocks)

U-Lang includes a built-in declarative `ui` DSL (`compiler/src/codegen/gui.rs`) backed by a pure ISO C99 immediate-mode runtime (`runtime/gui/u_gui.h` and `runtime/gui/u_gui_native.c`) with **zero third-party GUI dependencies**.

### Syntax & Entry Point

A `ui Name { ... }` block compiles into two C99 functions:

- `void u_render_ui_<Name>(u_gui_ctx_t* ctx)` — renders one frame of the widget tree
- `int32_t u_launch_ui_<Name>(void)` — creates the window/context, runs the platform event loop, and cleans up

If your `.ul` program defines a `ui` block and omits `fn main()`, the compiler automatically generates a `main()` that launches the first `ui` block.

```u
fn on_save_click() {
    print("Saved!");
}

ui profile_app {
    Container {
        title: "U-Lang Native GUI",
        width: 640,
        height: 480,
        background: "#0F172A",
        padding: 20,
        child: Column {
            spacing: 14,
            children: [
                Text {
                    content: "Live Preview (slot 0):",
                    fontSize: 18,
                    color: "#F8FAFC"
                },
                Text {
                    stateSlot: 0,
                    content: "Type below to update...",
                    fontSize: 16,
                    color: "#38BDF8"
                },
                ScrollView {
                    width: 600,
                    height: 220,
                    background: "#1E293B",
                    padding: 16,
                    spacing: 12,
                    children: [
                        TextField {
                            id: 0,
                            syncSlot: 0,
                            placeholder: "Enter your name...",
                            width: 480,
                            height: 36
                        },
                        Row {
                            spacing: 12,
                            children: [
                                Button {
                                    label: "Save",
                                    width: 140,
                                    height: 38,
                                    color: "#2563EB",
                                    onClick: on_save_click
                                }
                            ]
                        }
                    ]
                }
            ]
        }
    }
}
```

Build and run directly with `ul` — no external SDK or link script is required:

```bash
ul build examples/gui_interactive.ul
```

### Supported Widgets & Key Properties

| Widget | Purpose | Common Properties |
|---|---|---|
| **`Container`** | Box layout with optional background fill and single (`child`) or stacked (`children`) content | `title` (on root), `width`, `height`, `x`, `y`, `padding`, `spacing`, `background`/`color`, `child`, `children` |
| **`Column`** | Vertical linear layout | `width`, `height`, `padding`, `spacing`, `background`/`color`, `children` |
| **`Row`** | Horizontal linear layout | `width`, `height`, `padding`, `spacing`, `background`/`color`, `children` |
| **`ScrollView`** | Scrollable clipped viewport (`u_gui_begin_scroll` / `u_gui_end_scroll`) | `width`, `height`, `contentHeight`, `padding`, `spacing`, `background`/`color`, `children` |
| **`Text`** | Static or reactive text label | `content`/`text`, `fontSize`/`size`, `color`, `stateSlot` |
| **`Button`** | Clickable button wired to a zero-argument U function | `label`/`text`, `width`, `height`, `color`/`background`, `onClick` |
| **`TextField`** | Interactive text input (click focus, keyboard typing, backspace, caret) | `id`, `placeholder`, `width`, `height`, `syncSlot` |
| **`Spacer`** | Invisible layout spacer | `width`, `height` |

Colors accept `#RRGGBB` / `#RRGGBBAA` hex strings as well as named colors.

### Reactive 32-Slot State API

`runtime/gui/u_gui.h` provides **32 fixed-capacity reactive state slots** (`U_GUI_MAX_STATE_SLOTS = 32`, slots `0..31`) so widgets can update live without dynamic allocations or manual layout tearing:

- **`Text { stateSlot: N, content: "fallback" }`** lowers to `u_gui_draw_dynamic_text(ctx, N, x, y, font_size, color, "fallback")`, rendering the current value of slot `N` (or the fallback text if unset).
- **`TextField { syncSlot: N, ... }`** lowers to `u_gui_sync_textfield_to_state(ctx, textfield_id, N)`, syncing the `TextField`'s live UTF-8 buffer directly into state slot `N` so any `Text` bound to `stateSlot: N` updates as the user types.
- **C Runtime State Helpers (`runtime/gui/u_gui.h`):**
  - `u_gui_set_state_text(ctx, slot, text)` / `u_gui_get_state_text(ctx, slot)`
  - `u_gui_set_state_int(ctx, slot, value)` / `u_gui_get_state_int(ctx, slot)`
  - `u_gui_request_redraw(ctx)` — triggers immediate frame invalidation/repaint

### Platform Backends & Runtime Fallback

`runtime/gui/u_gui_native.c` implements native windowing across all three desktop OSes with zero compile-time GUI library dependencies:

| Platform | Backend Implementation | Link Flags (automatic via `ul`) |
|---|---|---|
| **Windows** | Native Win32 `HWND` + GDI (`StretchDIBits` framebuffer blit + ClearType GDI text + mouse/keyboard/wheel events) | `-lgdi32 -luser32` |
| **Linux** | Dynamic **Wayland** (`dlopen("libwayland-client.so.0")` + `xdg-shell` + double-buffered POSIX SHM `XRGB8888`) -> automatic fallback to dynamic **X11** (`dlopen("libX11.so.6")`) -> automatic fallback to **Headless** | `-ldl` |
| **macOS** | Dynamic **Cocoa** (`dlopen` AppKit + CoreGraphics) -> automatic fallback to **Headless** | `-ldl` |
| **All OSes (Headless / CI)** | Pure software RGB24 framebuffer + binary P6 PPM image exporter (`u_gui_save_ppm`) | None beyond platform default |

### Headless Mode & CI Rendering (`U_GUI_HEADLESS=1`)

Any U-Lang GUI binary can render deterministically without a display server (useful for automated tests, visual snapshots, and CI):

```bash
# Linux / macOS
U_GUI_HEADLESS=1 U_GUI_OUTPUT_PPM=snapshot.ppm U_GUI_SUMMARY=1 ./gui_interactive
```

```powershell
# PowerShell (Windows)
$env:U_GUI_HEADLESS = "1"
$env:U_GUI_OUTPUT_PPM = "snapshot.ppm"
$env:U_GUI_SUMMARY = "1"
.\gui_interactive.exe
```

| Environment Variable | Effect |
|---|---|
| `U_GUI_HEADLESS=1` | Forces the software RGB24 renderer to run one frame and exit cleanly without opening a window (`U_GUI_HEADLESS=verbose` also prints a render summary) |
| `U_GUI_OUTPUT_PPM=<path>` | Writes the rendered software RGB24 framebuffer as a binary P6 `.ppm` image |
| `U_GUI_SUMMARY=1` | Prints widget/framebuffer diagnostic summary to stdout |

---

## Related Documentation

- [SPEC.md](SPEC.md) — Core language syntax, types, and `unsafe` semantics
- [WINDOWS_NATIVE_COMPILER.md](WINDOWS_NATIVE_COMPILER.md) — Building and running `ul` on Windows, Linux, and macOS
- [MOBILE_AND_WASM_GUIDE.md](MOBILE_AND_WASM_GUIDE.md) — WebAssembly and Android/iOS integration
