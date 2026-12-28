#!/bin/sh
set -eu

CARGO_TARGET_DIR="$PWD/.chrono-harness/state/sample-cargo" \
  python3 -B skills/verify/scripts/backend_gates.py all \
    --root skills/verify/examples/chrono-harness-backend \
    --config .chrono-harness/backend-gates.json
