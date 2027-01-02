# ADR — Modelo de memoria de U-Lang: arquitectura sin colector de basura (GC) global

- **Estado:** Aceptada (confirmada)
- **Fecha:** 2027-01-01
- **Ámbito:** Lenguaje núcleo, verificador estático, `stdlib`, runtime C99, `wasm32-freestanding`, bare-metal `RV32I`/`RV32E`, targets móviles y futuro compilador *self-hosted*
- **Relacionado con:** [MEMORY_BENCH_HARMONY_SELFHOST_ROADMAP.md](MEMORY_BENCH_HARMONY_SELFHOST_ROADMAP.md) (Fase 1 / Tarea 3), [ABI_STABILITY.md](ABI_STABILITY.md), [CHEATSHEET.md](CHEATSHEET.md)

---

## 1. Contexto

U-Lang `1.0.0-rc.1` ya opera sin colector de basura (*garbage collector*). Antes de avanzar hacia la ampliación de la suite de verificación de memoria (Fase 2), los benchmarks frente a C, Rust y Go (Fase 3), el empaquetado de HarmonyOS NEXT (Fase 4) y el compilador *self-hosted* (Fase 5), se requería cerrar formalmente si el lenguaje mantendrá un modelo 100 % sin GC o si incorporará un GC de trazado global en el runtime.

El estado real del repositorio respalda la arquitectura determinista sin GC:

- **Ownership y borrow checking estático:** [ownership_checker.rs](../compiler/src/ownership_checker.rs) (3,503 líneas) implementa análisis basado en CFG con semántica `Copy` vs `Move`, seguimiento de *moves* parciales en `struct` y tuplas, exclusividad de referencias (`&T` vs `&mut T`) y emisión de planes de *drop* LIFO deterministas al salir de ámbito.
- **Perfil sin heap para embebidos:** [embedded.rs](../compiler/src/embedded.rs) implementa `--profile embedded-no-alloc`, rechazando con el diagnóstico `E0701` tipos de heap (`String`, `Box<T>`, `Vec<T>`, `HashMap<K, V>`), f-strings, `async`, actores y `dyn Trait` para garantizar programas estrictamente libres de asignación dinámica.
- **Backends freestanding y bare-metal:** [wasm.rs](../compiler/src/codegen/wasm.rs) genera C99 100 % libre de `libc` (solo `<stdint.h>`, `<stdbool.h>`, `<stddef.h>`) para `wasm32-freestanding` y microcontroladores `RV32I` / `riscv32-unknown-elf` / `RV32E`, con un asignador opcional de lista libre coalescente acotado por `U_HEAP_SIZE`.
- **ABI C99 estable e interoperabilidad directa:** [ABI_STABILITY.md](ABI_STABILITY.md) garantiza mapeo directo a tipos C99 con alineamiento natural, `String` propiedad del runtime liberado por *drop* determinista y llamadas `extern "C"` (bajo `unsafe { ... }`, `E0310`) sin necesidad de *roots*, *pinning* ni barreras de escritura.
- **Detección determinista de fugas:** el backend C99 ([c.rs](../compiler/src/codegen/c.rs)) y `ul test` habilitan `-DU_CHECK_LEAKS` para comprobar que las asignaciones vivas vuelvan a cero al finalizar cada ejecución o prueba.
- **Restricción conocida de closures (`E0410`):** los closures capturan únicamente valores `Copy` en un entorno inline fijo de hasta 64 bytes (configurable con `--closure-env-bytes <N>`), lo cual encaja con la ausencia de GC pero condiciona patrones de callbacks con estado capturado.

---

## 2. Decisión

**U-Lang NO introducirá un colector de basura (GC) global.**

El modelo oficial de memoria de U-Lang se mantiene basado en:

1. **Ownership estático y drops LIFO deterministas** en el núcleo del lenguaje.
2. **Patrones explícitos de composición** para estructuras enlazadas, árboles y grafos (arenas por índice como estándar idiomático, `Box<T>` para propiedad exclusiva, y `Rc<T>` / `Arc<T>` opcionales en biblioteca estándar si se necesitan).
3. **Verificación continua sin pausas de runtime** mediante el checker estático, `-DU_CHECK_LEAKS` y sanitizers (ASan/UBSan/LSan).

---

## 3. Justificación y comparativa

| Criterio | Sin GC (Ownership + Arenas / `Rc` opt-in) | GC de trazado global (*tracing GC*) |
|---|---|---|
| Bare-metal (`RV32I`/`RV32E`) y `--profile embedded-no-alloc` (`E0701`) | Compatible sin cambios; cero runtime obligatorio | Incompatible o prohibitivo en RAM/ROM |
| Tamaño de `.wasm` y apps móviles | Mínimo y predecible | Exige metadatos, tablas de raíces y runtime adicional |
| Latencia p99 / sistemas en tiempo real | Determinista; sin pausas *stop-the-world* | Picos de pausa impredecibles durante recolección |
| Interoperabilidad FFI con C / HarmonyOS ([ABI_STABILITY.md](ABI_STABILITY.md)) | Directa; structs y punteros naturales C99 | Requiere registrar *roots*, *pinning* y barreras |
| Localidad de caché y rendimiento bruto | Alta en buffers contiguos (`Vec<T>`) | Dispersión en heap e indirección frecuente |
| Grafos cíclicos y ASTs complejos | Resuelto de forma explícita con arenas por índice y handles | Ergonomía inicial mayor, pagada por toda aplicación |
| Verificación de fugas | Compatible con `-DU_CHECK_LEAKS` y ASan/LSan | Enmascara retención lógica; complica diagnóstico nativo |

Incorporar un GC global invalidaría las garantías de `wasm32-freestanding`, `RV32I`/`RV32E`, `embedded-no-alloc` y el contrato directo de `ABI_STABILITY.md`, además de añadir latencia no determinista a todo el ecosistema. El único problema real que un GC simplifica —grafos con múltiples referencias o estructuras recursivas como ASTs— se resuelve de forma más rápida y predecible con arenas por índice.

---

## 4. Patrones oficiales para estructuras complejas, árboles y grafos

### 4.1 Patrón Arena / Índice (`Vec<T>` + `usize` o handle tipado) — *Estándar recomendado*

Todos los nodos residen en un vector contiguo `Vec<T>` propiedad de una `Arena<T>`. Las aristas entre nodos se representan mediante índices (`usize` o handles dedicados) en lugar de referencias prestadas o punteros crudos.

- **Ventajas:** cero ciclos de propiedad, liberación en bloque en O(1) al salir de ámbito la arena, excelente localidad de caché, compatibilidad total con el borrow checker actual (incluido el límite `Copy` en closures y el rechazo de structs con referencias persistentes) y fácil serialización/comparación.
- **Convención de handles:** en U-Lang los `struct`/`type` definidos por el usuario tienen semántica `Move` por defecto, mientras que `usize` es `Copy`. Por ello, para prototipos mínimos y bucles intensivos se recomienda usar `usize` como identificador `Copy` de nodo (ver [arena_demo.ul](../examples/arena_demo.ul)); cuando sea necesario reforzar la seguridad de tipos entre múltiples arenas en un mismo módulo, pueden emplearse alias/wrappers explícitos o funciones de acceso tipadas.
- **Mutación y validación:** las operaciones `get` y `set` operan por índice (actualmente tomar `&mut v[i]` dispara `E0308`, por lo que la mutación in-place se realiza vía asignación por índice en `set`); los índices nunca deben sobrevivir a un `clear()` de la arena.

### 4.2 Árboles con propiedad exclusiva (`Box<T>`)

Para árboles estrictamente acíclicos con un único dueño por nodo y vida independiente de un contenedor global, `Box<T>` permite recursión acotada y liberación automática en cascada al descartar la raíz.

- **Cuándo usarlo:** estructuras pequeñas o de baja rotación donde no se comparten referencias entre ramas y no se requiere mutación transversal del árbol desde múltiples puntos.
- **Cuándo preferir Arena:** ASTs grandes, grafos con referencias cruzadas (por ejemplo, tabla de símbolos o CFG) o fases de compilación que asignan y descartan miles de nodos de una vez.

### 4.3 `Rc<T>` / `Arc<T>` opcionales en `stdlib` — *Opt-in explícito, sin ciclos*

Si en el futuro alguna carga de biblioteca o aplicación necesita propiedad compartida dinámica en heap:

- Se implementará como tipo de biblioteca estándar (`stdlib`), **nunca** como mecanismo implícito del compilador ni como reemplazo del ownership estático.
- Será explícitamente **libre de GC de ciclos** (el usuario es responsable de evitar ciclos fuertes o usar índices/handles).
- Su implementación queda **diferida** hasta que un caso de uso concreto en la Fase 4 o Fase 5 demuestre que Arena/Index y `Box<T>` no son suficientes.

---

## 5. Notas de diseño para el futuro compilador *self-hosted* (Fase 5)

El diseño de AST, IR y tablas de símbolos del compilador en U-Lang seguirá estrictamente el patrón Arena/Index:

1. **Arenas separadas por dominio y fase:** mantener arenas dedicadas (p. ej. `expr_arena`, `stmt_arena`, `type_arena`, `symbol_arena`) dentro de un contexto de compilación por unidad/módulo. Esto evita confundir categorías de nodos y permite liberar toda la memoria intermedia de una fase al terminar.
2. **Internamiento de identificadores y strings:** almacenar literales e identificadores una sola vez en una tabla contigua (buffer + offsets o `Vec<String>` + mapa de internamiento) para comparar nombres por ID entero en lugar de repetir `string_eq` y reducir asignaciones.
3. **Salidas C99 deterministas (punto fijo Stage 2 == Stage 3):** nunca emitir código C99, tablas de tipos ni monomorfizaciones en el orden de iteración de un `HashMap`. Almacenar declaraciones, símbolos y monomorfizaciones en `Vec` indexados en orden de descubrimiento/inserción para garantizar que Stage 2 y Stage 3 produzcan salida idéntica byte a byte.
4. **Cero fugas verificables:** ejecutar cada etapa del bootstrap con `-DU_CHECK_LEAKS` y pruebas diferenciales sobre los 22 módulos de `stdlib/` y `examples/`.

---

## 6. Consecuencias y mitigaciones

### Positivas
- Se preservan el soporte `wasm32-freestanding`, `RV32I`/`RV32E` y `--profile embedded-no-alloc` (`E0701`).
- Binarios pequeños, arranque rápido y ausencia de pausas de recolección.
- Interoperabilidad C99 y empaquetado móvil (Android/iOS/HarmonyOS NEXT) sin complejidad adicional de FFI.
- Rendimiento de caché superior para ASTs y grafos almacenados en arenas contiguas.

### Compromisos y riesgos
- Mayor disciplina explícita al diseñar estructuras cíclicas o con alias múltiples.
- Los índices en arenas son susceptibles a errores lógicos si se reutiliza un índice tras un `clear()` (índice obsoleto).
- Ergonomía aún limitada en `stdlib` para utilidades como `StringBuilder`, arenas tipadas con generación (*generational indices*) y closures con captura no-`Copy` (`E0410`).

### Mitigaciones planificadas en el roadmap
- **Fase 2 (Tarea 4):** endurecer la suite de pruebas estáticas y dinámicas de [ownership_checker.rs](../compiler/src/ownership_checker.rs), enriquecer `-DU_CHECK_LEAKS` con bytes vivos y sitio de asignación, y ampliar `asan-ubsan-verify`.
- **Fase 3 (Tarea 5):** medir el impacto real de las arenas frente a Rust, C y Go en `benchmarks/` antes de decidir si se añaden primitivas adicionales (`StringBuilder`, `Rc<T>`/`Arc<T>` o índices generacionales).
- **Fase 5 (Tarea 2):** construir el frontend e IR *self-hosted* sobre el patrón Arena/Index validado en el prototipo [arena_demo.ul](../examples/arena_demo.ul).

---

## 7. Seguimiento

- Plan completo y criterios de salida: [MEMORY_BENCH_HARMONY_SELFHOST_ROADMAP.md](MEMORY_BENCH_HARMONY_SELFHOST_ROADMAP.md).
- Prototipo verificable en U-Lang: [arena_demo.ul](../examples/arena_demo.ul).
