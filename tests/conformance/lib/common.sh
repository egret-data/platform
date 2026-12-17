#!/usr/bin/env bash
# Shared helpers for the conformance harness. Sourced by run.sh.

CONFORMANCE_EXIT_MISMATCH=1
CONFORMANCE_EXIT_USAGE=2
CONFORMANCE_EXIT_NOT_PROVISIONED=3
CONFORMANCE_EXIT_NO_AIRFLOW=4
CONFORMANCE_EXIT_STEP_FAILED=5   # provision or a scenario step failed or timed out
CONFORMANCE_EXIT_TEARDOWN=6      # the stack could not be torn down (a leaked stack is red)
CONFORMANCE_EXIT_GOLDEN_PENDING=7  # golden holds only the "not recorded yet" sentinel

die() {
  local code="$1"
  shift
  printf 'conformance: %s\n' "$*" >&2
  exit "$code"
}

note() {
  printf 'conformance: %s\n' "$*" >&2
}

# One lowercase, identifier-safe slug for a project name, shared by stack names, schema
# prefixes, the seed git repo and the top-level golden directory.
conformance_slug() {
  printf '%s' "$1" | tr -c 'A-Za-z0-9' '_' | tr 'A-Z' 'a-z'
}

# Print the scenario's top-level `engine:` value, or `trino` when the key is omitted. An unknown
# engine prints a message to stderr and returns 2 so callers can refuse before starting a stack.
scenario_engine() {
  local file="$1" value
  value="$(python3 - "$file" <<'PY'
import pathlib
import sys

path = pathlib.Path(sys.argv[1])
if not path.is_file():
    print("")
    raise SystemExit(0)
for line in path.read_text(encoding="utf-8").splitlines():
    if line[:1] in (" ", "\t"):
        continue
    text = line.split("#", 1)[0].strip()
    if text.startswith("engine:"):
        print(text.split(":", 1)[1].strip().strip("\"'"))
        raise SystemExit(0)
print("")
PY
)" || return 2
  [[ -n "$value" ]] || value="trino"
  case "$value" in
    trino|starrocks) printf '%s\n' "$value" ;;
    *)
      printf "conformance: unknown engine '%s' in %s (expected trino or starrocks)\n" \
        "$value" "$file" >&2
      return 2
      ;;
  esac
}

record_step() {
  local steps_file="$1" step="$2" code="$3" message="${4:-}"
  printf '%s\t%s\t%s\n' "$step" "$code" "$message" >>"$steps_file"
}

# Resolve the golden directory for a project. Plan section 7 keeps golden/ inside the
# project; the top-level golden/<project>/ form is accepted as well.
golden_dir_for() {
  local root="$1" project="$2" project_dir="$3"
  if [[ -n "${CONFORMANCE_GOLDEN_DIR:-}" ]]; then
    printf '%s\n' "$CONFORMANCE_GOLDEN_DIR"
  elif [[ -d "$project_dir/golden" ]]; then
    printf '%s\n' "$project_dir/golden"
  else
    printf '%s\n' "$root/tests/conformance/golden/$(conformance_slug "$project")"
  fi
}

# True when the golden directory holds only the clearly marked "not recorded yet" sentinel
# (tables.json or nodes.json keyed solely by __sentinel__), so a run must not treat the
# difference as a real mismatch.
golden_is_sentinel() {
  local dir="$1"
  python3 - "$dir" <<'PY'
import json
import sys
from pathlib import Path

golden = Path(sys.argv[1])

def load(name: str):
    try:
        return json.loads((golden / name).read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None

tables = load("tables.json")
nodes = load("nodes.json")
is_sentinel = (
    isinstance(tables, dict) and set(tables) == {"__sentinel__"}
) or (
    isinstance(nodes, dict) and set(nodes) == {"__sentinel__"}
)
raise SystemExit(0 if is_sentinel else 1)
PY
}

# run_with_timeout <seconds> <command...>: exit 124 when the time ran out (also when the process
# ignored TERM and had to be killed), otherwise the command's own exit code.
run_with_timeout() {
  local secs="$1" start="$SECONDS" rc
  shift
  timeout --kill-after=10 "$secs" "$@" && rc=0 || rc=$?
  if (( rc == 137 && SECONDS - start >= secs )); then
    rc=124
  fi
  return "$rc"
}
