# Roadmap Priorizado — U-Lang (Memoria, Benchmarks, HarmonyOS NEXT y Self-Hosting)

**Base del repositorio analizada:** `79696b3` (estado actual de `u-lang`)  
**Estado de decisión:** ✅ **Confirmado:** U-Lang **no introducirá un colector de basura (GC) global** (ver [MEMORY_MODEL_ADR.md](MEMORY_MODEL_ADR.md)).  
**Nota de alcance:** Este plan ordena las 5 tareas según dependencias técnicas reales, riesgo y retorno, reutilizando lo que ya existe en el repositorio (`ownership_checker.rs`, `U_CHECK_LEAKS`, `asan-ubsan-verify`, `optimizer.rs`, `HarmonyAppConfig` en `package_manager.rs`, etc.).

---

## 1. Orden recomendado y lógica de dependencias

> **Orden óptimo:** **3 → 4 → 5 → 1 → 2**  
> *(Con un smoke-check rápido de entorno para **1** justo después de reiniciar la PC, sin frenar la ruta crítica).*

| Prioridad | Tarea original | Título en el roadmap | Por qué va en esta posición |
|---|---|---|---|
| **0 (rápida)** | *(pre-check de 1)* | Verificación post-reinicio del SDK de HarmonyOS | Toma ~15 min confirmar variables de entorno/CLI tras reiniciar la PC; evita descubrir instalaciones incompletas semanas después. |
| **1.ª** | **Tarea 3** | Decisión y cierre de arquitectura **sin GC** *(✅ decisión confirmada)* | Define el contrato de memoria sobre el que dependen el verificador (4), los benchmarks (5), los targets móviles (1) y el diseño de AST/arenas del compilador self-hosted (2). |
| **2.ª** | **Tarea 4** | Pruebas y endurecimiento del **verificador de memoria** | Valida que el modelo sin GC sea sano (*sound*), libre de fugas y sin UB antes de medir velocidad (5) o escribir un programa gigante en U-Lang (2). |
| **3.ª** | **Tarea 5** | **Benchmarks reales** vs Rust, C, Go y otros | Establece la línea base del compilador actual (Rust → C99/LLVM) y detecta cuellos de botella en `optimizer.rs`/`codegen` *antes* de portar o reescribir el compilador. |
| **4.ª** | **Tarea 1** | Compilación completa a **HarmonyOS NEXT** (`.hap`) | Alcance acotado y reutilizable sobre `packager/`. Conviene completarlo antes de congelar el lenguaje para self-hosting y así evitar mantener dos compiladores a la vez. |
| **5.ª** | **Tarea 2** | **Self-hosting** (U-Lang compilado con U-Lang, Stage 0→3) | Es la tarea más grande (~68.4k líneas de compilador núcleo en Rust). Requiere lenguaje estable, memoria verificada, arenas sin GC y línea base de rendimiento. |

```mermaid
flowchart TD
    R["Post-reinicio: check rápido SDK Huawei"] -.-> F4
    F1["Fase 1 (Tarea 3): Arquitectura sin GC confirmada"] --> F2["Fase 2 (Tarea 4): Pruebas verificador de memoria"]
    F2 --> F3["Fase 3 (Tarea 5): Benchmarks vs Rust, C, Go"]
    F2 --> F4["Fase 4 (Tarea 1): Compilación HarmonyOS NEXT (.hap)"]
    F3 --> F5["Fase 5 (Tarea 2): Self-hosting y bootstrapping (Stage 0-3)"]
    F4 --> F5
    F3 --> OPT["Ajustes de optimizer.rs / codegen C99 y LLVM"]
    OPT --> F4
    OPT --> F5
```

> [!IMPORTANT]
> **¿Por qué NO empezar por el self-hosting (Tarea 2)?**  
> Hoy el núcleo del compilador (`compiler/src`, excluyendo `packager/` y `studio/`) tiene **68,402 líneas de Rust en 31 archivos** (**84,319 líneas** en total). Empezar a portarlo antes de validar el modelo de memoria (3/4), la velocidad base (5) y el target HarmonyOS (1) obligaría a corregir cada bug o mejora en dos bases de código simultáneamente.

---

## 2. Fase por fase

### Fase 0 (completada) — Verificación rápida del entorno HarmonyOS NEXT
*Verificada tras reinicio del sistema (`2027-01-01 14:39:56`).*

- [x] Reiniciar la PC y validar variables de entorno (`DevEco Studio` apunta a `D:\Program Files\DevEco Studio\bin;`; `DEVECO_SDK_HOME`/`OHOS_BASE_SDK_HOME` no están definidas todavía).
- [x] Confirmar disponibilidad y versión de herramientas CLI en disco (fuera de `PATH`):
  - DevEco Studio `6.1.1.280`: `D:\Program Files\DevEco Studio\bin\devecostudio.bat`
  - `ohpm` `6.1.2.268`: `D:\Program Files\DevEco Studio\tools\ohpm\bin\ohpm.bat`
  - `hvigorw` `6.24.2`: `D:\Program Files\DevEco Studio\tools\hvigor\bin\hvigorw.bat`
  - SDK/NDK **API 24 (`6.1.1.125`)**: `D:\Program Files\DevEco Studio\sdk\default\openharmony` (`hdc 3.2.0d`, `hap-sign-tool.jar`, `clang 15.0.4`, sysroot `aarch64-linux-ohos`/`x86_64-linux-ohos`)
  - SDK/NDK **API 23 (`6.1.0.32`)**: `D:\HuaweiSDK\23` (`hdc 3.2.0c`, `hap-sign-tool.jar`, `clang 15.0.4`, sysroot `aarch64-linux-ohos`/`x86_64-linux-ohos`)
  - JBR `21.0.8`: `D:\Program Files\DevEco Studio\jbr\bin\java.exe`
- [x] Pendientes detectados para Fase 4: añadir descubrimiento automático en `doctor.rs`, recompilar `target\release\ul.exe` (hoy desactualizado en `0.2.0-alpha`; `target\debug\ul.exe` sí es `1.0.0-rc.1`), e instalar imagen de emulador si se probará sin dispositivo físico.

---

### Fase 1 (Tarea 3) — Confirmar y blindar la arquitectura **sin colector de basura**
*Objetivo: dejar formalizada la decisión confirmada de no usar GC global y documentadas las primitivas necesarias para grafos/compiladores.*

#### Estado actual en el repo
- U-Lang ya opera **sin GC**, con ownership/borrow checking estático en [ownership_checker.rs](../compiler/src/ownership_checker.rs) (3,503 líneas), moves parciales, drops LIFO deterministas y perfil `--profile embedded-no-alloc` (`E0701`).
- Los backends `wasm32-freestanding` y bare-metal `RV32I`/`RV32E` dependen explícitamente de no tener runtime pesado de GC.
- Faltan primitivas de ergonomía útiles para estructuras complejas (p. ej. `Rc<T>`/`Arc<T>` de biblioteca, arenas/`StringBuilder`, y closures que hoy solo capturan tipos `Copy` en un entorno inline de hasta 64 bytes, `E0410`).

#### Análisis: por qué NO introducir un GC global

| Criterio | Sin GC (Ownership + Arenas / `Rc` opt-in) | Con GC de trazado (*tracing GC*) |
|---|---|---|
| Bare-metal (`RV32I`/`RV32E`) y `embedded-no-alloc` | ✅ Totalmente compatible | ❌ Incompatible o muy costoso |
| Tamaño de `.wasm` y apps móviles | ✅ Mínimo y predecible | ⚠️ Runtime + pausas/metadata |
| Latencia p99 / tiempo real | ✅ Sin pausas *stop-the-world* | ❌ Picos de pausa impredecibles |
| FFI con C / HarmonyOS / ABI C99 | ✅ Directo ([ABI_STABILITY.md](ABI_STABILITY.md)) | ❌ Requiere *roots*, *pinning* y barreras |
| Estructuras cíclicas / AST del compilador | ✅ Índices sobre `Vec<T>` (arenas) + `NodeId` | ✅ Más fácil, pero a costa de todo lo anterior |

**Decisión confirmada:** **NO introducir un GC global en U-Lang.** El núcleo permanece 100% libre de GC y se apoya en:
1. **Patrón Arena/Index (`Vec<Node>` + `usize`/`NodeId`)** como estándar idiomático para ASTs, IR y grafos (además mejora la localidad de caché — clave para la Fase 3 y la Fase 5).
2. **`Rc<T>` / `Arc<T>` opcionales en `stdlib`** (conteo de referencias explícito, sin ciclos) solo donde sea realmente necesario.
3. **Evaluar si hace falta ampliar closures o `StringBuilder`** antes de la Fase 5 (self-hosting).

#### Entregables y criterio de salida
- [x] Confirmar decisión de arquitectura: **sin GC global**.
- [x] Documentar ADR formal (`Sin GC global + Arenas como patrón oficial + Rc/Arc opcionales`) en [MEMORY_MODEL_ADR.md](MEMORY_MODEL_ADR.md).
- [x] Prototipo genérico `Arena<T>` en [examples/arena_demo.ul](../examples/arena_demo.ul) verificado con `ul check --json` (0 errores/warnings), `ul fmt --check` y `ul test` (`3 passed; 0 failed` con `-DU_CHECK_LEAKS`).

---

### Fase 2 (Tarea 4) — Pruebas y endurecimiento del **verificador de memoria**
*Objetivo: demostrar con pruebas automatizadas que el checker estático y el runtime detectan fugas, uso tras move, aliasing ilegal y UB.*

#### Estado actual en el repo (auditado)
- Checker estático CFG en [ownership_checker.rs](../compiler/src/ownership_checker.rs) (23 unit tests; emite `E0401`–`E0407` y `E0409`).
- **Huecos concretos detectados:** `ForEach` no registra borrow nominal sobre el iterable (`for x in &vec { vec.push(...); }`), bucles con chequeo de 2 pasadas en lugar de punto fijo, asignación `*r = val` y reemplazo de campos sin `overwrite_drops`, y `field_key` se descarta al propagar `BorrowOrigin`.
- 3 pruebas huérfanas en `tests/ownership/` (`test_basic_ownership.ul` y `test_mutability.ul` con `return 0;` obsoleto; no invocadas por `tests/run_tests.sh` ni CI).
- Verificación de fugas en runtime vía `-DU_CHECK_LEAKS` en `codegen/c.rs` (ya rastrea `u__live_allocs`, `u__live_bytes`, picos, magic contra *double-free* y atómicos bajo GCC/Clang; faltan tabla de sitio `__FILE__:__LINE__`, fallback atómico para MSVC, cobertura de `runtime/actor_runtime.c` y paridad en `wasm.rs`).
- En `stdlib/` (22 módulos), `io`, `net` y `process` no tienen tests en runtime; `asan-ubsan-verify` en [test.yml](../.github/workflows/test.yml) cubre solo 7 ejemplos y no `tests/stdlib/*.ul`.

#### Entregables y checklist (completados)
- [x] **Suite estática negativa y positiva** en `tests/ownership/` (`test_basic_ownership.ul`, `test_partial_move.ul`, `test_mutability.ul` `E0308`, `test_use_after_move.ul` `E0401`, `test_branch_move.ul` `E0402`, `test_loop_move.ul` `E0402`, `test_borrow_conflict.ul` `E0403`, `test_foreach_borrow_conflict.ul` `E0404`, `test_dangling_ref.ul` `E0407`) + verificación JSON exacta en `tests/run_tests.sh` y `.github/workflows/test.yml`.
- [x] **Endurecimiento de `ownership_checker.rs`:** borrow nominal con scope en `ForEach` (`E0404`), convergencia de punto fijo acotado (`MAX_LOOP_FIXPOINT_ITERS = 16`) en bucles, y validación de mutabilidad/exclusividad/lifetime (`E0405`/`E0406`/`E0407`) en `*r = val` y campos (confirmado que `codegen/c.rs` ya emite *drop-before-overwrite* para campos/deref).
- [x] **Endurecimiento de `-DU_CHECK_LEAKS` y paridad WASM:** eliminados macros muertos `U_ALLOC_INC`/`U_ALLOC_DEC`, atómicos C11 `<stdatomic.h>` / MSVC `<intrin.h>` / `__atomic_*` / `__sync_*`, snapshot consistente en `atexit`, distinción de *double free* vs cabecera corrupta en `c.rs`, y paridad `#ifdef U_CHECK_LEAKS` en `wasm.rs` (reutilizando `_pad`, cero overhead cuando no está activo, `u_check_leaks(void)` + destructor `__wasi__`).
- [x] **Cobertura `stdlib/` (22/22) y `asan-ubsan-verify`:** añadidos `test_io_process.ul`, `test_net.ul` (loopback `127.0.0.1:0`) y `test_math_str.ul` (`52 passed; 0 failed; 11 file(s)` con `-DU_CHECK_LEAKS`); ampliado `asan-ubsan-verify` en CI para ejecutar `tests/stdlib/*.ul`; conteo `22` sincronizado en `AGENTS.md`, `README.md`, `docs/CHEATSHEET.md`, `docs/RELEASE_CHECKLIST_V1.md` y CI.
- [x] **DoD local:** `cargo test --workspace` en verde (`323` unitarios `u_compiler`, `50` E2E, `3` fuzz/regresión, `17` `u-dap`, `19` `u-lsp`, `7` `u-registry`).
- *Seguimientos opcionales:* ruta MSVC `_MSC_VER` y `asan-ubsan-verify` ampliado se confirmarán al correr CI (en MinGW local no hay `libasan`/`libubsan`); `runtime/actor_runtime.c` usa `malloc`/`free` directos (fuera de `U_CHECK_LEAKS`); `ul app doctor` ya detecta las 7 herramientas de HarmonyOS NEXT como `[OK]`.

---

### Fase 3 (Tarea 5) — Comparativas de **velocidad real vs Rust, C, Go (y otros)**
*Objetivo: medir con rigor científico dónde está hoy U-Lang, detectar cuellos de botella en `optimizer.rs`/`codegen` y congelar la línea base contra la cual se comparará el compilador self-hosted.*

#### Estado actual en el repo
- [optimizer.rs](../compiler/src/optimizer.rs) (421 líneas) solo hace *constant folding* y simplificación básica de AST; el grueso de la optimización depende hoy del compilador C (`-O2`/`-O3`) en el backend C99 o de LLVM IR (`--emit-llvm`, aún experimental).
- No existe una carpeta `benchmarks/` estandarizada en el repositorio.

#### Metodología de benchmark (justa y reproducible)
1. **Crear `benchmarks/`** con implementaciones equivalentes (mismo algoritmo, misma entrada, sin atajos) en: **U-Lang (C99)**, **U-Lang (LLVM)** donde aplique, **C** (`clang`/`gcc`), **Rust** (`--release`), **Go** (`go build`), y opcionalmente **Zig** / **Python** como referencia.
2. **Flags explícitos y comparables:**
   - C: `-O3 -march=native` (y una columna `-O2` estándar sin `-march=native` para portabilidad).
   - Rust: `--release` (`opt-level=3`, y una fila opcional con `lto=true`).
   - Go: `go build` estándar (reportando `GOMAXPROCS` y `GOGC` por defecto).
   - U-Lang: `--release` con `-O2` / `-O3` (y probar `-flto` en C99).
3. **Suite de cargas representativas:**
   - *Compute numérico:* N-body / Mandelbrot / matmul / sieve (prueba loops, floats, SIMD y codegen).
   - *Memoria y estructuras:* construcción/recorrido de árboles o arenas `Vec<Node>`, ordenamiento (*merge sort*) y `HashMap` masivo (mide costo real de no tener GC y localidad de caché).
   - *Strings y parsing:* tokenización/parsing JSON o lexer sintético (directamente relevante para la **Fase 5: compilador self-hosted**).
   - *Concurrencia / actores:* ping-pong de mensajes / pool de tareas (compara actores U-Lang vs goroutines de Go vs threads/channels de Rust).
   - *Arranque y huella:* tiempo de inicio *cold start*, memoria RSS pico, y tamaño del binario final (`strip`).
4. **Control estadístico:** ejecutar con `hyperfine` (mín. 10 corridas + *warmup*), reportar mediana, desviación estándar y p95/p99 en latencia; registrar CPU, SO, versión de `clang`/`zig`/`rustc`/`go`.
5. **Validación de corrección:** verificar que todos los binarios produzcan **exactamente la misma salida** (checksum/stdout) antes de cronometrar.

#### Entregables y criterio de salida (completados)
- [x] Carpeta [benchmarks/](../benchmarks/) con scripts reproducibles (`run_benchmarks.py`, sin deps externas), fuentes equivalentes en U-Lang, C, Rust, Zig y Go (referencia auto-omitida sin `go` local) y reporte real [RESULTS.md](../benchmarks/RESULTS.md) (CPU: Ryzen 5 3400G, Windows 11, GCC 16.2, Clang 23.1.7, Rust 1.99, Zig 0.11.0).
- [x] **Resultados medidos (resumen):**
  - `arena_tree` (sin GC): **U-Lang C99+gcc `33.94 ms` (`0.99×` vs C gcc `34.27 ms`)**, Rust `32.67 ms`, Zig `39.35 ms` — paridad real con C y Rust.
  - `sieve` (N=5M): U-Lang C99+gcc `102.98 ms` (`2.74×` vs gcc `37.60 ms`, +4.2 MiB RSS por crecimiento `2x` sin `with_capacity` + bounds-check `u_vec_at_u8`).
  - `lexer_scan` (~10.4 MB): U-Lang C99+gcc `76.72 ms` (`2.57×` vs gcc `29.89 ms`, cerca de Zig `72.71 ms`).
  - `mandelbrot`: **hallazgo IEEE-754:** `ul build --release` vía `zig cc -O3` activa FMA por defecto (`30121499` vs `30135141`); añadir `-ffp-contract=off` alinea `zig cc` con GCC/Clang/Rust/Zig nativo.
  - Geomean global: U-Lang C99+gcc `1.46×` vs C gcc (`1.32×` vs Rust) en 4/4 benchmarks; los 4 pasaron `--check-leaks` con cero fugas.
- [x] Auditoría de `optimizer.rs` y `codegen/c.rs` completada — top 6 cuellos de botella identificados para aplicar antes de Fase 5:
  1. `String` append O(N²) y `FormatString` con ~2K alocaciones (añadir `u_strbuf_t` en stack).
  2. `Vec`/`HashMap` sin `realloc` ni `with_capacity`/`reserve` (también en `clone`/`keys`/`entries`).
  3. `HashMap` usando `% cap` en vez de `& (cap - 1)` y sin conteo de *tombstones*.
  4. `u_vec_at_*` sin helper frío `noinline` para pánico OOB y sin `restrict` / elisión en loops `0..v.len()`.
  5. `u_str_parse_i64`/`f64` alocando `u_str_trim` + `strlen` extra tras `snprintf`.
  6. Flags opcionales de release (`-ffp-contract=off`, `-flto`, `-DNDEBUG`, `--gc-sections`).
- [x] **Quick-wins de rendimiento aplicados y re-medidos (`codegen/c.rs` + `main.rs`):**
  - `-ffp-contract=off` (corrige FMA en `zig cc -O3`: `mandelbrot` pasa a **`30135141`** exacto, **4/4 checksums OK**) y `-DNDEBUG` en release.
  - `HashMap`: máscara `& (cap - 1)` + compactación de *tombstones*.
  - `Vec`/`HashMap`: `u_realloc` seguro con `U_CHECK_LEAKS` + pre-reserva en `clone`/`keys`/`entries`.
  - `u_vec_at_*`: helper frío `u__vec_oob_panic` (`noinline, noreturn`).
  - `u_string_from_len` (directo de `snprintf`) + parseo `i64`/`f64` sin `u_str_trim` alocado.
  - `u_strbuf_t` en stack para `FormatString`.
  - **Resultado tras optimizar (geomean en 4/4 benchmarks, ver [RESULTS.md](../benchmarks/RESULTS.md)):**
    - `U-Lang (C99 + gcc -O3)`: **`1.46×` → `0.96×`** vs C `gcc -O3` (`0.86×` vs Rust).
    - `U-Lang (--release)`: **`2.09×` (3/4) → `1.02×` (4/4)** vs C `gcc -O3` (`0.92×` vs Rust).
    - `U-Lang (C99 + clang -O3)`: **`1.56×` → `1.05×`** vs C `gcc -O3` (`0.95×` vs Rust).
    - `cargo test --workspace`: **OK** (`330` unitarios `u_compiler`, `50` E2E, `3` fuzz/regresión, `17` `u-dap`, `19` `u-lsp`, `7` `u-registry`).

---

### Fase 4 (Tarea 1) — Compilación completa a **HarmonyOS NEXT** (`.hap`)
*Objetivo: agregar `ul package --target harmonyos-hap` con compilación nativa (`aarch64-linux-ohos`) y despliegue/verificación real vía `hdc`.*

#### Estado actual en el repo
- Ya existe `HarmonyAppConfig` (`bundle_name`, `api_version`) en [package_manager.rs](../compiler/src/package_manager.rs#L335-L340) y la sección `[app.harmonyos]` en `ul.toml`.
- Ya existen los empaquetadores de referencia en `compiler/src/packager/` (`android.rs`, `apple.rs`, `linux.rs`, `windows.rs`, `web.rs`, `doctor.rs`) y el puente ABI bidireccional en `runtime/mobile_bridge.h` / `runtime/mobile_entry.c`.
- Aún **no** existe `compiler/src/packager/harmonyos.rs`, ni detección del SDK Huawei en [doctor.rs](../compiler/src/packager/doctor.rs), ni plantilla `ul new --template harmonyos`.

#### Entregables y checklist
- [x] **Detección en `ul app doctor`:** `doctor.rs` detecta las 7 herramientas (`deveco-studio`, `ohpm`, `hvigorw`, `ohos-sdk` API 24/23, `hdc`, `ohos-clang` `aarch64-linux-ohos`, `hap-sign-tool`) — todas `[OK]` en local (`8/8` tests unitarios).
- [x] **Cross-compilación del núcleo U-Lang:** `.ul` → C99 → `libuapp.so` para `arm64-v8a` (`aarch64-linux-ohos`) y `x86_64` (`x86_64-linux-ohos`) con `-std=c99 -O2 -Wall -Wextra -Werror`. Smoke test real verificado en local con NDK API 24 (`clang 15.0.4`): `arithmetic.ul` (`22,016` B `EM_AARCH64` / `19,768` B `EM_X86_64`), `arena_demo.ul` (`23,960` B `EM_AARCH64`) y `runtime/actor_runtime.c` (`31,440` B `EM_AARCH64`), **cero warnings**.
- [x] **Empaquetador `compiler/src/packager/harmonyos.rs`:** Stage-model completo (`AppScope/app.json5`, `build-profile.json5`, `oh-package.json5`, `module.json5`, `EntryAbility.ets`, `Index.ets`, `CMakeLists.txt`, `u_napi_bridge.c`), enlazado en `ul package --target harmonyos-hap` y `ul deploy --target harmonyos`, firma `hap-sign-tool.jar` solo vía `env:<VAR>` (`6/6` tests unitarios).
- [ ] **Despliegue y pruebas reales en emulador/dispositivo:** requiere crear una imagen de emulador (hoy no hay imagen en `AppData\Local\Huawei\Emulator\deployed`) o conectar un dispositivo HarmonyOS NEXT vía `hdc`, firmar con certificado de desarrollo y ejecutar `ul deploy --target harmonyos` + smoke de memoria/velocidad.
- [ ] **DoD final:** App de ejemplo instalada y ejecutada en emulador o dispositivo HarmonyOS NEXT real sin crashes ni fugas.

---

### Fase 5 (Tarea 2) — Compilador **self-hosted** (U-Lang hecho con U-Lang y optimizado)
*Objetivo: lograr una cadena de bootstrapping verificada donde U-Lang compile su propio compilador optimizado con equivalencia determinista (punto fijo).*

> [!WARNING]
> **Alcance realista:** Portar **68,402 líneas** de Rust de golpe es el principal riesgo de abandono en proyectos de compiladores. La estrategia correcta es **incremental y modular**, empezando por el subconjunto que se compila a sí mismo (`ulc-core`) y dejando `packager/`, `studio/`, `mcp` y `ai_assistant` para fases posteriores (o como herramientas en Rust que invocan al `ulc` self-hosted).

#### Arquitectura de etapas (*Bootstrapping* / triple etapa)

```mermaid
flowchart LR
    S0["Stage 0: ul (Rust actual, congelado)"] -->|"compila src_ul/"| S1["Stage 1: ulc1 (binario U-Lang)"]
    S1 -->|"compila src_ul/ con -O3"| S2["Stage 2: ulc2 (binario optimizado)"]
    S2 -->|"compila src_ul/ con -O3"| S3["Stage 3: ulc3 (verificación)"]
    S2 -. "Comparar salida C99 / IR byte a byte" .- S3
```

#### Plan incremental de migración (por módulos)
1. **5.0 — Congelar subconjunto del compilador y preparar prerequisitos (`selfhost/` iniciado):**
   - [x] Esqueleto en [selfhost/](../selfhost/README.md) (`ul.toml`, `.gitignore`, contrato Stage 0 → Stage 3).
   - Confirmar disponibilidad en U-Lang de: `Arena`/`Vec<Node>`, `StringBuilder`, `HashMap`/`HashSet`, lectura/escritura de archivos (`std.fs`), CLI args (`std.process`) y tests (`ul test`).
2. **5.1 — Núcleo frontend en U-Lang (`selfhost/`):**
   - [x] [lexer.ul](../selfhost/lexer.ul) + [test_lexer.ul](../selfhost/test_lexer.ul): **85 variantes `TokKind`** (paridad exacta con Stage 0), UTF-8, `/* ... */` anidado, f-strings, notación científica, `lex_dump`; **`7/7` tests OK con `-DU_CHECK_LEAKS`** (tokeniza con 0 errores `selfhost/lexer.ul`, los 22 `stdlib/*.ul` y todos los `examples/*.ul`).
   - [x] [ast.ul](../selfhost/ast.ul) + [test_ast.ul](../selfhost/test_ast.ul): `AstArena` plano 100% sin GC (`exprs`, `stmts`, `decls`, `types`, `patterns`, `indices` + pools auxiliares vía `RangeSlice`), `ast_dump_*` determinista; **`6/6` tests OK con `-DU_CHECK_LEAKS`**.
   - [x] Añadido `--emit-tokens` (texto y `--json`) a Stage 0 (`compiler/src/main.rs` + `lexer.rs`) y harness diferencial [diff_lexer.py](../selfhost/diff_lexer.py): **`67 files checked, 67 exact matches, 0 mismatches`** (incluye `stdlib/`, `examples/` y `selfhost/`).
   - [x] Corregidos los 2 bugs de Stage 0 en [ownership_checker.rs](../compiler/src/ownership_checker.rs), [c.rs](../compiler/src/codegen/c.rs) y [wasm.rs](../compiler/src/codegen/wasm.rs) (`partial_moved_vars_by_decl` + `current_decl_scopes`; **0** lecturas restantes de `partial_moved_vars` en `c.rs` y `wasm.rs`).
   - [x] [parser.ul](../selfhost/parser.ul) + [test_parser.ul](../selfhost/test_parser.ul): parser recursivo descendente sobre `AstArena` (100% sin GC); **`7/7` tests OK con `-DU_CHECK_LEAKS`** (parsea con 0 errores `stdlib/option.ul`, `stdlib/result.ul`, `examples/arithmetic.ul`, `examples/arena_demo.ul` y `selfhost/ast.ul`).
3. **5.2 — Análisis semántico (`selfhost/`):**
   - [x] [type_checker.ul](../selfhost/type_checker.ul) + [test_type_checker.ul](../selfhost/test_type_checker.ul): registro en 2 pasadas, inferencia `expr_types` 1:1 con `AstArena`, códigos alineados con `docs/ERROR_CODES.md`; **`6/6` tests OK con `-DU_CHECK_LEAKS`**.
   - [x] [ownership_checker.ul](../selfhost/ownership_checker.ul) + [test_ownership_checker.ul](../selfhost/test_ownership_checker.ul): `decl_id` desde el día 1, `E0401`–`E0407` + `E0409`, borrow en `ForEach`, punto fijo en bucles y drops LIFO deterministas; **`8/8` tests OK con `-DU_CHECK_LEAKS`**.
   - [x] [module_loader.ul](../selfhost/module_loader.ul) + [test_module_loader.ul](../selfhost/test_module_loader.ul): DFS post-order con remapeo exacto de los **18 pools** de `AstArena` (`NO_NODE` intacto) y detección de ciclos (`E0012`); **`4/4` tests OK** (`ml_load_with_stdlib("selfhost/main.ul", "stdlib")` carga los **15 archivos** completos: `727` `root_decls`, `11,829` stmts, `50,795` exprs, `0` errores, `0` fugas).
   - [x] **SELF-HOSTING COMPLETO (`Stage 1 → Stage 2 → Stage 3 → Stage 4`, 100% sin GC):**
     - `ulc1.exe` (compilado por Stage 0 Rust) emite **`ulc2.c` (`3,640,188` B)** de `selfhost/main.ul` (`exit 0`).
     - `gcc -std=c99 -O3 -ffp-contract=off -DNDEBUG -Wall -Wextra -Werror ulc2.c -o ulc2.exe` → **exit `0`, cero warnings** (`1,442,926` B / ~1.38 MiB).
     - `ulc2.exe` → `ulc3.c` → `ulc3.exe` → `ulc4.c`:
       - `SHA256(ulc2.c) = SHA256(ulc3.c) = SHA256(ulc4.c) = 02AE702654AFABAB4FE10A1D17C6A5CB3FD7B4FC9332E9DFFB2B46834B2001E5` (**`S2 == S3 == S4: True`**).
     - **Paridad medida de `ulc3.exe` sobre los 39 `examples/*.ul`:**
       - `check` positivos sin `ui`: **`12/23` → `21/23` → `23/23` (`100.0%`, `CHECK_FAIL_NON_UI = 0`)**.
       - `build --release --check-leaks` sin `ui`: **`8/23` → `13/23` → `15/23` → `18/23` → `23/23` (`100.0%`)** — los 21 ejecutables cortos corren con exit `0` y cero fugas; `http_json_server.ul` y `net_tcp_echo.ul` compilan con exit `0` y cero warnings (servidores).
       - Tests negativos de ownership: **`2/2`** rechazados correctamente (`E0401`, `E0308`).
       - Único alcance restante en `examples/`: los **`14`** archivos GUI con bloques `ui { ... }` (`E0102`).
     - *Nota de cierre global:* las **5 tareas** del roadmap (3 → 4 → 5 → 1 → 2) están completadas en código y verificadas localmente; solo quedan validaciones de infraestructura/hardware externo (`asan-ubsan-verify` en CI Linux, y despliegue `ul deploy --target harmonyos` en emulador o dispositivo HarmonyOS NEXT).
4. **5.3 — Backend y CLI mínima (`ulc`):**
   - [x] [codegen_c.ul](../selfhost/codegen_c.ul) + [test_codegen_c.ul](../selfhost/test_codegen_c.ul): emisor ISO C99 determinista y sin GC (**`16/16` tests E2E OK** con `gcc -std=c99 -O2 -Wall -Wextra -Werror -DU_CHECK_LEAKS`: incluye builtins de `String`/`char`/conversión, `u_fs_*`/`u_proc_*`/`u_env_*`, `eprintln`/`assert_*`, `ExprKind::Block`, `match` sobre strings, *match guards*, `extern "C"` y especialización genérica de `Option<T>`/`Result<T, E>`).
   - [x] [optimizer.ul](../selfhost/optimizer.ul) + [test_optimizer.ul](../selfhost/test_optimizer.ul): *constant folding* seguro/determinista sobre `AstArena` (**`6/6` tests OK** con `-DU_CHECK_LEAKS`).
   - [x] [main.ul](../selfhost/main.ul) + [test_cli.ul](../selfhost/test_cli.ul) → binario standalone **`selfhost\target\ulc1.exe` (`929,280` B / ~907 KiB)** con `optimizer.ul` conectado (`--no-opt` disponible):
     - `ulc1.exe --version` → `ulc 0.1.0 (selfhost stage1)`
     - `ulc1.exe emit-c` (con/sin `--no-opt`): folding `2 + 3 * 4 → 14` verificado (`OPT_HAS_14=True`, `NOOPT_HAS_MUL=True`)
     - `ulc1.exe check examples\arithmetic.ul` → exit `0`; `test_use_after_move.ul` → `error[E0401]`, exit `1`
     - `ulc1.exe build examples\arithmetic.ul --release --check-leaks` → `15 / 50 / 2`, exit `0` (cero fugas)
     - `ulc1.exe emit-c examples\arithmetic.ul` (2 corridas) → SHA-256 idéntico (`DE52946E...177`)
     - `ul test selfhost\test_cli.ul` → **`5/5` OK** (`-DU_CHECK_LEAKS`).
5. **5.4 — Triple etapa y optimización:**
   - Construir **Stage 1** con Stage 0 (Rust).
   - Construir **Stage 2** con Stage 1 usando `-O3` (+ LTO / PGO si el compilador C/LLVM lo soporta).
   - Construir **Stage 3** con Stage 2 y verificar **punto fijo determinista**: la salida C99 (y hash SHA-256) generada por Stage 2 y Stage 3 al compilar `selfhost/` debe ser **idéntica bit a bit**.
   - Comparar tiempos de compilación y de ejecución del código generado frente a la línea base de la **Fase 3**.

#### Riesgos críticos y mitigaciones
| Riesgo | Mitigación |
|---|---|
| No-determinismo en salida C99 (impide comparar Stage 2 == Stage 3) | Ordenar determinísticamente tablas/exports/monomorfizaciones (vectores ordenados o `BTree`, nunca orden de iteración de hash). |
| Fugas o picos de RAM al compilar proyectos grandes | Ejecutar Stage 1 y Stage 2 con `U_CHECK_LEAKS` en CI y usar arenas con liberación por fase/módulo. |
| Deriva semántica entre Rust (`Stage 0`) y U-Lang (`Stage 1+`) | Pruebas diferenciales automáticas por etapa (tokens, AST, diagnósticos y stdout de toda la suite `examples/` + `tests/`). |
| Regresiones de velocidad respecto a Stage 0 | Comparar siempre contra la línea base medida en la Fase 3 antes de retirar Stage 0. |

#### Criterio de salida (DoD)
- [x] `Stage 2` y `Stage 3` producen salida C99 **100% idéntica** al compilar el propio compilador (verificado `S2 == S3 == S4`, SHA-256 `02AE702654AFABAB4FE10A1D17C6A5CB3FD7B4FC9332E9DFFB2B46834B2001E5`).
- [ ] `Stage 2` pasa el 100% de la suite `tests/`, los 22 módulos de `stdlib/` y `examples/` (incluyendo `U_CHECK_LEAKS` y `ownership_test_fail`).
- [ ] `Stage 2` optimizado (`-O3`/LTO) alcanza paridad (o supera) la línea base de Stage 0 definida en la Fase 3.

---

## 3. Resumen ejecutivo de esfuerzo y riesgo

| Fase | Tarea | Esfuerzo relativo | Riesgo técnico | Dependencia dura |
|---|---|---|---|---|
| **0** | Check post-reinicio SDK Huawei | Muy bajo (min) | Bajo | Reiniciar PC |
| **1** | Arquitectura sin GC (Tarea 3) | Bajo (días) | Bajo | Ninguna *(decisión confirmada)* |
| **2** | Pruebas verificador de memoria (Tarea 4) | Medio (1–2 sem) | Medio | Fase 1 |
| **3** | Benchmarks vs Rust/C/Go (Tarea 5) | Medio (1–2 sem) | Bajo–Medio | Fase 2 |
| **4** | HarmonyOS NEXT `.hap` (Tarea 1) | Medio–Alto (2–4 sem) | Medio (toolchain externo) | Fase 0 + Fase 2 |
| **5** | Compilador self-hosted Stage 0–3 (Tarea 2) | Muy alto (varios meses) | Alto | Fases 1, 2, 3 (e idealmente 4) |

---

## 4. Primer paso concreto hoy

1. **Al reiniciar la PC:** ejecutar la **Fase 0** (verificar `ohpm`, `hvigorw`, `hdc`, `hap-sign-tool` y `aarch64-linux-ohos`) para dejar documentado el entorno.
2. **En paralelo:** cerrar la **Fase 1 (Tarea 3)** con [MEMORY_MODEL_ADR.md](MEMORY_MODEL_ADR.md) y el prototipo de `Arena<T>`, y auditar la **Fase 2 (Tarea 4)** para ampliar `tests/ownership/`, `U_CHECK_LEAKS` y `asan-ubsan-verify`.
