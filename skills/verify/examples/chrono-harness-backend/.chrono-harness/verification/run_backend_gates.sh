#!/bin/sh
set -eu
script=".chrono-harness/verification/backend_gates.py"
if [ ! -f "$script" ]; then
  script="../../scripts/backend_gates.py"
fi
exec python3 -IB "$script" "$@"
