# U-Lang Documentation (`1.0.0-rc.1`)

Welcome to the documentation for **U-Lang `1.0.0-rc.1`**. Every guide in this directory reflects the implemented compiler, runtime, and tooling in this repository.

## Core Documentation

| Document | Description |
|---|---|
| [SPEC.md](SPEC.md) | Complete language specification: syntax, types, `Copy`/`Move` ownership & CFG borrow checking, generics & trait bounds, stdlib modules, `async`/`await`, actors, and compilation targets |
| [ABI_STABILITY.md](ABI_STABILITY.md) | Formal `v1.0` ABI stability specification: SemVer guarantees, C99 primitive/composite layouts, fat pointers, `extern "C"` FFI boundaries, and `wasm32-freestanding` ABI |
| [UL_TOML_SPEC.md](UL_TOML_SPEC.md) | Package manifest (`ul.toml`), SemVer 2.0.0 solver, deterministic `ul.lock` SHA-256 verification, build profiles, and target-specific dependencies |
| [WINDOWS_NATIVE_COMPILER.md](WINDOWS_NATIVE_COMPILER.md) | Prerequisites, workspace build (`ul`, `u-lsp`, `u-registry`, `u-dap`), CLI reference, Windows/Linux/macOS linking, `-DU_CHECK_LEAKS`, and `u-dap` debugging |
| [FFI_AND_GUI_GUIDE.md](FFI_AND_GUI_GUIDE.md) | C FFI (`extern "C"`, `ptr`, variadics, `unsafe` enforcement `E0310`) and the zero-dependency Native GUI DSL (`ui` blocks, 32-slot reactive state, Win32/Wayland/X11/Cocoa/headless PPM) |
| [MOBILE_AND_WASM_GUIDE.md](MOBILE_AND_WASM_GUIDE.md) | Zero-libc `wasm32-freestanding` WebAssembly backend + browser glue, and Android (AGP 8/Gradle/CMake/JNI) & iOS (SwiftPM/`XCFramework`) mobile templates |
| [RASPBERRY_PI_VALIDATION.md](RASPBERRY_PI_VALIDATION.md) | Quick hardware validation checklist and ARM64 Linux (`aarch64-linux-musl`) packaging guide for Raspberry Pi |
| [STUDIO_AND_MULTIPLATFORM_ROADMAP.md](STUDIO_AND_MULTIPLATFORM_ROADMAP.md) | Roadmap for the unified multiplatform CLI (`ul package`, `ul studio`) and desktop/mobile/web distribution |
| [MEMORY_MODEL_ADR.md](MEMORY_MODEL_ADR.md) | Architecture Decision Record confirming **no global GC**, ownership + CFG borrow checking, and official Arena/Index patterns ([`examples/arena_demo.ul`](../examples/arena_demo.ul)) |
| [MEMORY_BENCH_HARMONY_SELFHOST_ROADMAP.md](MEMORY_BENCH_HARMONY_SELFHOST_ROADMAP.md) | Prioritized roadmap covering no-GC architecture, memory verifier tests, benchmarks vs Rust/C/Go, HarmonyOS NEXT (`.hap`), and self-hosting (Stage 0–3) |

## AI & Machine-Readable References

| Document | Description |
|---|---|
| [CHEATSHEET.md](CHEATSHEET.md) | Concise single-page syntax, types, ownership, stdlib, and CLI quick reference |
| [ERROR_CODES.md](ERROR_CODES.md) | Reference catalog of compiler diagnostic codes (`E0xxx`) and common fixes |
| [ul.toml.schema.json](ul.toml.schema.json) | JSON Schema for validating `ul.toml` package manifests |
| [../llms.txt](../llms.txt) | Compact repository and language index for LLM and automation tooling |
| [../AGENTS.md](../AGENTS.md) | Repository conventions, build/test commands, and guardrails for automated coding tools |

## Historical Archive

- [`archive/`](archive/) and [`proposals/`](proposals/) contain historical pre-rebuild documents, early design proposals, and superseded `v0.9` / `v1.x` write-ups (including legacy Skia integration drafts). They are preserved strictly for historical reference and do **not** describe `1.0.0-rc.1`.
