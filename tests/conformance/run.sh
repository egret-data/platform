#!/usr/bin/env bash
# Conformance harness: provision -> scenario -> compare -> report.
# Exits 0 on match, 1 on mismatch, 2 on usage/input error, 3 when a step is not
# provisioned yet (clear TODO), 4 when the no-Airflow guard fails.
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

Runs the migration conformance harness for one project:
  1. guard    assert no Airflow container, process or pod exists
  2. provision  bring up Kind + Trino + Egret (TODO: exits 3 until wired)
  3. scenario   run the project on Egret and collect actual results (TODO: exits 3 until wired)
  4. compare    compare actual results with golden/tables,nodes,assets.json
  5. report     write tests/conformance/out/<project>/report.md

Environment:
  CONFORMANCE_PROVISION_CMD  override provision step with an existing command (future wiring)
  CONFORMANCE_SCENARIO_CMD   override scenario step; receives CONFORMANCE_ACTUAL_DIR
  CONFORMANCE_GOLDEN_DIR     override the golden directory for this run

Exit codes: 0 match, 1 mismatch, 2 usage/input error, 3 not provisioned, 4 Airflow found.
USAGE
}

if [[ $# -eq 1 && ( "$1" == "-h" || "$1" == "--help" ) ]]; then
  usage
  exit 0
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
out_dir="$BASE/out/$project"
actual_dir="$out_dir/actual"
scenario_file="$project_dir/scenario.yaml"
golden_dir="$(golden_dir_for "$ROOT" "$project" "$project_dir")"
steps_file="$out_dir/steps.tsv"
compare_json="$out_dir/compare.json"
report_md="$out_dir/report.md"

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

# 1. no Airflow allowed
set +e
assert_no_airflow
rc=$?
set -e
record_step "$steps_file" "no-airflow" "$rc" "assert no Airflow container/process/pod"
if (( rc != 0 )); then
  run_report || true
  exit "$rc"
fi

# 2. provision
set +e
provision "$project" "$project_dir" "$out_dir"
rc=$?
set -e
record_step "$steps_file" "provision" "$rc" "Kind + Trino + Egret"
if (( rc != 0 )); then
  set +e
  run_report
  report_rc=$?
  set -e
  (( report_rc == 0 )) || note "report step exited $report_rc"
  exit "$rc"
fi

# 3. scenario
set +e
scenario "$project" "$project_dir" "$out_dir"
rc=$?
set -e
record_step "$steps_file" "scenario" "$rc" "run on Egret and collect actual results"
if (( rc != 0 )); then
  set +e
  run_report || true
  set -e
  exit "$rc"
fi

mkdir -p "$actual_dir"

# 4. compare
set +e
python3 "$LIB/compare" \
  --actual "$actual_dir" \
  --golden "$golden_dir" \
  --scenario "$scenario_file" \
  --json-out "$compare_json"
rc=$?
set -e
record_step "$steps_file" "compare" "$rc" "tables + nodes + assets vs golden"

# 5. report (always written when compare ran)
set +e
run_report
report_rc=$?
set -e
if (( report_rc != 0 )); then
  note "report step exited $report_rc"
  (( rc == 0 )) && rc="$CONFORMANCE_EXIT_USAGE"
fi
exit "$rc"
