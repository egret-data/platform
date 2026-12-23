# shellcheck shell=bash disable=SC2034  # names used by the scripts that source this file
# PERF ONLY. Sourced (bash) by seed-10m-s3.sh and perf-s3.sh: names of the Egret Sheets S3
# 10M-row performance fixture (R5 S3 Task L1). Its own engine, schema and workbook, so it never
# collides with the S1 or S3 e2e fixtures. Measured as the demo admin (the data owner; no rules).
PERF_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"   # before lib.sh cds to the repo
. "$PERF_DIR/lib.sh"

ENGINE=sheets-perf-s3
CONTAINER=egret-engine-egret-engines-${ENGINE}-coordinator
PERF_SCHEMA=sheets_perf_s3
PERF_TABLE=s3_perf_10m
PERF_FQ="$CATALOG.$PERF_SCHEMA.$PERF_TABLE"
PERF_ROWS="${PERF_ROWS:-10000000}"   # a multiple of 10,000 (sequence() holds at most 10,000 values)
PERF_MEMORY="${PERF_MEMORY:-2Gi}"    # same node as the S1/S3 e2e engines
PERF_CPU="${PERF_CPU:-2}"
PERF_WORKBOOK="Sheets S3 perf: 10M orders"
PERF_FIXTURE="${SHEETS_PERF_FIXTURE:-${TMPDIR:-/tmp}/egret-sheets-s3-perf.json}"
SHEETS_API="/api/v1/ws/$WS/sheets"

engine_ready() {
  container_up && docker exec "$CONTAINER" curl -fsS http://127.0.0.1:8080/v1/info 2>/dev/null \
    | grep '"starting":false' >/dev/null
}
wait_engine_ready() {
  for _ in $(seq 1 100); do engine_ready && return 0; sleep 3; done
  die "$CONTAINER did not become ready"
}
