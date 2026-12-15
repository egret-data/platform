#!/usr/bin/env bash
# Shared helpers for the conformance harness. Sourced by run.sh.

CONFORMANCE_EXIT_MISMATCH=1
CONFORMANCE_EXIT_USAGE=2
CONFORMANCE_EXIT_NOT_PROVISIONED=3
CONFORMANCE_EXIT_NO_AIRFLOW=4

die() {
  local code="$1"
  shift
  printf 'conformance: %s\n' "$*" >&2
  exit "$code"
}

note() {
  printf 'conformance: %s\n' "$*" >&2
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
    printf '%s\n' "$root/tests/conformance/golden/$project"
  fi
}
