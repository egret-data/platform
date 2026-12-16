#!/usr/bin/env bash
# Mutation check of the harness tests: every mutation breaks a copy of the harness in one place,
# and run-tests.sh + run-harness-tests.sh must go red. A mutation that stays green is a gap in the
# tests, and this script exits non-zero. Usage: mutate.sh [id ...]   (default: all)
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
SRC="$(cd "$HERE/../.." && pwd)"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/conformance-mutate.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

# id|file|python replace expression: old => new (exact text, must occur once)
MUTATIONS=(
  'M1 compare ignores tables|lib/compare|"ok": tables_ok and nodes_ok and assets_ok,=>"ok": nodes_ok and assets_ok,'
  'M2 run.sh exits 0 on a diff|run.sh|finish_report\nexit "$rc"\n=>finish_report\nexit 0\n'
  'M3 compare ignores nodes|lib/compare|"ok": tables_ok and nodes_ok and assets_ok,=>"ok": tables_ok and assets_ok,'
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
  'M14 Airflow guard result ignored|run.sh|record_step "$steps_file" "no-airflow" "$rc" "assert no Airflow container/process/pod"\nif (( rc != 0 )); then=>rc=0\nif (( rc != 0 )); then'
  'M15 empty golden is accepted|lib/compare|if empty:=>if False:'
  'M17 drive ignores a terminal failure|lib/drive|if status in TERMINAL_FAILED:=>if False:'
  'M18 teardown does not remove volumes|lib/stack|compose down -v --remove-orphans=>compose down --remove-orphans'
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
    printf 'BROKEN %s (mutation does not apply)\n' "$name"; return 2
  fi
  local out1 out2 out3 rc1=0 rc2=0 rc3=0
  out1="$(bash "$dir/lib/tests/run-tests.sh" 2>&1)" || rc1=$?
  out2="$(bash "$dir/lib/tests/run-harness-tests.sh" "$dir" 2>&1)" || rc2=$?
  out3="$(bash "$dir/lib/tests/run-stack-drive-tests.sh" "$dir" 2>&1)" || rc3=$?
  if (( rc1 != 0 || rc2 != 0 || rc3 != 0 )); then
    local first
    first="$(printf '%s\n%s\n%s\n' "$out1" "$out2" "$out3" | grep -m1 '^FAIL' | cut -c1-90)"
    printf 'KILLED  %-45s by: %s\n' "$name" "${first:-a test failed}"
    return 0
  fi
  printf 'SURVIVED %s\n' "$name"
  return 1
}

want=("$@")
status=0
for m in "${MUTATIONS[@]}"; do
  id="${m%% *}"
  if (( ${#want[@]} )) && [[ ! " ${want[*]} " == *" $id "* ]]; then continue; fi
  run_one "$m" || status=1
done
exit "$status"
