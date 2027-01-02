#!/usr/bin/env python3
"""Reproducible multi-language benchmark harness for U-Lang.

Compares U-Lang against C (gcc, clang), Rust, Zig, and Go (when installed)
across four apples-to-apples workloads with strict stdout checksum verification.
Uses Python standard library only.
"""

from __future__ import annotations

import argparse
import ctypes
import ctypes.wintypes as wintypes
import datetime as dt
import json
import math
import os
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable, Optional


ROOT_DIR = Path(__file__).resolve().parent
REPO_ROOT = ROOT_DIR.parent
BUILD_DIR = ROOT_DIR / "build"
RESULTS_PATH = ROOT_DIR / "RESULTS.md"

BENCHMARKS = ["sieve", "mandelbrot", "arena_tree", "lexer_scan"]

BENCH_DESCRIPTIONS = {
    "sieve": "Sieve of Eratosthenes up to N = 5,000,000 (byte array/Vec mutation & scan)",
    "mandelbrot": "Mandelbrot escape count, 800 x 800, max_iter = 200 (IEEE-754 f64 loop)",
    "arena_tree": "Index-based Arena binary tree, depth 16 (131,071 nodes), 20 rounds (build + recursive sum + clear)",
    "lexer_scan": "ASCII byte tokenizer over 52,224-byte buffer x 200 rounds (~10.4 MB scanned)",
}


# ---------------------------------------------------------------------------
# Peak RSS measurement (best-effort, cross-platform)
# ---------------------------------------------------------------------------

if os.name == "nt":
    class _PROCESS_MEMORY_COUNTERS(ctypes.Structure):
        _fields_ = [
            ("cb", wintypes.DWORD),
            ("PageFaultCount", wintypes.DWORD),
            ("PeakWorkingSetSize", ctypes.c_size_t),
            ("WorkingSetSize", ctypes.c_size_t),
            ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
            ("QuotaPagedPoolUsage", ctypes.c_size_t),
            ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
            ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
            ("PagefileUsage", ctypes.c_size_t),
            ("PeakPagefileUsage", ctypes.c_size_t),
        ]

    _kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    _psapi = ctypes.WinDLL("psapi", use_last_error=True)
    _GetProcessMemoryInfo = _psapi.GetProcessMemoryInfo
    _GetProcessMemoryInfo.argtypes = [
        wintypes.HANDLE,
        ctypes.POINTER(_PROCESS_MEMORY_COUNTERS),
        wintypes.DWORD,
    ]
    _GetProcessMemoryInfo.restype = wintypes.BOOL


def run_once_with_rss(exe: Path) -> tuple[int, str, str, float, Optional[int]]:
    """Run executable once, returning (rc, stdout, stderr, elapsed_ms, peak_rss_bytes)."""
    start_ns = time.perf_counter_ns()
    proc = subprocess.Popen(
        [str(exe)],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    stdout, stderr = proc.communicate()
    elapsed_ms = (time.perf_counter_ns() - start_ns) / 1_000_000.0
    rc = proc.returncode

    peak_rss: Optional[int] = None
    if os.name == "nt":
        try:
            # On Windows, Popen._handle may still be open until close/GC.
            handle = int(proc._handle)  # type: ignore[attr-defined]
            pmc = _PROCESS_MEMORY_COUNTERS()
            pmc.cb = ctypes.sizeof(_PROCESS_MEMORY_COUNTERS)
            if _GetProcessMemoryInfo(handle, ctypes.byref(pmc), pmc.cb):
                peak_rss = int(pmc.PeakWorkingSetSize)
        except Exception:
            peak_rss = None
    else:
        # POSIX fallback: RUSAGE_CHILDREN gives cumulative peak RSS.
        try:
            import resource

            ru = resource.getrusage(resource.RUSAGE_CHILDREN)
            rss = int(ru.ru_maxrss)
            peak_rss = rss if sys.platform == "darwin" else rss * 1024
        except Exception:
            peak_rss = None

    return rc, stdout, stderr, elapsed_ms, peak_rss


def measure_rss_posix_isolated(exe: Path) -> Optional[int]:
    """Fork a helper Python process on POSIX so RUSAGE_CHILDREN is isolated."""
    if os.name == "nt":
        _, _, _, _, rss = run_once_with_rss(exe)
        return rss
    script = (
        "import resource, subprocess, sys\n"
        "subprocess.run([sys.argv[1]], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True)\n"
        "r = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss\n"
        "print(r if sys.platform == 'darwin' else r * 1024)\n"
    )
    res = subprocess.run([sys.executable, "-c", script, str(exe)], capture_output=True, text=True)
    if res.returncode == 0:
        try:
            return int(res.stdout.strip())
        except ValueError:
            return None
    return None


# ---------------------------------------------------------------------------
# System info helpers
# ---------------------------------------------------------------------------

def get_cpu_name() -> str:
    if os.name == "nt":
        try:
            import winreg

            with winreg.OpenKey(
                winreg.HKEY_LOCAL_MACHINE,
                r"HARDWARE\DESCRIPTION\System\CentralProcessor\0",
            ) as key:
                name, _ = winreg.QueryValueEx(key, "ProcessorNameString")
                if name:
                    return str(name).strip()
        except Exception:
            pass
    elif sys.platform == "darwin":
        res = subprocess.run(["sysctl", "-n", "machdep.cpu.brand_string"], capture_output=True, text=True)
        if res.returncode == 0 and res.stdout.strip():
            return res.stdout.strip()
    elif Path("/proc/cpuinfo").exists():
        try:
            for line in Path("/proc/cpuinfo").read_text(encoding="utf-8", errors="ignore").splitlines():
                if line.lower().startswith("model name"):
                    return line.split(":", 1)[1].strip()
        except Exception:
            pass
    return platform.processor() or "Unknown CPU"


def get_total_ram_gib() -> Optional[float]:
    if os.name == "nt":
        class _MEMORYSTATUSEX(ctypes.Structure):
            _fields_ = [
                ("dwLength", wintypes.DWORD),
                ("dwMemoryLoad", wintypes.DWORD),
                ("ullTotalPhys", ctypes.c_ulonglong),
                ("ullAvailPhys", ctypes.c_ulonglong),
                ("ullTotalPageFile", ctypes.c_ulonglong),
                ("ullAvailPageFile", ctypes.c_ulonglong),
                ("ullTotalVirtual", ctypes.c_ulonglong),
                ("ullAvailVirtual", ctypes.c_ulonglong),
                ("ullAvailExtendedVirtual", ctypes.c_ulonglong),
            ]

        try:
            stat = _MEMORYSTATUSEX()
            stat.dwLength = ctypes.sizeof(_MEMORYSTATUSEX)
            if _kernel32.GlobalMemoryStatusEx(ctypes.byref(stat)):
                return stat.ullTotalPhys / (1024.0 ** 3)
        except Exception:
            return None
    elif sys.platform == "darwin":
        res = subprocess.run(["sysctl", "-n", "hw.memsize"], capture_output=True, text=True)
        if res.returncode == 0:
            try:
                return int(res.stdout.strip()) / (1024.0 ** 3)
            except ValueError:
                return None
    elif Path("/proc/meminfo").exists():
        try:
            for line in Path("/proc/meminfo").read_text(encoding="utf-8", errors="ignore").splitlines():
                if line.startswith("MemTotal:"):
                    kb = int(line.split()[1])
                    return kb / (1024.0 ** 2)
        except Exception:
            return None
    return None


def get_os_info() -> str:
    return f"{platform.system()} {platform.release()} ({platform.version()})"


def first_line_version(cmd: list[str]) -> str:
    try:
        res = subprocess.run(cmd, capture_output=True, text=True, timeout=15)
        out = (res.stdout or res.stderr).strip()
        if out:
            return out.splitlines()[0].strip()
    except Exception:
        pass
    return "unknown"


# ---------------------------------------------------------------------------
# Compiler detection and target definitions
# ---------------------------------------------------------------------------

def exe_suffix() -> str:
    return ".exe" if os.name == "nt" else ""


def find_tool_candidates(name: str, extra_paths: list[Path]) -> Optional[str]:
    for path in extra_paths:
        if path.exists():
            return str(path)
    return shutil.which(name)


def detect_tools() -> dict[str, Optional[str]]:
    ul_extras = [
        REPO_ROOT / "target" / "debug" / f"ul{exe_suffix()}",
        REPO_ROOT / "target" / "release" / f"ul{exe_suffix()}",
    ]
    zig_extras = sorted(REPO_ROOT.glob(f"zig/*/zig{exe_suffix()}"))
    clang_extras: list[Path] = []
    if os.name == "nt":
        clang_extras.append(Path(r"C:\Program Files\LLVM\bin\clang.exe"))

    return {
        "ul": find_tool_candidates("ul", ul_extras),
        "gcc": find_tool_candidates("gcc", []),
        "clang": find_tool_candidates("clang", clang_extras),
        "rustc": find_tool_candidates("rustc", []),
        "zig": find_tool_candidates("zig", zig_extras),
        "go": find_tool_candidates("go", []),
        "hyperfine": find_tool_candidates("hyperfine", []),
    }


@dataclass
class TargetSpec:
    id: str
    label: str
    lang_dir: str
    ext: str
    flags_desc: str
    build_fn: Callable[[str, Path], tuple[float, list[str]]]  # returns (compile_ms, error_msgs)
    version: str = ""
    available: bool = True


@dataclass
class BenchResult:
    bench: str
    target_id: str
    label: str
    status: str  # "ok", "compile_error", "run_error", "checksum_mismatch", "skipped"
    checksum: str = ""
    compile_ms: float = 0.0
    binary_bytes: int = 0
    median_ms: float = 0.0
    min_ms: float = 0.0
    max_ms: float = 0.0
    stdev_ms: float = 0.0
    peak_rss_bytes: Optional[int] = None
    times_ms: list[float] = field(default_factory=list)
    note: str = ""


def _run_build_cmd(cmd: list[str], cwd: Optional[Path] = None) -> tuple[bool, float, str]:
    t0 = time.perf_counter_ns()
    res = subprocess.run(cmd, capture_output=True, text=True, cwd=str(cwd) if cwd else None)
    elapsed_ms = (time.perf_counter_ns() - t0) / 1_000_000.0
    if res.returncode != 0:
        err = (res.stderr or res.stdout).strip()
        return False, elapsed_ms, err
    return True, elapsed_ms, ""


def make_targets(tools: dict[str, Optional[str]]) -> list[TargetSpec]:
    targets: list[TargetSpec] = []

    if tools["gcc"]:
        gcc = tools["gcc"]
        gcc_ver = first_line_version([gcc, "--version"])

        def build_c_gcc(bench: str, out_exe: Path) -> tuple[float, list[str]]:
            src = ROOT_DIR / "c" / f"{bench}.c"
            ok, ms, err = _run_build_cmd([gcc, "-std=c11", "-O3", "-o", str(out_exe), str(src)])
            return ms, ([] if ok else [err])

        targets.append(TargetSpec(
            id="c_gcc",
            label="C (gcc -O3)",
            lang_dir="c",
            ext=".c",
            flags_desc="-std=c11 -O3",
            build_fn=build_c_gcc,
            version=gcc_ver,
        ))

    if tools["clang"]:
        clang = tools["clang"]
        clang_ver = first_line_version([clang, "--version"])

        def build_c_clang(bench: str, out_exe: Path) -> tuple[float, list[str]]:
            src = ROOT_DIR / "c" / f"{bench}.c"
            ok, ms, err = _run_build_cmd([clang, "-std=c11", "-O3", "-o", str(out_exe), str(src)])
            return ms, ([] if ok else [err])

        targets.append(TargetSpec(
            id="c_clang",
            label="C (clang -O3)",
            lang_dir="c",
            ext=".c",
            flags_desc="-std=c11 -O3",
            build_fn=build_c_clang,
            version=clang_ver,
        ))

    if tools["rustc"]:
        rustc = tools["rustc"]
        rustc_ver = first_line_version([rustc, "--version"])

        def build_rust(bench: str, out_exe: Path) -> tuple[float, list[str]]:
            src = ROOT_DIR / "rust" / f"{bench}.rs"
            ok, ms, err = _run_build_cmd([rustc, "-C", "opt-level=3", "-o", str(out_exe), str(src)])
            return ms, ([] if ok else [err])

        targets.append(TargetSpec(
            id="rust",
            label="Rust (opt-level=3)",
            lang_dir="rust",
            ext=".rs",
            flags_desc="-C opt-level=3",
            build_fn=build_rust,
            version=rustc_ver,
        ))

    if tools["zig"]:
        zig = tools["zig"]
        zig_ver = f"zig {first_line_version([zig, 'version'])}"

        def build_zig(bench: str, out_exe: Path) -> tuple[float, list[str]]:
            src = ROOT_DIR / "zig" / f"{bench}.zig"
            cmd = [zig, "build-exe", str(src), "-O", "ReleaseFast", f"-femit-bin={out_exe}"]
            ok, ms, err = _run_build_cmd(cmd)
            return ms, ([] if ok else [err])

        targets.append(TargetSpec(
            id="zig",
            label="Zig (ReleaseFast)",
            lang_dir="zig",
            ext=".zig",
            flags_desc="-O ReleaseFast",
            build_fn=build_zig,
            version=zig_ver,
        ))

    if tools["go"]:
        go = tools["go"]
        go_ver = first_line_version([go, "version"])

        def build_go(bench: str, out_exe: Path) -> tuple[float, list[str]]:
            src = ROOT_DIR / "go" / f"{bench}.go"
            ok, ms, err = _run_build_cmd([go, "build", "-o", str(out_exe), str(src)])
            return ms, ([] if ok else [err])

        targets.append(TargetSpec(
            id="go",
            label="Go (default)",
            lang_dir="go",
            ext=".go",
            flags_desc="go build",
            build_fn=build_go,
            version=go_ver,
        ))

    if tools["ul"]:
        ul = tools["ul"]
        ul_ver = first_line_version([ul, "--version"])

        def build_ul_release(bench: str, out_exe: Path) -> tuple[float, list[str]]:
            src = ROOT_DIR / "ulang" / f"{bench}.ul"
            ok, ms, err = _run_build_cmd([ul, "build", "--release", "--no-cache", "-o", str(out_exe), str(src)])
            return ms, ([] if ok else [err])

        targets.append(TargetSpec(
            id="ul_release",
            label="U-Lang (--release)",
            lang_dir="ulang",
            ext=".ul",
            flags_desc="build --release --no-cache",
            build_fn=build_ul_release,
            version=ul_ver,
        ))

        if tools["gcc"]:
            gcc = tools["gcc"]

            def build_ul_c99_gcc(bench: str, out_exe: Path) -> tuple[float, list[str]]:
                src = ROOT_DIR / "ulang" / f"{bench}.ul"
                c_out = BUILD_DIR / f"ul_c99_gcc_{bench}.c"
                ok1, ms1, err1 = _run_build_cmd([ul, "build", "--release", "--no-cache", "--no-link", "-o", str(c_out), str(src)])
                if not ok1:
                    return ms1, [err1]
                ok2, ms2, err2 = _run_build_cmd([gcc, "-std=c99", "-O3", "-o", str(out_exe), str(c_out)])
                return ms1 + ms2, ([] if ok2 else [err2])

            targets.append(TargetSpec(
                id="ul_c99_gcc",
                label="U-Lang (C99 + gcc -O3)",
                lang_dir="ulang",
                ext=".ul",
                flags_desc="--release --no-link; gcc -std=c99 -O3",
                build_fn=build_ul_c99_gcc,
                version=f"{ul_ver} + gcc",
            ))

        if tools["clang"]:
            clang = tools["clang"]

            def build_ul_c99_clang(bench: str, out_exe: Path) -> tuple[float, list[str]]:
                src = ROOT_DIR / "ulang" / f"{bench}.ul"
                c_out = BUILD_DIR / f"ul_c99_clang_{bench}.c"
                ok1, ms1, err1 = _run_build_cmd([ul, "build", "--release", "--no-cache", "--no-link", "-o", str(c_out), str(src)])
                if not ok1:
                    return ms1, [err1]
                cmd = [clang, "-std=c99", "-O3"]
                if os.name == "nt":
                    cmd.append("-D_CRT_SECURE_NO_WARNINGS")
                cmd.extend(["-o", str(out_exe), str(c_out)])
                ok2, ms2, err2 = _run_build_cmd(cmd)
                return ms1 + ms2, ([] if ok2 else [err2])

            targets.append(TargetSpec(
                id="ul_c99_clang",
                label="U-Lang (C99 + clang -O3)",
                lang_dir="ulang",
                ext=".ul",
                flags_desc="--release --no-link; clang -std=c99 -O3",
                build_fn=build_ul_c99_clang,
                version=f"{ul_ver} + clang",
            ))

    return targets


# ---------------------------------------------------------------------------
# Benchmarking logic
# ---------------------------------------------------------------------------

def time_with_hyperfine(hyperfine: str, exe: Path, warmup: int, runs: int) -> tuple[list[float], Optional[int]]:
    with tempfile.NamedTemporaryFile(suffix=".json", delete=False) as tf:
        json_path = Path(tf.name)
    try:
        cmd = [
            hyperfine,
            "--warmup", str(warmup),
            "--runs", str(runs),
            "--export-json", str(json_path),
            str(exe),
        ]
        res = subprocess.run(cmd, capture_output=True, text=True)
        if res.returncode != 0:
            raise RuntimeError(f"hyperfine failed: {res.stderr.strip()}")
        data = json.loads(json_path.read_text(encoding="utf-8"))
        times_sec = data["results"][0]["times"]
        times_ms = [t * 1000.0 for t in times_sec]
    finally:
        json_path.unlink(missing_ok=True)
    rss = measure_rss_posix_isolated(exe)
    return times_ms, rss


def time_with_python(exe: Path, warmup: int, runs: int) -> tuple[list[float], Optional[int], str]:
    checksum = ""
    for _ in range(warmup):
        rc, out, err, _, _ = run_once_with_rss(exe)
        if rc != 0:
            raise RuntimeError(f"exit {rc}: {err.strip()}")
        checksum = out.strip()

    times_ms: list[float] = []
    peak_rss_samples: list[int] = []
    for _ in range(runs):
        rc, out, err, ms, rss = run_once_with_rss(exe)
        if rc != 0:
            raise RuntimeError(f"exit {rc}: {err.strip()}")
        out_clean = out.strip()
        if checksum and out_clean != checksum:
            raise RuntimeError(f"non-deterministic stdout: {checksum!r} vs {out_clean!r}")
        checksum = out_clean
        times_ms.append(ms)
        if rss is not None and os.name == "nt":
            peak_rss_samples.append(rss)

    if os.name != "nt":
        isolated = measure_rss_posix_isolated(exe)
        peak_rss = isolated
    else:
        peak_rss = max(peak_rss_samples) if peak_rss_samples else None

    return times_ms, peak_rss, checksum


def run_benchmark_suite(
    benchmarks: list[str],
    targets: list[TargetSpec],
    hyperfine: Optional[str],
    warmup: int,
    runs: int,
) -> tuple[list[BenchResult], dict[str, str]]:
    BUILD_DIR.mkdir(parents=True, exist_ok=True)
    all_results: list[BenchResult] = []
    verified_checksums: dict[str, str] = {}

    for bench in benchmarks:
        print(f"\n=== Benchmark: {bench} ===")
        bench_results: list[BenchResult] = []
        checksum_by_target: dict[str, str] = {}

        for target in targets:
            out_exe = BUILD_DIR / f"{target.id}_{bench}{exe_suffix()}"
            # Remove stale binary to keep binary size & errors honest
            out_exe.unlink(missing_ok=True)

            print(f"  [{target.label}] compiling...", end="", flush=True)
            compile_ms, errs = target.build_fn(bench, out_exe)
            if errs or not out_exe.exists():
                msg = errs[0][:200] if errs else "output binary missing"
                print(f" FAILED ({msg})")
                bench_results.append(BenchResult(
                    bench=bench,
                    target_id=target.id,
                    label=target.label,
                    status="compile_error",
                    compile_ms=compile_ms,
                    note=msg,
                ))
                continue

            bin_bytes = out_exe.stat().st_size

            # Quick single run to verify checksum before full timing loop
            rc, out, err, _, _ = run_once_with_rss(out_exe)
            if rc != 0:
                msg = f"exit {rc}: {err.strip()[:200]}"
                print(f" RUN ERROR ({msg})")
                bench_results.append(BenchResult(
                    bench=bench,
                    target_id=target.id,
                    label=target.label,
                    status="run_error",
                    compile_ms=compile_ms,
                    binary_bytes=bin_bytes,
                    note=msg,
                ))
                continue

            checksum = out.strip()
            checksum_by_target[target.id] = checksum
            print(f" ok (compile={compile_ms:.0f}ms, size={bin_bytes / 1024:.1f}KiB, out={checksum}) timing...", end="", flush=True)

            try:
                if hyperfine:
                    times_ms, peak_rss = time_with_hyperfine(hyperfine, out_exe, warmup, runs)
                else:
                    times_ms, peak_rss, _ = time_with_python(out_exe, warmup, runs)
            except Exception as exc:
                msg = str(exc)[:200]
                print(f" ERROR ({msg})")
                bench_results.append(BenchResult(
                    bench=bench,
                    target_id=target.id,
                    label=target.label,
                    status="run_error",
                    checksum=checksum,
                    compile_ms=compile_ms,
                    binary_bytes=bin_bytes,
                    note=msg,
                ))
                continue

            med = statistics.median(times_ms)
            mn = min(times_ms)
            mx = max(times_ms)
            sd = statistics.stdev(times_ms) if len(times_ms) > 1 else 0.0
            rss_str = f"{peak_rss / (1024 * 1024):.2f}MiB" if peak_rss is not None else "n/a"
            print(f" median={med:.2f}ms (min={mn:.2f}, max={mx:.2f}, rss={rss_str})")

            bench_results.append(BenchResult(
                bench=bench,
                target_id=target.id,
                label=target.label,
                status="ok",
                checksum=checksum,
                compile_ms=compile_ms,
                binary_bytes=bin_bytes,
                median_ms=med,
                min_ms=mn,
                max_ms=mx,
                stdev_ms=sd,
                peak_rss_bytes=peak_rss,
                times_ms=times_ms,
            ))

        # Verify checksum agreement across all successful targets for this benchmark.
        unique_checksums = set(checksum_by_target.values())
        if len(unique_checksums) == 1:
            verified_checksums[bench] = next(iter(unique_checksums))
        elif len(unique_checksums) > 1:
            # Prefer C (gcc) as reference when present, otherwise majority.
            if "c_gcc" in checksum_by_target:
                ref = checksum_by_target["c_gcc"]
            else:
                ref = max(unique_checksums, key=lambda c: sum(1 for v in checksum_by_target.values() if v == c))
            verified_checksums[bench] = f"MISMATCH (ref={ref})"
            print(f"  WARNING: checksum mismatch for {bench}: {checksum_by_target}")
            for r in bench_results:
                if r.status == "ok" and r.checksum != ref:
                    r.status = "checksum_mismatch"
                    r.note = f"got {r.checksum}, expected {ref}"
        else:
            verified_checksums[bench] = "n/a"

        all_results.extend(bench_results)

    return all_results, verified_checksums


# ---------------------------------------------------------------------------
# Report generation
# ---------------------------------------------------------------------------

def fmt_ratio(value: float, baseline: Optional[float]) -> str:
    if baseline is None or baseline <= 0.0:
        return "n/a"
    return f"{value / baseline:.2f}x"


def fmt_rss(rss_bytes: Optional[int]) -> str:
    if rss_bytes is None:
        return "n/a"
    return f"{rss_bytes / (1024 * 1024):.2f}"


def geometric_mean(values: list[float]) -> Optional[float]:
    pos = [v for v in values if v > 0.0]
    if not pos:
        return None
    return math.exp(sum(math.log(v) for v in pos) / len(pos))


def generate_markdown(
    benchmarks: list[str],
    targets: list[TargetSpec],
    tools: dict[str, Optional[str]],
    results: list[BenchResult],
    verified_checksums: dict[str, str],
    warmup: int,
    runs: int,
) -> str:
    now_utc = dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%d %H:%M UTC")
    ram_gib = get_total_ram_gib()
    ram_str = f"{ram_gib:.1f} GiB" if ram_gib is not None else "unknown"
    timer_method = (
        f"hyperfine ({warmup} warmup, {runs} runs)"
        if tools["hyperfine"]
        else f"Python `time.perf_counter_ns()` ({warmup} warmup, {runs} timed runs)"
    )

    lines: list[str] = []
    lines.append("# U-Lang Benchmark Suite Results")
    lines.append("")
    lines.append(f"Generated: {now_utc}")
    lines.append("")
    lines.append("## Environment")
    lines.append("")
    lines.append(f"- **OS:** {get_os_info()}")
    lines.append(f"- **CPU:** {get_cpu_name()} ({os.cpu_count() or '?'} logical cores)")
    lines.append(f"- **RAM:** {ram_str}")
    lines.append(f"- **Python:** {platform.python_version()}")
    lines.append(f"- **Timing harness:** {timer_method}")
    lines.append(f"- **Go installed:** {'yes' if tools['go'] else 'no (reference sources in `benchmarks/go/` auto-skipped)'}")
    lines.append(f"- **hyperfine installed:** {'yes' if tools['hyperfine'] else 'no (using stdlib `time.perf_counter_ns()` fallback)'}")
    lines.append("")
    lines.append("## Tool Versions & Compiler Flags")
    lines.append("")
    lines.append("| Target | Compiler Version | Flags |")
    lines.append("|---|---|---|")
    for t in targets:
        lines.append(f"| {t.label} | `{t.version}` | `{t.flags_desc}` |")
    lines.append("")
    lines.append("## Workloads & Verified Checksums")
    lines.append("")
    lines.append("| Benchmark | Description | Verified Stdout Checksum |")
    lines.append("|---|---|---|")
    for b in benchmarks:
        desc = BENCH_DESCRIPTIONS.get(b, "")
        chk = verified_checksums.get(b, "n/a")
        lines.append(f"| `{b}` | {desc} | `{chk}` |")
    lines.append("")
    lines.append("## Detailed Results")
    lines.append("")

    # Track ratios for summary & observations
    ratios_vs_gcc: dict[str, list[float]] = {t.id: [] for t in targets}
    ratios_vs_rust: dict[str, list[float]] = {t.id: [] for t in targets}
    ul_gaps: list[tuple[float, str, str, float, float]] = []  # (ratio, bench, target_label, ul_ms, ref_ms)

    for bench in benchmarks:
        b_results = [r for r in results if r.bench == bench]
        gcc_ref = next((r.median_ms for r in b_results if r.target_id == "c_gcc" and r.status == "ok"), None)
        rust_ref = next((r.median_ms for r in b_results if r.target_id == "rust" and r.status == "ok"), None)

        lines.append(f"### `{bench}`")
        lines.append("")
        lines.append(
            "| Target | Median (ms) | Min (ms) | Max (ms) | Stdev (ms) | Peak RSS (MiB) | Binary (KiB) | Compile (ms) | vs C (gcc) | vs Rust |"
        )
        lines.append("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|")

        for r in b_results:
            if r.status != "ok":
                lines.append(
                    f"| {r.label} | {r.status} | - | - | - | - | "
                    f"{r.binary_bytes / 1024:.1f} | {r.compile_ms:.0f} | - | - |"
                )
                continue
            r_gcc = fmt_ratio(r.median_ms, gcc_ref)
            r_rust = fmt_ratio(r.median_ms, rust_ref)
            if gcc_ref and gcc_ref > 0:
                ratios_vs_gcc[r.target_id].append(r.median_ms / gcc_ref)
                if r.target_id == "ul_release":
                    ul_gaps.append((r.median_ms / gcc_ref, bench, r.label, r.median_ms, gcc_ref))
            if rust_ref and rust_ref > 0:
                ratios_vs_rust[r.target_id].append(r.median_ms / rust_ref)

            lines.append(
                f"| {r.label} | {r.median_ms:.2f} | {r.min_ms:.2f} | {r.max_ms:.2f} | {r.stdev_ms:.2f} | "
                f"{fmt_rss(r.peak_rss_bytes)} | {r.binary_bytes / 1024:.1f} | {r.compile_ms:.0f} | {r_gcc} | {r_rust} |"
            )
        lines.append("")

    lines.append("## Summary (Geometric Mean Ratio — lower is faster)")
    lines.append("")
    lines.append("| Target | Geomean vs C (gcc -O3) | Geomean vs Rust (opt-level=3) | Benchmarks Passed |")
    lines.append("|---|---:|---:|---:|")
    for t in targets:
        gm_gcc = geometric_mean(ratios_vs_gcc[t.id])
        gm_rust = geometric_mean(ratios_vs_rust[t.id])
        passed = sum(1 for r in results if r.target_id == t.id and r.status == "ok")
        lines.append(
            f"| {t.label} | {f'{gm_gcc:.2f}x' if gm_gcc is not None else 'n/a'} | "
            f"{f'{gm_rust:.2f}x' if gm_rust is not None else 'n/a'} | {passed}/{len(benchmarks)} |"
        )
    lines.append("")

    lines.append("## Observations")
    lines.append("")
    if ul_gaps:
        ul_gaps.sort(reverse=True)
        for ratio, bench, label, ul_ms, ref_ms in ul_gaps:
            lines.append(
                f"- **`{bench}`**: {label} median `{ul_ms:.2f} ms` vs C (`gcc -O3`) `{ref_ms:.2f} ms` (`{ratio:.2f}x`)."
            )
    lines.append("")
    lines.append("## Methodology Notes")
    lines.append("")
    lines.append("- Every workload uses the exact same algorithm, input size, and stdout checksum across all languages.")
    lines.append("- `mandelbrot` splits `tmp = 2.0 * zr * zi; zi = tmp + ci;` to avoid FMA contraction discrepancies across compilers.")
    lines.append("- `sieve` in U-Lang initializes `Vec<u8>` via `push` in a loop (no `vec_with_capacity` / `memset` builtin used), while C uses `malloc` + `memset`, Rust uses `vec![1u8; n + 1]`, and Zig uses `alloc` + `@memset`.")
    lines.append("- `U-Lang (--release)` measures the compiler's default `--release --no-cache` build; `U-Lang (C99 + gcc -O3)` and `U-Lang (C99 + clang -O3)` measure `--release --no-link` emitted C99 compiled separately with `-std=c99 -O3` (compile time includes both steps).")
    lines.append("- Peak RSS on Windows is queried via `GetProcessMemoryInfo` (`PeakWorkingSetSize`); on POSIX via `resource.getrusage(RUSAGE_CHILDREN)` in an isolated subprocess.")
    lines.append("- Re-run anytime with: `python benchmarks/run_benchmarks.py`.")
    lines.append("")
    return "\n".join(lines)


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Run the U-Lang multi-language benchmark suite.")
    parser.add_argument("--warmup", type=int, default=2, help="Warmup runs per target (default: 2)")
    parser.add_argument("--runs", type=int, default=10, help="Timed runs per target (default: 10)")
    parser.add_argument("--only", type=str, default="", help="Comma-separated subset of benchmarks to run")
    parser.add_argument("--output", type=Path, default=RESULTS_PATH, help="Markdown output path (default: benchmarks/RESULTS.md)")
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    selected = (
        [b.strip() for b in args.only.split(",") if b.strip()]
        if args.only
        else list(BENCHMARKS)
    )
    unknown = [b for b in selected if b not in BENCHMARKS]
    if unknown:
        print(f"Error: unknown benchmark(s): {', '.join(unknown)}", file=sys.stderr)
        return 2

    tools = detect_tools()
    print("Detected tools:")
    for name, path in tools.items():
        print(f"  {name:10s}: {path or 'not found'}")

    targets = make_targets(tools)
    if not targets:
        print("Error: no supported compilers found.", file=sys.stderr)
        return 1

    results, verified_checksums = run_benchmark_suite(
        benchmarks=selected,
        targets=targets,
        hyperfine=tools["hyperfine"],
        warmup=args.warmup,
        runs=args.runs,
    )

    md = generate_markdown(
        benchmarks=selected,
        targets=targets,
        tools=tools,
        results=results,
        verified_checksums=verified_checksums,
        warmup=args.warmup,
        runs=args.runs,
    )
    args.output.write_text(md, encoding="utf-8")
    print(f"\nWrote report to {args.output}")

    # Return non-zero if any checksum mismatch occurred.
    mismatches = [r for r in results if r.status == "checksum_mismatch"]
    if mismatches:
        print("ERROR: checksum mismatch detected!", file=sys.stderr)
        for m in mismatches:
            print(f"  {m.bench} [{m.label}]: {m.note}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
