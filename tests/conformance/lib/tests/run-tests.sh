#!/usr/bin/env bash
# Fixture tests for lib/compare and lib/report. Every failure is a non-zero exit from compare.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
LIB="$(cd "$HERE/.." && pwd)"
FIX="$HERE/fixtures"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/conformance-compare-tests.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

PASS=0
FAIL=0
check() {
  local name="$1" want="$2" got="$3" output="$4"
  if [[ "$got" == "$want" ]]; then
    printf 'PASS  %s (exit %s)\n' "$name" "$got"
    PASS=$((PASS + 1))
  else
    printf 'FAIL  %s: wanted exit %s, got %s\n%s\n' "$name" "$want" "$got" "$output" >&2
    FAIL=$((FAIL + 1))
  fi
}

run_case() {
  local name="$1" want="$2" expect_pattern="${3:-}"
  local dir="$WORK/$name"
  mkdir -p "$dir"
  cp -r "$FIX/actual/." "$dir/"
  CASE_DIR="$dir" python3 - "$name" <<'PY'
import json, os, sys
from pathlib import Path
name = sys.argv[1]
d = Path(os.environ['CASE_DIR'])
def edit(name, fn):
    p = d / name
    data = json.loads(p.read_text())
    data = fn(data)
    p.write_text(json.dumps(data, indent=2) + '\n')
if name == 'reordered':
    edit('tables.json', lambda t: {**t, 'orders': list(reversed(t['orders']))})
elif name == 'ignored-column':
    def change(t):
        t['orders'][0]['updated_at'] = '2099-12-31T00:00:00Z'
        return t
    edit('tables.json', change)
elif name == 'row-count-mismatch':
    def pop_row(t):
        t['customers'] = t['customers'][:-1]
        return t
    edit('tables.json', pop_row)
elif name == 'checksum-mismatch':
    def change_value(t):
        t['orders'][0]['amount'] = 999
        return t
    edit('tables.json', change_value)
elif name == 'node-mismatch':
    def change(t):
        t['model.jaffle_shop.customers'] = 'fail'
        return t
    edit('nodes.json', change)
elif name == 'missing-asset':
    def drop(a):
        return a[:-1]
    edit('assets.json', drop)
PY

  local out rc=0
  out="$(python3 "$LIB/compare" --actual "$dir" --golden "$FIX/golden" --scenario "$FIX/scenario.yaml" 2>&1)" || rc=$?
  check "$name" "$want" "$rc" "$out"
  if [[ -n "$expect_pattern" ]]; then
    if grep -qE "$expect_pattern" <<<"$out"; then
      PASS=$((PASS + 1))
    else
      printf 'FAIL  %s: output did not match /%s/\n%s\n' "$name" "$expect_pattern" "$out" >&2
      FAIL=$((FAIL + 1))
    fi
  fi
  LAST_OUT="$out"
  LAST_DIR="$dir"
}

run_case match 0 'compare: PASS'
run_case reordered 0 'table orders: OK'
run_case ignored-column 0 'compare: PASS'
run_case row-count-mismatch 1 'rows actual=1 golden=2'
run_case checksum-mismatch 1 'checksum actual='
run_case node-mismatch 1 'node model.jaffle_shop.customers: FAIL'
run_case missing-asset 1 'assets: FAIL missing events'

# The report renders a mismatch into report.md.
python3 "$LIB/compare" --actual "$LAST_DIR" --golden "$FIX/golden" --scenario "$FIX/scenario.yaml" \
  --json-out "$WORK/report/compare.json" >/dev/null 2>&1 || true
mkdir -p "$WORK/out/fixture"
cp "$WORK/report/compare.json" "$WORK/out/fixture/compare.json"
python3 "$LIB/report" --project fixture --out-dir "$WORK/out/fixture" \
  --golden-dir "$FIX/golden" --scenario "$FIX/scenario.yaml" \
  --out "$WORK/out/fixture/report.md" >/dev/null
if grep -q 'Result: \*\*FAIL\*\*' "$WORK/out/fixture/report.md" && grep -q 'FAIL' "$WORK/out/fixture/report.md"; then
  printf 'PASS  report renders FAIL\n'
  PASS=$((PASS + 1))
else
  printf 'FAIL  report did not render FAIL\n' >&2
  FAIL=$((FAIL + 1))
fi

printf '\ncompare fixture tests: %d passed, %d failed\n' "$PASS" "$FAIL"
(( FAIL == 0 ))
