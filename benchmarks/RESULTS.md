# U-Lang Benchmark Suite Results

Generated: 2027-01-01 21:53 UTC

## Environment

- **OS:** Windows 11 (10.0.26300)
- **CPU:** AMD Ryzen 5 3400G with Radeon Vega Graphics (8 logical cores)
- **RAM:** 13.9 GiB
- **Python:** 3.14.7
- **Timing harness:** Python `time.perf_counter_ns()` (2 warmup, 10 timed runs)
- **Go installed:** no (reference sources in `benchmarks/go/` auto-skipped)
- **hyperfine installed:** no (using stdlib `time.perf_counter_ns()` fallback)

## Tool Versions & Compiler Flags

| Target | Compiler Version | Flags |
|---|---|---|
| C (gcc -O3) | `gcc.EXE (MinGW-W64 x86_64-ucrt-posix-seh, built by Brecht Sanders, r2) 16.2.0` | `-std=c11 -O3` |
| C (clang -O3) | `clang version 23.1.7 (https://github.com/llvm/llvm-project 6532c21545b74e8dbc62183785d397da73e2442e)` | `-std=c11 -O3` |
| Rust (opt-level=3) | `rustc 1.99.0 (b940084d7 2026-09-28)` | `-C opt-level=3` |
| Zig (ReleaseFast) | `zig 0.11.0` | `-O ReleaseFast` |
| U-Lang (--release) | `ul 1.0.0-rc.1` | `build --release --no-cache` |
| U-Lang (C99 + gcc -O3) | `ul 1.0.0-rc.1 + gcc` | `--release --no-link; gcc -std=c99 -O3` |
| U-Lang (C99 + clang -O3) | `ul 1.0.0-rc.1 + clang` | `--release --no-link; clang -std=c99 -O3` |

## Workloads & Verified Checksums

| Benchmark | Description | Verified Stdout Checksum |
|---|---|---|
| `sieve` | Sieve of Eratosthenes up to N = 5,000,000 (byte array/Vec mutation & scan) | `348513` |
| `mandelbrot` | Mandelbrot escape count, 800 x 800, max_iter = 200 (IEEE-754 f64 loop) | `30135141` |
| `arena_tree` | Index-based Arena binary tree, depth 16 (131,071 nodes), 20 rounds (build + recursive sum + clear) | `1340493414` |
| `lexer_scan` | ASCII byte tokenizer over 52,224-byte buffer x 200 rounds (~10.4 MB scanned) | `739804317` |

## Detailed Results

### `sieve`

| Target | Median (ms) | Min (ms) | Max (ms) | Stdev (ms) | Peak RSS (MiB) | Binary (KiB) | Compile (ms) | vs C (gcc) | vs Rust |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| C (gcc -O3) | 37.65 | 34.71 | 44.17 | 3.38 | 8.39 | 60.5 | 380 | 1.00x | 0.99x |
| C (clang -O3) | 56.23 | 44.87 | 97.17 | 15.39 | 8.12 | 141.5 | 424 | 1.49x | 1.47x |
| Rust (opt-level=3) | 38.17 | 33.78 | 46.45 | 3.66 | 8.50 | 129.0 | 374 | 1.01x | 1.00x |
| Zig (ReleaseFast) | 35.81 | 30.23 | 53.07 | 7.16 | 7.89 | 129.5 | 1065 | 0.95x | 0.94x |
| U-Lang (--release) | 39.09 | 37.49 | 51.22 | 5.21 | 12.53 | 165.0 | 3203 | 1.04x | 1.02x |
| U-Lang (C99 + gcc -O3) | 40.68 | 32.23 | 45.94 | 5.32 | 12.68 | 60.3 | 371 | 1.08x | 1.07x |
| U-Lang (C99 + clang -O3) | 45.60 | 37.60 | 59.60 | 8.53 | 12.42 | 142.5 | 376 | 1.21x | 1.19x |

### `mandelbrot`

| Target | Median (ms) | Min (ms) | Max (ms) | Stdev (ms) | Peak RSS (MiB) | Binary (KiB) | Compile (ms) | vs C (gcc) | vs Rust |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| C (gcc -O3) | 98.78 | 96.69 | 102.01 | 2.14 | 4.10 | 59.9 | 302 | 1.00x | 1.07x |
| C (clang -O3) | 90.12 | 88.35 | 98.12 | 2.86 | 3.80 | 141.5 | 317 | 0.91x | 0.97x |
| Rust (opt-level=3) | 92.44 | 90.21 | 101.12 | 3.37 | 4.19 | 129.0 | 279 | 0.94x | 1.00x |
| Zig (ReleaseFast) | 96.29 | 93.27 | 112.66 | 5.57 | 3.15 | 9.0 | 455 | 0.97x | 1.04x |
| U-Lang (--release) | 91.27 | 89.26 | 97.99 | 2.44 | 3.58 | 164.0 | 2959 | 0.92x | 0.99x |
| U-Lang (C99 + gcc -O3) | 102.93 | 98.34 | 108.50 | 3.22 | 4.10 | 59.9 | 367 | 1.04x | 1.11x |
| U-Lang (C99 + clang -O3) | 92.47 | 88.59 | 98.65 | 2.86 | 3.80 | 141.5 | 305 | 0.94x | 1.00x |

### `arena_tree`

| Target | Median (ms) | Min (ms) | Max (ms) | Stdev (ms) | Peak RSS (MiB) | Binary (KiB) | Compile (ms) | vs C (gcc) | vs Rust |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| C (gcc -O3) | 28.68 | 27.06 | 39.39 | 4.60 | 6.64 | 63.7 | 466 | 1.00x | 0.81x |
| C (clang -O3) | 28.16 | 25.58 | 30.39 | 1.64 | 6.37 | 142.0 | 294 | 0.98x | 0.80x |
| Rust (opt-level=3) | 35.28 | 29.81 | 41.74 | 4.26 | 6.75 | 129.0 | 354 | 1.23x | 1.00x |
| Zig (ReleaseFast) | 31.17 | 26.58 | 40.16 | 4.00 | 5.84 | 131.0 | 985 | 1.09x | 0.88x |
| U-Lang (--release) | 28.05 | 24.36 | 34.88 | 3.63 | 6.50 | 166.0 | 2957 | 0.98x | 0.79x |
| U-Lang (C99 + gcc -O3) | 24.15 | 21.19 | 29.67 | 3.01 | 6.69 | 72.0 | 1027 | 0.84x | 0.68x |
| U-Lang (C99 + clang -O3) | 31.97 | 26.07 | 39.90 | 4.23 | 6.38 | 143.5 | 306 | 1.11x | 0.91x |

### `lexer_scan`

| Target | Median (ms) | Min (ms) | Max (ms) | Stdev (ms) | Peak RSS (MiB) | Binary (KiB) | Compile (ms) | vs C (gcc) | vs Rust |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| C (gcc -O3) | 25.17 | 23.70 | 25.86 | 0.66 | 4.13 | 60.4 | 327 | 1.00x | 0.78x |
| C (clang -O3) | 26.31 | 24.90 | 32.24 | 2.22 | 3.84 | 142.0 | 348 | 1.05x | 0.81x |
| Rust (opt-level=3) | 32.45 | 30.40 | 38.73 | 2.51 | 4.22 | 129.5 | 340 | 1.29x | 1.00x |
| Zig (ReleaseFast) | 22.88 | 21.18 | 29.54 | 2.48 | 3.18 | 130.0 | 895 | 0.91x | 0.71x |
| U-Lang (--release) | 28.85 | 25.87 | 33.50 | 2.08 | 3.70 | 165.0 | 2848 | 1.15x | 0.89x |
| U-Lang (C99 + gcc -O3) | 22.24 | 21.13 | 28.61 | 2.15 | 4.09 | 61.4 | 483 | 0.88x | 0.69x |
| U-Lang (C99 + clang -O3) | 24.63 | 23.29 | 34.15 | 3.83 | 3.80 | 143.0 | 369 | 0.98x | 0.76x |

## Summary (Geometric Mean Ratio — lower is faster)

| Target | Geomean vs C (gcc -O3) | Geomean vs Rust (opt-level=3) | Benchmarks Passed |
|---|---:|---:|---:|
| C (gcc -O3) | 1.00x | 0.90x | 4/4 |
| C (clang -O3) | 1.09x | 0.98x | 4/4 |
| Rust (opt-level=3) | 1.11x | 1.00x | 4/4 |
| Zig (ReleaseFast) | 0.98x | 0.88x | 4/4 |
| U-Lang (--release) | 1.02x | 0.92x | 4/4 |
| U-Lang (C99 + gcc -O3) | 0.96x | 0.86x | 4/4 |
| U-Lang (C99 + clang -O3) | 1.05x | 0.95x | 4/4 |

## Observations

- **`lexer_scan`**: U-Lang (--release) median `28.85 ms` vs C (`gcc -O3`) `25.17 ms` (`1.15x`).
- **`sieve`**: U-Lang (--release) median `39.09 ms` vs C (`gcc -O3`) `37.65 ms` (`1.04x`).
- **`arena_tree`**: U-Lang (--release) median `28.05 ms` vs C (`gcc -O3`) `28.68 ms` (`0.98x`).
- **`mandelbrot`**: U-Lang (--release) median `91.27 ms` vs C (`gcc -O3`) `98.78 ms` (`0.92x`).

## Methodology Notes

- Every workload uses the exact same algorithm, input size, and stdout checksum across all languages.
- `mandelbrot` splits `tmp = 2.0 * zr * zi; zi = tmp + ci;` to avoid FMA contraction discrepancies across compilers.
- `sieve` in U-Lang initializes `Vec<u8>` via `push` in a loop (no `vec_with_capacity` / `memset` builtin used), while C uses `malloc` + `memset`, Rust uses `vec![1u8; n + 1]`, and Zig uses `alloc` + `@memset`.
- `U-Lang (--release)` measures the compiler's default `--release --no-cache` build; `U-Lang (C99 + gcc -O3)` and `U-Lang (C99 + clang -O3)` measure `--release --no-link` emitted C99 compiled separately with `-std=c99 -O3` (compile time includes both steps).
- Peak RSS on Windows is queried via `GetProcessMemoryInfo` (`PeakWorkingSetSize`); on POSIX via `resource.getrusage(RUSAGE_CHILDREN)` in an isolated subprocess.
- Re-run anytime with: `python benchmarks/run_benchmarks.py`.
