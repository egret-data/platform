#!/usr/bin/env bash
# Conformance harness: guard -> provision -> scenario -> collect -> compare -> report -> teardown.
# Exits 0 on match, 1 on mismatch, 2 on usage/input error (also: golden missing or empty),
# 3 not provisioned, 4 Airflow found, 5 provision/scenario step failed or timed out,
# 6 teardown failed, 7 golden is only the "not recorded yet" sentinel. Teardown always runs
# once provisioning has started, also after a failure.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
BASE="$ROOT/tests/conformance"
LIB="$BASE/lib"

# shellcheck source=lib/common.sh
. "$LIB/common.sh"
# shellcheck source=lib/guard
. "$LIB/guard"
# shellcheck source=lib/provision
. "$LIB/provision"
# shellcheck source=lib/scenario
. "$LIB/scenario"

usage() {
  cat <<'USAGE'
Usage: tests/conformance/run.sh <project>
       tests/conformance/run.sh --record-golden <project>

Runs the migration conformance harness for one project:
  1. golden     refuse to start when golden/{tables,nodes,assets}.json is missing or empty;
                exit 7 when golden holds only the pending sentinel (not recorded yet)
  2. guard      assert no Airflow container, process or pod exists
  3. provision  fresh stack (Postgres, engine, Egret) under a unique name
  4. scenario   apply egret/pipeline.yaml, run every scenario step under its own timeout,
                collect nodes, assets and tables into out/<project>/actual/
  5. compare    actual vs golden; any difference is exit 1
  6. report     out/<project>/report.md
  7. teardown   always, also after a failure halfway through

--record-golden runs the project's Airflow DAG with Cosmos in containers instead and writes
deterministic golden/{tables,nodes,assets}.json (the only mode that may start Airflow).

Environment (every command also sees CONFORMANCE_PROJECT, _PROJECT_DIR, _OUT_DIR, _STACK,
_SCHEMA_PREFIX):
  CONFORMANCE_PROVISION_CMD / _TEARDOWN_CMD   default: lib/stack up / down
  CONFORMANCE_STEP_CMD / _COLLECT_CMD         default: lib/drive step / collect
  CONFORMANCE_GOLDEN_CMD                      default: lib/golden (record mode)
  CONFORMANCE_STEP_TIMEOUT                    default seconds for a step (600); a step may set timeout_s
  CONFORMANCE_PROVISION_TIMEOUT (1800), _TEARDOWN_TIMEOUT (300), _COLLECT_TIMEOUT (600)
  CONFORMANCE_GOLDEN_DIR                      override the golden directory for this run

Exit codes: 0 match, 1 mismatch, 2 usage/input (incl. missing golden), 3 not provisioned,
4 Airflow found, 5 step failed or timed out, 6 teardown failed, 7 golden not recorded yet.
USAGE
}

record_golden=0
if [[ $# -ge 1 && ( "$1" == "-h" || "$1" == "--help" ) ]]; then
  usage
  exit 0
fi
if [[ $# -ge 1 && "$1" == "--record-golden" ]]; then
  record_golden=1
  shift
fi
if [[ $# -ne 1 ]]; then
  usage >&2
  die "$CONFORMANCE_EXIT_USAGE" "expected one project name"
fi

project="$1"
if [[ ! "$project" =~ ^[A-Za-z0-9._-]+$ ]]; then
  die "$CONFORMANCE_EXIT_USAGE" "invalid project name: $project"
fi

project_dir="$BASE/projects/$project"
[[ -d "$project_dir" ]] || die "$CONFORMANCE_EXIT_USAGE" "unknown project: $project ($project_dir)"
out_dir="$BASE/out/$project"
actual_dir="$out_dir/actual"
scenario_file="$project_dir/scenario.yaml"
golden_dir="$(golden_dir_for "$ROOT" "$project" "$project_dir")"
steps_file="$out_dir/steps.tsv"
compare_json="$out_dir/compare.json"
report_md="$out_dir/report.md"

# A unique stack and schema prefix per run: two projects (or two runs of one project) that use
# the same schema name in their pipelines never touch each other's containers or tables.
slug="$(conformance_slug "$project")"
run_id="$$"
export CONFORMANCE_PROJECT="$project" CONFORMANCE_PROJECT_DIR="$project_dir" CONFORMANCE_OUT_DIR="$out_dir"
export CONFORMANCE_STACK="egretconf-${slug//_/-}-$run_id"
export CONFORMANCE_SCHEMA_PREFIX="conf_${slug}_${run_id}"

rm -rf "$out_dir"
mkdir -p "$out_dir"
: >"$steps_file"

run_report() {
  python3 "$LIB/report" \
    --project "$project" \
    --out-dir "$out_dir" \
    --golden-dir "$golden_dir" \
    --scenario "$scenario_file" \
    --out "$report_md"
}

finish_report() {
  local report_rc
  set +e
  run_report
  report_rc=$?
  set -e
  (( report_rc == 0 )) || note "report step exited $report_rc"
  return 0
}

# Teardown runs from the EXIT trap once provisioning has started, whatever the exit code is. A
# failed teardown turns a green run red (a leaked stack must be visible) and never hides a red.
provisioned=0
cleanup() {
  local rc=$? trc=0
  trap - EXIT
  if (( provisioned )); then
    if [[ "${CONFORMANCE_KEEP_STACK:-}" == "1" ]]; then
      note "CONFORMANCE_KEEP_STACK=1: leaving stack $CONFORMANCE_STACK up for debugging"
      record_step "$steps_file" "teardown" 0 "skipped (CONFORMANCE_KEEP_STACK=1)"
    else
      set +e
      teardown
      trc=$?
      set -e
      record_step "$steps_file" "teardown" "$trc" "tear down the stack"
      if (( trc != 0 )); then
        note "teardown failed (exit $trc): the stack $CONFORMANCE_STACK may be left behind"
        (( rc == 0 )) && rc="$CONFORMANCE_EXIT_TEARDOWN"
      fi
    fi
    (( record_golden )) || finish_report
  fi
  exit "$rc"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

if (( record_golden )); then
  golden_cmd="${CONFORMANCE_GOLDEN_CMD:-$LIB/golden}"
  export CONFORMANCE_GOLDEN_DIR="$golden_dir"
  provisioned=1
  set +e
  run_with_timeout "${CONFORMANCE_GOLDEN_TIMEOUT:-1800}" bash -c "$golden_cmd"
  rc=$?
  set -e
  record_step "$steps_file" "record-golden" "$rc" "Airflow + Cosmos in containers"
  if (( rc == 0 )); then
    # The recorder must have run real Airflow: prove it before the golden counts.
    set +e
    assert_airflow_mode expected
    guard_rc=$?
    set -e
    record_step "$steps_file" "airflow-mode" "$guard_rc" "assert Airflow container/process/pod exists"
    if (( guard_rc != 0 )); then
      rc="$CONFORMANCE_EXIT_NO_AIRFLOW"
    fi
  fi
  exit "$rc"
fi

# The engine in scenario.yaml selects the stack (trino or starrocks). An unknown value is a usage
# error before any golden check or stack start.
set +e
engine="$(scenario_engine "$scenario_file")"
engine_rc=$?
set -e
if (( engine_rc != 0 )); then
  record_step "$steps_file" "engine" "$CONFORMANCE_EXIT_USAGE" "unknown engine in scenario.yaml"
  finish_report
  exit "$CONFORMANCE_EXIT_USAGE"
fi
export CONFORMANCE_ENGINE="$engine"

# 1. golden must exist and have content before any stack is started: never pass on empty.
missing=()
for f in tables nodes assets; do
  [[ -s "$golden_dir/$f.json" ]] || missing+=("$f.json")
done
if (( ${#missing[@]} )); then
  record_step "$steps_file" "golden" "$CONFORMANCE_EXIT_USAGE" "missing: ${missing[*]}"
  note "golden missing for $project: ${missing[*]} not found in $golden_dir"
  note "record it with: tests/conformance/run.sh --record-golden $project"
  finish_report
  exit "$CONFORMANCE_EXIT_USAGE"
fi

# A sentinel golden means real golden results have not been recorded yet: that is distinct from
# a real mismatch (exit 1), so refuse before any stack starts with its own code and message.
if golden_is_sentinel "$golden_dir"; then
  record_step "$steps_file" "golden" "$CONFORMANCE_EXIT_GOLDEN_PENDING" \
    "golden not recorded yet (sentinel only)"
  note "golden not recorded yet for $project: $golden_dir holds only the pending sentinel"
  note "record it with: tests/conformance/run.sh --record-golden $project"
  finish_report
  exit "$CONFORMANCE_EXIT_GOLDEN_PENDING"
fi

# 2. Airflow state: the Egret-engine suite expects none (the default stays absent until A9)
set +e
assert_airflow_mode "${CONFORMANCE_AIRFLOW_MODE:-absent}"
rc=$?
set -e
record_step "$steps_file" "airflow-mode" "$rc" "assert Airflow absent (or as CONFORMANCE_AIRFLOW_MODE says)"
if (( rc != 0 )); then
  finish_report
  exit "$rc"
fi

# 3. provision (teardown is armed first: a half-started stack is torn down too)
provisioned=1
set +e
provision "$project" "$project_dir" "$out_dir"
rc=$?
set -e
msg="fresh stack $CONFORMANCE_STACK"
(( rc == 124 )) && msg="timed out"
record_step "$steps_file" "provision" "$rc" "$msg"
if (( rc != 0 )); then
  (( rc == CONFORMANCE_EXIT_NOT_PROVISIONED )) || rc="$CONFORMANCE_EXIT_STEP_FAILED"
  finish_report
  exit "$rc"
fi

# 4. scenario + collect
set +e
scenario "$project" "$project_dir" "$out_dir"
rc=$?
set -e
if (( rc != 0 )); then
  finish_report
  exit "$rc"
fi

# 5. compare
set +e
python3 "$LIB/compare" \
  --actual "$actual_dir" \
  --golden "$golden_dir" \
  --scenario "$scenario_file" \
  --json-out "$compare_json"
rc=$?
set -e
record_step "$steps_file" "compare" "$rc" "tables + nodes + assets vs golden"

# 6. report (teardown writes it again so the teardown step shows up)
finish_report
exit "$rc"
