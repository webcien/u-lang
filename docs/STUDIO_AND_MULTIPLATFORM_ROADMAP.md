# Roadmap: U-Lang Multiplatform CLI & U-Lang Studio (UI + IA)

Visión: pasar de un compilador con scripts individuales (como [build_apk.ps1](../apps/percentage-calc-android/build_apk.ps1)) a un **ecosistema unificado (CLI + UI)** capaz de crear, probar, firmar y distribuir aplicaciones para **Android, iOS, macOS, Windows, Linux, Web/WASM32 y (a futuro) HarmonyOS**, asistido por **modelos de IA vía API**.

---

## Arquitectura objetivo

```mermaid
flowchart TB
    subgraph UI["U-Lang Studio (UI amigable + pro)"]
        W["Asistente visual / Templates"]
        E["Editor + Preview en vivo"]
        AI["Panel IA (BYOK / Local API)"]
        REL["Centro de Firma & Releases"]
    end

    subgraph CLI["CLI unificada: ul"]
        NEW["ul new / ul app init"]
        DEV["ul dev / ul preview"]
        PKG["ul package --target ..."]
        SIGN["ul sign / ul keystore"]
        PUB["ul deploy / ul publish"]
        AICLI["ul ai (ask/fix/gen/test)"]
    end

    subgraph CORE["Base ya existente en el repo"]
        ULC["u_compiler (C99 / WASM32 / LLVM)"]
        LSP["u-lsp + u-dap"]
        PM["ul.toml + ul.lock + u-registry"]
        GUI["runtime/gui (Win32 / Wayland / X11 / Cocoa)"]
        HTTP["ureq + TLS (ya en Cargo.toml)"]
    end

    UI --> CLI
    CLI --> CORE
    AI --> HTTP
    E --> LSP
    PKG --> OUT["Salidas: .apk/.aab | .ipa/.app/.dmg | .exe/.msix | .AppImage/.deb | .html+.wasm | .hap"]
```

---

## Ventaja actual: lo que ya existe y se reutiliza

| Pieza | Estado actual | Uso en este roadmap |
|---|---|---|
| `ul` + `u_compiler` | ✅ Listo (`1.0.0-rc.1`) | Compilación C99, WASM32 freestanding y LLVM IR |
| `apps/percentage-calc-android/build_apk.ps1` | ✅ Funcionando en Android real | Base exacta para `ul package --target android` (`aapt2` + `javac` + `d8` + `zipalign` + `keytool` + `apksigner`) |
| `runtime/gui/` | ✅ Win32, Wayland, X11, Cocoa | Base para apps nativas y para el propio **U-Lang Studio** |
| `examples/wasm-browser/u-wasm-glue.js` | ✅ Base lista | Base para `ul package --target web` (sitios web / PWA) |
| `u-lsp` y `u-dap` | ✅ Listos | Autocompletado, diagnósticos, hover, rename y depuración en la UI |
| `ureq` (TLS) + `serde_json` | ✅ Ya en `Cargo.toml` | Cliente HTTP cero-nuevas-deps para conectar APIs de IA |
| `mobile/android/` y `mobile/ios/` | ✅ Plantillas listas | Base para proyectos móviles nativos con puente C/JNI/Obj-C |

---

## Plan por fases

### Fase 0 — Esquema de configuración en `ul.toml` *(✅ implementada)*
Extender `ul.toml` con secciones declarativas opcionales para que **un solo proyecto** sepa cómo empaquetarse en cualquier plataforma:

```toml
[package]
name = "percentage-calc"
version = "1.0.0"

[app]
display_name = "Calculation Percentage"
id = "dev.ulang.percentcalc"
icon = "assets/icon.png"
entry = "src/main.ul"

[app.android]
min_sdk = 24
target_sdk = 35
version_code = 1
keystore = "env:UL_ANDROID_KEYSTORE"   # nunca guardar rutas/claves en git
alias = "env:UL_ANDROID_ALIAS"

[app.ios]
bundle_id = "dev.ulang.percentcalc"
min_ios = "15.0"

[app.web]
base_path = "/"
pwa = true
mode = "wasm-ui"                       # o "static-site"

[ai]
provider = "openai-compatible"         # funciona con OpenAI, Gemini, Anthropic proxy, Ollama, LM Studio
endpoint = "https://api.openai.com/v1"
model = "default"
api_key_env = "UL_AI_API_KEY"
```

**Entregable:** parser/validador en `compiler/src/package_manager.rs` + comando `ul app doctor` (detecta automáticamente JDK, Android SDK/`build-tools`, Zig, Clang/LLVM, Xcode, herramientas Linux).

---

### Fase 1 — CLI de Android sin depender de PowerShell ni Android Studio *(✅ implementada — APK CLI)*
Portar la lógica probada de [build_apk.ps1](../apps/percentage-calc-android/build_apk.ps1) a Rust multiplataforma dentro de `compiler/src/packager/android.rs`:

- `ul keystore create --out release.keystore --alias mykey` (wrapper de `keytool`).
- `ul keystore info --ks release.keystore` (muestra huella SHA-256 y expiración).
- `ul package --target android-apk [--release]` (ejecuta `aapt2` → `javac` → `d8` → `zipalign` → `apksigner`, sin necesitar PowerShell ni Android Studio abierto).
- `ul package --target android-aab` (Android App Bundle para Google Play).
- `ul deploy --target android` (`adb install -r` + `am start` + `adb logcat` filtrado por `package`).
- **Auto-incremento seguro de `versionCode`** y soporte de **código U-Lang compilado a WASM32 o `.so` nativo** (cuando haya NDK disponible).
- Generación automática de íconos en todas las densidades (`mipmap-mdpi` .. `xxxhdpi`) a partir de un único `icon.png`.

> [!IMPORTANT]
> **Seguridad de firmas:** `ul keystore create` debe verificar que `.gitignore` ignore `*.keystore` / `*.jks` y leer contraseñas en orden: variable de entorno (CI) → almacén de credenciales del SO (cuando esté disponible) → prompt oculto en terminal. Nunca guardar claves en texto plano en `ul.toml`, ni en logs, ni pasarlas a procesos hijos ni al JavaScript de un WebView.

---

### Fase 2 — Web / Sitios Web y PWAs *(✅ implementada — packager web/PWA + `ul dev`)*
Aprovechar el backend `wasm32-freestanding` ya validado (con free-list allocator + `memory.grow`):

- `ul new --template web-app` / `--template static-site`
- `ul package --target web`:
  - Compila el código U-Lang a `.wasm` (`zig cc -target wasm32-freestanding`).
  - Genera `dist/` listo para subir a **cualquier hosting compartido Apache**, Netlify, Vercel, GitHub Pages o Cloudflare Pages:
    - `index.html`
    - `app.wasm`
    - `u-wasm-glue.js`
    - `manifest.webmanifest` + `sw.js` (si `pwa = true`, funciona 100% offline).
    - `.htaccess` opcional para MIME `application/wasm` en Apache.
- `ul dev --target web`: servidor HTTP local en Rust con recarga automática (*hot reload*) al guardar cambios.
- **DSL/componentes web en U-Lang** (opcional en subfase 2b): compilar vistas `ui { ... }` a DOM/Canvas sobre WASM32 para compartir interfaz entre móvil, escritorio y web.

---

### Fase 3 — Escritorio: Windows y Linux *(✅ implementada — empaquetadores Windows y Linux)*
Empaquetado nativo listo para usuarios finales (sin que tengan que instalar Rust, C ni Zig):

| Plataforma | Comandos | Salidas y firma |
|---|---|---|
| **Windows** | `ul package --target windows` | `.exe` con ícono `.ico`, metadatos de versión y manifest (DPI-aware / sin consola en apps GUI); empaquetado opcional `.zip` / instalador `.msi` / `.msix`; firma **Authenticode** (`signtool.exe` o `osslsigncode`). |
| **Linux** | `ul package --target linux` | Binario estático (`musl`), `.desktop` + ícono, paquete **`.deb`** (Ubuntu/Debian/Raspberry Pi OS), **`.AppImage`** (portable) y opcional `.tar.gz`. |

---

### Fase 4 — Apple: macOS e iOS (3–5 semanas)
Requiere un entorno macOS con Xcode (local o runner `macos-latest` de GitHub Actions):

- **macOS (`--target macos`):**
  - Genera bundle `.app` (`Info.plist`, `Contents/MacOS/`, `Contents/Resources/` + ícono `.icns`).
  - Firma con `codesign`, empaqueta `.dmg` y soporta **notarización** (`xcrun notarytool`) para distribuir fuera de la App Store.
- **iOS (`--target ios-sim` / `--target ios`):**
  - Reutiliza `mobile/ios/` y el check ya activo en CI (`ios-simulator-verify`).
  - Compila framework/código U-Lang (`arm64-apple-ios-simulator` y `arm64-apple-ios`).
  - Firma con certificado y *provisioning profile*, genera `.ipa` exportable para TestFlight / App Store.
  - Despliegue directo a simulador (`xcrun simctl install/launch`) o dispositivo.

---

### Fase 5 — Integración de IA vía API *(✅ implementada — `ul ai`)*
Implementar un módulo limpio `compiler/src/ai_assistant.rs` usando **`ureq` + `serde_json`** (ya disponibles en el workspace, cero dependencias nuevas):

- **Compatible con múltiples proveedores** (interfaz unificada `OpenAI-compatible` + adaptadores):
  - APIs en la nube (OpenAI, Gemini, Anthropic vía adaptador, OpenRouter, etc.).
  - **Modelos locales 100% privados** (Ollama, LM Studio, vLLM en `http://localhost:11434/v1`).
- **Comandos CLI:**
  - `ul ai explain <archivo.ul>`: explica código o un error del compilador en español/inglés claro.
  - `ul ai fix <archivo.ul>`: compila/chequea, envía los diagnósticos reales (`E0301`, `E0401`, `E0407`, etc.) al modelo y propone un **diff** (nunca sobrescribe sin confirmación o `--apply`, y siempre **re-compila y valida** el parche).
  - `ul ai gen "<descripción>"`: genera código U-Lang o una pantalla/app completa desde un prompt.
  - `ul ai test <archivo.ul>`: genera tests unitarios/E2E con `ul test` y verifica que pasen con `--check-leaks`.
- **Contexto inteligente:** envía solo la firma/AST relevante y el resumen de `stdlib/` para ahorrar tokens y evitar alucinaciones de APIs que no existen en U-Lang.
- **Guardarraíl de calidad:** cualquier código generado por IA pasa automáticamente por `ul check` + `ul test --check-leaks` antes de marcarse como listo.

---

### Fase 6 — U-Lang Studio: UI ultra amigable y poderosa (5–8 semanas)
Construir **U-Lang Studio** como app de escritorio empaquetando una interfaz moderna sobre **WebView nativo del SO** (Win32 `WebView2` / `WebKitGTK` / `WKWebView`) + **backend Rust** conectado por JSON-RPC local a `ul`, `u-lsp` y `u-dap`, utilizando `Monaco` o `CodeMirror` para edición y diffs. Se debe probar pronto en **Linux (`WebKitGTK`)** frente a Windows (`WebView2`). Mantener el protocolo desacoplado permite evaluar `runtime/gui/` como alternativa de *dogfooding* a futuro.

#### Dos modos fluidos en la misma ventana (principiante ↔ profesional)

| Área | Modo Simple (principiantes / apps rápidas) | Modo Avanzado (proyectos complejos) |
|---|---|---|
| **Inicio** | Asistente visual de plantillas (Calculadora, App Móvil, Sitio Web, CLI, Juego 2D) | Workspace multi-módulo, `ul.toml`, `ul.lock`, features `#[cfg]` y monorepo |
| **Código / UI** | Diseñador visual arrastrar y soltar de bloques `ui { ... }` + vista previa instantánea | Editor completo con `u-lsp` (autocompletado `.0`/`.1`, hover, rename, goto-def, formatter, linter) |
| **Asistente IA** | Chat guiado: *"agrega un modo oscuro"*, *"convierte esto a app Android"* | Agente multi-archivo con vista de diffs, reparación automática de errores del compilador y generación de tests |
| **Depuración / Perf** | Consola limpia y botón *Ejecutar / Detener* | Depurador `u-dap` (breakpoints, variables, tuplas/enums formateados) + panel `ul profile` (tiempos y tamaño de binario) |
| **Publicación** | Asistente 1-clic: *Icono → Nombre → Plataforma → Crear APK/EXE/Web* | Gestor visual de keystores/certificados, perfiles `--release`/`--debug`, bump de versión y logs `adb`/`simctl` en vivo |

#### Módulos de pantalla recomendados
1. **Barra superior minimalista:** selector de proyecto, selector de plataforma destino (`Android`, `iOS`, `macOS`, `Windows`, `Linux`, `Web`, `HarmonyOS`), botón **Run**, botón **Build/Package**.
2. **Barra lateral:** Archivos, Paquetes (`ul.toml` / `u-registry`), UI/Widgets, Firma y Releases.
3. **Área central:** pestañas de Editor / Diseñador Visual / Diff de IA / Vista previa Web o Móvil.
4. **Panel inferior:** Errores legibles (con botón **"Arreglar con IA"** en cada diagnóstico), Consola, `adb logcat`, Tests y Profiler.
5. **Panel derecho:** **Copiloto IA** con selector de proveedor/modelo (nube o local) y control de permisos antes de aplicar cambios.

---

### Fase 7 — HarmonyOS (futuro)
Cuando HarmonyOS NEXT / OpenHarmony toolchain (DevEco CLI / `ohpm` / `hvigorw` / `hdc`) esté disponible en un entorno de build/CI:

- Nuevo target `ul package --target harmonyos-hap`.
- Compila la lógica U-Lang a `.so` (`aarch64-linux-ohos`) o Web/ArkWeb embebido.
- Genera estructura `entry/` (`module.json5`, `oh-package.json5`, recursos e ícono) y empaqueta `.hap` firmado con `hap-sign-tool`.
- Despliegue y logs vía `hdc install` / `hdc hilog`.

---

## Integración RISC-V y Embedded (riscv64 → riscv32 → RV32I → RV32E)

Plan incremental para llevar U-Lang desde Linux `riscv64` hasta microcontroladores bare-metal `RV32I` y perfiles restringidos `RV32E`, reutilizando las bases existentes del compilador.

### Matriz de toolchains verificada empíricamente (local)

| Toolchain | Target / perfil | Flags verificados | Resultado | Notas |
|---|---|---|---|---|
| `zig 0.11.0` | `riscv64-linux-musl` / `gnu` | — | ✅ | Ya en CI vía `qemu-riscv64` |
| `zig 0.11.0` | `riscv32-linux-musl` / `gnu` | — | ❌ | No incluido en `zig 0.11.0` |
| `zig 0.11.0` | `riscv32` freestanding `RV32I` | `-mcpu=baseline_rv32-m-a-f-d-c` | ✅ (`RC=0`) | Sin libc; útil para bare-metal RV32I |
| `zig 0.11.0` | `riscv32` freestanding `RV32E` | ABI `ilp32e` | ❌ | `error: unknown target ABI 'ilp32e'` |
| `clang 23.1.7` | `riscv32` `RV32I` | `-march=rv32i -mabi=ilp32` | ✅ (`RC=0`) | Soportado directamente |
| `clang 23.1.7` | `riscv32` `RV32E` | `-march=rv32e -mabi=ilp32e` | ✅ (`RC=0`) | Soportado directamente |

### Hallazgos arquitectónicos clave

- **`codegen/c.rs` es solo *hosted*:** depende de `libc`, `__thread`, `pthread` y `atexit`; no puede apuntar directamente a *bare-metal*.
- **`codegen/wasm.rs` ya es *freestanding* cero-libc:** solo requiere `<stdint.h>`, `<stdbool.h>` y `<stddef.h>`. Es la base ideal para extraer un `codegen/freestanding.rs` compartido que abstraiga `u_host_log`, el símbolo de entrada, `-DU_HEAP_SIZE=<N>` configurable (en lugar de 1 MiB fijo), la primitiva de *trap* y soporte opcional `no_float`.
- **`codegen/llvm.rs` sigue fijado a LP64:** emite `malloc(i64)`, punteros de 8 bytes y cabecera `Vec` de 24 bytes.
- **`ast.rs` carece de `#[cfg]` y tipos compactos:** faltan `#[cfg(target_arch / target_pointer_width / target_env)]` y primitivos (`u8`, `u16`, `u32`, `i8`, `i16`, `usize`, `f32`) necesarios para `RV32E` y acceso MMIO.
- **Closures pesados para `RV32E`:** `u_fn_{M}` reserva actualmente `uint64_t env[8]` (64 bytes), elevado para una ISA de 16 registros.
- **`-DU_CHECK_LEAKS` usa atómicos de 64 bits:** emplea `__sync_fetch_and_add` de 64 bits, por lo que requiere *fallback* cuando no existe la extensión `A`.

### Plan por subfases

| Subfase | Alcance | Estado |
|---|---|---|
| **RV-A** | `riscv64-linux-musl` Tier-1 en el packager (`LinuxArch::Riscv64`, `doctor.rs`, endurecimiento de CI) | ✅ Implementada |
| **RV-B** | `riscv32` Linux + portabilidad de 32 bits (`#[cfg(target_arch / target_pointer_width / target_env)]` en `ast.rs`/`parser.rs`/`module_loader.rs` y `TargetLayout` en `llvm.rs`) | ✅ Implementada |
| **RV-C** | Bare-metal / `RV32I` vía `FreestandingConfig` (`codegen/wasm.rs`), `*-unknown-none-elf`, `--heap-bytes`, `examples/riscv32-baremetal/` (`crt0.S` + `link.ld`) y compilación cruzada verificada con `zig 0.11.0` y `clang 23.1.7` | ✅ Implementada |
| **RV-D** | Perfil embebido `RV32E`: tipos enteros/flotantes compactos (`u8`/`u16`/`u32`/`i8`/`i16`/`usize`/`f32`), `--profile embedded-no-alloc` (`E0701`), `U_CLOSURE_ENV_BYTES` configurable (`16` bare-metal / `64` WASM) y compilación `rv32e`/`ilp32e` verificada (`1,080` bytes con Clang 23.1.7) | ✅ Implementada |

---

## Orden recomendado de ejecución (mayor impacto primero)

1. **Fase 0** (`[app]` y `[ai]` en `ul.toml` + `ul app doctor`) — ✅ implementada.
2. **Fase 1** (`ul keystore` + `ul package --target android-apk` en Rust) — ✅ implementada (APK CLI).
3. **Fase 2** (`ul package --target web` + `ul dev` para sitios web y PWAs en Apache/Pages) — ✅ implementada.
4. **Fase 5** (`ul ai` con API OpenAI-compatible + Ollama local + auto-fix guiado por `ul check`) — ✅ implementada.
5. **Fase 3** (empaquetado `.exe`/`.msi` Windows y `.AppImage`/`.deb` Linux) — ✅ implementada.
6. **RISC-V (RV-A → RV-D)** — ✅ implementada (`riscv64-linux-musl`, `riscv32`, `RV32I` bare-metal y `RV32E` `embedded-no-alloc`).
7. **Fase 6 (U-Lang Studio)** — ✅ MVP e iteración 2 implementados (`ul studio`, backend Rust JSON-RPC en `127.0.0.1` + token `X-UL-Studio-Token` + UI offline `Simple ↔ Pro` con resaltado de sintaxis puro DOM, `lsp.{complete,hover,goto_def,symbols}`, `dap.{status,run_with_trace}` con breakpoints, preview WASM, 7 targets y panel IA sin secretos en JS; pendiente evaluar `keyring` opcional y probar `WebKitGTK` en Linux).
8. **Fase 4 (Apple macOS e iOS)** — ✅ implementada en `compiler/src/packager/apple.rs` (`ul package --target macos|ios-sim|ios`, `Info.plist`, flujo `clang`/`codesign`/`hdiutil`/`.ipa`/`notarytool` en macOS y staging honesto fuera de macOS; requiere runner/entorno macOS con Xcode para firma/empaquetado final).
9. **Fase 7** (HarmonyOS `.hap` cuando el SDK esté listo).

---

## Decisiones arquitectónicas aprobadas

1. **Motor UI de U-Lang Studio — WebView nativo + backend Rust**
   - Se usará el WebView nativo del SO (`WebView2` / `WebKitGTK` / `WKWebView`) con `Monaco` o `CodeMirror` para edición, selección, Unicode, IME, accesibilidad y diffs.
   - **Riesgo a vigilar temprano:** probar en Linux (`WebKitGTK`), que suele rendir y comportarse distinto que `WebView2` en Windows.
   - `runtime/gui/` queda reservado para una fase futura de *dogfooding* si se desea demostrar que U-Lang puede construir su propio IDE; el protocolo JSON-RPC local facilita ese intercambio.

2. **Estrategia de apps móviles por defecto — Híbrida offline (con nativa opcional)**
   - Por defecto: **híbrida offline** (WebView + U-Lang WASM32), ideal para formularios, datos y lógica moderada; modo **nativo** (JNI/Obj-C + `.so`/framework) opcional para gráficos intensivos, cómputo pesado o acceso profundo al hardware.
   - **Verificación de tamaño (`16,850` / `16,854` bytes):** confirmado en `apps/percentage-calc-android/CalculationPercentage.apk` y `build/test_cli.apk` que **sí es el APK final firmado completo** (`AndroidManifest.xml`, `resources.arsc`, `classes.dex`, `assets/index.html` y firma `META-INF/*`). Sin embargo, `assets/index.html` actualmente replica en JS las ecuaciones de `calc_core.ul` (`0` referencias a `wasm`/`WebAssembly`); al incrustar un `.wasm` real compilado desde U-Lang, el tamaño crecerá modestamente según la stdlib y lógica incluida.
   - **«Cero NDK» ≠ «cero herramientas»:** evitar el NDK solo elimina el compilador C/C++ para `.so` nativas. Para empaquetar, firmar e instalar en Android siguen haciendo falta JDK (`javac`, `keytool`, `jar`), Android SDK (`aapt2`, `d8`, `zipalign`, `apksigner`, `android.jar`) y `adb`.

3. **Gestión de secretos — Enfoque híbrido con 3 invariantes de seguridad**
   - **Orden de resolución:** variable de entorno (CI) → almacén de credenciales del SO (evaluar crate `keyring`) → prompt interactivo oculto en terminal.
   - **Invariantes obligatorios:**
     1. Los secretos permanecen exclusivamente en el **backend Rust** y **nunca llegan al JavaScript del WebView**.
     2. **Nunca** se guardan en archivos del proyecto (`ul.toml`, repo) ni se imprimen en logs.
     3. **Se eliminan del entorno de procesos hijos** (`Command::env_remove(...)` sobre `UL_AI_API_KEY`, `UL_ANDROID_STORE_PASS`, `UL_ANDROID_KEY_PASS`, `UL_KEYSTORE_PASS`, etc.) al ejecutar código del usuario o comandos propuestos por la IA.
   - **Nota de implementación (conservada para Fase 6):** `compiler/Cargo.toml` hoy solo depende de `clap`, `serde`, `serde_json`, `toml`, `dirs` y `ureq` (y `packager/` es *std-only*). Conviene evaluar `keyring` como dependencia opcional o al llegar a la Fase 6 (Studio), manteniendo `env` primero para CI y prompt oculto como respaldo.
