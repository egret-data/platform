#!/usr/bin/env bash
# Mutation check of the harness tests: every mutation breaks a copy of the harness in one place,
# and run-tests.sh + run-harness-tests.sh + run-stack-drive-tests.sh + run-golden-tests.sh must go red. A mutation that
# stays green is a gap in the tests, and this script exits non-zero.
#   mutate.sh [--batch N/M] [id ...]   (default: every mutation; --batch 1/4 picks one quarter,
#   so each invocation fits a 300 s cap)
# A test timeout is printed as TIMEOUT and never counted as a killed mutation.
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
SRC="$(cd "$HERE/../.." && pwd)"

orig_args=("$@")
batch_idx=0
batch_count=1
if [[ "${1:-}" == "--batch" ]]; then
  [[ $# -ge 2 ]] || { echo "usage: mutate.sh [--batch N/M] [id ...]" >&2; exit 2; }
  spec="$2"
  shift 2
  [[ "$spec" =~ ^([0-9]+)/([0-9]+)$ ]] ||
    { echo "mutate: --batch wants N/M (for example 1/4), got '$spec'" >&2; exit 2; }
  batch_idx="${BASH_REMATCH[1]}"; batch_count="${BASH_REMATCH[2]}"
  if (( batch_count < 1 || batch_idx < 1 || batch_idx > batch_count )); then
    echo "mutate: --batch N/M needs 1 <= N <= M" >&2; exit 2
  fi
fi

# Cap the whole mutation run: a broken copy that loops must not take the machine down. Re-exec
# under a 4G systemd scope when not already in one; fall back to ulimit -v.
in_scope() { grep -qs 'run-.*\.scope' /proc/self/cgroup 2>/dev/null; }
if [[ -z "${CONFORMANCE_MUTATE_CAPPED:-}" ]] && ! in_scope; then
  if command -v systemd-run >/dev/null 2>&1; then
    exec systemd-run --user --scope -p MemoryMax=4G -- \
      env CONFORMANCE_MUTATE_CAPPED=1 bash "$0" "${orig_args[@]}"
  fi
  ulimit -v 4194304 2>/dev/null || true
fi

WORK="$(mktemp -d "${TMPDIR:-/tmp}/conformance-mutate.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

# Each mutation runs in a copy of tests/conformance only; ci-build-images.sh needs the real
# repo root to find projects/ and deploy/ inside that copy.
export EGRET_REPO_ROOT="${EGRET_REPO_ROOT:-$(cd "$SRC/../.." && pwd)}"

# id|file|python replace expression: old => new (exact text, must occur once)
MUTATIONS=(
  'M1 compare ignores tables|lib/compare|ok = tables_ok and nodes_ok and assets_ok=>ok = nodes_ok and assets_ok'
  'M2 run.sh exits 0 on a diff|run.sh|finish_report\nexit "$rc"\n=>finish_report\nexit 0\n'
  'M3 compare ignores nodes|lib/compare|ok = tables_ok and nodes_ok and assets_ok=>ok = tables_ok and assets_ok'
  'M4 compare ignores extra assets|lib/compare|assets_ok = not missing_events and not unexpected_events=>assets_ok = not missing_events'
  'M5 row order matters|lib/compare|    lines.sort()\n=>    pass\n'
  'M6 teardown never armed|run.sh|provisioned=1\nset +e\nprovision=>provisioned=0\nset +e\nprovision'
  'M7 missing golden is not checked|run.sh|[[ -s "$golden_dir/$f.json" ]] \|\| missing+=("$f.json")=>true'
  'M8 step timeout not enforced|lib/common.sh|timeout --kill-after=10 "$secs" "$@" && rc=0=>"$@" && rc=0'
  'M9 provision error is skipped, not red|run.sh|(( rc == CONFORMANCE_EXIT_NOT_PROVISIONED )) \|\| rc="$CONFORMANCE_EXIT_STEP_FAILED"=>rc=0'
  'M10 schema prefix shared between projects|run.sh|CONFORMANCE_SCHEMA_PREFIX="conf_${slug}_${run_id}"=>CONFORMANCE_SCHEMA_PREFIX="conf_shared"'
  'M16 stack name shared between projects|run.sh|CONFORMANCE_STACK="egretconf-${slug//_/-}-$run_id"=>CONFORMANCE_STACK="egretconf"'
  'M11 step timeout reported as a plain failure|lib/scenario|if (( rc == 124 )); then=>if (( rc == 999 )); then'
  'M12 leaked stack stays green|run.sh|(( rc == 0 )) \&\& rc="$CONFORMANCE_EXIT_TEARDOWN"=>true'
  'M13 failing step does not stop the scenario|lib/scenario|return "$CONFORMANCE_EXIT_STEP_FAILED"\n    elif=>true\n    elif'
  'M14 Airflow guard result ignored|run.sh|record_step "$steps_file" "airflow-mode" "$rc" "assert Airflow absent (or as CONFORMANCE_AIRFLOW_MODE says)"\nif (( rc != 0 )); then=>record_step "$steps_file" "airflow-mode" "$rc" "assert Airflow absent (or as CONFORMANCE_AIRFLOW_MODE says)"\nrc=0\nif (( rc != 0 )); then'
  'M15 empty golden is accepted|lib/compare|if empty:=>if False:'
  'M17 drive ignores a terminal failure|lib/drive|if status in TERMINAL_FAILED:=>if False:'
  'M18 teardown does not remove volumes|lib/stack|compose down -v --remove-orphans=>compose down --remove-orphans'
  'X1 stale sweep removes a live stack|lib/stack|pid_alive "$pid" && continue=>true'
  'X2 stale sweep ignores the project prefix|lib/stack|[[ "$project" =~ ^${prefix}[0-9]+$ ]] || continue=>true'
  'X10 poll loop has no deadline|lib/drive|if time.monotonic() >= deadline:\n            raise DriveError(f"run {run['"'"'id'"'"']} still {status} after {timeout:.0f}s")=>if False:\n            raise DriveError(f"run {run['"'"'id'"'"']} still {status} after {timeout:.0f}s")'
  'X3 no source.lock is not exit 3|lib/provision|if [[ ! -f "$project_dir/source.lock" ]]; then=>if false; then'
  'X4 sweep matches a prefix-of-prefix|lib/stack|[[ "$project" =~ ^${prefix}[0-9]+$ ]] || continue=>[[ "$project" =~ ^${prefix} ]] || continue'
  'X5 sweep prefix is not lowercased|lib/stack|slug="$(conformance_slug "$CONFORMANCE_PROJECT")"=>slug="${CONFORMANCE_PROJECT//[^A-Za-z0-9]/-}"'
  'G1 collect drops the no-run observation|lib/drive|    for sid, check in sorted(state.get("consumer_checks", {}).items()):\n        nodes[f"consumer_step.{sid}"] = "success" if check.get("ok") else "fail"\n=>    pass\n'
  'G2 any replaced by all in the consumer condition|projects/g2_dataset_conditions/egret/pipelines/consumer.yml|      any:\n=>      all:\n'
  'G3 consumer step ignores a run when none is expected|lib/drive|    ok = observed == expect=>    ok = True'
  'G4 checksum includes ignored columns|lib/compare|filtered = {k: v for k, v in row.items() if k not in ignored}=>filtered = {k: v for k, v in row.items()}'
  'G5 recorder writes golden on a failed DAG run|lib/golden|                if state in TERMINAL_FAILED:\n                    if stderr.strip():\n                        note(stderr.strip()[-4000:])\n                    note(f"DAG run {run_id} ended {state}")\n                    return EXIT_FAILED=>                if state in TERMINAL_FAILED:\n                    break'
  'G6 Airflow guard skipped in nightly|run.sh|set +e\nassert_airflow_mode "${CONFORMANCE_AIRFLOW_MODE:-absent}"\nrc=$?\nset -e=>set +e\nrc=0\nset -e'
  'G7 poll deadline ignored|lib/golden|                    return EXIT_FAILED\n                remaining = deadline - time.monotonic()\n                if remaining <= 0:=>                    return EXIT_FAILED\n                remaining = deadline - time.monotonic()\n                if remaining < -999:'
  'G8 empty assets accepted without expect_assets|lib/compare|if not golden_assets and scenario["expect_assets"]:=>if False:'
  'G9 partial tables written before publish|lib/golden|            rc, stdout, stderr = airflow("nodes")=>            (golden_dir / "tables.json").write_text("{}")\n            rc, stdout, stderr = airflow("nodes")'
  'G10 record mode does not arm teardown|run.sh|export CONFORMANCE_GOLDEN_DIR="$golden_dir"\n  provisioned=1=>export CONFORMANCE_GOLDEN_DIR="$golden_dir"'
  'G11 assets skipped even when expect_assets true|lib/compare|if scenario["expect_assets"]:=>if False:'
  'G12 tables diff ignored when assets skipped|lib/compare|        ok = tables_ok and nodes_ok\n    return {=>        ok = True\n    return {'
  'G13 nodes diff ignored when assets skipped|lib/compare|        ok = tables_ok and nodes_ok\n    return {=>        ok = tables_ok\n    return {'
  'G14 recorder accepts non-list assets|lib/golden|        if not isinstance(assets, list):=>        if False:'
  'M19 engine key ignored (always Trino)|lib/stack|  if [[ -n "${CONFORMANCE_ENGINE:-}" ]]; then\n    ENGINE="$CONFORMANCE_ENGINE"\n  else\n    ENGINE="$(scenario_engine "$CONFORMANCE_PROJECT_DIR/scenario.yaml")" ||\n      die 2 "invalid engine in $CONFORMANCE_PROJECT_DIR/scenario.yaml"\n  fi=>  ENGINE=trino'
  'M20 starrocks health gate skipped|lib/stack|    engine_depends="      starrocks: { condition: service_healthy }"=>    engine_depends="      starrocks: { condition: service_started }"'
  'X6 upstream starrocks image used|lib/stack|STARROCKS_IMAGE="${CONFORMANCE_STARROCKS_IMAGE:-ghcr.io/egret-data/egret-starrocks-allin1:4.2.0-egret.2@sha256:36ea422833129de30346da5af1b4ab0804b0d0724f5cfe265c8bc44a213605a0}"=>STARROCKS_IMAGE="${CONFORMANCE_STARROCKS_IMAGE:-starrocks/allin1-ubuntu:4.2.0}"'
  'X7 starrocks collect returns no tables|lib/drive|return starrocks_collect_tables(env)=>return {}'
  'L1 starrocks lists system schemas|lib/drive|        if row[0].lower() in STARROCKS_SYSTEM_SCHEMAS:\n            continue\n=>        pass\n'
  'L2 keep stack skips the final report|run.sh|    (( record_golden )) \|\| finish_report=>    if [[ "${CONFORMANCE_KEEP_STACK:-}" != "1" ]]; then (( record_golden )) \|\| finish_report; fi'
  'L3 starrocks duplicate table name allowed|lib/drive|        if name in owners:=>        if False:'
  'X8 unknown engine accepted|lib/common.sh|      return 2\n      ;;=>      return 0\n      ;;'
  'X9 starrocks jwt audience wrong|lib/drive|        "required_audience": "engine",=>        "required_audience": "starrocks",'
  'Y2 empty extracted CA accepted|lib/stack|[[ -s "$GITHOST_CA_FILE" ]] ||\n    die 5 "the git host certificate from $GITHOST_IMAGE is empty"=>true ||\n    die 5 "the git host certificate from $GITHOST_IMAGE is empty"'
  'Y3 starrocks jwt principal is sub|lib/drive|        "principal_field": "preferred_username",=>        "principal_field": "sub",'
  'Y7 starrocks database drops tls_cert pin|lib/drive|                options["tls_cert"] = Path(cert_file).read_text(encoding="utf-8")=>                pass'
  'Z1 starrocks authentication_chain not set|lib/drive|        '"'"'ADMIN SET FRONTEND CONFIG ("authentication_chain"="native,egret_oidc")'"'"',=>        '"'"'SELECT 1'"'"','
  'Z2 starrocks database uses Trino engine|lib/drive|                "engine": "starrocks",\n                "host": env.get("STARROCKS_ENGINE_HOST", STARROCKS_HOST),=>                "engine": "trino",\n                "host": env.get("STARROCKS_ENGINE_HOST", STARROCKS_HOST),'
  'N1 database grant drops TO USER|lib/drive|f"GRANT ALL ON DATABASE {db} TO USER {user}"=>f"GRANT ALL ON DATABASE {db} TO {user}"'
  'P1 clone failure is exit 3|lib/source|die 5 "source: clone=>die 3 "source: clone'
  'P2 unreachable SHA is exit 5|lib/source|die 3 "source: commit $commit is not reachable=>die 5 "source: commit $commit is not reachable'
  'P3 overlay skipped|lib/stack|    source_overlay "$SEED_DIR"=>    true'
  'P4 upstream HEAD used instead of pin|lib/source|git -C "$tmp" checkout --quiet --detach "$commit"=>git -C "$tmp" checkout --quiet --detach origin/HEAD'
  'D1 drive ignores select|lib/drive|        command = f"{command} --select {select}"=>        command = command'
  'D2 collect only reads the target schema|lib/drive|"WHERE table_schema <> '\''information_schema'\'' ORDER BY table_schema, table_name"=>"WHERE table_schema = '\''conf_dev'\'' ORDER BY table_schema, table_name"'
  'S1 step select dropped|lib/scenario|CONFORMANCE_STEP_SELECT="${select:-}"=>CONFORMANCE_STEP_SELECT=""'
  'C2-4 HEAD check after checkout dropped|lib/source|if [[ "$head" != "$commit" ]]; then=>if false; then'
  'C2-5 duplicate table name across schemas allowed|lib/drive|        if name in seen:=>        if False:'
  'C2-8 leftover .git copied into seed|lib/stack|"$SEED_DIR/dbt_packages" "$SEED_DIR/.git"=>"$SEED_DIR/dbt_packages"'
  'C2-9 dbt_project path may escape checkout|lib/source|    */../*) die 3 "source: dbt_project path may not leave the checkout: $subdir" ;;=>    */../*) ;;'
  'C2-10 own dbt dir still cloned|lib/source|  [[ -d "$project_dir/dbt" ]] && return 0=>  true'
  'B1 base-images subcommand disabled|lib/stack|  status) status ;;\n  base-images) base_images ;;=>  status) status ;;\n  base-images) true ;;'
  'B2 base-images lists built images|lib/stack|base_images() {\n  resolve_engine=>base_images() {\n  echo "$EGRET_IMAGE"\n  resolve_engine'
  'B3 ci-build skips compose build|ci-build-images.sh|docker compose --env-file deploy/demo/demo.env=>: docker compose --env-file deploy/demo/demo.env'
  'B4 ci-build skips image pull|ci-build-images.sh|  docker pull "$image"=>  true'
  'F3-1 starrocks disk limits not relaxed|lib/stack|storage_usage_hard_limit_percent = 100=>storage_usage_hard_limit_percent = 95'
  'G15 starrocks golden collects trino tables|lib/golden|        if engine == "starrocks":\n            tables = collect_starrocks_tables(stack_env, ignored, compare, load_drive())=>        if False:\n            tables = collect_starrocks_tables(stack_env, ignored, compare, load_drive())'
  'G16 seed select step not run|lib/golden|        if selects["seed"]:\n            rc, stdout, stderr = airflow("seed")=>        if False:\n            rc, stdout, stderr = airflow("seed")'
  'G17 run select not exported|lib/golden|    if selects["run"]:\n        env["CONFORMANCE_RECORD_SELECT"] = json.dumps(selects["run"])=>    if False:\n        env["CONFORMANCE_RECORD_SELECT"] = json.dumps(selects["run"])'
  'G18 trino golden reads one schema only|lib/golden|"WHERE table_schema <> '\''information_schema'\'' ORDER BY table_schema, table_name"=>"WHERE table_schema = '\''conf_main'\'' ORDER BY table_schema, table_name"'
  'P5 compare accepts an egret recorder|lib/compare|if recorder != "airflow":=>if False:'
  'P6 compare accepts a bad image digest|lib/compare|if not isinstance(image_id, str) or not re.fullmatch(r"sha256:[0-9a-f]{64}", image_id):=>if False:'
  'P7 compare accepts empty dag_runs|lib/compare|if not isinstance(dag_runs, list) or not dag_runs or not all(\n        isinstance(run, str) and run for run in dag_runs\n    ):=>if False:'
  'P8 recorder writes no dag_runs|lib/golden|            "dag_runs": dag_runs,=>            "dag_runs": [],'
  'P9 recorder claims an egret golden|lib/golden|            "recorder": "airflow",=>            "recorder": "egret",'
  'P10 guard expected passes without Airflow|lib/guard|  if (( ! found )); then=>  if false; then'
  'P11 overlay drops the 6 GB cap|lib/airflow|    image: {self.image}\n    mem_limit: 6g\n=>    image: {self.image}\n'
  'P12 asset flow records the expected consumer step|lib/golden|            nodes[f"consumer_step.{sid}"] = "success" if observed == expect else "fail"=>            nodes[f"consumer_step.{sid}"] = "success"'
  'P13 run-operation macro node not mapped|lib/airflow|                outcome[f"macro.{task_id}"] = status_map.get(state, state)=>                pass'
  'P14 recorder accepts a golden from Egret in the harness|run.sh|    if (( guard_rc != 0 )); then=>    if false; then'
)

run_one() {
  local spec="$1" name file expr old new dir
  name="${spec%%|*}"; spec="${spec#*|}"
  file="${spec%%|*}"; expr="${spec#*|}"
  old="${expr%%=>*}"; new="${expr#*=>}"
  dir="$WORK/${name%% *}"
  mkdir -p "$dir"
  cp -r "$SRC/." "$dir/"
  if ! OLD="$old" NEW="$new" FILE="$dir/$file" python3 - <<'PY'
import os, sys
from pathlib import Path
p = Path(os.environ["FILE"]); s = p.read_text()
old = os.environ["OLD"].replace("\\n", "\n").replace("\\|", "|").replace("\\&", "&")
new = os.environ["NEW"].replace("\\n", "\n").replace("\\|", "|").replace("\\&", "&")
if s.count(old) != 1:
    sys.exit(f"mutation text found {s.count(old)} times in {p}: {old!r}")
p.write_text(s.replace(old, new))
PY
  then
    printf 'BROKEN %s (mutation does not apply)\n' "$name" >&2; return 2
  fi
  local out1 out2 out3 out4 rc1=0 rc2=0 rc3=0 rc4=0
  local f1 f2 f3 f4 p1 p2 p3 p4
  f1="$WORK/out1.$$"; f2="$WORK/out2.$$"; f3="$WORK/out3.$$"; f4="$WORK/out4.$$"
  (timeout 120 bash "$dir/lib/tests/run-tests.sh" >"$f1" 2>&1) & p1=$!
  (timeout 120 bash "$dir/lib/tests/run-harness-tests.sh" "$dir" >"$f2" 2>&1) & p2=$!
  (timeout 120 bash "$dir/lib/tests/run-stack-drive-tests.sh" "$dir" >"$f3" 2>&1) & p3=$!
  (timeout 120 bash "$dir/lib/tests/run-golden-tests.sh" "$dir" >"$f4" 2>&1) & p4=$!
  wait "$p1" || rc1=$?
  wait "$p2" || rc2=$?
  wait "$p3" || rc3=$?
  wait "$p4" || rc4=$?
  out1="$(cat "$f1" 2>/dev/null)"; out2="$(cat "$f2" 2>/dev/null)"; out3="$(cat "$f3" 2>/dev/null)"; out4="$(cat "$f4" 2>/dev/null)"
  rm -f "$f1" "$f2" "$f3" "$f4"
  if (( rc1 == 124 || rc2 == 124 || rc3 == 124 || rc4 == 124 )); then
    printf 'TIMEOUT %-45s test script hit the 120s timeout (not a kill)\n' "$name"
    return 1
  fi
  if (( rc1 != 0 || rc2 != 0 || rc3 != 0 || rc4 != 0 )); then
    local first
    first="$(printf '%s\n%s\n%s\n%s\n' "$out1" "$out2" "$out3" "$out4" | grep -m1 '^FAIL' | cut -c1-90)"
    [[ -z "$first" ]] && first="a test failed"
    printf 'KILLED  %-45s by test failure: %s\n' "$name" "$first"
    return 0
  fi
  printf 'SURVIVED %s\n' "$name"
  return 1
}

want=("$@")
status=0
broken=0
total=${#MUTATIONS[@]}
start=$(( total * (batch_idx - 1) / batch_count ))
end=$(( total * batch_idx / batch_count ))
if (( batch_count > 1 )); then
  printf 'batch %d/%d: mutations %d-%d of %d\n' "$batch_idx" "$batch_count" \
    "$(( start + 1 ))" "$end" "$total"
fi
index=0
for m in "${MUTATIONS[@]}"; do
  index=$(( index + 1 ))
  if (( batch_count > 1 && ( index <= start || index > end ) )); then continue; fi
  id="${m%% *}"
  if (( ${#want[@]} )) && [[ ! " ${want[*]} " == *" $id "* ]]; then continue; fi
  run_one "$m"
  rc=$?
  if (( rc == 2 )); then broken=$((broken + 1)); fi
  if (( rc != 0 )); then status=1; fi
done
if (( broken > 0 )); then
  printf 'ERROR: %d mutation(s) did not apply (BROKEN) — fix the mutation patterns\n' "$broken" >&2
  exit 2
fi
exit "$status"
