# U-Lang v1.0 Release Readiness Checklist

Practical release gate checklist for tagging and publishing U-Lang `v1.0.0`.
Every required item must be checked off (with CI run URLs, commit SHAs, or device notes) before promoting a release candidate to stable.

Related references: [ABI_STABILITY.md](ABI_STABILITY.md) · [ERROR_CODES.md](ERROR_CODES.md) · [MOBILE_AND_WASM_GUIDE.md](MOBILE_AND_WASM_GUIDE.md) · [RASPBERRY_PI_VALIDATION.md](RASPBERRY_PI_VALIDATION.md) · [UL_TOML_SPEC.md](UL_TOML_SPEC.md) · [CI workflow](../.github/workflows/test.yml)

---

## 1. Automated CI Gates

All jobs in [`.github/workflows/test.yml`](../.github/workflows/test.yml) must be green on the release commit across `ubuntu-latest`, `windows-latest`, and `macos-latest`:

- [ ] **Workspace & C99 Runtimes** (`compiler`):
  - [ ] `cargo check --workspace --all-targets` passes with `RUSTFLAGS="-D warnings"`.
  - [ ] `cargo test --workspace` passes (unit tests + native E2E tests with `-Werror` and `-DU_CHECK_LEAKS`).
  - [ ] Strict C99 compilation (`-std=c99 -Wall -Wextra -Werror`) succeeds for `runtime/actor_runtime.c` and `runtime/gui/u_gui_native.c`.
  - [ ] Negative ownership examples (`examples/ownership_test_fail.ul`, `examples/ownership_test_immut.ul`) are rejected.
  - [ ] Headless GUI smoke test (`U_GUI_HEADLESS=1`) produces the expected 1,440,015-byte 800×600 P6 PPM output.
- [ ] **ASan + UBSan Verification** (`asan-ubsan-verify`):
  - [ ] Representative examples (`hello`, `generics_adt`, `functional_closures`, `stdlib_usage`, `tuples_demo`, `actor_counter`, `async_concurrent`) compile and run cleanly with `-fsanitize=address,undefined`, `detect_leaks=1`, and `halt_on_error=1`.
- [ ] **WebAssembly & WASI** (`cross-targets` + `wasi-verify`):
  - [ ] `wasm32-freestanding` strict C99 check passes via Zig `0.13.0`.
  - [ ] `wasm32-wasi` examples (`hello`, `tuples_demo`, `functional_closures`) compile with `--check-leaks` and execute under `wasmtime`.
- [ ] **RISC-V64 QEMU Emulation** (`riscv64-qemu-verify`):
  - [ ] `hello`, `arithmetic`, `tuples_demo`, and `functional_closures` cross-compile to static `riscv64-linux-musl` (`-DU_CHECK_LEAKS`) and pass under `qemu-riscv64`.
- [ ] **RV32I / RV32E Bare-Metal** (`rv32i-baremetal-verify`):
  - [ ] `hello_rv32.ul` (`--heap-bytes 4096`) and `rv32e_no_alloc.ul` (`--profile embedded-no-alloc`) emit valid C99 and compile freestanding objects via Zig.
  - [ ] `examples/functional_closures.ul` is rejected under `--profile embedded-no-alloc` with `E0701`.
- [ ] **Documentation & `README.md` Blocks** (`ai-tooling-verify`):
  - [ ] `docs/ul.toml.schema.json` parses cleanly and relative links in `llms.txt` and `docs/README.md` resolve.
  - [ ] All fenced `u`/`ul`/`ulang` code blocks in `README.md` pass `ul check`.
  - [ ] `ul explain` JSON outputs, `ul mcp` stdio contract (8 tools, 4 resources), `ul fix`, `ul clean`, and `ul new` templates (`cli`, `lib`, `web-app`, `gui`, `embedded`) pass.
- [ ] **Standard Library 22-Module Check** (`ai-tooling-verify`):
  - [ ] All 22 `stdlib/*.ul` modules pass `ul check` (including `aead`, `bytes`, `crypto`, `ed25519`, `kv`, `log`, `regex`, and `sync`).
  - [ ] `ul test examples/stdlib_usage.ul` and `--check-leaks` smoke runs pass.
  - [ ] `ul doc stdlib --format json` returns all 22 modules with `schema_version: 1`.
  - [ ] Review and clear any CI `::warning::` annotations for stdlib items missing doc comments prior to final release notes.
- [ ] **Mobile Scaffolding Smoke** (`ai-tooling-verify`):
  - [ ] `ul new smoke_android --template android` generates a valid project and `src/main.ul` passes `ul check`.
  - [ ] `ul new smoke_ios --template ios` generates a valid project and `src/main.ul` passes `ul check`.
- [ ] **Binary Size Regression Check** (`ai-tooling-verify`):
  - [ ] Inspect the `Binary Sizes` table in `$GITHUB_STEP_SUMMARY` (`ul` binary + compiled `examples/hello.ul`) and confirm no unexplained growth versus the previous tag.
- [ ] **Packaging & Secondary Tooling**:
  - [ ] `linux-deb-verify` produces valid `x86_64` and `aarch64` `.deb` artifacts (`dpkg-deb --info` / `--contents`).
  - [ ] `tooling` checks VS Code extension (`tsc --noEmit`, `npm run compile`) and `examples/wasm-browser/u-wasm-glue.js`.
  - [ ] `llvm-ir-verify` emits and assembles `examples/arithmetic.ul` with `llc`.
  - [ ] `ios-simulator-verify` compiles examples and `runtime/actor_runtime.c` against the iOS Simulator SDK.

---

## 2. Binary Signing & Provenance

- [ ] **Windows Authenticode signing:**
  - [ ] Sign `ul.exe`, `u-lsp.exe`, and `u-dap.exe` using `signtool` or `osslsigncode` with an OV/EV code-signing certificate and RFC 3161 timestamp server.
  - [ ] Verify signature and timestamp chain (`signtool verify /pa /v` or `osslsigncode verify`).
- [ ] **macOS signing & notarization:**
  - [ ] Sign `ul`, `u-lsp`, and `u-dap` (`codesign --force --options runtime --timestamp --sign "<Developer ID>"`).
  - [ ] Submit release archive to Apple notary service (`xcrun notarytool submit --wait`), staple ticket where applicable (`xcrun stapler staple`), and verify with `codesign --verify --strict --verbose=2` and `spctl --assess`.
- [ ] **Checksums (`SHA256SUMS.txt`):**
  - [ ] Generate `SHA256SUMS.txt` covering every release tarball, zip, `.deb`, and standalone binary.
  - [ ] Publish detached signature or attestation over `SHA256SUMS.txt` and document verification commands in release notes.
- [ ] **SLSA / reproducible builds:**
  - [ ] Record exact Rust toolchain version, pinned Zig version (`0.13.0`), target triples, and Cargo lockfile hash in build metadata.
  - [ ] Generate build provenance attestations (SLSA Level 2+ via GitHub Artifact Attestations or Cosign/Sigstore) for all release archives.
  - [ ] Run a rebuild check on clean Linux CI comparing artifact SHA-256 hashes (or document any remaining non-determinism).
- [ ] **`ul.lock` signatures & supply chain:**
  - [ ] Verify `ul.lock` re-hashes cached package artifacts and rejects tampered tarballs.
  - [ ] Sign published stdlib/plugin packages and verify Ed25519/Sigstore signatures in `ul.lock` (or explicitly document signing status in v1.0 release notes if deferred to `v1.1`).
  - [ ] Confirm zero plaintext secrets, keystores (`*.keystore`, `*.jks`), `.pdb`, or build artifacts in git history and release bundles.

---

## 3. Real Hardware / Emulator Validation Matrix

Complete before tagging `v1.0.0` (log OS version, hardware/ABI, toolchain version, and result):

| Target / Environment | Required Checks | Status | Notes / Date |
|---|---|---|---|
| **Android (emulator + physical device)** | `ul new --template android`, `ul package` APK/AAB with NDK `.so` (`arm64-v8a`, `x86_64`) and WASM payload, install via `adb`, verify runtime launch, logcat, and zero crashes | [ ] | |
| **iOS Simulator + physical device (Xcode)** | `ul new --template ios`, Xcode build linking `CUApp` / `mobile_entry.c`, launch on Simulator (`arm64`) and signed physical iPhone, verify lifecycle hooks and console output | [ ] | |
| **ARM64 Linux / Raspberry Pi** | Execute steps in [RASPBERRY_PI_VALIDATION.md](RASPBERRY_PI_VALIDATION.md) (`examples/rpi_hardware_check.ul` static `aarch64-linux-musl` + `.deb` install/remove) | [ ] | |
| **RISC-V64 Linux (hardware or full VM)** | Run static `riscv64-linux-musl` binaries (`hello`, `arithmetic`, `tuples_demo`, `functional_closures`, `stdlib_usage`) on a real RV64 board or full Linux VM and confirm zero leak warnings | [ ] | |
| **Linux `WebKitGTK`** | Build and launch a WebView/hybrid sample on Ubuntu/Debian with `WebKitGTK`, verifying JS ↔ native/WASM IPC round-trip, resize, UTF-8 input, and clean exit | [ ] | |

*(Optional pre-release bonus: validate one desktop GPU/HiDPI scaling check on Windows `WebView2` and macOS `WKWebView`.)*

---

## 4. Public Registry Launch Checklist (`u-registry`)

Verify every operational control before opening `packages.u-lang.dev` to external traffic:

- [ ] **TLS termination & transport security:**
  - [ ] Run `u-registry` behind a hardened TLS reverse proxy (Caddy/nginx/ALB) enforcing TLS 1.2+/1.3, HSTS, and redirecting HTTP → HTTPS.
  - [ ] Bind `u-registry` to loopback/private network only (`--bind 127.0.0.1:<port>`).
- [ ] **Token & auth hardening (`UL_REGISTRY_TOKENS_FILE`):**
  - [ ] Configure scoped per-publisher/CI tokens loaded via `UL_REGISTRY_TOKENS_FILE` (or verify migration from the current single `UL_REGISTRY_TOKEN` / `--token` env/flag before enabling multi-user publishing).
  - [ ] Store token files outside the repo with `0600` permissions; verify constant-time comparison and documented rotation/revocation procedure.
  - [ ] Confirm unauthenticated `PUT`/`POST` requests return `401` and unauthorized package scopes return `403`.
- [ ] **Rate limits & abuse protection:**
  - [ ] Enforce per-IP and per-token rate limits on publish, search, and tarball download endpoints.
  - [ ] Configure max request body / tarball upload size limits at both proxy and server layers.
  - [ ] Confirm yank/deprecation flow prevents broken builds while warning consumers.
- [ ] **Audit logging & rotation:**
  - [ ] Emit structured audit events for publish, yank, auth failure, and token changes (timestamp, actor/token ID, package, version, SHA-256, source IP).
  - [ ] Configure `logrotate` / managed log shipping with retention policy and alerting on sustained `401`/`403`/`5xx` spikes.
- [ ] **Backups & recovery:**
  - [ ] Automate daily encrypted backups of package tarballs and registry index/database to off-host object storage.
  - [ ] Execute a timed restore drill into a staging instance and verify tarball SHA-256 integrity after restore.
  - [ ] Verify graceful shutdown (`SIGTERM`/`SIGINT`) and health check endpoint monitoring with restart policy.

---

## 5. Final Go / No-Go Sign-Off

- [ ] Version numbers updated consistently across workspace `Cargo.toml`, `docs/`, and CLI `--version`.
- [ ] `CHANGELOG.md` / release notes reviewed (known limitations, experimental status of LLVM IR, supported targets).
- [ ] Release tag pushed, GitHub Release published with signed archives + `SHA256SUMS.txt`.
- [ ] Post-release smoke install verified from a clean environment (`ul --version`, `ul new`, `ul check`, `ul test`).
