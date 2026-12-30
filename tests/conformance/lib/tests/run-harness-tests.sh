#!/usr/bin/env bash
# End-to-end tests of run.sh with fake provision/step/collect commands (no Docker, no Egret).
# The harness is copied into a sandbox first, so lib/tests/mutate.sh can break the copy.
#   run-harness-tests.sh [harness-dir]   harness-dir defaults to tests/conformance of this repo
set -uo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
SRC="${1:-$(cd "$HERE/../.." && pwd)}"
FIX="$HERE/fixtures"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/conformance-harness-tests.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

PASS=0
FAIL=0
ok() { printf 'PASS  %s\n' "$1"; PASS=$((PASS + 1)); }
bad() { printf 'FAIL  %s\n' "$1" >&2; FAIL=$((FAIL + 1)); }
expect() { # expect <name> <condition-rc> [detail]
  if [[ "$2" == 0 ]]; then ok "$1"; else bad "$1 ${3:-}"; fi
}
eq() { [[ "$2" == "$3" ]]; expect "$1" $? "(wanted '$3', got '$2')"; }

# new_case <case>: a sandbox repo with the harness and one project `proj`; sets C (case dir).
new_case() {
  C="$WORK/$1"
  mkdir -p "$C/tests/conformance/projects/proj/golden" "$C/log"
  cp "$SRC/run.sh" "$C/tests/conformance/run.sh"
  cp -r "$SRC/lib" "$C/tests/conformance/lib"
  rm -rf "$C/tests/conformance/lib/tests"
  local p="$C/tests/conformance/projects/proj"
  # Hermetic guard stubs: a real Airflow container on the host must not turn these cases into
  # exit 4. Every case gets clean docker/ps/kubectl stubs; the airflow-guard case overrides docker.
  mkdir -p "$C/bin"
  printf '#!/bin/sh\nexit 0\n' >"$C/bin/docker"
  printf '#!/bin/sh\nprintf "1 init\\n"\n' >"$C/bin/ps"
  printf '#!/bin/sh\nexit 1\n' >"$C/bin/kubectl"
  chmod +x "$C/bin/docker" "$C/bin/ps" "$C/bin/kubectl"
  export PATH="$C/bin:$PATH"
  echo "repository: https://example.invalid/x.git" >"$p/source.lock"
  cp "$FIX/golden/"*.json "$p/golden/"
  cat >"$p/scenario.yaml" <<'YAML'
name: proj
engine: trino
dbt_version: "1.10"
steps:
  - id: seed
    action: seed
  - id: run_once
    action: run
ignored_columns:
  orders:
    - updated_at
  customers: []
YAML
  export CONFORMANCE_PROVISION_CMD='echo "$CONFORMANCE_STACK $CONFORMANCE_SCHEMA_PREFIX" >>"$LOG/prov.log"'
  export CONFORMANCE_TEARDOWN_CMD='echo "$CONFORMANCE_STACK" >>"$LOG/tear.log"'
  export CONFORMANCE_STEP_CMD='echo "$CONFORMANCE_STEP_ID" >>"$LOG/steps.log"'
  export CONFORMANCE_COLLECT_CMD='cp -r "$FIX/actual/." "$CONFORMANCE_ACTUAL_DIR/"'
  export LOG="$C/log" FIX
  unset CONFORMANCE_GOLDEN_DIR CONFORMANCE_GOLDEN_CMD CONFORMANCE_STEP_TIMEOUT \
    CONFORMANCE_KEEP_STACK
}
run() { # run [args] -> sets RC, OUT
  OUT="$("$C/tests/conformance/run.sh" "$@" 2>&1)"
  RC=$?
}
lines() { [[ -f "$1" ]] && wc -l <"$1" | tr -d ' ' || echo 0; }
report() { cat "$C/tests/conformance/out/proj/report.md" 2>/dev/null; }

new_case match;           run proj
eq "match: exit 0" "$RC" 0
eq "match: teardown ran once" "$(lines "$LOG/tear.log")" 1
eq "match: both steps ran" "$(tr '\n' ' ' <"$LOG/steps.log")" "seed run_once "
grep -q 'Result: \*\*PASS\*\*' <<<"$(report)"; expect "match: report says PASS" $?

new_case diff
export CONFORMANCE_COLLECT_CMD='cp -r "$FIX/actual/." "$CONFORMANCE_ACTUAL_DIR/"; sed -i "s/\"customers\": \[/\"customers\": [{\"id\": 99},/" "$CONFORMANCE_ACTUAL_DIR/tables.json"'
run proj
eq "diff in tables: exit 1" "$RC" 1
eq "diff in tables: teardown still ran" "$(lines "$LOG/tear.log")" 1
grep -q 'Result: \*\*FAIL\*\*' <<<"$(report)"; expect "diff: report says FAIL" $?

new_case reordered
export CONFORMANCE_COLLECT_CMD='cp -r "$FIX/actual/." "$CONFORMANCE_ACTUAL_DIR/"; python3 -c "import json,sys;p=sys.argv[1];d=json.load(open(p));d={k:list(reversed(v)) for k,v in d.items()};json.dump(d,open(p,\"w\"))" "$CONFORMANCE_ACTUAL_DIR/tables.json"'
run proj
eq "same rows in another order: exit 0" "$RC" 0

new_case extra-asset
export CONFORMANCE_COLLECT_CMD='cp -r "$FIX/actual/." "$CONFORMANCE_ACTUAL_DIR/"; python3 -c "import json,sys;p=sys.argv[1];d=json.load(open(p));d.append({\"asset\":\"mart.extra\",\"event\":\"published\"});json.dump(d,open(p,\"w\"))" "$CONFORMANCE_ACTUAL_DIR/assets.json"'
run proj
eq "extra asset on the Egret side: exit 1" "$RC" 1
grep -q 'unexpected' <<<"$OUT"; expect "extra asset: output names it as unexpected" $?

new_case golden-missing;  rm -rf "$C/tests/conformance/projects/proj/golden"
run proj
eq "missing golden: exit 2" "$RC" 2
grep -q 'golden missing for proj' <<<"$OUT"; expect "missing golden: clear message" $?
grep -q -- '--record-golden proj' <<<"$OUT"; expect "missing golden: says how to record it" $?
eq "missing golden: no stack was started" "$(lines "$LOG/prov.log")" 0

new_case golden-one-file; rm "$C/tests/conformance/projects/proj/golden/tables.json"
run proj
eq "one golden file missing: exit 2" "$RC" 2

new_case golden-empty;    echo '{}' >"$C/tests/conformance/projects/proj/golden/nodes.json"
run proj
eq "empty golden: exit 2, never a pass" "$RC" 2
grep -q 'empty golden' <<<"$OUT"; expect "empty golden: message" $?
eq "empty golden: teardown ran" "$(lines "$LOG/tear.log")" 1

new_case golden-sentinel
printf '{"__sentinel__": {"rows": 0, "checksum": "%064d"}}\n' 0 >"$C/tests/conformance/projects/proj/golden/tables.json"
printf '{"__sentinel__": "pending"}\n' >"$C/tests/conformance/projects/proj/golden/nodes.json"
printf '[{"asset": "__sentinel__", "event": "pending"}]\n' >"$C/tests/conformance/projects/proj/golden/assets.json"
run proj
eq "sentinel golden: exit 7 (not a mismatch)" "$RC" 7
[[ "$RC" != 1 ]]; expect "sentinel golden: distinct from exit 1" $?
grep -q 'golden not recorded yet' <<<"$OUT"; expect "sentinel golden: clear message" $?
eq "sentinel golden: no stack started" "$(lines "$LOG/prov.log")" 0
eq "sentinel golden: no teardown ran" "$(lines "$LOG/tear.log")" 0
grep -q $'golden\t7\t' "$C/tests/conformance/out/proj/steps.tsv"; expect "sentinel golden: recorded as golden exit 7" $?

new_case step-timeout
export CONFORMANCE_STEP_CMD='echo "$CONFORMANCE_STEP_ID" >>"$LOG/steps.log"; [ "$CONFORMANCE_STEP_ID" = run_once ] && sleep 30; true'
sed -i 's/^    action: run$/    action: run\n    timeout_s: 1/' "$C/tests/conformance/projects/proj/scenario.yaml"
run proj
eq "step timeout: exit 5" "$RC" 5
grep -q 'scenario:run_once.124.timed out after 1s' "$C/tests/conformance/out/proj/steps.tsv"; expect "step timeout: names the step in steps.tsv" $?
grep -q 'run_once' <<<"$(report)"; expect "step timeout: report names the step" $?
eq "step timeout: teardown ran" "$(lines "$LOG/tear.log")" 1

new_case step-fails
export CONFORMANCE_STEP_CMD='echo "$CONFORMANCE_STEP_ID" >>"$LOG/steps.log"; [ "$CONFORMANCE_STEP_ID" = seed ] && exit 7; true'
run proj
eq "failing step: exit 5" "$RC" 5
eq "failing step: later steps did not run" "$(tr '\n' ' ' <"$LOG/steps.log")" "seed "
eq "failing step (halfway): teardown ran" "$(lines "$LOG/tear.log")" 1

# CONFORMANCE_KEEP_STACK=1 leaves the stack up, but the final report still gets written on
# every exit path, including a failed step, and records the skipped teardown.
new_case keep-stack-report-fail
export CONFORMANCE_KEEP_STACK=1
export CONFORMANCE_STEP_CMD='echo "$CONFORMANCE_STEP_ID" >>"$LOG/steps.log"; [ "$CONFORMANCE_STEP_ID" = seed ] && exit 7; true'
run proj
eq "keep stack failing step: exit 5" "$RC" 5
eq "keep stack failing step: stack was not torn down" "$(lines "$LOG/tear.log")" 0
[[ -s "$C/tests/conformance/out/proj/report.md" ]]
expect "keep stack failing step: report written" $?
grep -q 'Result: \*\*NOT COMPLETED (step scenario:seed exited 7)\*\*' <<<"$(report)"
expect "keep stack failing step: report shows the failure" $?
grep -q '| teardown | 0 | skipped (CONFORMANCE_KEEP_STACK=1) |' <<<"$(report)"
expect "keep stack failing step: report records skipped teardown" $?

new_case keep-stack-report-pass
export CONFORMANCE_KEEP_STACK=1
run proj
eq "keep stack match: exit 0" "$RC" 0
eq "keep stack match: stack was not torn down" "$(lines "$LOG/tear.log")" 0
grep -q 'Result: \*\*PASS\*\*' <<<"$(report)"
expect "keep stack match: report says PASS" $?
grep -q '| teardown | 0 | skipped (CONFORMANCE_KEEP_STACK=1) |' <<<"$(report)"
expect "keep stack match: report records skipped teardown" $?

# The consumer step expects "no run" but a consumer run appears: compare reports it, exit 1.
new_case consumer-no-run-mismatch
export CONFORMANCE_COLLECT_CMD='cp -r "$FIX/actual/." "$CONFORMANCE_ACTUAL_DIR/"; python3 -c "import json,sys;p=sys.argv[1];g=sys.argv[2];d=json.load(open(p));d[\"consumer_step.only_a_no_consumer\"]=\"fail\";json.dump(d,open(p,\"w\"));g=json.load(open(g));g[\"consumer_step.only_a_no_consumer\"]=\"success\";json.dump(g,open(sys.argv[3],\"w\"))" "$CONFORMANCE_ACTUAL_DIR/nodes.json" "$FIX/golden/nodes.json" "$CONFORMANCE_PROJECT_DIR/golden/nodes.json"'
run proj
eq "consumer step expects no run but a run appears: exit 1" "$RC" 1
grep -q 'consumer_step.only_a_no_consumer: FAIL' <<<"$OUT"; expect "consumer mismatch: names the step" $?

# A scenario wait step that exceeds its timeout is exit 5 and names the step.
new_case consumer-wait-timeout
cat >"$C/tests/conformance/projects/proj/scenario.yaml" <<'YAML'
name: proj
engine: trino
dbt_version: "1.10"
steps:
  - id: consumer_wait
    action: consumer
    target: consumer
    partition: "2026-01-01"
    expect_runs: 1
    timeout_s: 1
ignored_columns: {}
YAML
export CONFORMANCE_STEP_CMD='[ "$CONFORMANCE_STEP_ID" = consumer_wait ] && sleep 30; true'
run proj
eq "consumer wait step timeout: exit 5" "$RC" 5
grep -q 'scenario:consumer_wait.124.timed out after 1s' "$C/tests/conformance/out/proj/steps.tsv"; expect "consumer wait timeout: names the step in steps.tsv" $?

new_case collect-fails
export CONFORMANCE_COLLECT_CMD='exit 9'
run proj
eq "collect fails: exit 5" "$RC" 5
eq "collect fails: teardown ran" "$(lines "$LOG/tear.log")" 1

new_case select-passes
sed -i 's/^    action: run$/    action: run\n    select: dim_date/' "$C/tests/conformance/projects/proj/scenario.yaml"
export CONFORMANCE_STEP_CMD='echo "$CONFORMANCE_STEP_ID:$CONFORMANCE_STEP_SELECT" >>"$LOG/steps.log"'
run proj
eq "select: passed to the step command" "$(tr '\n' ' ' <"$LOG/steps.log")" "seed: run_once:dim_date "

# Default drivers (lib/stack) reject a lock-only project with no pinned SHA before any stack runs.
new_case default-missing-sha
printf 'repository: https://example.invalid/x.git\n' >"$C/tests/conformance/projects/proj/source.lock"
unset CONFORMANCE_PROVISION_CMD CONFORMANCE_TEARDOWN_CMD CONFORMANCE_STEP_CMD CONFORMANCE_COLLECT_CMD
run proj
eq "default driver missing SHA: exit 3" "$RC" 3
grep -q 'source:' <<<"$OUT"; expect "default driver missing SHA: names the source step" $?
grep -q 'provision.3' "$C/tests/conformance/out/proj/steps.tsv"; expect "default driver missing SHA: provision step is exit 3" $?

# Default drivers: a clone failure is exit 5 and names the source step.
new_case default-clone-fails
printf 'repository: %s\ncommit: %s\ndbt_project: dbt\n' "$C/does-not-exist.git" \
  "0000000000000000000000000000000000000000" >"$C/tests/conformance/projects/proj/source.lock"
unset CONFORMANCE_PROVISION_CMD CONFORMANCE_TEARDOWN_CMD CONFORMANCE_STEP_CMD CONFORMANCE_COLLECT_CMD
run proj
eq "default driver clone failure: exit 5" "$RC" 5
grep -q 'source: clone' <<<"$OUT"; expect "default driver clone failure: names the source step" $?
grep -q 'provision.5' "$C/tests/conformance/out/proj/steps.tsv"; expect "default driver clone failure: provision step is exit 5" $?

# A step that reads stdin must not swallow the steps after it.
new_case step-eats-stdin
export CONFORMANCE_STEP_CMD='[ "$CONFORMANCE_STEP_ID" = seed ] && cat >/dev/null; echo "$CONFORMANCE_STEP_ID" >>"$LOG/steps.log"'
run proj
eq "a step reading stdin: the next step still runs" "$(tr '\n' ' ' <"$LOG/steps.log")" "seed run_once "

new_case no-source-lock
rm "$C/tests/conformance/projects/proj/source.lock"
run proj
eq "no source.lock: exit 3 (not provisioned)" "$RC" 3
eq "no source.lock: no stack was started" "$(lines "$LOG/prov.log")" 0

new_case provision-fails
export CONFORMANCE_PROVISION_CMD='echo "$CONFORMANCE_STACK" >>"$LOG/prov.log"; exit 9'
run proj
eq "provision error: exit 5, red not skipped" "$RC" 5
eq "provision error: the half-started stack was torn down" "$(lines "$LOG/tear.log")" 1
eq "provision error: no step ran" "$(lines "$LOG/steps.log")" 0

new_case provision-timeout
export CONFORMANCE_PROVISION_CMD='sleep 30' CONFORMANCE_PROVISION_TIMEOUT=1
run proj
eq "provision timeout: exit 5" "$RC" 5
eq "provision timeout: teardown ran" "$(lines "$LOG/tear.log")" 1

new_case teardown-fails-green
export CONFORMANCE_TEARDOWN_CMD='exit 1'
run proj
eq "teardown fails on a green run: exit 6" "$RC" 6

new_case teardown-fails-red
export CONFORMANCE_TEARDOWN_CMD='exit 1'
export CONFORMANCE_COLLECT_CMD='cp -r "$FIX/actual/." "$CONFORMANCE_ACTUAL_DIR/"; echo "{}" >"$CONFORMANCE_ACTUAL_DIR/nodes.json"'
run proj
eq "teardown fails on a red run: the diff stays exit 1" "$RC" 1

new_case not-wired
unset CONFORMANCE_PROVISION_CMD CONFORMANCE_TEARDOWN_CMD CONFORMANCE_STEP_CMD CONFORMANCE_COLLECT_CMD
run proj
[[ "$RC" != 0 ]]; expect "default drivers not wired: never green (exit $RC)" $?

new_case airflow-guard
mkdir -p "$C/bin"
printf '#!/bin/sh\necho "airflow-scheduler apache/airflow:3.4.1"\n' >"$C/bin/docker"; chmod +x "$C/bin/docker"
PATH="$C/bin:$PATH" run proj
eq "an Airflow container: exit 4" "$RC" 4
eq "an Airflow container: no stack started" "$(lines "$LOG/prov.log")" 0
grep -q $'airflow-mode\t4\t' "$C/tests/conformance/out/proj/steps.tsv"; expect "airflow guard: recorded as the airflow-mode step" $?

# The other direction: the recorder must have run real Airflow. A recorder that claims success
# with no Airflow container, process or pod is refused (exit 4).
new_case record-golden-no-airflow
export CONFORMANCE_GOLDEN_CMD='echo recorded >"$LOG/golden.log"'
run --record-golden proj
eq "record-golden without Airflow: exit 4" "$RC" 4
grep -q $'airflow-mode\t4\t' "$C/tests/conformance/out/proj/steps.tsv"; expect "record-golden without Airflow: recorded as the airflow-mode step" $?
eq "record-golden without Airflow: teardown ran once" "$(lines "$LOG/tear.log")" 1

new_case no-steps
printf 'name: x\nengine: trino\nignored_columns: {}\n' >"$C/tests/conformance/projects/proj/scenario.yaml"
run proj
eq "scenario without steps: exit 2" "$RC" 2

new_case unknown-engine
sed -i 's/^engine: trino$/engine: duckdb/' "$C/tests/conformance/projects/proj/scenario.yaml"
run proj
eq "unknown engine: exit 2" "$RC" 2
grep -q "unknown engine 'duckdb'" <<<"$OUT"; expect "unknown engine: names the value" $?
grep -q $'engine\t2\t' "$C/tests/conformance/out/proj/steps.tsv"; expect "unknown engine: recorded as the engine step" $?
eq "unknown engine: no stack was started" "$(lines "$LOG/prov.log")" 0
eq "unknown engine: no teardown ran" "$(lines "$LOG/tear.log")" 0

new_case starrocks-never-healthy
sed -i 's/^engine: trino$/engine: starrocks/' "$C/tests/conformance/projects/proj/scenario.yaml"
export CONFORMANCE_PROVISION_CMD='echo "$CONFORMANCE_STACK $CONFORMANCE_ENGINE" >>"$LOG/prov.log"; exit 5'
run proj
eq "starrocks never healthy: provision fails (exit 5)" "$RC" 5
grep -q $'provision\t5\t' "$C/tests/conformance/out/proj/steps.tsv"; expect "starrocks never healthy: named provision step failed" $?
grep -q 'Result: \*\*NOT COMPLETED (step provision exited 5)\*\*' <<<"$(report)"; expect "starrocks never healthy: report names the step" $?
grep -q 'starrocks' "$LOG/prov.log"; expect "starrocks never healthy: the provision command saw the engine" $?
eq "starrocks never healthy: teardown still ran" "$(lines "$LOG/tear.log")" 1
eq "starrocks never healthy: no scenario step ran" "$(lines "$LOG/steps.log")" 0

new_case unknown-project
run nope
eq "unknown project: exit 2" "$RC" 2

new_case record-golden
export CONFORMANCE_GOLDEN_CMD='echo recorded >"$LOG/golden.log"'
mkdir -p "$C/bin"
printf '#!/bin/sh\necho "airflow-scheduler apache/airflow:3.4.1"\n' >"$C/bin/docker"; chmod +x "$C/bin/docker"
PATH="$C/bin:$PATH" run --record-golden proj
eq "record-golden: runs even with Airflow present (exit 0)" "$RC" 0
eq "record-golden: the golden command ran" "$(lines "$LOG/golden.log")" 1
eq "record-golden: teardown ran once" "$(lines "$LOG/tear.log")" 1
eq "record-golden: no Egret stack started" "$(lines "$LOG/prov.log")" 0
export CONFORMANCE_GOLDEN_CMD='exit 3'
run --record-golden proj
eq "record-golden: a failing recorder is red" "$RC" 3

new_case record-golden-teardown
export CONFORMANCE_GOLDEN_CMD='exit 7'
run --record-golden proj
eq "record-golden mid-way failure: recorder exit code stays" "$RC" 7
eq "record-golden mid-way failure: teardown ran once" "$(lines "$LOG/tear.log")" 1

# Two projects that use the same schema name get different stacks and schema prefixes.
new_case collide
cp -r "$C/tests/conformance/projects/proj" "$C/tests/conformance/projects/proj2"
export CONFORMANCE_STEP_CMD='sleep 1'
"$C/tests/conformance/run.sh" proj >"$C/o1" 2>&1 &
p1=$!
"$C/tests/conformance/run.sh" proj2 >"$C/o2" 2>&1 &
p2=$!
wait $p1; r1=$?; wait $p2; r2=$?
eq "two concurrent projects: both exit 0" "$r1$r2" 00
eq "two concurrent projects: two distinct stacks" "$(awk '{print $1}' "$LOG/prov.log" | sort -u | wc -l | tr -d ' ')" 2
eq "two concurrent projects: two distinct schema prefixes" "$(awk '{print $2}' "$LOG/prov.log" | sort -u | wc -l | tr -d ' ')" 2
eq "two concurrent projects: each stack torn down" "$(sort -u "$LOG/tear.log" | wc -l | tr -d ' ')" 2

# Two projects on different engines in parallel keep their own stack name, schema prefix and
# engine (a StarRocks project never shares a Trino project's stack namespace).
new_case engines-parallel
cp -r "$C/tests/conformance/projects/proj" "$C/tests/conformance/projects/proj-sr"
sed -i 's/^engine: trino$/engine: starrocks/' "$C/tests/conformance/projects/proj-sr/scenario.yaml"
export CONFORMANCE_PROVISION_CMD='echo "$CONFORMANCE_STACK $CONFORMANCE_SCHEMA_PREFIX $CONFORMANCE_ENGINE" >>"$LOG/prov.log"'
export CONFORMANCE_STEP_CMD='sleep 1'
"$C/tests/conformance/run.sh" proj >"$C/o1" 2>&1 &
p1=$!
"$C/tests/conformance/run.sh" proj-sr >"$C/o2" 2>&1 &
p2=$!
wait $p1; r1=$?; wait $p2; r2=$?
eq "different engines in parallel: both exit 0" "$r1$r2" 00
eq "different engines in parallel: two distinct stacks" \
  "$(awk '{print $1}' "$LOG/prov.log" | sort -u | wc -l | tr -d ' ')" 2
eq "different engines in parallel: two distinct schema prefixes" \
  "$(awk '{print $2}' "$LOG/prov.log" | sort -u | wc -l | tr -d ' ')" 2
eq "different engines in parallel: each got its own engine" \
  "$(awk '{print $3}' "$LOG/prov.log" | sort | tr '\n' ' ')" "starrocks trino "
eq "different engines in parallel: each stack torn down" \
  "$(sort -u "$LOG/tear.log" | wc -l | tr -d ' ')" 2

# mutate.sh keeps --batch and the remaining ids when it re-execs itself into the systemd scope.
MUT_BIN="$WORK/mutate-bin"
mkdir -p "$MUT_BIN"
cat >"$MUT_BIN/systemd-run" <<SH
#!/usr/bin/env bash
printf '%s\n' "\$*" >>"$WORK/reexec.log"
exit 0
SH
chmod +x "$MUT_BIN/systemd-run"
printf '#!/usr/bin/env bash\nexit 1\n' >"$MUT_BIN/grep"
chmod +x "$MUT_BIN/grep"
: >"$WORK/reexec.log"
PATH="$MUT_BIN:$PATH" CONFORMANCE_MUTATE_CAPPED= bash "$SRC/lib/tests/mutate.sh" --batch 1/4 M1 >/dev/null 2>&1
grep -q -- '--batch 1/4 M1$' "$WORK/reexec.log" &&
  ok "mutate re-exec: --batch and ids survive" || bad "mutate re-exec: --batch and ids survive"

printf '\nharness tests: %d passed, %d failed\n' "$PASS" "$FAIL"
(( FAIL == 0 ))
