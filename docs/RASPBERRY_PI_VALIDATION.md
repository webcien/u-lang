# Validación en Hardware Real: Raspberry Pi (ARM64 Linux)

Guía rápida y lista para copiar/pegar para validar U-Lang `1.0.0-rc.1+` en una **Raspberry Pi 64 bits (`aarch64-linux-musl`)** en menos de 60 segundos.

El programa de prueba [`examples/rpi_hardware_check.ul`](../examples/rpi_hardware_check.ul) verifica:
- Compilación condicional (`#[cfg(target_arch = "aarch64")]`, `#[cfg(target_pointer_width = "64")]`, `#[cfg(target_os = "linux")]`).
- Tipos primitivos compactos (`i8`, `i16`, `u8`, `u16`, `u32`, `usize`, `f32`), casts explícitos (`as`) y aritmética bit a bit (`&`, `|`, `^`, `<<`, `>>`).
- Tuplas nativas, indexación encadenada (`.1.0`), destructuring con descarte sin fugas (`_`) y f-strings.
- `Vec<i32>` + closures (`vec_map`, `vec_filter`, `vec_fold`).
- `HashMap<String, i32>` (inserción, sobrescritura, `contains_key`, `get_or`, `remove`, `.len()`).
- `std.math` (`gcd`, `lcm`, `pow_i64`).
- Cero fugas de memoria verificadas en host con `--check-leaks` (`-DU_CHECK_LEAKS`).

### Artefactos de referencia (compilados desde Windows)

| Artefacto | Tamaño aprox. | Descripción |
|---|---:|---|
| `rpi-hardware-check` | `1,101,088` bytes (~1.05 MiB) | Binario estático ELF64 `aarch64-linux-musl` (`Machine=0x00B7`, `-O2 -static`) |
| `rpi-hardware-check-1.0.0-aarch64.tar.gz` | `267,716` bytes (~261 KiB) | Archivo comprimido con binario + `.desktop` |
| `rpi-hardware-check.desktop` | `197` bytes | Entrada de escritorio XDG |
| `rpi-hardware-check_1.0.0_arm64/` | Staging | Árbol Debian (`DEBIAN/control`, `usr/bin/`, `usr/share/applications/`) listo para `dpkg-deb --build` |

---

## 1. Generar el bundle ARM64 en Windows

Desde la raíz del repositorio:

```powershell
ul package --target linux --arch aarch64 --entry examples/rpi_hardware_check.ul --out dist-rpi --deb --tar-gz
```

*(Si aún no tienes `ul` en el `PATH`, usa `.\target\debug\ul.exe` en lugar de `ul`.)*

Esto crea en `dist-rpi/`:
- `rpi-hardware-check`
- `rpi-hardware-check-1.0.0-aarch64.tar.gz`
- `rpi-hardware-check.desktop`
- `rpi-hardware-check_1.0.0_arm64/` (directorio staging del `.deb`, ya que `dpkg-deb` no suele estar instalado en Windows)

> **Nota sobre `#[cfg(...)]` y `--check-leaks` al cross-compilar desde Windows:**
> - El binario `rpi-hardware-check` generado por `ul package --target linux --arch aarch64` se compila con `zig cc -target aarch64-linux-musl -static -std=c99 -O2` (sin `-DU_CHECK_LEAKS`, por ser build de distribución).
> - Tanto `ul build --target aarch64-linux-musl` como `ul package --target linux --arch aarch64` reenvían ahora `target_arch`, `target_pointer_width`, `target_os` y `target_env` al pipeline C99, así que `cfg:` imprime `arch=aarch64, ptr_width=64, os=linux` incluso al cross-compilar desde Windows.

*(Opcional: para validar antes en Windows con detector de fugas activo)*

```powershell
.\target\debug\ul.exe run examples\rpi_hardware_check.ul --check-leaks
```

---

## 2. Copiar el bundle a la Raspberry Pi con `scp`

Reemplaza `pi@raspberrypi.local` por tu usuario e IP/hostname:

```powershell
# Opción A: solo el .tar.gz (recomendada, ~261 KiB)
scp dist-rpi/rpi-hardware-check-1.0.0-aarch64.tar.gz pi@raspberrypi.local:~/

# Opción B: incluir también el directorio staging para construir el .deb
scp -r dist-rpi/rpi-hardware-check_1.0.0_arm64 pi@raspberrypi.local:~/
```

---

## 3. Ejecutar y verificar en la Raspberry Pi (60 segundos)

Conéctate por SSH y ejecuta:

```bash
ssh pi@raspberrypi.local
```

Ya dentro de la Pi:

```bash
uname -m
mkdir -p ~/ul-rpi-check && tar -xzf ~/rpi-hardware-check-1.0.0-aarch64.tar.gz -C ~/ul-rpi-check
chmod +x ~/ul-rpi-check/rpi-hardware-check
~/ul-rpi-check/rpi-hardware-check
echo "EXIT_CODE=$?"
```

### Salida esperada

```text
=== U-Lang Hardware Validation ===
cfg: arch=aarch64, ptr_width=64, os=linux
primitives: sum=1216, masked=1026815, shifted=393, temp=42.5
tuples: div_mod=(3, 1), nested.1.0=30, id=7, ok=true
vec_closures: scaled_len=5, big_len=4, total=118
hashmap: has_rpi5=true, rpi5=8, miss=-1, removed=true, len=1
math: gcd=6, lcm=36, pow2_10=1024
RPI_ARM64_OK
EXIT_CODE=0
```

Comprobaciones adicionales opcionales:

```bash
file ~/ul-rpi-check/rpi-hardware-check
ldd ~/ul-rpi-check/rpi-hardware-check || true   # debe indicar "not a dynamic executable" (estático musl)
```

---

## 4. (Opcional) Construir e instalar el paquete `.deb`

Si copiaste el directorio `rpi-hardware-check_1.0.0_arm64`:

```bash
dpkg-deb --build ~/rpi-hardware-check_1.0.0_arm64 ~/rpi-hardware-check_1.0.0_arm64.deb
sudo dpkg -i ~/rpi-hardware-check_1.0.0_arm64.deb
rpi-hardware-check
echo "EXIT_CODE=$?"
```

Para desinstalar después de la prueba:

```bash
sudo dpkg -r rpi-hardware-check
```

---

## 5. Registrar el resultado en el repositorio

Una vez confirmes `RPI_ARM64_OK` y `EXIT_CODE=0` en hardware real, anota:
- Modelo de Raspberry Pi (ej. Pi 4 / Pi 5) y salida de `uname -a`.
- Fecha y versión de U-Lang (`1.0.0-rc.1+`).
- Si probaste binario estático `.tar.gz`, paquete `.deb`, o ambos.

Actualiza estos dos documentos:
1. **[`docs/ABI_STABILITY.md`](ABI_STABILITY.md)** — en la tabla de garantías de estabilidad (sección 1), registrar `aarch64-linux-musl` como validado en hardware real (y si se validó el `.deb` / LP64 ARM64).
2. **[`ROADMAP.md`](../ROADMAP.md)** — en la fila de *Platforms → Real hardware/SDK validation* (y en la sección *Upcoming Roadmap*), marcar **ARM Linux (`aarch64-linux-musl`)** como validado en hardware real dejando pendientes únicamente los targets aún no probados (Android/iOS, RISC-V).
