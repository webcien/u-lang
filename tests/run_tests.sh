#!/usr/bin/env bash
set -euo pipefail

echo "========================================"
echo "U-Lang Test Suite (Unit + Native E2E)"
echo "========================================"

cargo test -p u
cargo build -p u --bin ul

UL_BIN="./target/debug/ul"
if [ -x "./target/debug/ul.exe" ]; then
  UL_BIN="./target/debug/ul.exe"
fi

PY_BIN="$(command -v python3 || command -v python)"

echo "========================================"
echo "Ownership Regression Suite"
echo "========================================"

for pos in \
  tests/ownership/test_basic_ownership.ul \
  tests/ownership/test_partial_move.ul; do
  echo "Checking positive ownership test: ${pos}"
  "${UL_BIN}" check "${pos}"
  "${UL_BIN}" test "${pos}"
done

check_neg_code() {
  local file="$1"
  local expected_code="$2"
  echo "Checking negative ownership test: ${file} (expect ${expected_code})"
  local json_out
  if json_out="$("${UL_BIN}" check --json "${file}")"; then
    echo "ERROR: ${file} unexpectedly passed (expected ${expected_code})"
    exit 1
  fi
  printf '%s' "${json_out}" | "${PY_BIN}" -c '
import json, sys
expected = sys.argv[1]
data = json.load(sys.stdin)
codes = [d.get("code") for d in data.get("diagnostics", [])]
assert data.get("ok") is False, f"expected ok=False, got {data}"
assert expected in codes, f"expected {expected} in {codes}"
' "${expected_code}"
}

check_neg_code tests/ownership/test_mutability.ul E0308
check_neg_code tests/ownership/test_use_after_move.ul E0401
check_neg_code tests/ownership/test_branch_move.ul E0402
check_neg_code tests/ownership/test_loop_move.ul E0402
check_neg_code tests/ownership/test_borrow_conflict.ul E0403
check_neg_code tests/ownership/test_dangling_ref.ul E0407
check_neg_code tests/ownership/test_foreach_borrow_conflict.ul E0404

echo "========================================"
echo "Stdlib Test Suite"
echo "========================================"

"${UL_BIN}" test tests/stdlib

echo "All U-Lang compiler, ownership, and stdlib tests passed!"
