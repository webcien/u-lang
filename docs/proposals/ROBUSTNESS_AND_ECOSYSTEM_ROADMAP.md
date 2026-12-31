# Análisis de Robustez, Brechas y Roadmap Estratégico de U-Lang (`v1.0.0-rc.1` → `v1.x`)

**Fecha:** 2026-12-24  
**Alcance:** Auditoría técnica de solo lectura del repositorio `u-lang` (`compiler/`, `stdlib/`, `runtime/`, `lsp/`, `dap/`, `registry/`, `mobile/`, `apps/`, `.github/workflows/` y `docs/`) orientada a evaluar qué necesita U-Lang para ser una plataforma sólida, confiable y atractiva para desarrolladores en aplicaciones reales (incluyendo Android/móvil, escritorio, web y servicios).  
**Relación con otros documentos:** Complementa a [STUDIO_AND_MULTIPLATFORM_ROADMAP.md](../STUDIO_AND_MULTIPLATFORM_ROADMAP.md), [MOBILE_AND_WASM_GUIDE.md](../MOBILE_AND_WASM_GUIDE.md) y [ABI_STABILITY.md](../ABI_STABILITY.md).

---

## 1. Resumen ejecutivo

U-Lang (`v1.0.0-rc.1`) ya tiene **bases de ingeniería destacables** para su tamaño: un compilador escrito en Rust con chequeos de tipos, *ownership* y concurrencia, un backend C99 maduro sin dependencias pesadas, un backend `wasm32-freestanding` / bare-metal `RV32E` con asignador libre propio, `ul.toml` + `ul.lock` (SHA-256), `u-lsp`, `u-dap`, `ul mcp`, `u-registry`, `ul studio` y empaquetadores CLI para Android, Web, Windows, Linux y Apple.

Sin embargo, al intentar construir una **aplicación real de principio a fin** (como una app Android de grabación NFC con biometría, almacén seguro y HTTPS, u otro tipo de app de consumo/negocio), las carencias no se limitan a APIs de NFC: existen **brechas estructurales** en cinco frentes:

1. **Solidez del lenguaje y ABI** (namespaces globales planos, falta de `#[export]`/`#[no_mangle]`/`#[repr(C)]`, tipos y ergonomía incompletos, closures solo `Copy`, `#line` ausente en C99).
2. **`stdlib` y primitivas fundamentales** (`http.ul` sin TLS/headers/chunked/timeouts, `json.ul` sin parser real ni escape, `time.ul` no monotónico, `fs.ul` sin binario/directorios/paths, ausencia de criptografía, compresión, regex, Unicode real y almacenamiento local SQLite/KV).
3. **Integración móvil y multiplataforma** (`android.rs` no compila `.ul` ni empaqueta `.so`, sin *manifest merging* ni sistema de plugins nativos, `mobile_entry.c` unidireccional y *one-shot*, iOS con enlace roto para GUI).
4. **Capa de UI y WebView** (`runtime/gui/` es un prototipo de 4 widgets con fuente ASCII bitmap fuera de Win32 y sin resize/IME/HiDPI/accesibilidad; el puente WebView no está estandarizado).
5. **Seguridad de cadena de suministro, QA/CI y adopción** (sin firmas de paquetes, registro sin RBAC/TLS, CI sin pruebas reales en Android/iOS/GUI/WebKitGTK ni sanitizers/fuzzing continuo, documentación desfasada).

> **Conclusión de posicionamiento:** Hoy la cuña más sólida de U-Lang frente a Kotlin/Flutter/React Native/Rust son **núcleos lógicos pequeños y portables (C99/WASM32/embedded `RV32I`/`RV32E`)** con compilación sencilla y cero dependencias. Para pasar de ahí a ser una solución completa para apps Android/escritorio/backend, el mayor retorno no está en reescribir un ecosistema gigante de UI móvil nativa ni inflar `stdlib/` con APIs de un solo SO, sino en **endurecer el núcleo + `stdlib` base + bus ABI bidireccional + sistema de plugins nativos + puente WebView unificado**.

### Estado de ejecución (actualizado 2026-12-30)

El diagnóstico original de las secciones 2 y 3 refleja la línea base de `2026-12-24` (`4ac8cf6`). Desde entonces se completaron las entregas de implementación en el repositorio resumidas a continuación:

| Fase | Commits | Estado | Qué quedó hecho en el repositorio | Pendiente (infraestructura / hardware externo / alcance opcional) |
|---|---|---|---|---|
| **Fase 0** — Cimientos y bugs inmediatos | `099b0d1` | ✅ Completada | Guard `TARGET_OS_IPHONE` en `u_gui_native.c`/`apple.rs`; desbloqueo de claves soportadas por codegen en `HashMap`; reloj monotónico en `std.time`; CSPRNG del SO en token de Studio; `std.fs` para archivos grandes y códigos de error; alineación de docs (`UL_TOML_SPEC.md`, `WINDOWS_NATIVE_COMPILER.md`, `MOBILE_AND_WASM_GUIDE.md`); CI `stdlib` + `U_GUI_HEADLESS=1`. | — |
| **Fase 0.5** — *Soundness* (Ownership, Actores, C99 y CI) | `4746de7` | ✅ Completada | Endurecimiento de `ownership_checker.rs` (`struct { r: &T }`, `break`/`continue` tras *move*, reasignación de refs, propagación en llamadas); aislamiento recursivo de actores y límites/guards en `concurrency_checker.rs` y `actor_runtime.{h,c}`; seguridad UB/`pre_stmts`/mangling en `codegen/c.rs`; re-hash en `verify_lockfile` y propagación de error de parseo de `ul.lock`; chequeo de versión de Zig en `ul doctor`; ASan/UBSan y verificación de bloques `.ul` de `README.md` en CI; limpieza de ejemplos/docs obsoletos. | — |
| **Fase 1** — Lenguaje, aislamiento de módulos y ABI | `ae3395f`, `4b4f03d`, `791e9dc` | ✅ Completada | Combinadores en `Option`/`Result`; `ul fmt` basado en lexer; error explícito de `await` en WASM; `#line` y cableado `--debug`; `ul test [file\|dir]`; atributos `#[export]`, `#[no_mangle]`, `#[repr(C)]`, `#[test]`, `#[ignore]`, `#[allow]`; exports automáticos en C99/WASM; aislamiento de módulos; `ul fix` ampliado a 9 códigos (`W0006`, `W0102`, `E0301`, `E0308`, `E0310`, `E0401`, `E0402`, `E0406`, `E0409`); `loop`, `while let`, *match guards*, `u64` y `char`. | Opcionales `[T; N]` y `&[T]` (no implementados; se mantienen `Vec<T>`/`&Vec<T>`). |
| **Fase 2** — `stdlib` de producción | `2a5fbaa`, `ad3f784` | ✅ Completada | `stdlib/` ampliada de 14 a **19 módulos**: nuevos `bytes`, `crypto`, `log`, `regex`, `kv`; mejoras en `json` (AST), `http` completo, `fs` (binario/directorios), `net` (dual-stack/UDP/DNS), `time` (ISO-8601), `collections` (*merge sort* y `HashSet`), `option`/`result` y CSPRNG del SO en runtime. | Bindings nativos de TLS y SQLite del SO (p. ej. `HttpsURLConnection` / `NSURLSession` / `Schannel`, SQLite oficial). |
| **Fase 3** — Móvil, bus ABI y plugins | `d0e6226` | ✅ Completada (tooling/bridge) | Bus ABI bidireccional (`runtime/mobile_bridge.h`, `runtime/mobile_entry.c`); manifiesto y merger de plugins (`compiler/src/packager/plugin.rs`, `docs/proposals/PLUGIN_AND_WEBVIEW_SPEC.md`); compilación `.ul` → `.so`/`.wasm` y *manifest merging* en `android.rs`; plantillas `ul new --template android\|ios`. | Pruebas en emuladores/dispositivos Android e iOS reales; plugins oficiales de plataforma (NFC, biometría, KeyStore, cámara, etc.) y widgets nativos Android/iOS. |
| **Fase 4** — UI, Studio y DX/IDE | `f57fc10` | ✅ Completada | Expansión de `u-lsp` (`references`, `workspace/symbol`, `signatureHelp`, `inlayHint`, `semanticTokens/full`); expansión de `u-dap` (`attach`, `pause`, `setExceptionBreakpoints`, breakpoints condicionales/`hitCondition`); mejoras de *resize*, teclado y portapapeles en `runtime/gui/u_gui_native.c`; ajustes de Studio RPC; [ANDROID_PLUGIN_QUICKSTART.md](../ANDROID_PLUGIN_QUICKSTART.md) y actualización de `CHEATSHEET.md`. | Pruebas de `WebKitGTK` en Linux; widgets nativos móviles (`ui { ... }` en Android/iOS). |
| **Fase 5** — `u-registry`, `ul.lock`, CI y docs `v1.x` | `0cfe564` | ✅ Completada (código/CI base) | Endurecimiento de `u-registry` (RBAC SHA-256, `yank`/`unyank`, *rate limit* `429`, *audit log* JSONL, apagado ordenado); campos `signature`/`public_key`/`yanked`/`published_at` y verificación criptográfica Ed25519 (RFC 8032) pura en Rust en `ul.lock`; CI dinámico de 19 módulos `stdlib` + smoke móvil + tamaños de binario; `RELEASE_CHECKLIST_V1.md`; sincronización de roadmap y `README.md`. | Infraestructura externa y hardware: registro público hospedado `packages.u-lang.dev`, Sigstore en `ul.lock`, firma de binarios, pruebas en hardware real (Android/iOS/ARM64/RISC-V), Linux `WebKitGTK`, TLS/SQLite nativos del SO y paridad completa del backend LLVM IR (`; unsupported:` / `!dbg`). |

---

## 2. Catálogo detallado de brechas (con evidencia del repositorio)

### 2.1 Lenguaje, compilador, ABI y backends

| Área | Estado actual / Evidencia | Brecha concreta |
|---|---|---|
| **Primitivos y tipos compuestos** | `docs/CHEATSHEET.md`, `compiler/src/ast.rs` | Faltan `u64`, `u128`, `i128`, `isize`, `f16`, `bf16`, `char` (escalar Unicode), arreglos fijos `[T; N]` y slices `&[T]`. |
| **Strings y Unicode** | `docs/CHEATSHEET.md`, `docs/SPEC.md` | `String` no tiene `.len()` ni `==`/`!=` (`string_len(&s)`, `string_eq(&a, &b)`). Sin tipo `char` ni APIs de grafemas/normalización. |
| **Closures** | `compiler/src/codegen/c.rs:278-280`, `docs/ERROR_CODES.md` | Capturan **solo valores `Copy`** en un entorno inline fijo (`U_CLOSURE_ENV_BYTES = 64u`). No pueden capturar valores `Move`, tomar préstamos ni mutar estado externo (`E0410`). |
| **Generics, traits y `dyn`** | `compiler/src/ast.rs`, `compiler/src/type_checker.rs` | Sin cláusulas `where`, supertraits/herencia de traits, const generics, `#[derive(...)]` ni *type aliases*. `dyn Trait` es solo no-propietario (`&dyn`/`&mut dyn`) y restringido (`E0326`). |
| **`Drop` e `Iterator`** | `docs/SPEC.md`, `compiler/src/type_checker.rs` | No hay trait `Drop` de usuario (RAII fijo en el compilador) ni trait `Iterator` (`for x in ...` solo acepta rangos enteros y `Vec<T>`/`&Vec<T>`, `E0305`). |
| **Inconsistencia de `HashMap`** | `type_checker.rs:3364`, `c.rs:2484`, `wasm.rs:2013` | `hashmap_new<K, V>()` rechaza toda clave distinta de `String`, `i32` e `i64`, aunque C99 y WASM ya emiten helpers hash/eq para todos los primitivos compactos. Claves `struct`/`enum`/tupla disparan `panic!` en codegen. |
| **Control de flujo y *patterns*** | `compiler/src/ast.rs`, `compiler/src/parser.rs` | Faltan `loop { ... }`, `while let`, patrones de rango, *match guards* (`if cond`) y variantes de `enum` con múltiples payloads (`EnumVariant.payload: Option<Type>`). |
| **Errores y trazabilidad** | `compiler/src/codegen/c.rs` | `?` solo propaga `Option`/`Result`. No hay *stack traces* ni *source maps*. |
| **Atributos y exports ABI** | `compiler/src/parser.rs:254` | Solo se acepta `#[cfg(...)]`. Faltan `#[export]`, `#[no_mangle]`, `#[repr(C)]`, `#[test]` y `#[allow(...)]`. Por esto `apps/percentage-calc-android/build_apk.ps1` necesita un puente C manual (`wasm_exports.c`). |
| **Concurrencia y actores** | `compiler/src/concurrency_checker.rs` | Sin `select!`, tokens de cancelación en `Future<T>`, ni I/O asíncrono real. `is_actor_safe_state_type` solo inspecciona `Type::Box` recursivamente (no `Vec`/`HashMap`/campos de `struct` con `ptr`). |
| **Borrow checker** | `compiler/src/ownership_checker.rs` | *Lifetimes* estrictamente léxicos (sin NLL) y préstamo de un solo lifetime. |
| **Backend C99** | `compiler/src/codegen/c.rs` (8,561 líneas) | **Cero directivas `#line`**: `--debug` (`-g`) apunta al C99 generado, no al `.ul`. `U_CHECK_LEAKS` solo lleva un contador atómico `u__live_allocs` (sin sitio de asignación, bytes ni `malloc` externo). |
| **Backend WASM32 / Bare-Metal** | `compiler/src/codegen/wasm.rs` (6,358 líneas) | Sin `U_CHECK_LEAKS`, sin executor `async` (`Await` evalúa directo en `wasm.rs:4048`), `u_actor_send_timeout_ms`/`call_timeout_ms` son *stubs* (`wasm.rs:1028-1032`), y formato de floats deshabilitado en `BareMetal`. |
| **Backend LLVM IR** | `compiler/src/codegen/llvm.rs` (5,171 líneas) | Experimental (`docs/ABI_STABILITY.md`): solo `.ll` textual, sin metadata `!dbg`, sin `VecMethod`/`HashMapMethod` y **~19 sitios `; unsupported:`** que emiten ceros tipados + comentarios en lugar de fallar limpiamente. |
| **Compilación incremental** | `compiler/src/build_cache.rs` | Caché global de compilación completa (FNV-1a/splitmix64); sin compilación/chequeo incremental por módulo o función. |

---

### 2.2 Biblioteca estándar (`stdlib/`) y runtime

#### Inventario y límites reales de los 14 módulos actuales

| Módulo | Qué incluye hoy | Límites / defectos críticos |
|---|---|---|
| `option.ul` | `Option<T>`, `is_some`, `is_none`, `option_unwrap_or` | Faltan `map`, `and_then`, `unwrap`, `ok_or`. |
| `result.ul` | `Result<T, E>`, `is_ok`, `is_err`, `result_unwrap_or` | Faltan `map`, `map_err`, `and_then`, `unwrap`. |
| `core.ul` | 9 `assert_*` | Llama `extern "C" fn abort()` directamente (incompatible con WASM/embedded). |
| `collections.ul` | Helpers sobre `Vec<T>` y `HashMap<K, V>` | `sort_by` es *insertion sort* $O(n^2)$; mayoría de genéricos exigen `T: Copy`; faltan `HashSet`, `BTreeMap`/`BTreeSet`, `VecDeque`, heap/priority queue y `get(&k) -> Option<V>`. |
| `math.ul` | Enteros + `f64` puro sin `libm` | Faltan `asin`/`acos`/`atan`/`atan2`, `log10`/`log2`, hiperbólicas, `isnan`/`isinf`/`isfinite`, variantes `f32` y RNG. |
| `str.ul` | Wrappers de strings | Índices **en bytes**; `to_upper`/`to_lower`/trim **solo ASCII** (`c.rs:554-580, 720-732`); `u_str_byte_at`/`u_str_utf8_len` existen en codegen pero no están expuestos en `str.ul`; concat realoca cada vez (sin `StringBuilder`); sin regex ni validación UTF-8. |
| `io.ul` | `read_line`, `eprintln`, `prompt_line` | Sin buffers, sin stdout sin salto de línea, sin I/O binario. |
| `env.ul` | `env_var`, `env_var_or`, `has_env_var` | Solo lectura; sin `set_var`, `remove_var`, iteración, `current_dir`, `temp_dir`. |
| `process.ul` | `args`, `arg_count`, `run_command` (`system()`), `exit_process` | Sin `spawn`/`wait`/`kill`, pipes stdin/stdout/stderr, PID, señales ni cwd. |
| `fs.ul` | `read_to_string`, `write_string`, `file_exists`, `remove_file` | Solo bool `u__io_last_ok` (sin `errno`/códigos de error); usa `long`/`ftell` (desborde >2 GiB en Windows); sin API binaria `Vec<u8>`, append/seek/streaming, directorios (`mkdir`/`readdir`/`rmdir`), rename/copy/metadata/paths. |
| `time.ul` | `now_ms`, `elapsed_ms`, `sleep_ms`, `deadline_ms` | `u_time_now_ms` usa **reloj de pared** (`CLOCK_REALTIME`/`GetSystemTimeAsFileTime`, `c.rs:976-992`), **no monotónico**: `elapsed_ms`/`deadline_ms` saltan con ajustes NTP. Sin precisión sub-ms, zonas horarias, fechas ni ISO-8601/RFC-3339. |
| `net.ul` | TCP bloqueante IPv4 (`AF_INET`) | Sin IPv6, sin UDP, sin DNS público, sin timeouts (`SO_RCVTIMEO`/`SO_SNDTIMEO`), sin I/O no bloqueante (`epoll`/`kqueue`/`IOCP`), sin TLS, sin `TCP_NODELAY`/`shutdown`, solo strings (no bytes). `u_net_init` llama `WSAStartup` en cada connect/listen sin cleanup. |
| `http.ul` | Cliente HTTP/1.1 (`GET`/`POST`) + parser básico | Solo 4 códigos (`200`/`201`/`400`/`404`; el resto → `"OK"`); **sin headers** (ni envío ni parseo); solo `Connection: close`; **sin TLS/HTTPS**; sin `chunked`, redirects, query/URL parser ni timeouts; **tope fijo de 1 MiB** (`256 * 4096`); *reason phrase* corta en el primer espacio (`http.ul:147-151`). |
| `json.ul` | Builders por concatenación + extractores por substring | **Sin AST/DOM**, **sin escape/unescape** (se rompe con `"`, `\`, `\n`), **sin floats ni objetos/arrays anidados**; búsqueda ingenua `str_find("\"key\"")` con falsos positivos. |

*Nota sobre runtime C:* `runtime/actor_runtime.{h,c}` provee mailboxes MPSC acotados (256 actores máx., 1024 msgs, 256 bytes/msg), cancelación y timeouts en nativo, pero `u_mutex_t` no se expone a U-Lang. Además, `runtime/stdlib/stdlib_runtime.h` contiene wrappers antiguos no enlazados por `c.rs` (con un `u_random_u32` xorshift no criptográfico de semilla fija).

#### Librerías base ausentes para apps reales

1. **Red y web:** HTTPS/TLS, WebSockets, HTTP/2 y HTTP/3, UDP, parser URI/URL, multipart/form-data, cookies, CORS, I/O asíncrono no bloqueante.
2. **Binario y codificación:** `Bytes`/`ByteBuf`, lectura/escritura *endianness*, Base64, Hex, *percent-encoding*.
3. **Criptografía:** CSPRNG (`getrandom`/`BCryptGenRandom`), SHA-256/512, HMAC, AES-GCM/ChaCha20-Poly1305, Ed25519/ECDSA/X25519, PBKDF2/Argon2, comparación en tiempo constante.
4. **Compresión y archivos:** gzip, zlib/deflate, zstd, tar/zip.
5. **Texto e i18n:** Regex, validación/iteración/case-folding UTF-8 completo, normalización Unicode, locale/formato de números y fechas.
6. **Tiempo y fechas:** reloj monotónico en `std.time`, base de zonas horarias UTC/local, calendario, ISO-8601/RFC-3339.
7. **Datos y observabilidad:** logging estructurado (niveles), serialización tipo `serde`, parsers TOML/YAML/CSV/XML, SQLite o almacén KV embebido.
8. **Concurrencia de usuario:** canales tipados MPSC/MPMC, `Mutex`/`RwLock`/`Atomic*`, `Condvar`, `select!`, timers async y *abort handles*.

#### Matriz de portabilidad de `stdlib/`

| Módulo | Nativo C99 | WASM32 | Embedded (`E0701`) | Móvil (C99 + `mobile_entry.c`) |
|---|---|---|---|---|
| `option`, `result` | ✅ | ✅ | Parcial (sin payloads heap) | ✅ |
| `math` | ✅ | ✅ | ✅ | ✅ |
| `core` | ✅ | ❌ (`abort()`) | ❌ | ✅ |
| `collections`, `str`, `json` | ✅ | ✅ | ❌ (`E0701`) | ✅ |
| `io`, `env`, `fs`, `time`, `net`, `http` | ✅ (con límites arriba) | ❌ (ausentes en `wasm.rs`) | ❌ | ✅ (sujeto a sandbox/permisos; HTTP en texto plano bloqueado por políticas cleartext Android/iOS) |
| `process` | ✅ | ❌ (`-1` en `__wasi__`) | ❌ | Restringido (`system()` restringido en iOS) |

---

### 2.3 Empaquetado móvil, multiplataforma y capacidades de Android/iOS

#### Estado real de los empaquetadores

| Plataforma | Estado actual | Brechas críticas |
|---|---|---|
| **Android (`android.rs`, `mobile/android/`)** | Pipeline SDK CLI directo (`aapt2` → `javac` → `d8` → `jar uf` → `zipalign` → `apksigner`), AAB opcional vía `bundletool`/`jarsigner`, helpers `keytool`, `bump_manifest_version_code`, `install_mipmap_icons`, `adb install`/`am start`. | **No compila `.ul` a `.wasm` ni a `.so`** ni incluye `lib/<abi>/libuapp.so` en el APK/AAB. **Sin *manifest merging* ni permisos** en `ul.toml` (`AndroidAppConfig` solo tiene `min_sdk`, `target_sdk`, `version_code`, `keystore`, `alias`). Sin Gradle/AAR/Maven, flavors ni ProGuard/R8. `--release` solo exige keystore y cambia el nombre (sin `debuggable=false`, `opt-level`, *strip* ni ABI splits). `package_id` en `AndroidPackageConfig` no se usa. Sin `adb logcat` streaming, hot-reload ni selección de dispositivo (`-s`). `mobile_entry.c` solo expone `nativeStart() -> jint`. |
| **iOS (`apple.rs`, `mobile/ios/`)** | Staging de `Info.plist` fuera de macOS; compilación `.o`/`.xcframework` separada en `mobile/ios/build.sh`. | **Bug crítico en GUI:** `apple.rs` enlaza `u_gui_native.c` con `-framework UIKit`, pero `u_gui_native.c` **solo implementa Cocoa/AppKit** (sin guard `TARGET_OS_IPHONE` ni backend UIKit). Tampoco cablea `mobile_entry.c` ni `AppDelegate.swift`. |
| **Web / PWA (`web.rs`, `dev_server.rs`)** | Extremo a extremo con `zig cc` → `app.wasm`, `u-wasm-glue.js`, `manifest.webmanifest`, `sw.js`, `.htaccess` y `ul dev`. | Solo expone `u_host_log` (sin DOM/Canvas/Fetch/WebGPU/Storage); `icons: []` vacío en el manifest; sin bundling/minificación ni GUI compilada a Web. |
| **Windows (`windows.rs`)** | Extremo a extremo (`.exe`, manifest `PerMonitorV2`, `.rc`, `osslsigncode`/`signtool`, `.zip`). | Omite manifest/ícono/`VERSIONINFO` si falta `windres`; sin `.msi`/`.msix`/instalador; sin soporte MSVC `cl.exe`. |
| **Linux (`linux.rs`)** | Binario estático musl (`x86_64`, `aarch64`, `riscv64`) + `.desktop` + `.tar.gz`. | `.deb`/`AppImage` solo si existen `dpkg-deb`/`appimagetool`; apps GUI advierten que `-static -ldl` puede romper `dlopen` de X11/Wayland. |
| **HarmonyOS** | Stub `HarmonyAppConfig` en `package_manager.rs`. | Sin packager ni runtime. |
| **Scaffolding (`scaffold.rs`)** | `cli`, `lib`, `web-app`/`web`, `gui`, `embedded`. | Sin plantillas `android`, `ios` o `mobile`. |
| **Alineación docs/schema** | `docs/ul.toml.schema.json` y `package_manager.rs` tienen `[app.*]`. | `docs/UL_TOML_SPEC.md` no documenta todavía `[app]` ni `[app.*]`. |

#### Catálogo completo de capacidades faltantes en apps Android/móviles reales

Más allá de **NFC (`NfcAdapter`/`Ndef`/`NfcA`)**, **Biometría (`BiometricPrompt`)**, **Almacén de claves (`AndroidKeyStore`/`Keychain`)**, **HTTPS/TLS** y **UI móvil nativa**, al construir distintos tipos de apps Android faltarán:

1. **Almacenamiento local y DB:** SQLite, DataStore/SharedPreferences, almacenamiento cifrado, APIs de directorios de caché/archivos de app.
2. **Red y sincronización offline:** HTTPS/TLS, HTTP/2-3, WebSockets, multipart/streaming, estado de conectividad, colas de reintentos/sincronización en segundo plano.
3. **Cámara, QR y multimedia:** CameraX/Camera2, escáner QR/códigos de barras, grabación/reproducción de audio y video, selector/códec de imágenes.
4. **Ubicación y mapas:** GPS/FusedLocation, geofencing, mapas/tiles, geocodificación.
5. **Hardware y radios locales:** Bluetooth/BLE, USB Host/serial, NFC (reader/writer/HCE).
6. **Sensores y háptica:** acelerómetro, giroscopio, magnetómetro, barómetro, proximidad/luz, podómetro, vibración/háptica.
7. **Notificaciones y push:** notificaciones locales/canales, FCM/APNs, acciones enriquecidas y badges.
8. **Ejecución en segundo plano:** WorkManager/BGTaskScheduler, *foreground services*, alarmas, receptores de arranque.
9. **Integración con el SO:** Intents, *deep links*/App Links/Universal Links, *share sheet*, SAF/selector de documentos, portapapeles, puente WebView estandarizado.
10. **Datos personales y permisos en ejecución:** flujo de permisos en *runtime* (solicitud/justificación/callback), contactos, calendario, telefonía/SMS.
11. **Identidad y comercio:** Play Billing/StoreKit (compras in-app), OAuth2/PKCE, passkeys/WebAuthn.
12. **Pulido UI/UX móvil:** accesibilidad (TalkBack/VoiceOver), i18n/locale/RTL, modo oscuro del sistema, *edge-to-edge* / *safe-area* / *insets* del teclado (IME), selección de texto nativa y autocompletado.
13. **Observabilidad:** crash reporting (NDK tombstones/ANR), telemetría estructurada, *feature flags*.

#### Lo que falta a nivel arquitectónico: sistema de plugins nativos y bus ABI bidireccional

En lugar de acoplar APIs de Android/iOS a `stdlib/`, U-Lang necesita:
- **Manifiesto de plugin (`ul-plugin.toml` / `[plugins]` en `ul.toml`):** declara bindings `.ul`, fuentes nativas por plataforma (Android: Kotlin/Java/AAR/Maven/CMake/permisos/snippets de manifest/ProGuard; iOS: Swift/Obj-C/SPM/XCFramework/claves `Info.plist`/entitlements; Web: shim JS; Desktop: C/lib compartida).
- **Bus ABI bidireccional estable en `mobile_entry.c`:** canal de comandos request/response + flujo de eventos asíncronos (ID + buffer binario o frame tipado, *marshaling* entre hilo UI y *worker*, hooks de ciclo de vida, `onActivityResult` y resultados de permisos, cancelación).
- **Fusión de manifiestos y grafo de build:** que el packager fusione permisos, dependencias Gradle/SPM, claves de privacidad iOS, glue JNI/Swift y binarios `.so`/`XCFramework` por ABI automáticamente.

---

### 2.4 UI nativa, WebView y U-Lang Studio

- **`runtime/gui/` (`u_gui.h`, `u_gui_native.c`, 4,134 líneas):**
  - Solo 4 primitivas/widgets (`rect`, `text`, `button`, `textfield` de una línea) + 1 región de scroll vertical.
  - Límites fijos: **32** *state slots*, **256 bytes** por buffer de `textfield`/`state_slot`, **32** flags `tf_readonly` (`u_gui_native.c:76-113`).
  - Sin motor de *layout* ni redimensionamiento (`WM_SIZE`, `WM_KEYDOWN` de flechas/copy/paste/Tab y `WM_DPICHANGED` ausentes en Win32; estilo Cocoa sin `RESIZABLE`, `u_gui_native.c:3933`). Las apps de ejemplo fijan coordenadas y tamaños en píxeles.
  - **Texto y Unicode:** solo Win32 dibuja UTF-8 con `Segoe UI` (`ExtTextOutW`). **Wayland, X11 y Cocoa dibujan una fuente bitmap 5×7 solo ASCII** (codes `32..126`; caracteres no ASCII salen como `'?'`, `u_gui_native.c:665-667`). Wayland además descarta el keymap XKB del compositor (`u_gui_native.c:2502-2515`), rompiendo teclados no estadounidenses.
  - Sin HiDPI, imágenes (PNG/JPEG/WebP), SVG/vectores, animaciones, temas/modo oscuro, diálogos/file pickers, portapapeles, gestos táctiles, IME ni accesibilidad (UIA/MSAA/AT-SPI/VoiceOver).
- **Puente WebView sin estandarizar:** `apps/percentage-calc-windows-webview2/` es un crate Rust separado (`tao 0.38` + `wry 0.58`) que reutiliza manualmente los assets de `percentage-calc-android/`. Falta un host WebView+IPC unificado desde `ul`.
- **U-Lang Studio (`compiler/src/studio/`):** buena arquitectura de seguridad local (`127.0.0.1`, token `X-UL-Studio-Token`, tope 4 MiB, validación anti-traversal/symlink), pero corre como wrapper de navegador externo (`msedge`/`chrome --app=`), no integra aún `keyring` del SO, `ul.package` deja `sign_pfx: None` y `gui_subsystem: false` por defecto (`rpc.rs:913-927`), y `generate_session_token()` (`rpc.rs:76-92`) usa SplitMix64 (tiempo/PID/stack) en lugar de CSPRNG del SO.

---

### 2.5 Tooling, DX, Seguridad, QA/CI y Adopción

- **Aislamiento de módulos:** `module_loader.rs` y `type_checker.rs:164-170` aplanan todos los módulos y paquetes importados en tablas globales sin calificación (`functions`, `structs`, `enums`, `traits`, `actors`, `consts`). No hay imports calificados, alias ni aislamiento ante colisiones entre paquetes (`E0201`/`E0207`).
- **`ul fmt` (`formatter.rs`, 156 líneas):** indentador línea por línea (no basado en AST); no maneja comentarios `/* ... */` multilínea, espaciado intra-línea ni ajuste de longitud (`W0101`).
- **`ul fix`:** quickfixes deterministas (`SuggestedEdit`) cubren solo **3 de 87** diagnósticos (`W0102`, `E0409`, `E0310`).
- **`u-lsp`:** cubre diagnósticos, completion, hover, definition, documentSymbol, formatting, rename y 3 codeActions. Faltan *workspace symbols*, *references*, *call hierarchy*, *semantic tokens*, *inlay hints* y *signature help*.
- **`u-dap`:** cubre 15 solicitudes base, pero faltan `attach`, `pause`, `setExceptionBreakpoints`, *watch*/breakpoints condicionales y desensamblado; depende de `gdb`/`lldb` externos.
- **`ul test`:** enfocado a un solo archivo (`fn test_*()`); sin `#[test]`, `#[ignore]`, `should_panic` ni descubrimiento automático multi-archivo/directorio.
- **Seguridad y *supply chain*:**
  - `ul.lock` verifica SHA-256 pero carece de **firmas criptográficas** (Ed25519/Sigstore/GPG), revocación/yank y auditoría de vulnerabilidades.
  - `u-registry` (`registry/src/main.rs`) ofrece HTTP plano (requiere proxy TLS externo), un único Bearer token global (sin RBAC/usuarios/audit log), almacenamiento JSON con escaneo completo al arranque, sin *rate limiting* ni apagado ordenado (`SIGTERM`/`SIGINT`).
  - Sin `cargo-fuzz`/libFuzzer continuo ni jobs CI con ASan/UBSan/TSan (solo fuzzing determinista con semilla fija en `compiler/tests/fuzz_and_regression.rs`).
  - Releases generan `SHA256SUMS.txt`, pero sin firma de binarios (Authenticode/codesign/SLSA), builds reproducibles verificados ni benchmarks CI de tamaño/arranque.
- **Huecos de CI (`.github/workflows/test.yml`):**
  - `aarch64-linux-android` solo compila `actor_runtime.c` con `continue-on-error: true`.
  - `ios-simulator-verify` solo compila `.o` contra el SDK (no enlaza app ni arranca simulador).
  - `u_gui_native.c` solo pasa `-c` (sin pruebas `U_GUI_HEADLESS=1`, Wayland/X11/Cocoa ni WebKitGTK).
  - `llvm-ir-verify` solo prueba `examples/arithmetic.ul`.
  - Sin cobertura de código ni suite CI completa sobre los 14 módulos de `stdlib/`.
  - Validación en hardware real (Android, iOS, ARM64 Linux, RISC-V64) pendiente (`docs/RASPBERRY_PI_VALIDATION.md`, `ROADMAP.md`).
- **Adopción y consistencia documental:** ecosistema aún pequeño (14 módulos `stdlib`, 43 `.ul` de ejemplo, solo extensión VS Code, registro público `packages.u-lang.dev` aún sin hospedar), versiones desfasadas en docs (ej. `WINDOWS_NATIVE_COMPILER.md` muestra `0.2.0-alpha`) y requisito de compilador externo en Windows (`zig`/`gcc`/`clang`, sin MSVC `cl.exe`).

---

## 3. Roadmap propuesto (priorizado por solidez y retorno)

```mermaid
flowchart LR
    F0["Fase 0: Cimientos y bugs inmediatos"] --> F05["Fase 0.5: Soundness (Ownership, Actores, C99 y Docs CI)"]
    F05 --> F1["Fase 1: Lenguaje, módulos y ABI"]
    F1 --> F2["Fase 2: stdlib moderna, TLS y crypto"]
    F1 --> F3["Fase 3: Móvil, bus ABI y plugins"]
    F2 --> F3
    F3 --> F4["Fase 4: UI, WebView y DX/IDE"]
    F2 --> F5["Fase 5: Seguridad, registry y QA/CI"]
    F3 --> F5
    F4 --> F5
```

### Fase 0 — Corrección de bugs reales y deuda inmediata (2–4 semanas)
*Objetivo: eliminar fallos silenciosos y desconfianza antes de agregar nuevas funciones.*
- Corregir `compiler/src/packager/apple.rs` para iOS (guard `TARGET_OS_IPHONE` en `u_gui_native.c` o impedir enlazar AppKit como UIKit; cablear `mobile_entry.c`).
- Desbloquear todas las claves soportadas por codegen en `hashmap_new<K, V>()` (o validar explícitamente sin `panic!`).
- Cambiar `u_time_now_ms` / agregar reloj **monotónico** en `std.time` para `elapsed_ms` y `deadline_ms`.
- Usar CSPRNG del SO en `generate_session_token()` (`compiler/src/studio/rpc.rs`).
- Corregir `fs.ul` para archivos grandes (`_ftelli64`/`ftello`) y devolver códigos de error estructurados.
- Alinear versiones y esquemas en la documentación (`WINDOWS_NATIVE_COMPILER.md`, `UL_TOML_SPEC.md` con `[app.*]`, `MOBILE_AND_WASM_GUIDE.md`).
- Poner en CI: suite completa de `stdlib/` y smoke test `U_GUI_HEADLESS=1`, quitando `continue-on-error: true` en el job de Android.

### Fase 0.5 — Endurecimiento de *Soundness*: Ownership, Actores, C99 y Docs en CI (3–5 semanas)
*Objetivo: cerrar bugs reales de seguridad de memoria, concurrencia y comportamiento indefinido (UB) detectados al auditar `ownership_checker.rs`, `concurrency_checker.rs`, `actor_runtime.c` y `codegen/c.rs`, y blindar la documentación contra desfase.*

- **Ownership y borrow checker (`compiler/src/ownership_checker.rs`, `type_checker.rs`):**
  - Rechazar o trackear explícitamente referencias en campos de structs (`struct Foo { r: &T }`), impidiendo que evadan `E0407`/`E0405` al liberarse el préstamo temporal en `ExprKind::StructInit`.
  - Corregir seguimiento de movimientos en `break`/`continue` (`if flag { consume(s); break; }`): unir caminos de `break` en el estado de salida del bucle y validar `continue` para evitar *use-after-move*.
  - Registrar el préstamo nuevo y liberar el anterior en reasignación de referencias (`r = &y` en `StmtKind::Assign`).
  - Propagar préstamos nombrados cuando el RHS es una llamada a función que retorna referencia (ej. `let r = id_ref(&v[0]); v.push(x);`) para evitar invalidación de iteradores/elementos.
  - Añadir tests de rechazo (*compile-fail*) para las **6 reglas** de `docs/SPEC.md` (incluyendo los 4 casos anteriores y `let r = &v[0]; v.push(x);`).
- **Actores y unificación del runtime (`concurrency_checker.rs`, `codegen/c.rs`, `runtime/actor_runtime.c`):**
  - Hacer recursiva `is_actor_safe_state_type` sobre `Vec`, `HashMap`, tuplas y structs para impedir que `ptr` se filtre en estado de actor (`E0501`). Revisar parámetros `&T`, `ptr` y wrappers con `ptr` en métodos de actor (`E0503`).
  - Unificar (o alinear en paridad) el runtime inline de `codegen/c.rs` con `runtime/actor_runtime.{h,c}`: aplicar límite de capacidad real `U_ACTOR_MBOX_CAPACITY` en `u_actor_enqueue_mbox` (hoy es lista enlazada sin límite para `u_actor_post`/`u_actor_call`), agregar guard de ciclos TLS y soporte de timeout/detección de deadlock cruzado `A -> B -> A` (y en `u_future_await`). Acotar también `async_queue` en `actor_runtime.c`.
- **Seguridad del backend C99 (`compiler/src/codegen/c.rs`):**
  - Definir semántica explícita de desbordamiento con signo (p. ej. `-fwrapv`, aritmética *unsigned* convertida o helpers `u_add`/`u_sub`/`u_mul` con modo checked en debug) para eliminar UB en `+`, `-`, `*`, `<<`, `>>` y `-x`.
  - Extender `pre_stmts` a argumentos de `Binary`, `Call` y `MethodCall` cuando contengan subexpresiones con efectos secundarios (elimina UB por orden de evaluación no especificado en C99).
  - Aplicar `c_ident` y *mangling* seguro (incluyendo `module_id` y escape de `__` en `u_method_{type}__{method}`).
- **Lockfile y reproducibilidad:**
  - En `compiler/src/package_manager.rs`, hacer que `verify_lockfile` re-hashee los artefactos cacheados (no solo validar formato hex de 64 chars) y propagar el error de parseo de `ul.lock` en `update` (en lugar de `.unwrap_or_else(|_| Lockfile::new())`).
  - Documentar la versión fijada de Zig (`0.13.0` en CI) y verificar compatibilidad/advertencia en `ul doctor` si el host tiene una versión distinta (ej. `0.11.0`).
- **Higiene de documentación y CI:**
  - Añadir un paso en `.github/workflows/test.yml` que extraiga y compile todos los bloques `.ul` de `README.md` y guías principales.
  - Activar **ASan + UBSan** (`-fsanitize=address,undefined`) sobre la batería E2E de C99 generado en CI.
  - Limpiar restos obsoletos: reemplazar `unsafe { printf(...) }` por `print(...)` en `editors/vscode/README.md`, actualizar/archivar `examples/windows/` con llamadas removidas a `skia_save_png`, y alinear `docs/FFI_AND_GUI_GUIDE.md` (`fn main()` sin `return 0;`) y claims de `README.md` (precisar alcance exacto de `-DU_CHECK_LEAKS` y garantías de actores).

### Fase 1 — Lenguaje, aislamiento de módulos y ABI limpia (1–2 meses)
*Objetivo: hacer que proyectos medianos/grandes y librerías sean mantenibles y fáciles de interoperar.*
- **Namespaces y módulos calificados** en `module_loader.rs` / `type_checker.rs` (evitar colisiones globales entre paquetes).
- **Atributos ABI y testing:** `#[export]`, `#[no_mangle]`, `#[repr(C)]`, `#[test]`, `#[ignore]`, `#[allow(...)]`. Emitir `__attribute__((export_name(...)))` automáticamente en `wasm.rs` para eliminar puentes C manuales (`wasm_exports.c`).
- **Depuración real:** emitir directivas `#line` en `codegen/c.rs` y mejorar `U_CHECK_LEAKS` (registrar sitio/bytes de fuga).
- **Ergonomía esencial de tipos:** `char`, `u64`, `[T; N]` / `&[T]`, `String::len()` / `==`, `map`/`and_then`/`unwrap` en `Option`/`Result`, `loop`/`while let` y *match guards*.
- **Tooling base:** `ul test` multi-archivo/directorio, `ul fmt` basado en lexer/AST (comentarios multilínea + espaciado + ancho) y ampliar `ul fix` a los 15–20 errores más frecuentes.
- **Cerrar inconsistencias de actores/WASM:** auditar recursivamente `Vec`/`HashMap`/structs en `is_actor_safe_state_type`; reportar error claro (en vez de stub silencioso) para `await`/timeouts no soportados en `wasm32-freestanding`.

### Fase 2 — `stdlib` de producción: datos, red segura y criptografía (2–3 meses)
*Objetivo: cubrir lo que el 90% de las apps y servicios necesitan sin reinventar la rueda en cada proyecto.*
- **`std.json` real:** parser recursivo con AST/DOM, floats, objetos/arrays anidados y escape/unescape correcto de strings y Unicode.
- **`std.bytes` + codificación:** buffers binarios (`Vec<u8>` helpers), *endianness*, Base64, Hex, *percent-encoding*.
- **`std.crypto` (sobre backend C portable / SO):** CSPRNG, SHA-256/512, HMAC, AES-GCM/ChaCha20-Poly1305, Ed25519/X25519, comparación en tiempo constante.
- **`std.net` + `std.http` completos:** IPv6, UDP, DNS, timeouts, headers map, todos los códigos HTTP, `chunked`, redirects, query/URL parser, `multipart`, y eliminación del tope rígido de 1 MiB.
- **HTTPS/TLS nativo:** integración modular (idealmente delegando al stack TLS del SO en móvil/escritorio — `HttpsURLConnection` / `NSURLSession` / `Schannel` — o backend opcional `mbedtls`/`rustls` para servidores/Linux).
- **Resto de `stdlib`:** `fs` binario + directorios + paths, `collections` (`HashSet`, sort $O(n \log n)$, `get -> Option<V>`), `str` UTF-8 seguro + `StringBuilder` + regex ligero, `time` ISO-8601/UTC, `log` estructurado, y driver/paquete oficial de **SQLite / KV embebido**.
- **Concurrencia de usuario:** canales tipados, `Mutex`/`RwLock`/`Atomic*` y cancelación estructurada.

### Fase 3 — Móvil de primera clase: packager unificado, bus ABI y plugins (2–3 meses)
*Objetivo: que apps Android/iOS con hardware y servicios del SO sean viables sin hackear scripts ni forks.*
- **Completar `compiler/src/packager/android.rs`:**
  - Compilar automáticamente `entry` `.ul` a `assets/<app>.wasm` **o** `lib/<abi>/libuapp.so` (NDK `arm64-v8a`, `armeabi-v7a`, `x86_64`) y empaquetarlo dentro del APK/AAB.
  - Perfil `--release` real (`debuggable=false`, optimización, *strip* de símbolos, *ABI splits*), usar `package_id`, *manifest merging* y `adb logcat` streaming.
  - Plantillas `ul new --template android` y `--template ios` en `scaffold.rs`.
- **Bus ABI bidireccional en `runtime/mobile_entry.c`:** request/response asíncrono + stream de eventos con buffers binarios/JSON, hooks de ciclo de vida, permisos en *runtime* y `onActivityResult`.
- **Sistema de plugins nativos (`ul-plugin.toml` / `[plugins]`):** fusiona bindings `.ul`, fuentes Java/Kotlin/Swift/Obj-C, dependencias Gradle/SPM, permisos, reglas ProGuard y claves `Info.plist`.
- **Paquetes de plugins oficiales de referencia (priorizados por demanda real):**
  1. `ul-mobile-secure-storage` (AndroidKeyStore / Keychain) + `ul-mobile-biometric`.
  2. `ul-mobile-http` (HTTPS nativo del SO).
  3. `ul-mobile-sqlite` (persistencia local).
  4. `ul-mobile-nfc` (Ndef / NfcA transceive) y `ul-mobile-ble`.
  5. `ul-mobile-camera-qr`, `ul-mobile-notifications`, `ul-mobile-location`, `ul-mobile-share-files`.
- **Puente WebView unificado:** estandarizar el contrato JS ↔ WASM/Nativo entre Android WebView, iOS `WKWebView`, Windows `WebView2` y Linux `WebKitGTK` (evitando mantener un crate `tao`+`wry` aislado por app).

### Fase 4 — UI, Studio y experiencia de desarrollador (2–3 meses)
*Objetivo: hacer agradable trabajar todos los días con U-Lang.*
- **Decisión explícita de UI:** consolidar **Híbrida (WebView + WASM/IPC)** como ruta oficial para apps de negocio/formularios/móvil; acotar `runtime/gui/` o invertir en él por etapas (layout + `WM_SIZE`/`WM_DPICHANGED`, fuentes reales/UTF-8 + XKB en Wayland/X11/Cocoa, HiDPI, IME, portapapeles, widgets básicos, accesibilidad).
- **U-Lang Studio:** WebView embebido (sin depender de `chrome --app=`), integración de `keyring` del SO, firma release configurable desde UI.
- **`u-lsp` y `u-dap`:** *references*, *workspace symbols*, *semantic tokens*, *inlay hints*, *signature help*; en `u-dap`, `attach`/`pause`/breakpoints condicionales/*watch*.
- **Documentación y onboarding:** guías prácticas de apps completas (CLI, Web/PWA, API REST segura, Android híbrida con plugin nativo), recetas de FFI y soporte opcional para MSVC/detección guiada de toolchains en Windows.

### Fase 5 — Ecosistema, seguridad *supply-chain* y madurez `v1.x` (2–3 meses)
*Objetivo: habilitar adopción en equipo y en producción.*
- **Registro público endurecido (`u-registry` → `packages.u-lang.dev`):** TLS nativo o despliegue oficial documentado, RBAC/tokens por usuario y paquete, *yanking*/deprecación, *rate limiting*, apagado ordenado y backend SQLite/Postgres (en lugar de JSON plano).
- **Confianza en paquetes y binarios:** firmas Ed25519/Sigstore en `ul.lock`, firma Authenticode/codesign de releases `ul`, builds reproducibles y verificaciones de auditoría.
- **QA y rendimiento continuo:** `cargo-fuzz`/libFuzzer, jobs ASan/UBSan/TSan, pruebas reales en emulador Android y simulador iOS, validación en hardware ARM64/RISC-V64, pruebas de `WebKitGTK` en Linux, cobertura de código y benchmarks de tamaño/arranque por commit.
- **Backend LLVM IR:** definir claramente su futuro (completar los ~19 casos `; unsupported:` + `!dbg` o mantenerlo explícitamente como experimental/opt-in fuera de promesas `1.0`).

---

## 4. Matriz rápida de priorización

| Iniciativa | Impacto en desarrolladores | Esfuerzo | Qué desbloquea |
|---|---|---|---|
| **Fixes de *soundness* Fase 0.5 (`struct { r: &T }`, `break`/move, `r = &y`, actors, C99 UB, ASan/UBSan)** | Muy alto | Medio | Eliminación real de *use-after-move*, deadlocks, colas ilimitadas y UB silencioso |
| **Exports `#[export]`/`#[no_mangle]` en WASM/C99** | Muy alto | Bajo | Elimina puentes C manuales; habilita librerías y FFI limpios |
| **Compilar `.ul`→`.wasm`/`.so` + manifest merging en `android.rs`** | Muy alto | Medio | Apps Android reales con un solo comando `ul package` |
| **Bus ABI bidireccional + plugins nativos (`ul-plugin.toml`)** | Muy alto | Medio–Alto | NFC, Biometría, KeyStore, BLE, Cámara, GPS, Push sin inflar `stdlib/` |
| **`std.json` real + `std.bytes`/crypto + `std.http` completo + HTTPS** | Muy alto | Alto | Consumo seguro de APIs, auth, protocolos binarios y apps conectadas |
| **Namespaces de módulos + `#line` en C99 + `ul test` multi-archivo** | Alto | Medio | Proyectos medianos/grandes y depuración real |
| **Fixes inmediatos (`apple.rs`/UIKit, `HashMap`, `time` monotónico, CSPRNG Studio)** | Alto | Bajo | Estabilidad, confianza y cero bugs silenciosos |
| **Puente WebView unificado (Android + Desktop)** | Alto | Medio | Reutilizar UI entre Android, Windows, Linux y macOS |
| **`u-registry` endurecido + firmas `ul.lock` + CI real (emulador/sanitizers)** | Alto (adopción prod) | Alto | Uso seguro en empresas y equipos |
| **UI móvil nativa (`ui { ... }` en Android/iOS)** | Medio–Alto (a largo plazo) | Muy alto | No bloqueante si el camino híbrido WebView+WASM está bien resuelto |

---

## 5. Recomendación de enfoque

Para que U-Lang gane tracción real sin dispersarse:
1. **No competir por fuerza bruta con Kotlin/Flutter en widgets móviles nativos** en el corto plazo.
2. **Ganar en confiabilidad, portabilidad y simplicidad** ejecutando **Fases 0 → 1 → 2 (mínima: JSON, Bytes, Crypto, HTTP+HTTPS, SQLite) → 3 (Android + bus ABI + plugins)**.
3. **Validar cada fase con una app real (*dogfooding*)**: por ejemplo, reimplementar una app Android con NFC + KeyStore + Biometría + HTTPS sobre el nuevo sistema de plugins como prueba de aceptación de la Fase 3.

---

## 6. Contraste de revisión externa de portada (GitHub `README`)

El 2026-12-30 se contrastó punto por punto una revisión externa basada únicamente en una lectura previa del `README` público (anterior a `e173d67`, época `v1.5`/`v1.6`) frente al estado real en `HEAD` (`4ac8cf6`, `v1.0.0-rc.1`).

### 6.1 Puntos ya resueltos o desfasados (no requieren trabajo duplicado)

| Afirmación externa | Estado real verificado |
|---|---|
| Ejemplo de actores con `await` mientras el roadmap pone `async/await` en `v2.0` | **Desfasado.** `README.md` ya no tiene ese bloque; `async`/`await` (*stackless* C99 + pool) está implementado (`c.rs:1045, 1359, 3764`). |
| GUI con botones/campos y evento pendiente en `v1.7`; inicio rápido solo PNG | **Desfasado.** `ROADMAP.md` marca GUI nativa completa (`v1.0.0-rc.1`); solo quedan archivos legacy en `examples/windows/` con `skia_save_png`. |
| `print_clonable(p1)` exigiendo `Clone` en `Point` sin `impl Clone` | **Desfasado y falso a nivel compilador.** El snippet ya no existe y `Clone` es built-in/auto-derivado para structs y enums (`type_checker.rs:4276-4298`, `c.rs:2775-2865`). |
| Instrucción VS Code con `cd lsp` + `editors/vscode` y `npm run compile` como `.vsix` | **Desfasado.** `editors/vscode/README.md` usa `cd editors/vscode` y separa `compile` de `package` (`.vsix`). |
| Promesas de "sin segfaults", "paso de mensajes sin coste" o "GC opcional" | **Desfasado.** No existen en `README.md` ni docs activas; el proyecto declara explícitamente **sin GC**. |
| `v1.7` / `v2.0` fechadas en Q4 2026 como pendientes | **Desfasado.** El repo está en `v1.0.0-rc.1`. |
| Skia y SDL2 en el runtime | **Desfasado.** Ausentes en `compiler/`, `runtime/`, `stdlib/`, `lsp/`, `dap/` y `registry/`. `u_gui_native.c` usa Win32/Wayland/X11/Cocoa/PPM. Solo quedan referencias legacy en `examples/windows/` y `docs/proposals/`. |
| `print` / "Hola mundo" requiere `unsafe` | **Falso en `README.md` y compilador** (`print` es intrínseco seguro). **Cierto solo** en el ejemplo residual `editors/vscode/README.md:107-120` (`unsafe { printf(...); }`). |
| Lockfile/checksums y versión fija de Zig ausentes | **Ya existen.** `ul.lock` (SHA-256) está en `lockfile.rs` y Zig está fijado a `0.13.0` en los 5 jobs de `.github/workflows/test.yml` (solo falta re-hashear caché en `verify_lockfile` y evitar tragar errores en `update`). |
| `fn main()` sin tipo de retorno con `return 0;` | **Corregido en `README.md`**, pero persiste en `docs/FFI_AND_GUI_GUIDE.md:24-31` (`type_checker.rs:1630-1634` lo sigue aceptando por compatibilidad). |

### 6.2 Hipótesis que SÍ resultaron reales y útiles (incorporadas en la Fase 0.5)

- **Ownership:** `struct Foo { r: &T }` sin lifetimes/persistencia de préstamo; pérdida de estado en `break`/`continue` tras *move*; reasignación `r = &y` sin actualizar `borrows`; bypass indirecto en `let r = id_ref(&v[0]); v.push(x);`; faltan tests explícitos de rechazo sobre las 6 reglas de `docs/SPEC.md` (no 7). *(Nota: `return &local` directo e interprocedural **sí** está bien cubierto por `E0407`.)*
- **Actores:** aislamiento incompleto para `ptr` / `&T` / tipos anidados (`Vec<ptr>`, structs con `ptr`); el runtime inline de `codegen/c.rs` diverge de `runtime/actor_runtime.c` (sin guard de ciclos TLS, sin timeout en `u_actor_call` y con mailboxes **sin límite** en `u_actor_enqueue_mbox`); deadlock cruzado `A -> B -> A` posible en ambos runtimes y `async_queue` ilimitada en `actor_runtime.c`.
- **Backend C99:** overflow con signo sin `-fwrapv` ni helpers; `pre_stmts` parcial (riesgo de orden de evaluación en `Binary`/`Call`/`MethodCall`); `c_ident` no cubre nombres top-level ni escape de `__` ni `module_id`.
- **CI y disciplina de alcance:** falta compilar ejemplos de `README.md` en CI, faltan **ASan/UBSan** sobre C99 generado, conviene mantener el foco en endurecer el núcleo antes de abrir más frentes (descartando GC opcional).
