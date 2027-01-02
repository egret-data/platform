#!/usr/bin/env bash
# Every row from an empty stack; `down` at the end, also when a script fails.
set -euo pipefail
cd "$(dirname "$0")"
trap './stack.sh down' EXIT
./stack.sh up
for m in m1_preview_clear m3_twice_and_stale m5_setup m6_mapped m7_many m8_paused m10_run_now m12_stop m13_missed; do
  echo "=== $m"
  python3 "$m.py" </dev/null || echo "FAILED $m"
done
