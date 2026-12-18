#!/usr/bin/env bash
set -euo pipefail

echo "========================================"
echo "U-Lang Test Suite (Unit + Native E2E)"
echo "========================================"

cargo test -p u

echo "All U-Lang compiler unit and end-to-end native execution tests passed!"
