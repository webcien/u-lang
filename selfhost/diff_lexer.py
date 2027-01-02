#!/usr/bin/env python3
"""Differential lexer test harness: Stage 0 (Rust `ul`) vs Stage 1 (`selfhost/lexer.ul`).

Compiles a temporary native driver importing `selfhost/lexer.ul` (in the OS temp dir,
UTF-8 without BOM, deleted on exit), runs both Stage 0 (`ul check --emit-tokens --json`)
and Stage 1 (`lex_all` + `lex_dump`) over all `.ul` files in `stdlib/`, `examples/`, and
`selfhost/`, and compares token counts, kinds, byte spans, line/column coordinates, and
literal values.

Usage:
    python selfhost/diff_lexer.py [--ul PATH] [--verbose] [PATH ...]
"""

from __future__ import annotations

import argparse
import json
import math
import os
import re
import shutil
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Any


TOKEN_LINE_RE = re.compile(r"^(\d+):(\d+):(\d+)\.\.(\d+) ([A-Za-z]+)(.*)$")
ERR_LINE_RE = re.compile(r"^ERR ([A-Za-z0-9]+) (\d+):(\d+):(\d+)\.\.(\d+) (.*)$")

DRIVER_TEMPLATE = """import "{lexer_path}";
import std.env;
import std.fs;
import std.option;
import std.result;

fn run_file(in_path: &String, out_path: &String) {{
    match read_to_string(in_path) {{
        Result::Ok(src) => {{
            let res = lex_all(&src);
            let dump = lex_dump(&res);
            match write_string(out_path, &dump) {{
                Result::Ok(_) => {{}}
                Result::Err(e) => {{
                    print(&e);
                }}
            }}
        }}
        Result::Err(e) => {{
            print(&e);
        }}
    }}
}}

fn main() {{
    let in_key = string_from("UL_DIFF_INPUT");
    let out_key = string_from("UL_DIFF_OUTPUT");
    match env_var(&in_key) {{
        Option::Some(in_path) => {{
            match env_var(&out_key) {{
                Option::Some(out_path) => {{
                    run_file(&in_path, &out_path);
                }}
                Option::None => {{
                    print("missing UL_DIFF_OUTPUT");
                }}
            }}
        }}
        Option::None => {{
            print("missing UL_DIFF_INPUT");
        }}
    }}
}}
"""


@dataclass(frozen=True)
class Tok:
    kind: str
    value: Any
    start: int
    end: int
    line: int
    column: int
    raw_value: str | None = None


@dataclass(frozen=True)
class LexErr:
    code: str
    message: str
    start: int
    end: int
    line: int
    column: int


def find_ul_binary(repo_root: Path, explicit: str | None) -> Path:
    if explicit:
        path = Path(explicit)
        if not path.is_file():
            raise FileNotFoundError(f"specified ul binary not found: {explicit}")
        return path.resolve()

    candidates = [
        repo_root / "target" / "debug" / "ul.exe",
        repo_root / "target" / "release" / "ul.exe",
        repo_root / "target" / "debug" / "ul",
        repo_root / "target" / "release" / "ul",
    ]
    for cand in candidates:
        if cand.is_file():
            return cand.resolve()

    on_path = shutil.which("ul")
    if on_path:
        return Path(on_path).resolve()

    raise FileNotFoundError(
        "could not find `ul` binary in target/{debug,release}/ or PATH; pass --ul PATH"
    )


def collect_target_files(repo_root: Path, paths: list[str]) -> list[Path]:
    if paths:
        files: list[Path] = []
        for raw in paths:
            p = Path(raw)
            if not p.is_absolute():
                p = repo_root / p
            if p.is_dir():
                files.extend(sorted(p.glob("*.ul")))
            elif p.is_file():
                files.append(p.resolve())
            else:
                raise FileNotFoundError(f"input path not found: {raw}")
        return files

    files = []
    for subdir in ("stdlib", "examples", "selfhost"):
        d = repo_root / subdir
        if d.is_dir():
            files.extend(sorted(p.resolve() for p in d.glob("*.ul")))
    return files


def unescape_dump_str(s: str) -> str:
    """Reverses `selfhost/lexer.ul::escape_for_dump`."""
    out: list[str] = []
    i = 0
    n = len(s)
    while i < n:
        ch = s[i]
        if ch == "\\" and i + 1 < n:
            nxt = s[i + 1]
            if nxt == "n":
                out.append("\n")
            elif nxt == "r":
                out.append("\r")
            elif nxt == "t":
                out.append("\t")
            elif nxt == "0":
                out.append("\0")
            elif nxt == "\\":
                out.append("\\")
            elif nxt == '"':
                out.append('"')
            else:
                out.append("\\" + nxt)
            i += 2
        else:
            out.append(ch)
            i += 1
    return "".join(out)


def unescape_dump_char(s: str) -> str:
    """Reverses `selfhost/lexer.ul::format_char_for_dump`."""
    mapping = {
        "\\n": "\n",
        "\\r": "\r",
        "\\t": "\t",
        "\\0": "\0",
        "\\\\": "\\",
        "\\'": "'",
    }
    return mapping.get(s, s)


def parse_stage1_dump(text: str) -> tuple[list[Tok], list[LexErr]]:
    tokens: list[Tok] = []
    errors: list[LexErr] = []
    for lineno, line in enumerate(text.splitlines(), start=1):
        if not line:
            continue
        em = ERR_LINE_RE.match(line)
        if em:
            code, ln, col, start, end, msg = em.groups()
            errors.append(
                LexErr(
                    code=code,
                    message=msg,
                    start=int(start),
                    end=int(end),
                    line=int(ln),
                    column=int(col),
                )
            )
            continue

        tm = TOKEN_LINE_RE.match(line)
        if not tm:
            raise ValueError(f"failed to parse Stage 1 dump line {lineno}: {line!r}")

        ln, col, start, end, kind, rest = tm.groups()
        value: Any = None
        raw_value: str | None = None

        if kind == "Ident":
            if not rest.startswith(" "):
                raise ValueError(f"malformed Ident payload at line {lineno}: {line!r}")
            value = rest[1:]
        elif kind == "Int":
            if not rest.startswith(" "):
                raise ValueError(f"malformed Int payload at line {lineno}: {line!r}")
            raw_value = rest[1:]
            value = int(raw_value)
        elif kind == "Float":
            if not rest.startswith(" "):
                raise ValueError(f"malformed Float payload at line {lineno}: {line!r}")
            raw_value = rest[1:]
            value = float(raw_value)
        elif kind == "Char":
            if not (rest.startswith(" '") and rest.endswith("'") and len(rest) >= 3):
                raise ValueError(f"malformed Char payload at line {lineno}: {line!r}")
            raw_value = rest[2:-1]
            value = unescape_dump_char(raw_value)
        elif kind == "Str":
            if not (rest.startswith(' "') and rest.endswith('"') and len(rest) >= 3):
                raise ValueError(f"malformed Str payload at line {lineno}: {line!r}")
            raw_value = rest[2:-1]
            value = unescape_dump_str(raw_value)
        elif kind == "FStr":
            if not (rest.startswith(' f"') and rest.endswith('"') and len(rest) >= 4):
                raise ValueError(f"malformed FStr payload at line {lineno}: {line!r}")
            raw_value = rest[3:-1]
            value = unescape_dump_str(raw_value)
        elif rest != "":
            raise ValueError(f"unexpected payload for {kind} at line {lineno}: {line!r}")

        tokens.append(
            Tok(
                kind=kind,
                value=value,
                start=int(start),
                end=int(end),
                line=int(ln),
                column=int(col),
                raw_value=raw_value,
            )
        )
    return tokens, errors


def run_stage0(ul_bin: Path, target: Path) -> tuple[list[Tok], list[LexErr]]:
    proc = subprocess.run(
        [str(ul_bin), "check", "--emit-tokens", "--json", str(target)],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    if not proc.stdout.strip():
        raise RuntimeError(
            f"Stage 0 produced empty stdout for {target} (rc={proc.returncode}): {proc.stderr.strip()}"
        )
    data = json.loads(proc.stdout)
    tokens: list[Tok] = []
    for item in data.get("tokens", []):
        sp = item["span"]
        tokens.append(
            Tok(
                kind=item["kind"],
                value=item["lexeme_or_value"],
                start=int(sp["start"]),
                end=int(sp["end"]),
                line=int(sp["line"]),
                column=int(sp["column"]),
            )
        )
    errors: list[LexErr] = []
    for diag in data.get("diagnostics", []):
        sp = diag.get("span") or {}
        errors.append(
            LexErr(
                code=diag.get("code", ""),
                message=diag.get("message", ""),
                start=int(sp.get("start", 0)),
                end=int(sp.get("end", 0)),
                line=int(sp.get("line", 0)),
                column=int(sp.get("column", 0)),
            )
        )
    return tokens, errors


def compile_stage1_driver(ul_bin: Path, lexer_ul: Path, tmp_dir: Path) -> Path:
    driver_ul = tmp_dir / "diff_lexer_driver.ul"
    driver_bin = tmp_dir / ("diff_lexer_driver.exe" if os.name == "nt" else "diff_lexer_driver")
    lexer_arg = lexer_ul.resolve().as_posix()
    driver_src = DRIVER_TEMPLATE.format(lexer_path=lexer_arg)
    # Write UTF-8 without BOM.
    driver_ul.write_text(driver_src, encoding="utf-8", newline="\n")

    proc = subprocess.run(
        [str(ul_bin), "build", str(driver_ul), "-o", str(driver_bin), "--no-cache"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    if proc.returncode != 0 or not driver_bin.is_file():
        raise RuntimeError(
            f"failed to compile Stage 1 lexer driver (rc={proc.returncode}):\n"
            f"stdout:\n{proc.stdout}\nstderr:\n{proc.stderr}"
        )
    return driver_bin


def run_stage1(driver_bin: Path, target: Path, out_file: Path) -> tuple[list[Tok], list[LexErr]]:
    if out_file.exists():
        out_file.unlink()
    env = os.environ.copy()
    env["UL_DIFF_INPUT"] = str(target)
    env["UL_DIFF_OUTPUT"] = str(out_file)
    proc = subprocess.run(
        [str(driver_bin)],
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    if proc.returncode != 0 or not out_file.is_file():
        raise RuntimeError(
            f"Stage 1 driver failed on {target} (rc={proc.returncode}):\n"
            f"stdout:\n{proc.stdout}\nstderr:\n{proc.stderr}"
        )
    dump = out_file.read_text(encoding="utf-8")
    return parse_stage1_dump(dump)


def float_values_match(s0_val: Any, s1_val: float, s1_raw: str | None) -> bool:
    if isinstance(s0_val, str):
        # Non-finite fallback serialized as string by Stage 0.
        try:
            s0_f = float(s0_val)
        except ValueError:
            return s1_raw == s0_val
    else:
        s0_f = float(s0_val)

    if math.isnan(s0_f) and math.isnan(s1_val):
        return True
    if math.isinf(s0_f) or math.isinf(s1_val):
        return s0_f == s1_val
    if s0_f == s1_val:
        return math.copysign(1.0, s0_f) == math.copysign(1.0, s1_val)

    # Stage 1 `lex_dump` formats floats via C `snprintf("%g", v)` (6 significant digits).
    # Only accept a difference when Stage 1 matches Stage 0 rounded to 6 significant digits.
    try:
        s0_g6 = float(f"{s0_f:.6g}")
    except ValueError:
        return False
    return s1_val == s0_g6 and math.copysign(1.0, s0_f) == math.copysign(1.0, s1_val)


def tokens_match(a: Tok, b: Tok) -> tuple[bool, str]:
    if a.kind != b.kind:
        return False, f"kind mismatch: stage0={a.kind} stage1={b.kind}"
    if (a.start, a.end, a.line, a.column) != (b.start, b.end, b.line, b.column):
        return (
            False,
            f"span mismatch: stage0={a.line}:{a.column}({a.start}..{a.end}) "
            f"stage1={b.line}:{b.column}({b.start}..{b.end})",
        )
    if a.kind == "Float":
        if not float_values_match(a.value, b.value, b.raw_value):
            return (
                False,
                f"float value mismatch: stage0={a.value!r} stage1={b.value!r} (raw={b.raw_value!r})",
            )
        return True, ""
    if a.value != b.value:
        return False, f"value mismatch: stage0={a.value!r} stage1={b.value!r}"
    return True, ""


def fmt_tok(t: Tok) -> str:
    val = f"({t.value!r})" if t.value is not None else ""
    return f"{t.line}:{t.column} {t.start}..{t.end} {t.kind}{val}"


def diff_file(
    s0_toks: list[Tok],
    s0_errs: list[LexErr],
    s1_toks: list[Tok],
    s1_errs: list[LexErr],
) -> tuple[bool, str]:
    if s0_errs or s1_errs:
        if not s0_errs:
            e = s1_errs[0]
            return False, f"stage1 errored unexpectedly: {e.code} {e.line}:{e.column} {e.message}"
        if not s1_errs:
            e = s0_errs[0]
            return False, f"stage0 errored ({e.code} {e.line}:{e.column} {e.message}) but stage1 succeeded"
        e0, e1 = s0_errs[0], s1_errs[0]
        if (e0.code, e0.line, e0.column, e0.start, e0.end) != (
            e1.code,
            e1.line,
            e1.column,
            e1.start,
            e1.end,
        ):
            return (
                False,
                f"error mismatch: stage0={e0.code}@{e0.line}:{e0.column}({e0.start}..{e0.end}) "
                f"stage1={e1.code}@{e1.line}:{e1.column}({e1.start}..{e1.end})",
            )
        return True, f"both errored ({e0.code})"

    min_len = min(len(s0_toks), len(s1_toks))
    for i in range(min_len):
        ok, reason = tokens_match(s0_toks[i], s1_toks[i])
        if not ok:
            lines = [f"token[{i}]: {reason}"]
            ctx_start = max(0, i - 1)
            ctx_end = min(max(len(s0_toks), len(s1_toks)), i + 2)
            for j in range(ctx_start, ctx_end):
                marker = ">" if j == i else " "
                t0 = fmt_tok(s0_toks[j]) if j < len(s0_toks) else "<missing>"
                t1 = fmt_tok(s1_toks[j]) if j < len(s1_toks) else "<missing>"
                lines.append(f"  {marker} [{j}] s0: {t0}")
                if j == i or t0 != t1:
                    lines.append(f"  {marker} [{j}] s1: {t1}")
            return False, "\n".join(lines)

    if len(s0_toks) != len(s1_toks):
        return (
            False,
            f"token count mismatch: stage0={len(s0_toks)} stage1={len(s1_toks)}",
        )
    return True, ""


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Compare Stage 0 Rust lexer vs Stage 1 selfhost/lexer.ul."
    )
    parser.add_argument("--ul", help="Path to Stage 0 `ul` binary")
    parser.add_argument(
        "--verbose", "-v", action="store_true", help="Print every checked file"
    )
    parser.add_argument(
        "paths",
        nargs="*",
        help="Optional files or directories (defaults to stdlib/, examples/, selfhost/)",
    )
    args = parser.parse_args()

    repo_root = Path(__file__).resolve().parent.parent
    lexer_ul = repo_root / "selfhost" / "lexer.ul"
    if not lexer_ul.is_file():
        print(f"error: missing {lexer_ul}", file=sys.stderr)
        return 2

    try:
        ul_bin = find_ul_binary(repo_root, args.ul)
        targets = collect_target_files(repo_root, args.paths)
    except FileNotFoundError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2

    if not targets:
        print("error: no .ul files found to check", file=sys.stderr)
        return 2

    exact_matches = 0
    mismatches: list[tuple[str, int, int, str]] = []
    rows: list[tuple[str, str, str, str]] = []

    with tempfile.TemporaryDirectory(prefix="ul_diff_lexer_") as tmp:
        tmp_dir = Path(tmp)
        try:
            driver_bin = compile_stage1_driver(ul_bin, lexer_ul, tmp_dir)
        except RuntimeError as exc:
            print(f"error: {exc}", file=sys.stderr)
            return 2

        out_file = tmp_dir / "stage1_dump.txt"
        for target in targets:
            try:
                rel = target.relative_to(repo_root).as_posix()
            except ValueError:
                rel = str(target)

            try:
                s0_toks, s0_errs = run_stage0(ul_bin, target)
                s1_toks, s1_errs = run_stage1(driver_bin, target, out_file)
                ok, detail = diff_file(s0_toks, s0_errs, s1_toks, s1_errs)
            except Exception as exc:
                ok = False
                s0_toks, s1_toks = [], []
                detail = f"execution/parse error: {exc}"

            if ok:
                exact_matches += 1
                status = f"OK ({detail})" if detail else "OK"
            else:
                status = "MISMATCH"
                mismatches.append((rel, len(s0_toks), len(s1_toks), detail))

            rows.append((rel, str(len(s0_toks)), str(len(s1_toks)), status))

    name_w = max(len("File"), *(len(r[0]) for r in rows))
    print(f"{'File':<{name_w}}  {'S0':>6}  {'S1':>6}  Status")
    print(f"{'-' * name_w}  {'------':>6}  {'------':>6}  {'-' * 10}")
    for rel, c0, c1, status in rows:
        if args.verbose or status != "OK":
            print(f"{rel:<{name_w}}  {c0:>6}  {c1:>6}  {status}")

    print()
    print(
        f"Summary: {len(targets)} files checked, {exact_matches} exact matches, {len(mismatches)} mismatches"
    )

    if mismatches:
        print("\nMismatch details:")
        for rel, c0, c1, detail in mismatches:
            print(f"\n[{rel}] (stage0={c0}, stage1={c1})")
            print(detail)
        return 1

    return 0


if __name__ == "__main__":
    sys.exit(main())
