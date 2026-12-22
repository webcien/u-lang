# U-Lang v1.0 ABI Stability Specification

**Status:** Release Candidate (`1.0.0-rc.1`)  
**Last Updated:** December 21, 2026  
**Applies To:** Primary ISO C99 backend (`compiler/src/codegen/c.rs`) and Freestanding WASM32 backend (`compiler/src/codegen/wasm.rs`)

This document formally specifies the Application Binary Interface (ABI) for U-Lang `v1.0`. It defines the binary layout, calling conventions, ownership boundaries, and SemVer stability guarantees required when interoperating with C libraries, embedding U-Lang modules, or hosting freestanding WebAssembly artifacts.

---

## 1. Version & Stability Guarantees

U-Lang adheres to [Semantic Versioning 2.0.0](https://semver.org/spec/v2.0.0.html) for its public ABI:

| Stability Tier | Scope | Guarantee in `1.x` |
|----------------|-------|--------------------|
| **Stable** | ISO C99 backend primitive mappings, `struct` natural alignment, `tuple` (`u_tup_{M}`), tagged `enum` layout, `&dyn Trait` / `&mut dyn Trait` fat pointers, inline-env closure structs (`u_fn_{M}`), `extern "C"` FFI boundary contract, and `wasm32-freestanding` host/guest ABI. | No breaking layout or calling-convention changes in `1.x.y` patch or minor releases. Breaking changes require a `2.0.0` major version bump. |
| **Unstable / Internal** | Mangled monomorphized helper symbol names, internal async state-machine frame layouts (`u_sm_*`), actor mailbox internals, and `U_CHECK_LEAKS` instrumentation structs. | May change between minor or patch releases; external callers must not rely on these layouts. |
| **Experimental** | Textual LLVM IR backend (`--emit-llvm`, `.ll`) and cross-target toolchains pending real hardware/SDK validation (`riscv64-linux-musl`, `aarch64-linux-android`). | Explicitly exempt from `1.0` ABI freeze until graduated in a future release. |

During the `1.0.0-rc.*` release-candidate phase, only critical correctness or documentation fixes may adjust the stable surface prior to final `1.0.0`.

---

## 2. Primitive Type Representation

All primitive types lower directly to standard ISO C99 / `<stdint.h>` / `<stdbool.h>` types on the target platform:

| U-Lang Type | C99 Representation | Size / Alignment | Copy Semantics | Notes |
|-------------|--------------------|------------------|----------------|-------|
| `i32` | `int32_t` | 4 / 4 bytes | `Copy` | Two's-complement signed 32-bit integer |
| `i64` | `int64_t` | 8 / 8 bytes | `Copy` | Two's-complement signed 64-bit integer |
| `f64` | `double` | 8 / 8 bytes | `Copy` | IEEE 754 binary64 floating-point |
| `bool` | `bool` (`_Bool`) | 1 / 1 byte | `Copy` | Canonical values `0` (`false`) and `1` (`true`) |
| `void` | `void` | — | — | Return type only (no value representation) |
| `str` | `const char*` | `sizeof(void*)` | `Copy` | Borrowed NUL-terminated UTF-8 string literal / view |
| `String` | `char*` (heap-owned) | `sizeof(void*)` | `Move` | Heap-allocated NUL-terminated UTF-8 buffer owned by U-Lang; freed via deterministic `drop`/`free` |
| `ptr` | `void*` | `sizeof(void*)` | `Copy` | Raw untyped pointer; dereference requires `unsafe { ... }` |

Pointer width and natural alignment follow the target platform's C99 ABI (e.g., LP64 on Linux/macOS x86_64/ARM64, LLP64 on Windows x86_64, ILP32 on `wasm32-freestanding`).

---

## 3. Composite Layout

### 3.1 `struct` (`type`)

User-defined structs emit as standard C99 `struct` types using declaration order and **C99 natural alignment** (no implicit reordering or packing):

```c
typedef struct Point {
    int32_t x;
    int32_t y;
} Point;
```

- Field padding and total `sizeof`/`alignof` match the target C99 compiler's platform ABI.
- Generic structs (`type Pair<A, B>`) monomorphize into concrete C99 structs with the same field-order and natural-alignment rules.

### 3.2 `tuple` (`u_tup_{M}`)

Tuples are lowered to canonical C99 structs named `u_tup_{M}` (where `{M}` is the mangled element-type signature) with positional fields `f0`, `f1`, `f2`, ... in declaration order:

```c
typedef struct u_tup_{M} u_tup_{M};
struct u_tup_{M} {
    T0 f0;
    T1 f1;
    /* ... */
};
```

- Element ordering, padding, and alignment follow standard C99 natural alignment.
- Associated clone/drop helpers (`u_tup_clone_{M}`, `u_tup_drop_{M}`) manage deep cloning and deterministic per-field destruction for tuples containing owned values.

### 3.3 Tagged `enum`

Algebraic data types (`enum`) are lowered to a **tagged union** struct pairing an integer discriminant (`tag`) with a payload `union` holding one member per variant that carries data:

- The `tag` discriminant identifies the active variant in declaration order.
- Natural C99 alignment applies to both the `union` and the enclosing tagged struct.
- Variant payloads containing owned types (`String`, `Box<T>`, `Vec<T>`, `HashMap<K, V>`, nested owned structs/enums) are dropped deterministically based on the active `tag`.

---

## 4. Fat Pointers

### 4.1 Trait Objects (`&dyn Trait` / `&mut dyn Trait`)

Dynamic dispatch uses a two-word fat pointer pairing an erased data pointer with a pointer to a static, immutable vtable (`u_vtbl_Trait`):

```c
typedef struct u_vtbl_Trait {
    /* function pointers for each object-safe trait method */
} u_vtbl_Trait;

typedef struct u_dyn_Trait {
    void* data;
    const u_vtbl_Trait* vtable;
} u_dyn_Trait;
```

- For each concrete implementation `ImplType` of `Trait`, the compiler emits a static constant vtable instance:
  ```c
  static const u_vtbl_Trait u_vtbl_Trait__ImplType = { /* method thunks */ };
  ```
- Constructing `&dyn Trait` / `&mut dyn Trait` yields:
  ```c
  ((u_dyn_Trait){ (void*)(expr), &u_vtbl_Trait__ImplType })
  ```
- The fat pointer is non-owning: it borrows `data` according to U-Lang's borrow-checker lifetime rules and must never be freed directly through the `data` pointer.

### 4.2 Closure Fat Pointer (`u_fn_{M}`)

First-class functions (`fn(A, B) -> R`) and closures lower to a fixed-size, zero-heap value struct (`u_fn_{M}`, where `{M}` is the mangled signature) pairing a call function pointer with a 64-byte inline capture environment:

```c
typedef struct u_fn_{M} u_fn_{M};
struct u_fn_{M} {
    Ret (*call)(/* const void* env, params... */);
    uint64_t env[8];
};
```

- `env` holds up to 64 bytes (`8 * sizeof(uint64_t)`) of inline captured `Copy` values with 8-byte alignment.
- Non-capturing closures and top-level function items zero-initialize `.env = {0}` and set `.call = u_closure_{id}` (or the compatible wrapper).
- Non-`Copy` captures are rejected at compile time (`E0410`), keeping closure structs trivially copyable with no heap allocation or drop obligation.

---

## 5. `extern "C"` FFI Boundary Rules & Ownership Contract

1. **Calling Convention:** All functions declared inside `extern "C" { ... }` use the target platform's standard C calling convention (System V ABI on Linux/macOS, Microsoft x64 ABI on Windows, C ABI on `wasm32-freestanding`).
2. **`unsafe` Requirement:** Invoking any `extern "C"` function requires an explicit `unsafe { ... }` block.
3. **Variadic Functions:** C variadic declarations (e.g., `printf`) are supported according to C99 default argument promotions.
4. **Ownership & Drop Contract:**
   - **Caller retains ownership on borrow/view:** Passing `str` (`const char*`), `&T`, or `ptr` across `extern "C"` does **not** transfer ownership; the callee must not `free()` these pointers.
   - **No cross-allocator freeing:** Memory allocated by U-Lang's runtime (including `String` buffers, `Box<T>`, `Vec<T>`, `HashMap<K, V>`) must be freed by U-Lang's own drop/deallocation routines. Conversely, buffers allocated by external C libraries (`malloc`, etc.) must be released by the corresponding C destructor/free function.
   - **Owned return values:** If a C function returns a newly allocated `char*` that U-Lang treats as an owned `String`, it must be allocated with the same libc `malloc` allocator expected by `free` (and NUL-terminated UTF-8).
   - **Exception/panic safety:** Foreign C functions must not unwind/throw C++ exceptions across the U-Lang `extern "C"` boundary.

---

## 6. `wasm32-freestanding` Host/Guest ABI

The freestanding WebAssembly target (`--target wasm32-freestanding`) compiles with zero libc dependency and exposes the following stable host/guest interface:

### 6.1 Required Host Import

| Module | Name | Signature (C / WASM) | Description |
|--------|------|----------------------|-------------|
| `env` | `u_host_log` | `void u_host_log(const char* ptr, uint32_t len)` | Host-provided UTF-8 logging sink invoked by U-Lang `print` / logging helpers |

### 6.2 Guest Exports

| Export Name | Signature (C / WASM) | Description |
|-------------|----------------------|-------------|
| `u_main` | `int32_t u_main(void)` (or `void u_main(void)`) | Guest program entry point |
| `u_alloc` | `void* u_alloc(size_t n)` | Allocates `n` bytes from the guest coalescing free-list allocator (growing linear memory via `__builtin_wasm_memory_grow` as needed) |
| `u_dealloc` | `void u_dealloc(void* p)` | Returns a pointer previously obtained from `u_alloc` to the guest free list with coalescing |
| `u_heap_reset` | `void u_heap_reset(void)` | Resets the guest bump/free-list allocator state (for fast arena reset between host invocations) |

Hosts passing buffers into the guest must allocate via `u_alloc`, write into linear memory at the returned offset, and release via `u_dealloc` (or reset with `u_heap_reset` when no guest references remain alive).

---

## 7. Explicitly Experimental Surfaces in `v1.0.0-rc.1`

The following surfaces are present in `v1.0.0-rc.1` for evaluation and CI testing, but are **not** yet covered by the v1.0 ABI stability guarantee:

- **LLVM IR Backend (`--emit-llvm`, `.ll`):** Emits textual LLVM IR for experimentation and verification (including `TargetLayout` for 32/64-bit, compact primitives, actor field/method access, deref assign, const-to-const references, `FieldCall`, scalar/string `Clone`, and first-class function-value thunks — verified with Clang 23.1.7). Remaining gaps are limited to `Vec`/`HashMap` runtime methods, compound `const` initializers, and defensive fallback guards (15 active `; unsupported:` emit sites in `compiler/src/codegen/llvm.rs`), while `llvm-ir-verify` runs strictly in CI (`llc`/`clang` object compilation). The ISO C99 backend remains the sole production native backend for `1.0.0-rc.1`.
- **Cross-Targets Pending Real Hardware / SDK Validation:** `riscv64-linux-musl` and `aarch64-linux-android` (along with physical Android/iOS and ARM Linux device testing) compile in cross-target CI, but require real hardware/SDK runtime validation before receiving full v1.0 Tier-1 ABI guarantees.
