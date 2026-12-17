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
  local base="$WORK/$name"
  local dir="$base/actual" gdir="$base/golden" scenario="$base/scenario.yaml"
  mkdir -p "$dir" "$gdir"
  cp -r "$FIX/actual/." "$dir/"
  cp -r "$FIX/golden/." "$gdir/"
  cp "$FIX/scenario.yaml" "$scenario"
  CASE_ACTUAL="$dir" CASE_GOLDEN="$gdir" CASE_SCENARIO="$scenario" python3 - "$name" <<'PY'
import hashlib, json, os, sys
from pathlib import Path
name = sys.argv[1]
a = Path(os.environ['CASE_ACTUAL'])
g = Path(os.environ['CASE_GOLDEN'])
scenario = Path(os.environ['CASE_SCENARIO'])

def load(d, f):
    return json.loads((d / f).read_text())

def save(d, f, data):
    (d / f).write_text(json.dumps(data, indent=2) + '\n')

def checksum(rows, ignored):
    lines = []
    for row in rows:
        filtered = {k: v for k, v in row.items() if k not in ignored}
        lines.append(json.dumps(filtered, sort_keys=True, separators=(',', ':'), ensure_ascii=False))
    lines.sort()
    h = hashlib.sha256()
    for line in lines:
        h.update(line.encode()); h.update(b'\n')
    return h.hexdigest()

if name == 'match':
    pass
elif name == 'reordered':
    t = load(a, 'tables.json'); t['orders'] = list(reversed(t['orders'])); save(a, 'tables.json', t)
elif name == 'ignored-column':
    t = load(a, 'tables.json'); t['orders'][0]['updated_at'] = '2099-12-31T00:00:00Z'; save(a, 'tables.json', t)
elif name == 'row-count-mismatch':
    t = load(a, 'tables.json'); t['customers'] = t['customers'][:-1]; save(a, 'tables.json', t)
elif name == 'checksum-mismatch':
    t = load(a, 'tables.json'); t['orders'][0]['amount'] = 999; save(a, 'tables.json', t)
elif name == 'node-mismatch':
    n = load(a, 'nodes.json'); n['model.jaffle_shop.customers'] = 'fail'; save(a, 'nodes.json', n)
elif name == 'missing-asset':
    assets = load(a, 'assets.json'); save(a, 'assets.json', assets[:-1])
elif name == 'table-missing':
    t = load(a, 'tables.json'); del t['customers']; save(a, 'tables.json', t)
elif name == 'table-extra':
    t = load(a, 'tables.json'); t['extra_table'] = []; save(a, 'tables.json', t)
elif name == 'node-missing':
    n = load(a, 'nodes.json'); del n['model.jaffle_shop.customers']; save(a, 'nodes.json', n)
elif name == 'node-extra':
    n = load(a, 'nodes.json'); n['model.jaffle_shop.extra'] = 'success'; save(a, 'nodes.json', n)
elif name == 'asset-duplicate-mismatch':
    event = {'asset': 'raw.orders', 'event': 'published'}
    save(g, 'assets.json', [event, event])
    save(a, 'assets.json', [event])
elif name == 'duplicate-rows-mismatch':
    t = load(a, 'tables.json')
    row = t['customers'][0]
    t['customers'] = [row, row]
    save(a, 'tables.json', t)
elif name == 'duplicate-rows-match':
    t = load(a, 'tables.json')
    row = t['customers'][0]
    t['customers'] = [row, row]
    save(a, 'tables.json', t)
    gt = load(g, 'tables.json')
    gt['customers'] = {'rows': 2, 'checksum': checksum([row, row], set())}
    save(g, 'tables.json', gt)
elif name == 'empty-golden-tables':
    save(g, 'tables.json', {})
elif name == 'empty-golden-nodes':
    save(g, 'nodes.json', {})
elif name == 'empty-golden-assets':
    save(g, 'assets.json', [])
elif name == 'expect-assets-false-empty':
    text = scenario.read_text()
    scenario.write_text(text.replace('ignored_columns:', 'expect_assets: false\nignored_columns:'))
    save(g, 'assets.json', [])
    save(a, 'assets.json', [])
elif name == 'expect-assets-false-actual-nonempty':
    text = scenario.read_text()
    scenario.write_text(text.replace('ignored_columns:', 'expect_assets: false\nignored_columns:'))
    save(g, 'assets.json', [])
elif name == 'expect-assets-false-nonempty-golden':
    text = scenario.read_text()
    scenario.write_text(text.replace('ignored_columns:', 'expect_assets: false\nignored_columns:'))
elif name == 'expect-assets-true-missing':
    text = scenario.read_text()
    scenario.write_text(text.replace('ignored_columns:', 'expect_assets: true\nignored_columns:'))
    save(a, 'assets.json', [])
elif name == 'expect-assets-false-tables-differ':
    text = scenario.read_text()
    scenario.write_text(text.replace('ignored_columns:', 'expect_assets: false\nignored_columns:'))
    t = load(a, 'tables.json'); t['orders'][0]['amount'] = 999; save(a, 'tables.json', t)
elif name == 'expect-assets-false-nodes-differ':
    text = scenario.read_text()
    scenario.write_text(text.replace('ignored_columns:', 'expect_assets: false\nignored_columns:'))
    n = load(a, 'nodes.json'); n['model.jaffle_shop.customers'] = 'fail'; save(a, 'nodes.json', n)
elif name == 'expect-assets-invalid':
    text = scenario.read_text()
    scenario.write_text(text.replace('ignored_columns:', 'expect_assets: maybe\nignored_columns:'))
elif name == 'scenario-unknown-key':
    scenario.write_text(scenario.read_text() + 'compare: true\n')
elif name == 'scenario-empty-ignored-map':
    text = scenario.read_text()
    head = text.split('ignored_columns:', 1)[0]
    scenario.write_text(head + 'ignored_columns: {}\n')
    t = load(a, 'tables.json')
    for row in t['orders']:
        row.pop('updated_at', None)
    save(a, 'tables.json', t)
else:
    raise SystemExit(f'unknown fixture case: {name}')
PY

  local out rc=0
  out="$(python3 "$LIB/compare" --actual "$dir" --golden "$gdir" --scenario "$scenario" 2>&1)" || rc=$?
  check "$name" "$want" "$rc" "$out"
  if [[ -n "$expect_pattern" ]]; then
    if grep -qE "$expect_pattern" <<<"$out"; then
      PASS=$((PASS + 1))
    else
      printf 'FAIL  %s: output did not match /%s/\n%s\n' "$name" "$expect_pattern" "$out" >&2
      FAIL=$((FAIL + 1))
    fi
  fi
  LAST_DIR="$dir"
  LAST_GOLDEN="$gdir"
  LAST_SCENARIO="$scenario"
}

run_case match 0 'compare: PASS'
run_case reordered 0 'table orders: OK'
run_case ignored-column 0 'compare: PASS'
run_case scenario-empty-ignored-map 0 'compare: PASS'
run_case row-count-mismatch 1 'rows actual=1 golden=2'
run_case checksum-mismatch 1 'checksum actual='
run_case node-mismatch 1 'node model.jaffle_shop.customers: FAIL'
run_case missing-asset 1 'assets: FAIL missing events'
run_case table-missing 1 'table customers: FAIL missing table in actual'
run_case table-extra 1 'table extra_table: FAIL unexpected table'
run_case node-missing 1 'node model.jaffle_shop.customers: FAIL missing node in actual'
run_case node-extra 1 'node model.jaffle_shop.extra: FAIL unexpected node'
run_case asset-duplicate-mismatch 1 'assets: FAIL missing events'
run_case duplicate-rows-mismatch 1 'table customers: FAIL checksum actual='
run_case duplicate-rows-match 0 'table customers: OK'
run_case empty-golden-tables 2 'compare: error: empty golden'
run_case empty-golden-nodes 2 'compare: error: empty golden'
run_case empty-golden-assets 2 'compare: error: empty golden'
run_case expect-assets-false-empty 0 'compare: PASS'
run_case expect-assets-false-actual-nonempty 0 'assets: SKIPPED \(expect_assets: false — see GUIDE_GAPS gap 7\)'
run_case expect-assets-false-nonempty-golden 0 'assets: SKIPPED \(expect_assets: false — see GUIDE_GAPS gap 7\)'
run_case expect-assets-true-missing 1 'assets: FAIL missing events'
run_case expect-assets-false-tables-differ 1 'table orders: FAIL checksum actual='
run_case expect-assets-false-nodes-differ 1 'node model.jaffle_shop.customers: FAIL status actual=fail golden=success'
run_case expect-assets-invalid 2 "expect_assets"
run_case scenario-unknown-key 2 "unknown top-level key 'compare'"

# The report prints the SKIPPED assets line when expect_assets is false.
mkdir -p "$WORK/out/skip"
python3 "$LIB/compare" --actual "$WORK/expect-assets-false-nonempty-golden/actual" \
  --golden "$WORK/expect-assets-false-nonempty-golden/golden" \
  --scenario "$WORK/expect-assets-false-nonempty-golden/scenario.yaml" \
  --json-out "$WORK/out/skip/compare.json" >/dev/null
python3 "$LIB/report" --project fixture --out-dir "$WORK/out/skip" \
  --golden-dir "$WORK/expect-assets-false-nonempty-golden/golden" \
  --scenario "$WORK/expect-assets-false-nonempty-golden/scenario.yaml" \
  --out "$WORK/out/skip/report.md" >/dev/null
if grep -q 'assets: SKIPPED (expect_assets: false — see GUIDE_GAPS gap 7)' "$WORK/out/skip/report.md" \
  && grep -q 'Result: \*\*PASS\*\*' "$WORK/out/skip/report.md"; then
  printf 'PASS  report renders assets SKIPPED\n'
  PASS=$((PASS + 1))
else
  printf 'FAIL  report did not render assets SKIPPED\n' >&2
  FAIL=$((FAIL + 1))
fi

# The report renders a mismatch into report.md.
mkdir -p "$WORK/out/fixture"
python3 "$LIB/compare" --actual "$WORK/checksum-mismatch/actual" \
  --golden "$WORK/checksum-mismatch/golden" --scenario "$WORK/checksum-mismatch/scenario.yaml" \
  --json-out "$WORK/report/compare.json" >/dev/null 2>&1 || true
cp "$WORK/report/compare.json" "$WORK/out/fixture/compare.json"
python3 "$LIB/report" --project fixture --out-dir "$WORK/out/fixture" \
  --golden-dir "$WORK/checksum-mismatch/golden" --scenario "$WORK/checksum-mismatch/scenario.yaml" \
  --out "$WORK/out/fixture/report.md" >/dev/null
if grep -q 'Result: \*\*FAIL\*\*' "$WORK/out/fixture/report.md" && grep -q 'FAIL' "$WORK/out/fixture/report.md"; then
  printf 'PASS  report renders FAIL\n'
  PASS=$((PASS + 1))
else
  printf 'FAIL  report did not render FAIL\n' >&2
  FAIL=$((FAIL + 1))
fi

# The dbt.run_operation example project is complete, and its egret.yml lists the macro its
# pipeline runs (the Rust test `conformance_example_run_operation_pipeline_is_valid_...` checks
# that the pipeline validates).
EX="$LIB/../projects/example_cosmos_cleanup_dag"
ex_ok=1
for f in scenario.yaml airflow/cleanup_dag.py egret/pipeline.yaml egret/egret.yml golden/README.md; do
  [[ -s "$EX/$f" ]] || { printf 'FAIL  example project lacks %s\n' "$f" >&2; ex_ok=0; }
done
macro="$(sed -n 's/^ *macro: *//p' "$EX/egret/pipeline.yaml")"
grep -qx "  - $macro" "$EX/egret/egret.yml" || { printf 'FAIL  egret.yml does not list %s\n' "$macro" >&2; ex_ok=0; }
if [[ "$ex_ok" == 1 ]]; then
  printf 'PASS  example_cosmos_cleanup_dag is complete and lists its macro\n'
  PASS=$((PASS + 1))
else
  FAIL=$((FAIL + 1))
fi

printf '\ncompare fixture tests: %d passed, %d failed\n' "$PASS" "$FAIL"
(( FAIL == 0 ))
