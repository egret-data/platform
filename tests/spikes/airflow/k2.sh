#!/usr/bin/env bash
# K-2: REST tokens signed by Egret with Egret's own auth manager (decisions 1 to 7).
#
# Refusals first, then positive checks, task-pod boundary, route classification, rotation and
# speed. Brings up the `core` profile itself and tears it down on exit (K2_KEEP_STACK=1 leaves
# it up for debugging). Keys are generated at run time; Egret's private keys stay on the host.
set -euo pipefail

DIR="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=lib/machine.sh
. "$DIR/lib/machine.sh"
A0_CTX="kind-$A0_CLUSTER"
A0_KUBECONFIG="${A0_KUBECONFIG:-$A0_STATE_DIR/kubeconfig}"
A0_OUT="${A0_OUT:-/tmp/egret-a0-results}"
TOKENS="$DIR/lib/egret_tokens.py"
IMAGE=egret-spike-airflow:3.4.1-cosmos1.16.1
API_PORT="${K2_API_PORT:-18090}"
API="http://127.0.0.1:$API_PORT"
AUD=egret-airflow-a
ISS=https://egret.example/a
WORKSPACE=6f1d3c9a-2b4e-4d8a-9c1f-7a2b3c4d5e6f
OTHER_WORKSPACE=11111111-2222-4333-8444-555555555555
TASK_AUD=urn:airflow.apache.org:task
ROTATION_WAIT="${K2_ROTATION_WAIT:-20}"
FAILS=0

k() { kubectl --kubeconfig "$A0_KUBECONFIG" --context "$A0_CTX" "$@"; }
say() { printf '\n== %s (%s)\n' "$*" "$(date +%T)"; }
pass() { printf 'PASS  %s\n' "$*"; }
fail() { printf 'FAIL  %s\n' "$*"; FAILS=$((FAILS + 1)); }

PF_PID=""
stop_pf() { [ -n "$PF_PID" ] && kill "$PF_PID" 2>/dev/null || true; PF_PID=""; }
cleanup() {
  stop_pf
  if [ "${K2_KEEP_STACK:-}" = "1" ]; then
    echo "K2_KEEP_STACK=1: leaving the stack up"
  else
    "$DIR/stack" down || true
  fi
}
trap cleanup EXIT

# ------------------------------------------------------------------------------ keys
mkdir -p "$A0_STATE_DIR/k2" "$A0_STATE_DIR/jwks-keys" "$A0_OUT"
chmod 700 "$A0_STATE_DIR/k2"
for kid in egret-1 egret-2; do
  python3 "$TOKENS" ec-key --out "$A0_STATE_DIR/k2/$kid.pem"
  openssl pkey -in "$A0_STATE_DIR/k2/$kid.pem" -pubout -out "$A0_STATE_DIR/k2/$kid.pub.pem"
done
# A second instance key, standing for another instance B (never put in any JWKS).
python3 "$TOKENS" ec-key --out "$A0_STATE_DIR/k2/instance-b.pem"
# Only egret-1 starts in the Egret JWKS; egret-2 is added in the rotation step.
command cp -f "$A0_STATE_DIR/k2/egret-1.pub.pem" "$A0_STATE_DIR/jwks-keys/egret-1.pem"
command rm -f "$A0_STATE_DIR/jwks-keys/egret-2.pem"

say "build the spike image and bring up the core stack"
docker build -q -t "$IMAGE" "$DIR/image" >/dev/null
"$DIR/stack" up core

say "port-forward the API server"
k -n af-a port-forward svc/airflow-api-server "$API_PORT:8080" >"$A0_OUT/k2-portforward.log" 2>&1 &
PF_PID=$!
health=000
for _ in $(seq 60); do
  health=$(curl -s -o /dev/null -w '%{http_code}' "$API/api/v2/monitor/health" || true)
  [ "$health" = 200 ] && break
  sleep 1
done
if [ "$health" != 200 ]; then
  echo "API server did not answer health (got $health); see $A0_OUT/k2-portforward.log" >&2
  exit 1
fi

mint() { # mint [--op read] [extra args] with egret-1
  python3 "$TOKENS" sign --key "$A0_STATE_DIR/k2/egret-1.pem" --kid egret-1 \
    --aud "$AUD" --iss "$ISS" --workspace "$WORKSPACE" --sub u-1 --email ada@example.com "$@"
}
mint2() { # mint2: fresh token with egret-2
  python3 "$TOKENS" sign --key "$A0_STATE_DIR/k2/egret-2.pem" --kid egret-2 \
    --aud "$AUD" --iss "$ISS" --workspace "$WORKSPACE" --sub u-1 --email ada@example.com "$@"
}
mint_read() { mint --op read --exp-in 110; }
mint_operate() { mint --op operate --exp-in 110; }
mint_instance() { # mint_instance <key path> [extra args] with kid instance-1, REST audience
  local key="$1"; shift
  python3 "$TOKENS" sign --key "$key" --kid instance-1 \
    --aud "$AUD" --iss "$ISS" --workspace "$WORKSPACE" --sub u-1 --email ada@example.com "$@"
}

code_of() { # code_of METHOD PATH [TOKEN] [BODY]
  local method="$1" path="$2" token="${3:-}" body="${4:-}"
  local args=(-s -o /dev/null -w '%{http_code}' -X "$method" "$API$path")
  [ -n "$token" ] && args+=(-H "Authorization: Bearer $token")
  [ -n "$body" ] && args+=(-H "Content-Type: application/json" -d "$body")
  curl "${args[@]}" || true
}

code_cookie() { # code_cookie METHOD PATH TOKEN
  local method="$1" path="$2" token="$3"
  curl -s -o /dev/null -w '%{http_code}' -X "$method" "$API$path" \
    -H "Cookie: _token=$token" || true
}

body_of() { # body_of METHOD PATH TOKEN [BODY]
  local method="$1" path="$2" token="$3" body="${4:-}"
  local args=(-s -X "$method" "$API$path" -H "Authorization: Bearer $token")
  [ -n "$body" ] && args+=(-H "Content-Type: application/json" -d "$body")
  curl "${args[@]}" || true
}

expect_code() { # expect_code NAME WANT GOT
  if [ "$3" = "$2" ]; then pass "$1 ($3)"; else fail "$1 (wanted $2, got $3)"; fi
}

expect_one_of() { # expect_one_of NAME "200 404" GOT
  local name="$1" wants="$2" got="$3"
  case " $wants " in
    *" $got "*) pass "$name ($got)" ;;
    *) fail "$name (wanted one of [$wants], got $got)" ;;
  esac
}

# ------------------------------------------------------------------------------ refusals first
say "refusals: tokens on REST and the Execution API"
READ="$(mint --op read)"
OPERATE="$(mint --op operate --exp-in 110)"
EXPIRED="$(mint --op read --iat-offset -120 --exp-in 60)"
WRONG_AUD="$(mint --op read --aud egret-airflow-b)"
OTHER_INSTANCE="$(mint --op read --aud egret-airflow-b --iss https://egret.example/b)"
WRONG_ISS="$(mint --op read --iss https://egret.example/b)"
WRONG_WS="$(mint --op read --workspace "$OTHER_WORKSPACE")"
SLUG_WS="$(mint --op read --workspace shop)"
NO_KID="$(mint --op read --no-kid)"
UNKNOWN_KID="$(mint --op read --kid egret-9)"
ALG_NONE="$(mint --op read --alg none)"
HS256="$(mint --op read --alg HS256 --key "$A0_STATE_DIR/k2/egret-1.pub.pem" --kid egret-1)"
TASK_AUD="$(mint --op read --aud "$TASK_AUD")"
INSTANCE_REST="$(mint_instance "$A0_STATE_DIR/keys/instance-1.pem" --op operate --exp-in 60)"
INSTANCE_B_REST="$(mint_instance "$A0_STATE_DIR/k2/instance-b.pem" --op operate --exp-in 60)"
LONG_LIFETIME="$(mint --op read --exp-in 121)"
OLD_IAT="$(mint --op read --iat-offset -600 --exp-in 660)"
FUTURE_IAT="$(mint --op read --iat-offset 15 --exp-in 60)"
EGRET_TASK="$(python3 "$TOKENS" sign --key "$A0_STATE_DIR/k2/egret-1.pem" --kid egret-1 \
  --aud "$TASK_AUD" --iss "$ISS" --workspace "$WORKSPACE" --sub "$(python3 -c 'import uuid;print(uuid.uuid4())')" \
  --email ada@example.com --op read --exp-in 60 --claims '{"scope":"execution"}')"
INSTANCE_B_TASK="$(python3 "$TOKENS" sign --key "$A0_STATE_DIR/k2/instance-b.pem" --kid instance-1 \
  --aud "$TASK_AUD" --iss "$ISS" --workspace "$WORKSPACE" --sub "$(python3 -c 'import uuid;print(uuid.uuid4())')" \
  --email ada@example.com --op read --exp-in 60 --claims '{"scope":"execution"}')"
MISSING_SUB="$(mint --op read --claims '{"sub": null}')"
MISSING_EMAIL="$(mint --op read --claims '{"email": null}')"
MISSING_OP="$(mint --op read --claims '{"op": null}')"
MISSING_WORKSPACE="$(mint --op read --claims '{"workspace": null}')"
MISSING_JTI="$(mint --op read --claims '{"jti": null}')"
MISSING_IAT="$(mint --op read --claims '{"iat": null}')"
MISSING_NBF="$(mint --op read --claims '{"nbf": null}')"
MISSING_EXP="$(mint --op read --claims '{"exp": null}')"
MISSING_ISS="$(mint --op read --claims '{"iss": null}')"
MISSING_AUD="$(mint --op read --claims '{"aud": null}')"

expect_code no_token 401 "$(code_of GET /api/v2/dags)"
expect_code expired 401 "$(code_of GET /api/v2/dags "$EXPIRED")"
for pair in "wrong_audience:$WRONG_AUD" "other_instance_token:$OTHER_INSTANCE" \
  "wrong_issuer:$WRONG_ISS" "wrong_workspace:$WRONG_WS" "slug_workspace:$SLUG_WS" \
  "no_kid:$NO_KID" "unknown_kid:$UNKNOWN_KID" "alg_none:$ALG_NONE" \
  "hs256_with_public_key:$HS256" "task_audience_on_rest:$TASK_AUD" \
  "instance_key_on_rest:$INSTANCE_REST" "other_instance_key_on_rest:$INSTANCE_B_REST" \
  "long_lifetime:$LONG_LIFETIME" "old_iat:$OLD_IAT" "future_iat:$FUTURE_IAT" \
  "missing_sub:$MISSING_SUB" "missing_email:$MISSING_EMAIL" "missing_op:$MISSING_OP" \
  "missing_workspace:$MISSING_WORKSPACE" "missing_jti:$MISSING_JTI" "missing_iat:$MISSING_IAT" \
  "missing_nbf:$MISSING_NBF" "missing_exp:$MISSING_EXP" "missing_iss:$MISSING_ISS" \
  "missing_aud:$MISSING_AUD"; do
  name="${pair%%:*}"; token="${pair#*:}"
  expect_code "$name" 403 "$(code_of GET /api/v2/dags "$token")"
done
expect_code instance_operate_trigger_on_rest 403 \
  "$(code_of POST /api/v2/dags/a0_smoke/dagRuns "$INSTANCE_REST" '{}')"
expect_code egret_key_task_audience_on_exec_connections 403 \
  "$(code_of GET /execution/connections "$EGRET_TASK")"
expect_code egret_key_task_audience_on_exec_variables 403 \
  "$(code_of GET /execution/variables "$EGRET_TASK")"
expect_code other_instance_key_on_exec_connections 403 \
  "$(code_of GET /execution/connections "$INSTANCE_B_TASK")"
expect_code rest_token_on_execution_api 403 "$(code_of GET /execution/dags/a0_smoke "$READ")"
expect_code workload_scope_on_rest 403 "$(code_of GET /api/v2/dags "$EGRET_TASK")"
expect_code read_token_triggers 403 \
  "$(code_of POST /api/v2/dags/a0_smoke/dagRuns "$READ" '{}')"

# Decision 7: cookies are not a way to sign in.
expect_code cookie_only_on_api 401 "$(code_cookie GET /api/v2/dags "$READ")"
expect_code cookie_only_on_ui 401 "$(code_cookie GET /ui/auth/me "$READ")"

# Decision 3: the manager never issues tokens.
READ="$(mint_read)"; OPERATE="$(mint_operate)"
for op_pair in "read:$READ" "operate:$OPERATE"; do
  op="${op_pair%%:*}"; token="${op_pair#*:}"
  expect_code "ui_auth_token_${op}_api" 403 \
    "$(code_of POST /ui/auth/token "$token" '{"token_type":"api"}')"
  expect_code "ui_auth_token_${op}_cli" 403 \
    "$(code_of POST /ui/auth/token "$token" '{"token_type":"cli"}')"
  expect_code "auth_token_${op}" 403 "$(code_of POST /auth/token "$token" '{}')"
  expect_code "auth_token_cli_${op}" 403 "$(code_of POST /auth/token/cli "$token" '{}')"
done
expect_code ui_auth_token_no_token 401 "$(code_of POST /ui/auth/token '' '{"token_type":"api"}')"
expect_code auth_token_no_token 401 "$(code_of POST /auth/token '' '{}')"

say "refusals: the operate allowlist and the read restrictions"
OPERATE="$(mint_operate)"; READ="$(mint_read)"
expect_code operate_patch_default_pool 403 \
  "$(code_of PATCH /api/v2/pools/default_pool "$OPERATE" '{"slots":0}')"
expect_code operate_delete_dag 403 "$(code_of DELETE /api/v2/dags/a0_smoke "$OPERATE")"
expect_code operate_delete_dag_run 403 \
  "$(code_of DELETE /api/v2/dags/a0_smoke/dagRuns/x "$OPERATE")"
expect_code operate_delete_task_instance 403 \
  "$(code_of DELETE /api/v2/dags/a0_smoke/dagRuns/x/taskInstances/first "$OPERATE")"
expect_code operate_xcom_write 403 \
  "$(code_of POST /api/v2/dags/a0_smoke/dagRuns/x/taskInstances/first/xcomEntries "$OPERATE" \
    '{"key":"k","value":"v"}')"
expect_code operate_asset_event_write 403 \
  "$(code_of POST /api/v2/assets/events "$OPERATE" '{"asset_id":1}')"
expect_code operate_asset_materialize 403 \
  "$(code_of POST /api/v2/assets/1/materialize "$OPERATE" '{}')"
expect_code operate_variable_write 403 \
  "$(code_of POST /api/v2/variables "$OPERATE" '{"key":"k2_var","value":"v"}')"
expect_code operate_connections 403 "$(code_of GET /api/v2/connections "$OPERATE")"
expect_code operate_variables 403 "$(code_of GET /api/v2/variables "$OPERATE")"
expect_code read_connections 403 "$(code_of GET /api/v2/connections "$READ")"
expect_code read_variables 403 "$(code_of GET /api/v2/variables "$READ")"
expect_code read_xcom_without_claim 403 \
  "$(code_of GET /api/v2/dags/a0_smoke/dagRuns/x/taskInstances/first/xcomEntries "$READ")"
expect_code operate_xcom_without_claim 403 \
  "$(code_of GET /api/v2/dags/a0_smoke/dagRuns/x/taskInstances/first/xcomEntries "$OPERATE")"
expect_code read_task_instance_without_claim 403 \
  "$(code_of GET /api/v2/dags/a0_smoke/dagRuns/x/taskInstances/first "$READ")"
expect_code read_dag_source_without_claim 403 \
  "$(code_of GET /api/v2/dagSources/a0_smoke "$READ")"

READ_XCOM="$(mint --op read --exp-in 110 --claims '{"read_extra":["xcom"]}')"
READ_RENDERED="$(mint --op read --exp-in 110 --claims '{"read_extra":["rendered"]}')"
READ_SOURCE="$(mint --op read --exp-in 110 --claims '{"read_extra":["source"]}')"
expect_one_of read_xcom_with_claim "200 404" \
  "$(code_of GET /api/v2/dags/a0_smoke/dagRuns/x/taskInstances/first/xcomEntries "$READ_XCOM")"
expect_one_of read_task_instance_with_claim "200 404" \
  "$(code_of GET /api/v2/dags/a0_smoke/dagRuns/x/taskInstances/first "$READ_RENDERED")"
expect_one_of read_dag_source_with_claim "200 404" \
  "$(code_of GET /api/v2/dagSources/a0_smoke "$READ_SOURCE")"

# ------------------------------------------------------------------------------ positive checks
say "positive checks: trigger, pause, clear, backfill, logs"
READ="$(mint_read)"; OPERATE="$(mint_operate)"
expect_code read_token_lists 200 "$(code_of GET /api/v2/dags "$READ")"
k -n af-a exec deploy/airflow-scheduler -c scheduler -- airflow dags unpause a0_smoke >/dev/null 2>&1 || true
expect_code operate_pause_dag 200 \
  "$(code_of PATCH /api/v2/dags/a0_smoke "$OPERATE" '{"is_paused": true}')"
expect_code operate_unpause_dag 200 \
  "$(code_of PATCH /api/v2/dags/a0_smoke "$OPERATE" '{"is_paused": false}')"
api_run_id="k2_api_$(date +%s)"
trigger_code="$(code_of POST /api/v2/dags/a0_smoke/dagRuns "$OPERATE" "{\"dag_run_id\":\"$api_run_id\"}")"
expect_code operate_token_triggers 200 "$trigger_code"
triggering_user="$(python3 - "$API" "$OPERATE" "$api_run_id" <<'PY'
import json, sys, urllib.request
api, token, run_id = sys.argv[1], sys.argv[2], sys.argv[3]
req = urllib.request.Request(api + "/api/v2/dags/a0_smoke/dagRuns/" + run_id)
req.add_header("Authorization", "Bearer " + token)
try:
    data = json.load(urllib.request.urlopen(req, timeout=30))
except Exception as exc:
    print(f"error: {exc}")
    raise SystemExit(0)
print(data.get("triggering_user_name") or "")
PY
)"
if [ "$triggering_user" = "ada@example.com" ]; then
  pass "triggering_user_name records Egret's user ($triggering_user)"
else
  fail "triggering_user_name records Egret's user (got '${triggering_user}')"
fi
expect_code operate_clear_run 200 \
  "$(code_of POST "/api/v2/dags/a0_smoke/dagRuns/$api_run_id/clear" "$OPERATE" '{}')"
expect_code operate_backfill_pause_missing 404 \
  "$(code_of PUT /api/v2/backfills/999999/pause "$OPERATE")"
expect_code operate_backfill_unpause_missing 404 \
  "$(code_of PUT /api/v2/backfills/999999/unpause "$OPERATE")"
expect_code operate_backfill_cancel_missing 404 \
  "$(code_of PUT /api/v2/backfills/999999/cancel "$OPERATE")"
expect_one_of operate_backfill_dry_run "200 400" \
  "$(code_of POST /api/v2/backfills/dry_run "$OPERATE" \
    '{"dag_id":"a0_smoke","from_date":"2026-01-01T00:00:00Z","to_date":"2026-01-01T00:05:00Z"}')"
# Wait for the task instance to exist, then mark it (dry run).
task_ready=0
READ_RENDERED="$(mint --op read --exp-in 110 --claims '{"read_extra":["rendered"]}')"
for _ in $(seq 30); do
  code="$(code_of GET "/api/v2/dags/a0_smoke/dagRuns/$api_run_id/taskInstances/hello" "$READ_RENDERED")"
  [ "$code" = 200 ] && { task_ready=1; break; }
  sleep 2
done
OPERATE="$(mint_operate)"
if [ "$task_ready" = 1 ]; then pass "read_task_instance_with_claim (200)"; else
  fail "read_task_instance_with_claim (task instance did not appear)"
fi
expect_one_of operate_mark_task_dry_run "200 404" \
  "$(code_of PATCH "/api/v2/dags/a0_smoke/dagRuns/$api_run_id/taskInstances/hello/dry_run" \
    "$OPERATE" '{"new_state":"success"}')"

say "tasks still run with the instance key only where Airflow signs"
k -n af-a exec deploy/airflow-scheduler -c scheduler -- airflow dags unpause k2_two_tasks >/dev/null
run_id="k2_instance_$(date +%s)"
k -n af-a exec deploy/airflow-scheduler -c scheduler -- \
  airflow dags trigger -r "$run_id" k2_two_tasks >/dev/null
state=""
for _ in $(seq 120); do
  state=$(k -n af-a exec deploy/airflow-scheduler -c scheduler -- \
    airflow dags state k2_two_tasks "$run_id" 2>/dev/null | tail -1 | tr -d '[:space:]' | tr 'A-Z' 'a-z')
  case "$state" in success|failed) break ;; esac
  sleep 3
done
if [ "$state" = success ]; then pass "tasks_still_run (two-task DAG $run_id)"; else
  fail "tasks_still_run (state: ${state:-none})"
fi

if [ "$state" = success ]; then
  READ_XCOM="$(mint --op read --exp-in 110 --claims '{"read_extra":["xcom"]}')"
  body_of GET "/api/v2/dags/k2_two_tasks/dagRuns/$run_id/taskInstances/probe/xcomEntries" \
    "$READ_XCOM" >"$A0_OUT/k2-task-pod.json"
  if python3 - "$A0_OUT/k2-task-pod.json" <<'PY'
import json, sys
data = json.load(open(sys.argv[1], encoding="utf-8"))
entries = data.get("xcom_entries") or data.get("items") or []
value = None
for entry in entries:
    candidate = entry.get("value")
    if isinstance(candidate, dict) and "workload_token_rest_code" in candidate:
        value = candidate
        break
if value is None:
    print("FAIL  task_pod_probe (no probe XCom value in the response)")
    raise SystemExit(1)
print("      task pod probe: " + json.dumps(value, sort_keys=True))
expected = {
    "keys_dir": False,
    "egret_jwks": False,
    "instance_jwks": False,
    "workload_token_present": True,
    "workload_token_rest_code": 403,
}
if value != {**value, **expected}:
    print("FAIL  task_pod_probe (unexpected values)")
    raise SystemExit(1)
print("PASS  task_pod_probe (no key/JWKS, workload token on REST 403)")
PY
  then :; else FAILS=$((FAILS + 1)); fi
fi

for check in "scheduler_has_private_key:airflow-scheduler:0" \
  "dag_processor_has_no_private_key:airflow-dag-processor:1" \
  "triggerer_has_no_private_key:airflow-triggerer:1"; do
  IFS=: read -r name deploy want <<<"$check"
  if k -n af-a exec "deploy/$deploy" -- test -e /etc/airflow/keys/instance-1.pem >/dev/null 2>&1; then
    got=0
  else
    got=1
  fi
  if [ "$got" = "$want" ]; then pass "$name (key present=$([ "$got" = 0 ] && echo yes || echo no))"
  else fail "$name (key present=$([ "$got" = 0 ] && echo yes || echo no))"; fi
done

# ------------------------------------------------------------------------------ every route classified
say "every route is classified: /api/v2, /ui, /auth, plugins, static, Execution API"
k -n af-a exec deploy/airflow-api-server -c api-server -- sh -c \
  'python3 -c "import pathlib, airflow.api_fastapi.core_api.app as a; print((pathlib.Path(a.__file__).with_name(\"openapi\")/\"_private_ui.yaml\").read_text())"' \
  >"$A0_OUT/k2-private-ui.yaml"
OPERATE="$(mint_operate)"
if ! python3 - "$API" "$OPERATE" "$A0_OUT/k2-private-ui.yaml" "$A0_OUT/k2-openapi-exceptions.txt" <<'PY'
import json, re, sys, urllib.error, urllib.request
api, token, ui_yaml_path, out_path = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4]

def fetch(path, method="GET", auth=True):
    req = urllib.request.Request(api + path, method=method)
    if auth:
        req.add_header("Authorization", "Bearer " + token)
    try:
        with urllib.request.urlopen(req, timeout=20) as resp:
            return resp.status, resp.read()
    except urllib.error.HTTPError as exc:
        return exc.code, exc.read()

def concrete(path):
    return re.sub(r"\{[^}]*\}", "x", path)

requests = [("GET", "/api/v2/monitor/health"), ("GET", "/api/v2/version")]
status, body = fetch("/openapi.json")
if status != 200:
    print(f"FAIL  every_route_is_classified (openapi.json returned {status} with a token)")
    raise SystemExit(1)
spec = json.loads(body)
for path, item in sorted(spec.get("paths", {}).items()):
    if not path.startswith("/api/v2") or not isinstance(item, dict):
        continue
    for method in ("get", "post", "put", "delete", "patch"):
        if method in item:
            requests.append((method.upper(), path))
ui_yaml = open(ui_yaml_path, encoding="utf-8").read()
for path in sorted(set(re.findall(r"^  (/ui/\S*):", ui_yaml, re.M))):
    requests.append(("GET", path))
requests += [
    ("POST", "/ui/auth/token"),
    ("GET", "/"), ("GET", "/docs"), ("GET", "/redoc"), ("GET", "/openapi.json"),
    ("GET", "/static/i18n/languages.json"), ("GET", "/pluginsv2/"),
    ("GET", "/auth/login"), ("GET", "/auth/logout"),
    ("POST", "/auth/token"), ("POST", "/auth/token/cli"),
    ("GET", "/execution/dags/x"), ("GET", "/execution/connections"),
]
public = {("GET", "/api/v2/monitor/health"), ("GET", "/api/v2/version")}
exceptions, bad, checked = [], [], 0
for method, path in requests:
    code, _ = fetch(concrete(path), method=method, auth=False)
    checked += 1
    if (method, path) in public:
        if code != 200:
            bad.append(f"{method} {path} -> {code} (want 200)")
        continue
    if code != 401:
        exceptions.append(f"{method} {path} -> {code}")
        bad.append(f"{method} {path} -> {code}")
# The Execution API health endpoints answer without a token by upstream design: record them.
for path in ("/execution/health", "/execution/health/ping"):
    code, _ = fetch(path, method="GET", auth=False)
    if code != 200:
        bad.append(f"GET {path} -> {code} (want 200)")
    exceptions.append(f"GET {path} -> {code} (Execution API health, upstream public)")
with open(out_path, "w", encoding="utf-8") as handle:
    handle.write("\n".join(exceptions) + ("\n" if exceptions else ""))
print(f"      checked {checked} request(s); exceptions: {len(exceptions)}")
if bad:
    print("FAIL  every_route_is_classified (" + "; ".join(bad[:12]) + ")")
    raise SystemExit(1)
print("PASS  every_route_is_classified")
PY
then
  FAILS=$((FAILS + 1))
fi

# ------------------------------------------------------------------------------ rotation
say "rotation: Egret JWKS with and without a restart, then a rolling restart of two API servers"
patch_egret_jwks() { # patch_egret_jwks <kid>...: only the listed Egret kids in airflow-egret-jwks
  local args=(--out "$A0_STATE_DIR/keys/egret-jwks.json")
  local kid
  for kid in "$@"; do
    args+=(--key "$kid=$A0_STATE_DIR/k2/$kid.pub.pem")
  done
  python3 "$TOKENS" jwks "${args[@]}"
  k -n af-a create configmap airflow-egret-jwks --from-file=jwks.json="$A0_STATE_DIR/keys/egret-jwks.json" \
    --dry-run=client -o yaml | k apply -f - >/dev/null
}
restart_api_server() {
  k -n af-a rollout restart deploy/airflow-api-server >/dev/null
  k -n af-a rollout status deploy/airflow-api-server --timeout=300s >/dev/null
}
poll_key_code() { # poll_key_code <key> <kid> <want> <seconds>: fresh token each try; prints seconds or timeout
  local key="$1" kid="$2" want="$3" limit="$4" i token
  for i in $(seq 1 "$limit"); do
    token="$(python3 "$TOKENS" sign --key "$key" --kid "$kid" --aud "$AUD" --iss "$ISS" \
      --workspace "$WORKSPACE" --sub u-1 --email ada@example.com --op read)"
    if [ "$(code_of GET /api/v2/dags "$token")" = "$want" ]; then echo "$i"; return 0; fi
    sleep 1
  done
  echo timeout
}

# Add egret-2: without a restart first, then with one.
patch_egret_jwks egret-1 egret-2
accept_secs="$(poll_key_code "$A0_STATE_DIR/k2/egret-2.pem" egret-2 200 "$ROTATION_WAIT")"
if [ "$accept_secs" = timeout ]; then
  accept_mode="without_restart=refused_for_${ROTATION_WAIT}s"
  restart_api_server
  accept_secs="$(poll_key_code "$A0_STATE_DIR/k2/egret-2.pem" egret-2 200 90)"
  accept_mode="$accept_mode; after_restart=${accept_secs}s"
else
  accept_mode="without_restart=${accept_secs}s"
fi
if [ "$accept_secs" = timeout ]; then
  fail "rotation_add_egret2 (egret-2 still refused after a restart)"
  accept_record="refused after restart"
else
  pass "rotation_add_egret2 ($accept_mode)"
  accept_record="$accept_mode"
fi

# Remove egret-1: without a restart first, then with one.
patch_egret_jwks egret-2
refuse_secs="$(poll_key_code "$A0_STATE_DIR/k2/egret-1.pem" egret-1 403 "$ROTATION_WAIT")"
if [ "$refuse_secs" = timeout ]; then
  refuse_mode="without_restart=accepted_for_${ROTATION_WAIT}s"
  restart_api_server
  refuse_secs="$(poll_key_code "$A0_STATE_DIR/k2/egret-1.pem" egret-1 403 90)"
  refuse_mode="$refuse_mode; after_restart=${refuse_secs}s"
else
  refuse_mode="without_restart=${refuse_secs}s"
fi
if [ "$refuse_secs" = timeout ]; then
  fail "rotation_remove_egret1 (egret-1 still accepted after a restart)"
  refuse_record="accepted after restart"
else
  pass "rotation_remove_egret1 ($refuse_mode)"
  refuse_record="$refuse_mode"
fi
EGRET2_AFTER="$(mint2 --op read --exp-in 60)"
expect_code rotation_egret2_still_accepted 200 "$(code_of GET /api/v2/dags "$EGRET2_AFTER")"

# Rolling restart with two API servers: measure whether requests fail in between.
k -n af-a scale deploy/airflow-api-server --replicas=2 >/dev/null
k -n af-a rollout status deploy/airflow-api-server --timeout=300s >/dev/null
ROLL_TOKEN="$(mint2 --op read --exp-in 110)"
ROLL_SCRIPT='import json, sys, time, urllib.error, urllib.request
token, duration = sys.argv[1], float(sys.argv[2])
url = "http://airflow-api-server.af-a.svc:8080/api/v2/dags"
end = time.monotonic() + duration
total = failures = 0
codes = {}
while time.monotonic() < end:
    req = urllib.request.Request(url)
    req.add_header("Authorization", "Bearer " + token)
    try:
        with urllib.request.urlopen(req, timeout=3) as resp:
            code = resp.status
    except urllib.error.HTTPError as exc:
        code = exc.code
    except Exception as exc:
        code = type(exc).__name__
    total += 1
    if code != 200:
        failures += 1
    codes[str(code)] = codes.get(str(code), 0) + 1
    time.sleep(0.2)
print(json.dumps({"requests": total, "failures": failures, "codes": codes}, sort_keys=True))'
k -n af-a exec deploy/airflow-scheduler -c scheduler -- python3 -c "$ROLL_SCRIPT" "$ROLL_TOKEN" 45 \
  >"$A0_OUT/k2-rolling.log" 2>"$A0_OUT/k2-rolling.err" &
ROLL_PID=$!
sleep 2
k -n af-a rollout restart deploy/airflow-api-server >/dev/null
k -n af-a rollout status deploy/airflow-api-server --timeout=300s >/dev/null
wait "$ROLL_PID" || true
rolling_summary="$(tail -1 "$A0_OUT/k2-rolling.log" 2>/dev/null || true)"
if python3 -c 'import json,sys; d=json.loads(sys.argv[1]); raise SystemExit(0 if d["requests"]>0 else 1)' \
    "$rolling_summary" 2>/dev/null; then
  pass "rolling_restart_measured ($rolling_summary)"
  rolling_record="$rolling_summary"
else
  fail "rolling_restart_measured (no summary in $A0_OUT/k2-rolling.log)"
  rolling_record="unmeasured"
fi
{
  printf 'egret2_added=%s\n' "$accept_record"
  printf 'egret1_removed=%s\n' "$refuse_record"
  printf 'rolling_restart=%s\n' "$rolling_record"
  printf 'local_jwks_read_once=yes (Airflow JWKS._should_fetch_jwks caches a local file)\n'
} >"$A0_OUT/k2-rotation.txt"

# ------------------------------------------------------------------------------ speed
say "speed: 200 sequential GET /api/v2/dags, fresh vs reused token"
if python3 - "$API" "$A0_STATE_DIR/k2/egret-1.pem" "$AUD" "$ISS" "$WORKSPACE" \
    "$A0_OUT/k2-speed.json" <<'PY'
import json, sys, time, urllib.request, uuid
import jwt
from cryptography.hazmat.primitives import serialization

api, key_path, aud, iss, workspace, out_path = sys.argv[1:7]
key = serialization.load_pem_private_key(open(key_path, "rb").read(), password=None)

def mint() -> str:
    now = int(time.time())
    claims = {
        "sub": "u-1", "email": "ada@example.com", "op": "read", "workspace": workspace,
        "aud": aud, "iss": iss, "iat": now, "nbf": now, "exp": now + 110,
        "jti": uuid.uuid4().hex,
    }
    return jwt.encode(claims, key, algorithm="ES256", headers={"kid": "egret-1"})

def bench(tokens) -> list[float]:
    times = []
    for token in tokens:
        req = urllib.request.Request(api + "/api/v2/dags")
        req.add_header("Authorization", "Bearer " + token)
        start = time.perf_counter()
        with urllib.request.urlopen(req, timeout=30) as resp:
            resp.read()
            assert resp.status == 200
        times.append((time.perf_counter() - start) * 1000.0)
    return times

def p95(values):
    ordered = sorted(values)
    return ordered[max(0, int(round(0.95 * len(ordered))) - 1)]

reused_token = mint()
fresh_times = bench([mint() for _ in range(200)])
reused_times = bench([reused_token for _ in range(200)])
result = {
    "fresh_p95_ms": round(p95(fresh_times), 2),
    "reused_p95_ms": round(p95(reused_times), 2),
    "fresh_p50_ms": round(sorted(fresh_times)[len(fresh_times) // 2], 2),
    "reused_p50_ms": round(sorted(reused_times)[len(reused_times) // 2], 2),
    "samples": 200,
}
result["delta_p95_ms"] = round(result["fresh_p95_ms"] - result["reused_p95_ms"], 2)
with open(out_path, "w", encoding="utf-8") as handle:
    json.dump(result, handle, indent=2, sort_keys=True)
print("      " + json.dumps(result, sort_keys=True))
raise SystemExit(0 if result["delta_p95_ms"] <= 50.0 else 1)
PY
then
  pass "speed_p95_at_most_50ms_above_reused ($A0_OUT/k2-speed.json)"
else
  fail "speed_p95_at_most_50ms_above_reused (see $A0_OUT/k2-speed.json)"
fi

printf '\nK-2: %d check(s) failed\n' "$FAILS"
[ "$FAILS" = 0 ]
