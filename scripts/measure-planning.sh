#!/usr/bin/env bash
# Times planning and delivery on ten thousand issues (A10 T9.3) and prints the table.
#
#   scripts/measure-planning.sh
#
# The times count only on an idle machine: the script never waits, and refuses (exit 75) while
# the load average is 8 or more or a CI job runs. How to see a CI job depends on the machine:
# EGRET_CI_RUNNING_CMD is a shell command that exits 0 while one runs and 1 while none does.
# Any other exit refuses too. Without the variable only the load is checked. Both are checked
# before and after the build; the test asks the command again around each round, and reads the
# load there to decide whether the round is valid.
#
# `docker exec` exits 1 on a missing container too, which would read as "no CI job": do not pass
# its status on. For a runner in a container:
#   EGRET_CI_RUNNING_CMD='o=$(docker exec <runner> sh -c "pgrep -f Runner.Worker >/dev/null && echo y || echo n") || exit 2; [ "$o" = y ]'
#
# It needs a Postgres superuser in DATABASE_URL (default: the local test database on port 5433).
# Rounds are 200 requests of a release build. EGRET_SCALE_FORCE=1 ignores the load, to check
# the harness; that is never a verdict.
set -euo pipefail
cd "$(dirname "$0")/.."

refuse() {
  echo "Not measured: $1 $2" >&2
  exit 75
}

refuse_if_busy() {
  local load status=0
  if [ -z "${EGRET_SCALE_FORCE:-}" ]; then
    read -r load _ </proc/loadavg
    if awk -v l="$load" 'BEGIN { exit !(l >= 8) }'; then
      refuse "the load average is $load and must be under 8." "$1"
    fi
  fi
  [ -n "${EGRET_CI_RUNNING_CMD:-}" ] || return 0
  sh -c "$EGRET_CI_RUNNING_CMD" >/dev/null </dev/null || status=$?
  case $status in
    0) refuse "a CI job is running." "$1" ;;
    1) ;;
    *) refuse "the command in EGRET_CI_RUNNING_CMD failed with exit $status." "$1" ;;
  esac
}

export DATABASE_URL="${DATABASE_URL:-postgres://egret:egret@127.0.0.1:5433/egret}"
export CARGO_INCREMENTAL=0
test=(cargo nextest run --release --build-jobs "${EGRET_BUILD_JOBS:-4}" -p egret-dbt --test planning_scale)

[ -n "${EGRET_CI_RUNNING_CMD:-}" ] ||
  echo "EGRET_CI_RUNNING_CMD is not set: only the load average is checked." >&2
refuse_if_busy "Try again later."
"${test[@]}" --no-run
# The build itself raises the load. It is cached now, so a second start goes straight on.
refuse_if_busy "The build is done; start this again in a few minutes."
"${test[@]}" --run-ignored all --no-capture -j 1
