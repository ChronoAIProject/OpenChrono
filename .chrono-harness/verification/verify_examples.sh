#!/bin/sh
set -eu

CARGO_TARGET_DIR="$PWD/.chrono-harness/state/sample-cargo" \
  cargo run --quiet --locked \
    --manifest-path crates/openchrono/Cargo.toml \
    --target-dir .chrono-harness/state/openchrono-cargo \
    -- gates all \
    --root skills/verify/examples/chrono-harness-backend \
    --config .chrono-harness/backend-gates.json
