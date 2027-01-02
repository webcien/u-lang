# `ulc-selfhost` — Compilador Self-Hosted de U-Lang (Fase 5)

Este directorio contiene el esqueleto, la documentación de *bootstrapping* y el plan de pruebas diferenciales para la **Fase 5** del roadmap ([MEMORY_BENCH_HARMONY_SELFHOST_ROADMAP.md](../docs/MEMORY_BENCH_HARMONY_SELFHOST_ROADMAP.md)): un compilador incremental de U-Lang (`ulc`) escrito en U-Lang.

---

## Objetivo y principios de diseño

- **Migración incremental:** El núcleo del compilador actual en Rust (`compiler/src`, sin `packager/` ni `studio/`) supera las 68k líneas. `ulc-selfhost` apunta primero al subconjunto autocontenido (`ulc-core`: frontend, análisis semántico, optimizaciones clave, codegen C99 y CLI mínima `check`/`build`/`run`/`test`). Herramientas periféricas como `packager/`, `studio/`, `mcp` y `ai_assistant` quedan fuera del núcleo inicial.
- **100% libre de GC:** De acuerdo con [MEMORY_MODEL_ADR.md](../docs/MEMORY_MODEL_ADR.md), no existe recolector de basura global. El AST, los tipos y las estructuras intermedias se almacenan mediante arenas planas (`AstArena` / `Vec<T>`) e índices (`usize` / `NodeId`), logrando propiedad clara, localidad de caché y liberación determinista por fase/módulo.
- **Paridad de memoria y rendimiento:** Cada etapa se verifica con `-DU_CHECK_LEAKS` (cero fugas) y se compara contra la línea base medida en la Fase 3 ([RESULTS.md](../benchmarks/RESULTS.md)).

---

## Contrato de *bootstrapping* (Stage 0 → Stage 3)

```mermaid
flowchart LR
    S0["Stage 0: ul (Rust, congelado)"] -->|"compila selfhost/"| S1["Stage 1: ulc1"]
    S1 -->|"compila selfhost/ (-O3)"| S2["Stage 2: ulc2 (optimizado)"]
    S2 -->|"compila selfhost/ (-O3)"| S3["Stage 3: ulc3 (verificación)"]
    S2 -. "C99 idéntico bit a bit (SHA-256)" .- S3
```

| Etapa | Compilador que la produce | Artefacto | Propósito / Gate |
|---|---|---|---|
| **Stage 0** | `cargo build` (Rust) | `ul` | Compilador de referencia congelado durante el bootstrap. |
| **Stage 1** | Stage 0 (`ul`) | `ulc1` | Primera compilación de `selfhost/` a binario nativo; valida corrección funcional básica y ausencia de fugas (`--check-leaks`). |
| **Stage 2** | Stage 1 (`ulc1`, `-O3`) | `ulc2` | Compilador self-hosted compilado por sí mismo con optimizaciones; debe pasar la suite `tests/`, los 22 módulos de `stdlib/` y `examples/`. |
| **Stage 3** | Stage 2 (`ulc2`, `-O3`) | `ulc3` | Prueba de punto fijo: compila `selfhost/` de nuevo para verificar reproducibilidad exacta. |

**Criterio de punto fijo obligatorio:** la salida C99 emitida por **Stage 2** y **Stage 3** al compilar el propio `selfhost/` debe ser **idéntica bit a bit** (mismo hash SHA-256 sobre el `.c` generado).

---

## Roadmap de módulos (`selfhost/`)

| Orden | Módulo | Responsabilidad | Gate de salida |
|---:|---|---|---|
| 1 | `lexer.ul` | Tokenización O(N) segura en UTF-8 con `Span { start, end, line, column }`. | Pruebas unitarias + paridad diferencial de tokens contra Stage 0 sobre `stdlib/` y `examples/`. |
| 2 | `ast.ul` | Representación plana del AST mediante `AstArena` / `Vec<T>` e índices (`NodeId`), 100% libre de GC. | Pruebas unitarias de inserción, recorrido y liberación sin fugas (`-DU_CHECK_LEAKS`). |
| 3 | `parser.ul` | Parser descendente recursivo que puebla `AstArena` con diagnósticos recuperables. | Paridad diferencial de AST serializado contra Stage 0 sobre `stdlib/`, `examples/` y `tests/`. |
| 4 | `type_checker.ul` | Resolución de nombres, inferencia/verificación de tipos, genéricos y traits (junto con `module_loader.ul` / `macro_expander.ul` / `monomorphize.ul` del subconjunto usado por `selfhost/`). | Mismos diagnósticos (aceptación/rechazo y códigos `E03xx`) que Stage 0. |
| 5 | `ownership_checker.ul` | Verificación estática de propiedad, préstamos, *partial moves* y lifetimes (junto con `concurrency_checker.ul` para el subconjunto requerido). | Pasa el 100% de la suite positiva y negativa `tests/ownership/` (Fase 2). |
| 6 | `codegen_c.ul` | Generación determinista de ISO C99 válido bajo `-std=c99 -Wall -Wextra -Werror`. | Salida ejecutable equivalente a Stage 0 y compilación limpia en GCC/Clang. |
| 7 | `optimizer.ul` | Optimizaciones de AST/IR validadas en la Fase 3 (*constant folding*, simplificaciones y flags seguros como `-ffp-contract=off`). | Mejora o paridad frente a la línea base de Fase 3 sin romper checksums. |
| 8 | `main.ul` | Driver CLI mínimo (`check`, `build`, `run`, `test`) para cerrar el ciclo Stage 1 → 2 → 3. | Triple etapa verde con `Stage 2 == Stage 3` en SHA-256 del C99 generado. |

---

## Pruebas diferenciales contra Stage 0 (estado real del CLI)

### Hallazgos de inspección en `compiler/src/main.rs`

Al auditar `compiler/src/main.rs`, `compiler/src/lexer.rs`, `compiler/src/ast.rs` y `compiler/src/diagnostics.rs`:

- **No existen** actualmente los flags ni subcomandos `--emit-tokens` o `--emit-ast` en `ul` (`Build`, `Check`, ni ningún otro subcomando).
- Los flags de emisión que **sí existen** hoy en `ul build` son:
  - `--no-link`: emite únicamente el archivo `.c` sin invocar al compilador C.
  - `--emit-c`: guarda también el `.c` junto al binario final.
  - `--emit-llvm`: emite LLVM IR textual (`.ll`) en lugar de enlazar vía C.
- `--json` / `--message-format json` existe en `build`, `test`, `check`, `fmt`, `lint`, `fix`, `new`, `clean` y `explain`, pero **solo serializa diagnósticos/resultados**, no tokens ni AST.
- En el compilador Rust, `Span` (`compiler/src/diagnostics.rs`) deriva `Serialize` y `Deserialize` (`start`, `end`, `line`, `column`), pero ni `Token`/`TokenKind` (`compiler/src/lexer.rs`) ni `Program`/`Declaration` (`compiler/src/ast.rs`) derivan `serde::Serialize` todavía.

### Contrato CLI/JSON mínimo recomendado para Stage 0 (futuro PR pequeño)

Para automatizar la comparación diferencial `Stage 0` vs `Stage 1+` sobre `stdlib/`, `examples/` y `tests/` sin depender de salidas de debug inestables:

1. **Flags propuestos en `ul check`** (o subcomandos dedicados):
   - `ul check --emit-tokens --json <archivo.ul>` (stdout: JSON puro; diagnósticos en `stderr` o en el campo `diagnostics`).
   - `ul check --emit-ast --json <archivo.ul>` (stdout: JSON puro del AST normalizado antes de optimizaciones).
2. **Esquema mínimo para tokens:**
   ```json
   {
     "file": "examples/hello.ul",
     "tokens": [
       { "kind": "Fn", "span": { "start": 0, "end": 2, "line": 1, "column": 1 } },
       { "kind": "Ident", "value": "main", "span": { "start": 3, "end": 7, "line": 1, "column": 4 } },
       { "kind": "Eof", "span": { "start": 42, "end": 42, "line": 3, "column": 1 } }
     ],
     "diagnostics": []
   }
   ```
   - Orden estricto de aparición en el fuente.
   - Nombres canónicos de `kind` alineados con `TokenKind` (`compiler/src/lexer.rs`).
   - Literales explícitos (`value` para `Ident`, `Int`, `Float`, `Char`, `Str`, `FStr`), evitando ambigüedad de formato numérico (especialmente floats finitos).
3. **Esquema mínimo para AST:**
   - Derivar `serde::Serialize` (o usar un serializador determinista dedicado) para `Program` y sus nodos, normalizando o ignorando `NodeId` internos cuando no coincidan los contadores de arena entre Rust y U-Lang (comparar por forma estructural, tipo de nodo, nombres, literales y `span`).
   - Prohibir campos cuya iteración provenga de `HashMap`/`HashSet` sin ordenar previamente.
4. **Nivel backend (disponible hoy):**
   - Ya es posible ejecutar pruebas diferenciales de extremo a extremo comparando `stdout`, código de salida y salida C99 vía `ul build --no-link` / `ul build --emit-c`.

---

## Reglas de determinismo

Para garantizar que **Stage 2** y **Stage 3** emitan C99 **idéntico bit a bit**:

1. **Nunca depender del orden de iteración de `HashMap` / `HashSet`** al emitir código C99, cabeceras, declaraciones *forward*, tablas de símbolos, monomorfizaciones o volcados JSON de tokens/AST.
2. **Estructuras ordenadas para emisión:** almacenar declaraciones, exports, tipos monomorfizados y strings internados en `Vec<T>` con orden determinista (orden de descubrimiento/inserción estable o ordenación explícita por clave antes de imprimir).
3. **IDs y nombres sintetizados deterministas:** derivar índices temporales y nombres mangled a partir de contadores locales secuenciales reiniciados por compilación, nunca de direcciones de memoria ni hashes con semilla aleatoria.
4. **Aritmética de punto flotante consistente:** conservar `-ffp-contract=off` en el backend C99 para evitar divergencias por FMA implícito entre compiladores C.
5. **Validación de memoria por etapa:** ejecutar `Stage 1` y `Stage 2` con `-DU_CHECK_LEAKS` en las pruebas para detectar fugas y picos de RAM tempranamente.

---

## Comandos de verificación

Una vez añadidos los archivos `.ul` de cada módulo, usar el flujo estándar del repositorio desde la raíz o dentro de `selfhost/`:

```bash
# Verificación de sintaxis, tipos, ownership y concurrencia (JSON legible por máquina)
ul check --json selfhost/lexer.ul
ul check --json selfhost/ast.ul

# Verificación de formato canónico
ul fmt --check selfhost/lexer.ul
ul fmt --check selfhost/ast.ul

# Ejecución de tests unitarios (fn test_*()) con chequeo de fugas (-DU_CHECK_LEAKS)
ul test selfhost/test_lexer.ul
ul test selfhost/test_ast.ul

# Emisión C99 sin enlazar y compilación release con chequeo de fugas
ul build --no-link -o selfhost/stage1/out.c selfhost/main.ul
ul build --release --check-leaks -o selfhost/stage1/ulc1 selfhost/main.ul
```

Para consultar la explicación offline de cualquier diagnóstico emitido durante el desarrollo:

```bash
ul explain E0409
```
