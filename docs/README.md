# U-Lang Documentation (`0.2.0-alpha`)

Welcome to the documentation for **U-Lang `0.2.0-alpha`**. Every guide in this directory reflects the implemented and verified compiler, runtime, and tooling in this repository.

## Core Documentation

| Document | Description |
|---|---|
| [SPEC.md](SPEC.md) | Complete language specification: syntax, types, `Copy`/`Move` ownership & CFG borrow checking, generics & trait bounds, stdlib modules, `async`/`await`, actors, and compilation targets |
| [UL_TOML_SPEC.md](UL_TOML_SPEC.md) | Package manifest (`ul.toml`), SemVer 2.0.0 solver, deterministic `ul.lock` SHA-256 verification, build profiles, and target-specific dependencies |
| [WINDOWS_NATIVE_COMPILER.md](WINDOWS_NATIVE_COMPILER.md) | Prerequisites, workspace build (`ul`, `u-lsp`, `u-registry`, `u-dap`), CLI reference, Windows/Linux/macOS linking, `-DU_CHECK_LEAKS`, and `u-dap` debugging |
| [FFI_AND_GUI_GUIDE.md](FFI_AND_GUI_GUIDE.md) | C FFI (`extern "C"`, `ptr`, variadics, `unsafe` enforcement `E0310`) and the zero-dependency Native GUI DSL (`ui` blocks, 32-slot reactive state, Win32/Wayland/X11/Cocoa/headless PPM) |
| [MOBILE_AND_WASM_GUIDE.md](MOBILE_AND_WASM_GUIDE.md) | Zero-libc `wasm32-freestanding` WebAssembly backend + browser glue, and Android (AGP 8/Gradle/CMake/JNI) & iOS (SwiftPM/`XCFramework`) mobile templates |

## Historical Archive

- [`archive/`](archive/) and [`proposals/`](proposals/) contain historical pre-rebuild documents, early design proposals, and superseded `v0.9` / `v1.x` write-ups (including legacy Skia integration drafts). They are preserved strictly for historical reference and do **not** describe `0.2.0-alpha`.
