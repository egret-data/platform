#!/usr/bin/env bash
# Shell tests for lib/golden (recording) with fake stack, Airflow and Trino (no Docker, no Egret).
#   run-golden-tests.sh [harness-dir]   harness-dir defaults to tests/conformance of this repo
set -uo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
SRC="${1:-$(cd "$HERE/../.." && pwd)}"
GOLDEN="$SRC/lib/golden"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/conformance-golden-tests.XXXXXX")"
mkdir -p "$WORK/bin"

PASS=0
FAIL=0
ok() { printf 'PASS  %s\n' "$1"; PASS=$((PASS + 1)); }
bad() { printf 'FAIL  %s\n' "$1" >&2; FAIL=$((FAIL + 1)); }
eq() { if [[ "$2" == "$3" ]]; then ok "$1"; else bad "$1 (wanted '$3', got '$2')"; fi; }
has() { if grep -q -- "$2" "$1" 2>/dev/null; then ok "$1"; else bad "$1 (missing '$2')"; fi; }

kill_trino() {
  if [[ -n "${TRINO_PID:-}" ]]; then
    kill "$TRINO_PID" 2>/dev/null || true
    wait "$TRINO_PID" 2>/dev/null || true
    TRINO_PID=""
  fi
}
cleanup() { kill_trino; rm -rf "$WORK"; }
trap cleanup EXIT

cat >"$WORK/fake_trino.py" <<'PY'
import json
import os
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

port_file = sys.argv[1]
fail_orders = os.environ.get("FAKE_TRINO_FAIL_ORDERS") == "1"

class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        length = int(self.headers.get("content-length", "0"))
        sql = self.rfile.read(length).decode()
        if "information_schema" in sql:
            rows = [["conf_main", "customers"], ["conf_other", "orders"]]
            if "table_schema = 'conf_main'" in sql:
                rows = [["conf_main", "customers"]]
            body = {
                "columns": [{"name": "table_schema"}, {"name": "table_name"}],
                "data": rows,
            }
        elif '"customers"' in sql:
            body = {
                "columns": [{"name": "id"}, {"name": "name"}, {"name": "updated_at"}],
                "data": [
                    [1, "Ada", "2026-01-02T00:00:00Z"],
                    [2, "Grace", "2026-01-01T00:00:00Z"],
                ],
            }
        elif '"orders"' in sql:
            if fail_orders:
                body = {"error": {"message": "boom on orders"}}
            else:
                body = {
                    "columns": [{"name": "id"}, {"name": "amount"}, {"name": "updated_at"}],
                    "data": [
                        [1, 10, "2026-01-01T00:00:00Z"],
                        [2, 7, "2026-01-02T00:00:00Z"],
                    ],
                }
        else:
            body = {"error": {"message": "unexpected sql"}}
        data = json.dumps(body).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
with open(port_file, "w", encoding="utf-8") as handle:
    handle.write(str(server.server_address[1]))
server.serve_forever()
PY

start_trino() {
  kill_trino
  FAKE_TRINO_FAIL_ORDERS="${2:-0}" python3 "$WORK/fake_trino.py" "$1" &
  TRINO_PID=$!
  local i
  for i in $(seq 1 100); do
    [[ -s "$1" ]] && return 0
    sleep 0.05
  done
  return 1
}

cat >"$WORK/fake_stack_up.sh" <<'SH'
#!/usr/bin/env bash
printf 'stack-up\n' >>"$LOG/stack.log"
mkdir -p "$CONFORMANCE_OUT_DIR/stack"
printf 'TRINO_BASE_URL=http://127.0.0.1:%s\n' "$(cat "$FAKE_PORT_FILE")" >"$CONFORMANCE_OUT_DIR/stack/stack.env"
SH
chmod +x "$WORK/fake_stack_up.sh"

cat >"$WORK/fake_stack_up_sr.sh" <<'SH'
#!/usr/bin/env bash
printf 'stack-up\n' >>"$LOG/stack.log"
mkdir -p "$CONFORMANCE_OUT_DIR/stack"
{
  printf 'CONFORMANCE_STACK=%s\n' "${CONFORMANCE_STACK:-}"
  printf 'CONFORMANCE_ENGINE=starrocks\n'
  printf 'CONFORMANCE_COMPOSE_FILE=%s/stack/docker-compose.yml\n' "$CONFORMANCE_OUT_DIR"
  printf 'STARROCKS_ENGINE_HOST=starrocks\n'
  printf 'STARROCKS_ENGINE_PORT=9030\n'
} >"$CONFORMANCE_OUT_DIR/stack/stack.env"
SH
chmod +x "$WORK/fake_stack_up_sr.sh"

cat >"$WORK/bin/docker" <<'SH'
#!/usr/bin/env bash
# Fake StarRocks mysql access through compose (lib/drive.starrocks_mysql).
if [[ "$1" == "compose" ]]; then
  query=0
  for arg in "$@"; do [[ "$arg" == "--skip-column-names" ]] && query=1; done
  sql="$(cat)"
  if [[ "$sql" == *information_schema.columns* && "$sql" == *orders* ]]; then
    printf 'id\tint\namount\tint\nupdated_at\tvarchar\n'
  elif [[ "$sql" == *information_schema.columns* ]]; then
    printf 'id\tint\nname\tvarchar\nupdated_at\tvarchar\n'
  elif [[ "$sql" == *information_schema.tables* ]]; then
    printf 'conf_main\tcustomers\nconf_other\torders\n'
  elif [[ "$sql" == *customers* ]]; then
    printf '1\tAda\t2026-01-02T00:00:00Z\n2\tGrace\t2026-01-01T00:00:00Z\n'
  elif [[ "$sql" == *orders* ]]; then
    printf '1\t10\t2026-01-01T00:00:00Z\n2\t7\t2026-01-02T00:00:00Z\n'
  else
    exit 1
  fi
  exit 0
fi
exit 0
SH
chmod +x "$WORK/bin/docker"

cat >"$WORK/fake_airflow.sh" <<'SH'
#!/usr/bin/env bash
cmd="${1:-}"
printf '%s\n' "$cmd" >>"$LOG/airflow.log"
case "$cmd" in
  up)
    printf 'select=%s\nseed=%s\n' "${CONFORMANCE_RECORD_SELECT:-}" "${CONFORMANCE_RECORD_SEED_SELECT:-}" >>"$LOG/airflow-env.log"
    exit "${FAKE_AIRFLOW_UP_RC:-0}" ;;
  versions)
    printf '{"airflow":"3.4.1","cosmos":"1.16.1","image_id":"sha256:%064d"}\n' 0
    exit 0 ;;
  seed) exit "${FAKE_AIRFLOW_SEED_RC:-0}" ;;
  trigger) exit "${FAKE_AIRFLOW_TRIGGER_RC:-0}" ;;
  state) printf '%s\n' "${FAKE_AIRFLOW_STATE:-success}"; exit 0 ;;
  nodes)
    if [[ -n "${FAKE_AIRFLOW_NODES_FAIL:-}" ]]; then
      printf 'nodes boom\n' >&2
      exit 9
    fi
    cat "$FAKE_NODES_FILE"
    exit 0
    ;;
  assets)
    if [[ -n "${FAKE_AIRFLOW_ASSETS_FAIL:-}" ]]; then
      printf 'assets boom\n' >&2
      exit 9
    fi
    printf '%s\n' "${FAKE_ASSETS_JSON:-[]}"
    exit 0
    ;;
esac
exit 2
SH
chmod +x "$WORK/fake_airflow.sh"

setup_case() {
  C="$WORK/$1"
  mkdir -p "$C/proj/airflow" "$C/proj/dbt" "$C/proj/golden" "$C/out" "$C/log"
  cat >"$C/proj/airflow/dag.py" <<'PY'
dag_id = "proj_dag"
PY
  cat >"$C/proj/scenario.yaml" <<'YAML'
name: proj
engine: trino
dbt_version: "1.10"
steps:
  - id: run_once
    action: run
expect_assets: false
ignored_columns:
  orders:
    - updated_at
  customers:
    - updated_at
YAML
  printf '{\n  "model.proj.customers": "success",\n  "test.proj.not_null_customers_id": "success"\n}\n' >"$C/nodes.json"
  export CONFORMANCE_PROJECT="proj"
  export CONFORMANCE_PROJECT_DIR="$C/proj"
  export CONFORMANCE_OUT_DIR="$C/out"
  export CONFORMANCE_STACK="egretconf-proj-$$"
  export CONFORMANCE_SCHEMA_PREFIX="conf_proj_$$"
  export CONFORMANCE_GOLDEN_DIR="$C/proj/golden"
  export CONFORMANCE_STACK_UP_CMD="$WORK/fake_stack_up.sh"
  export CONFORMANCE_ENGINE=""
  export CONFORMANCE_AIRFLOW_CMD="$WORK/fake_airflow.sh"
  export LOG="$C/log"
  export FAKE_NODES_FILE="$C/nodes.json"
  export FAKE_PORT_FILE="${MAIN_PORT_FILE:-}"
  unset FAKE_AIRFLOW_UP_RC FAKE_AIRFLOW_TRIGGER_RC FAKE_AIRFLOW_NODES_FAIL FAKE_AIRFLOW_ASSETS_FAIL
  unset FAKE_AIRFLOW_STATE FAKE_ASSETS_JSON CONFORMANCE_DAG_TIMEOUT CONFORMANCE_DAG_POLL
  unset FAKE_AIRFLOW_SEED_RC CONFORMANCE_RECORD_SELECT CONFORMANCE_RECORD_SEED_SELECT
}

write_old_golden() {
  mkdir -p "$C/proj/golden"
  printf 'OLD tables\n' >"$C/proj/golden/tables.json"
  printf 'OLD nodes\n' >"$C/proj/golden/nodes.json"
  printf 'OLD assets\n' >"$C/proj/golden/assets.json"
  printf 'OLD provenance\n' >"$C/proj/golden/provenance.json"
}

assert_old_golden() {
  eq "$1: tables.json untouched" "$(cat "$C/proj/golden/tables.json")" "OLD tables"
  eq "$1: nodes.json untouched" "$(cat "$C/proj/golden/nodes.json")" "OLD nodes"
  eq "$1: assets.json untouched" "$(cat "$C/proj/golden/assets.json")" "OLD assets"
  eq "$1: provenance.json untouched" "$(cat "$C/proj/golden/provenance.json")" "OLD provenance"
}

has_stage_leftovers() {
  find "$C/out" -maxdepth 1 -name 'golden-stage-*' 2>/dev/null | grep -q . ||
    find "$C/proj/golden" -maxdepth 1 -name '.*.tmp.*' 2>/dev/null | grep -q .
}

MAIN_PORT_FILE="$WORK/trino-main.port"
start_trino "$MAIN_PORT_FILE" 0 || { echo "fake trino did not start" >&2; exit 2; }

# 1. happy path records all three files in golden format with ignored columns dropped.
setup_case happy
printf 'keep me\n' >"$C/proj/golden/README.md"
OUT="$(python3 "$GOLDEN" 2>&1)"; RC=$?
eq "happy path: exit 0" "$RC" 0
eq "happy path: stack up ran once" "$(wc -l <"$C/log/stack.log" | tr -d ' ')" 1
eq "happy path: airflow commands" "$(tr '\n' ' ' <"$C/log/airflow.log")" "up versions trigger state nodes assets "
python3 - "$C/proj/golden" <<'PY'
import hashlib
import json
import sys
from pathlib import Path
g = Path(sys.argv[1])
def checksum(rows, ignored):
    lines = []
    for row in rows:
        filtered = {k: v for k, v in row.items() if k not in ignored}
        lines.append(json.dumps(filtered, sort_keys=True, separators=(",", ":")))
    lines.sort()
    h = hashlib.sha256()
    for line in lines:
        h.update(line.encode())
        h.update(b"\n")
    return h.hexdigest()
customers = [
    {"id": 1, "name": "Ada", "updated_at": "2026-01-02T00:00:00Z"},
    {"id": 2, "name": "Grace", "updated_at": "2026-01-01T00:00:00Z"},
]
orders = [
    {"id": 1, "amount": 10, "updated_at": "2026-01-01T00:00:00Z"},
    {"id": 2, "amount": 7, "updated_at": "2026-01-02T00:00:00Z"},
]
expected_tables = {
    "customers": {"rows": 2, "checksum": checksum(customers, {"updated_at"})},
    "orders": {"rows": 2, "checksum": checksum(orders, {"updated_at"})},
}
expected_nodes = {
    "model.proj.customers": "success",
    "test.proj.not_null_customers_id": "success",
}
def load(name):
    return json.loads((g / name).read_text())
tables = load("tables.json")
nodes = load("nodes.json")
assets = load("assets.json")
if tables != expected_tables:
    raise SystemExit(f"tables mismatch: {tables!r}")
if nodes != expected_nodes:
    raise SystemExit(f"nodes mismatch: {nodes!r}")
if assets != []:
    raise SystemExit(f"assets mismatch: {assets!r}")
PY
eq "happy path: golden content matches checksums/nodes/assets" "$?" 0
eq "happy path: README kept" "$(cat "$C/proj/golden/README.md")" "keep me"
if has_stage_leftovers; then bad "happy path: no staging leftovers"; else ok "happy path: no staging leftovers"; fi
python3 - "$C/proj/golden/provenance.json" <<'PY'
import json
import sys
from pathlib import Path
p = json.loads(Path(sys.argv[1]).read_text())
assert p["recorder"] == "airflow", p
assert p["airflow"] == "3.4.1", p
assert p["cosmos"] == "1.16.1", p
assert p["image_id"] == "sha256:" + "0" * 64, p
assert len(p["dag_runs"]) == 1 and p["dag_runs"][0].startswith("proj_dag:conformance_golden_"), p
assert p["recorded_at"].endswith("Z"), p
PY
eq "happy path: provenance.json written" "$?" 0

# 2. a failed DAG run refuses to write golden and leaves existing golden untouched.
setup_case dag-failed
write_old_golden
export FAKE_AIRFLOW_STATE=failed
OUT="$(python3 "$GOLDEN" 2>&1)"; RC=$?
unset FAKE_AIRFLOW_STATE
if (( RC != 0 )); then ok "DAG run failed: non-zero exit ($RC)"; else bad "DAG run failed: non-zero exit"; fi
grep -q 'ended failed' <<<"$OUT"; if [[ $? == 0 ]]; then ok "DAG run failed: names the state"; else bad "DAG run failed: names the state"; fi
assert_old_golden "DAG run failed"
if has_stage_leftovers; then bad "DAG run failed: no staging leftovers"; else ok "DAG run failed: no staging leftovers"; fi

# 3. a DAG run that never reaches a terminal state times out, red, golden untouched.
setup_case dag-timeout
write_old_golden
export FAKE_AIRFLOW_STATE=running CONFORMANCE_DAG_TIMEOUT=1 CONFORMANCE_DAG_POLL=0.1
OUT="$(timeout 15 python3 "$GOLDEN" 2>&1)"; RC=$?
unset FAKE_AIRFLOW_STATE CONFORMANCE_DAG_TIMEOUT CONFORMANCE_DAG_POLL
if (( RC != 0 && RC != 124 )); then ok "DAG run timeout: non-zero exit ($RC)"; else bad "DAG run timeout: non-zero exit ($RC)"; fi
grep -q 'still running' <<<"$OUT"; if [[ $? == 0 ]]; then ok "DAG run timeout: reports it"; else bad "DAG run timeout: reports it"; fi
assert_old_golden "DAG run timeout"

# 4. nodes collection failing after tables were collected never writes half a golden.
setup_case nodes-fail
write_old_golden
export FAKE_AIRFLOW_NODES_FAIL=1
OUT="$(python3 "$GOLDEN" 2>&1)"; RC=$?
unset FAKE_AIRFLOW_NODES_FAIL
if (( RC != 0 )); then ok "nodes collect fails: non-zero exit ($RC)"; else bad "nodes collect fails: non-zero exit"; fi
assert_old_golden "nodes collect fails"
if has_stage_leftovers; then bad "nodes collect fails: no staging leftovers"; else ok "nodes collect fails: no staging leftovers"; fi

# 4b. assets collection returning a non-array is a collect failure, never a written golden.
setup_case assets-not-list
write_old_golden
export FAKE_ASSETS_JSON='{"unexpected":"object"}'
OUT="$(python3 "$GOLDEN" 2>&1)"; RC=$?
unset FAKE_ASSETS_JSON
if (( RC != 0 )); then ok "assets not a list: non-zero exit ($RC)"; else bad "assets not a list: non-zero exit"; fi
grep -q 'assets: expected a JSON array' <<<"$OUT"; if [[ $? == 0 ]]; then ok "assets not a list: reports the shape"; else bad "assets not a list: reports the shape"; fi
assert_old_golden "assets not a list"
if has_stage_leftovers; then bad "assets not a list: no staging leftovers"; else ok "assets not a list: no staging leftovers"; fi

# 5. tables collection failing halfway never writes half a golden.
setup_case tables-partial
write_old_golden
PARTIAL_PORT_FILE="$WORK/trino-partial.port"
start_trino "$PARTIAL_PORT_FILE" 1 || { echo "fake trino (partial) did not start" >&2; exit 2; }
export FAKE_PORT_FILE="$PARTIAL_PORT_FILE"
OUT="$(python3 "$GOLDEN" 2>&1)"; RC=$?
if (( RC != 0 )); then ok "partial tables collect: non-zero exit ($RC)"; else bad "partial tables collect: non-zero exit"; fi
assert_old_golden "partial tables collect"
if has_stage_leftovers; then bad "partial tables collect: no staging leftovers"; else ok "partial tables collect: no staging leftovers"; fi

# 6. a StarRocks recording collects tables through the stack's mysql port (no Trino URL) and
# applies the scenario's ignored columns to the typed rows.
setup_case starrocks
cat >"$C/proj/scenario.yaml" <<'YAML'
name: proj
engine: starrocks
dbt_version: "1.10"
steps:
  - id: run_once
    action: run
expect_assets: false
ignored_columns:
  orders:
    - updated_at
  customers:
    - updated_at
YAML
export CONFORMANCE_STACK_UP_CMD="$WORK/fake_stack_up_sr.sh"
OUT="$(PATH="$WORK/bin:$PATH" python3 "$GOLDEN" 2>&1)"; RC=$?
(( RC == 0 )) || printf 'starrocks output:\n%s\n' "$OUT" >&2
eq "starrocks: exit 0" "$RC" 0
python3 - "$C/proj/golden/tables.json" <<'PY'
import hashlib
import json
import sys
from pathlib import Path

def checksum(rows, ignored):
    lines = [json.dumps({k: v for k, v in row.items() if k not in ignored},
                        sort_keys=True, separators=(",", ":")) for row in rows]
    lines.sort()
    return hashlib.sha256("".join(l + "\n" for l in lines).encode()).hexdigest()

expected = {
    "customers": {"rows": 2, "checksum": checksum([
        {"id": 1, "name": "Ada", "updated_at": "2026-01-02T00:00:00Z"},
        {"id": 2, "name": "Grace", "updated_at": "2026-01-01T00:00:00Z"},
    ], {"updated_at"})},
    "orders": {"rows": 2, "checksum": checksum([
        {"id": 1, "amount": 10, "updated_at": "2026-01-01T00:00:00Z"},
        {"id": 2, "amount": 7, "updated_at": "2026-01-02T00:00:00Z"},
    ], {"updated_at"})},
}
got = json.loads(Path(sys.argv[1]).read_text())
if got != expected:
    raise SystemExit(f"starrocks tables mismatch: {got!r}")
PY
eq "starrocks: typed table checksums match" "$?" 0

# 7. scenario selects are exported to the recorder and a seed select runs the seed step.
setup_case selects
SELECTS_PORT_FILE="$WORK/trino-selects.port"
start_trino "$SELECTS_PORT_FILE" 0 || { echo "fake trino (selects) did not start" >&2; exit 2; }
export FAKE_PORT_FILE="$SELECTS_PORT_FILE"
cat >"$C/proj/scenario.yaml" <<'YAML'
name: proj
engine: trino
dbt_version: "1.10"
steps:
  - id: seed_step
    action: seed
    select: seed_market_holidays
  - id: run_step
    action: run
    select: dim_date
expect_assets: false
ignored_columns: {}
YAML
OUT="$(python3 "$GOLDEN" 2>&1)"; RC=$?
(( RC == 0 )) || printf 'selects output:\n%s\n' "$OUT" >&2
eq "selects: exit 0" "$RC" 0
grep -qx 'seed' "$C/log/airflow.log"; if [[ $? == 0 ]]; then ok "selects: seed step ran"; else bad "selects: seed step ran"; fi
has "$C/log/airflow-env.log" 'select=\["dim_date"\]'
has "$C/log/airflow-env.log" 'seed=seed_market_holidays'

if ! timeout 60 python3 "$HERE/test_golden_flow.py" "$SRC"; then
  bad "golden flow unit tests"
else
  ok "golden flow unit tests"
fi
if ! timeout 60 python3 "$HERE/test_airflow_driver.py" "$SRC"; then
  bad "airflow driver unit tests"
else
  ok "airflow driver unit tests"
fi

printf '\ngolden tests: %d passed, %d failed\n' "$PASS" "$FAIL"
(( FAIL == 0 ))
