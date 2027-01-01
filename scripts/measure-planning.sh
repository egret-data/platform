#!/usr/bin/env bash
# Times planning and delivery on ten thousand issues (A10 T9.3) and prints the table.
#
#   scripts/measure-planning.sh
#
# The times count only on an idle machine: the script refuses (exit 75) while the load average
# is 8 or more or a CI job runs, and never waits. It needs a Postgres superuser in DATABASE_URL
# (default: the local test database on port 5433). Rounds are 200 requests of a release build.
# EGRET_SCALE_FORCE=1 runs on a busy machine to check the harness; that is never a verdict.
set -euo pipefail
cd "$(dirname "$0")/.."

refuse_if_busy() {
  [ -n "${EGRET_SCALE_FORCE:-}" ] && return 0
  local load
  read -r load _ </proc/loadavg
  if awk -v l="$load" 'BEGIN { exit !(l >= 8) }'; then
    echo "Not measured: the load average is $load and must be under 8. $1" >&2
    exit 75
  fi
  if command -v egret-ci-busy >/dev/null && egret-ci-busy $$; then
    echo "Not measured: a CI job is running. $1" >&2
    exit 75
  fi
}

export DATABASE_URL="${DATABASE_URL:-postgres://egret:egret@127.0.0.1:5433/egret}"
export CARGO_INCREMENTAL=0
run=()
command -v egret-build >/dev/null && run=(egret-build rust)
test=(cargo nextest run --release --build-jobs "${EGRET_BUILD_JOBS:-4}" -p egret-dbt --test planning_scale)

refuse_if_busy "Try again later."
"${run[@]}" "${test[@]}" --no-run
# The build itself raises the load. It is cached now, so a second start goes straight on.
refuse_if_busy "The build is done; start this again in a few minutes."
"${run[@]}" "${test[@]}" --run-ignored all --no-capture -j 1
