#!/usr/bin/env bash
# K-2: does Airflow accept REST tokens signed by Egret through a local JWKS that also holds the
# instance's key, with Egret's own auth manager?
#
# Refusals first, then the positive checks, rotation and speed. Brings up the `core` profile
# itself and tears it down on exit (K2_KEEP_STACK=1 leaves it up for debugging).
# Keys are generated at run time; Egret's private keys stay on the host, never in the cluster.
set -euo pipefail

DIR="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=lib/machine.sh
. "$DIR/lib/machine.sh"
A0_CTX="kind-$A0_CLUSTER"
A0_KUBECONFIG="${A0_KUBECONFIG:-$A0_STATE_DIR/kubeconfig}"
A0_OUT="${A0_OUT:-/tmp/egret-a0-results}"
TOKENS="$DIR/lib/egret_tokens.py"
IMAGE=egret-spike-airflow:3.4.1-cosmos1.16.1
API_PORT="${K2_API_PORT:-18080}"
API="http://127.0.0.1:$API_PORT"
AUD=egret-airflow-a
ISS=https://egret.example/a
WORKSPACE=shop
ROTATION_WAIT="${K2_ROTATION_WAIT:-45}"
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
# Only egret-1 starts in the instance JWKS; egret-2 is added in the rotation step.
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

mint() {
  python3 "$TOKENS" sign --key "$A0_STATE_DIR/k2/egret-1.pem" --kid egret-1 \
    --aud "$AUD" --iss "$ISS" --workspace "$WORKSPACE" --sub u-1 --email ada@example.com "$@"
}

code_of() { # code_of METHOD PATH [TOKEN] [BODY]
  local method="$1" path="$2" token="${3:-}" body="${4:-}"
  local args=(-s -o /dev/null -w '%{http_code}' -X "$method" "$API$path")
  [ -n "$token" ] && args+=(-H "Authorization: Bearer $token")
  [ -n "$body" ] && args+=(-H "Content-Type: application/json" -d "$body")
  curl "${args[@]}" || true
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

# ------------------------------------------------------------------------------ refusals first
say "refusals"
READ="$(mint --op read)"
OPERATE="$(mint --op operate)"
EXPIRED="$(mint --op read --iat-offset -120 --exp-in 60)"
WRONG_AUD="$(mint --op read --aud egret-airflow-b)"
OTHER_INSTANCE="$(mint --op read --aud egret-airflow-b --iss https://egret.example/b)"
WRONG_ISS="$(mint --op read --iss https://egret.example/b)"
WRONG_WS="$(mint --op read --workspace other)"
NO_KID="$(mint --op read --no-kid)"
UNKNOWN_KID="$(mint --op read --kid egret-9)"
ALG_NONE="$(mint --op read --alg none)"
HS256="$(mint --op read --alg HS256 --key "$A0_STATE_DIR/k2/egret-1.pub.pem" --kid egret-1)"
TASK_AUD="$(mint --op read --aud urn:airflow.apache.org:task)"

expect_code no_token 401 "$(code_of GET /api/v2/dags)"
expect_code expired 401 "$(code_of GET /api/v2/dags "$EXPIRED")"
expect_code wrong_audience 401 "$(code_of GET /api/v2/dags "$WRONG_AUD")"
expect_code other_instance_token 401 "$(code_of GET /api/v2/dags "$OTHER_INSTANCE")"
expect_code wrong_issuer 401 "$(code_of GET /api/v2/dags "$WRONG_ISS")"
expect_code wrong_workspace 401 "$(code_of GET /api/v2/dags "$WRONG_WS")"
expect_code no_kid 401 "$(code_of GET /api/v2/dags "$NO_KID")"
expect_code unknown_kid 401 "$(code_of GET /api/v2/dags "$UNKNOWN_KID")"
expect_code alg_none 401 "$(code_of GET /api/v2/dags "$ALG_NONE")"
expect_code hs256_with_public_key 401 "$(code_of GET /api/v2/dags "$HS256")"
exec_code="$(code_of GET /execution/dags/a0_smoke "$READ")"
if [ "$exec_code" = 401 ] || [ "$exec_code" = 403 ]; then
  pass "rest_token_on_execution_api ($exec_code)"
else
  fail "rest_token_on_execution_api (wanted 401 or 403, got $exec_code)"
fi
expect_code task_token_on_rest_api 401 "$(code_of GET /api/v2/dags "$TASK_AUD")"
expect_code read_token_triggers 403 "$(code_of POST /api/v2/dags/a0_smoke/dagRuns "$READ" '{}')"

# ------------------------------------------------------------------------------ positive checks
say "positive checks"
expect_code read_token_lists 200 "$(code_of GET /api/v2/dags "$READ")"
k -n af-a exec deploy/airflow-scheduler -c scheduler -- airflow dags unpause a0_smoke >/dev/null 2>&1 || true
expect_code operate_token_triggers 200 \
  "$(code_of POST /api/v2/dags/a0_smoke/dagRuns "$OPERATE" '{}')"
triggering_user="$(python3 - "$API" "$OPERATE" <<'PY'
import json, sys, urllib.request
api, token = sys.argv[1], sys.argv[2]
req = urllib.request.Request(api + "/api/v2/dags/a0_smoke/dagRuns?order_by=-start_date&limit=1")
req.add_header("Authorization", "Bearer " + token)
try:
    data = json.load(urllib.request.urlopen(req, timeout=30))
except Exception as exc:
    print(f"error: {exc}")
    raise SystemExit(0)
runs = data.get("dag_runs") or data.get("items") or []
print(runs[0].get("triggering_user_name") if runs else "")
PY
)"
if [ "$triggering_user" = "ada@example.com" ]; then
  pass "triggering_user_name records Egret's user ($triggering_user)"
else
  fail "triggering_user_name records Egret's user (got '${triggering_user}')"
fi
expect_code connections_refused_even_for_operate 403 "$(code_of GET /api/v2/connections "$OPERATE")"
expect_code variables_refused_even_for_operate 403 "$(code_of GET /api/v2/variables "$OPERATE")"

say "tasks still run with the instance's own key"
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

say "every /api/v2 route is classified"
if ! python3 - "$API" "$OPERATE" "$A0_OUT/k2-openapi-exceptions.txt" <<'PY'
import json, sys, urllib.error, urllib.request
api, token, out_path = sys.argv[1], sys.argv[2], sys.argv[3]

def fetch(path, method="GET", auth=True):
    req = urllib.request.Request(api + path, method=method)
    if auth:
        req.add_header("Authorization", "Bearer " + token)
    try:
        with urllib.request.urlopen(req, timeout=20) as resp:
            return resp.status, resp.read()
    except urllib.error.HTTPError as exc:
        return exc.code, exc.read()

status, body = fetch("/openapi.json", auth=False)
if status != 200:
    status, body = fetch("/openapi.json", auth=True)
if status != 200:
    print(f"FAIL  every_v2_route_is_classified (openapi.json returned {status})")
    raise SystemExit(1)
spec = json.loads(body)
allowed = ("/api/v2/monitor/health", "/api/v2/version", "/api/v2/config", "/login", "/auth")
exceptions, bad, checked = [], [], 0
for path, item in sorted(spec.get("paths", {}).items()):
    if not path.startswith("/api/v2") or not isinstance(item, dict):
        continue
    for method in ("get", "post", "put", "delete", "patch"):
        if method not in item:
            continue
        concrete = path
        while "{" in concrete:
            start = concrete.index("{")
            end = concrete.index("}", start)
            concrete = concrete[:start] + "x" + concrete[end + 1:]
        code, _ = fetch(concrete, method=method.upper(), auth=False)
        checked += 1
        if code != 401:
            exceptions.append(f"{method.upper()} {path} -> {code}")
            if not concrete.startswith(allowed):
                bad.append(f"{method.upper()} {path} -> {code}")
with open(out_path, "w", encoding="utf-8") as handle:
    handle.write("\n".join(exceptions) + ("\n" if exceptions else ""))
print(f"      checked {checked} route(s); {len(exceptions)} exception(s) without a token")
if bad:
    print("FAIL  every_v2_route_is_classified (unclassified: " + "; ".join(bad[:10]) + ")")
    raise SystemExit(1)
print("PASS  every_v2_route_is_classified")
PY
then
  FAILS=$((FAILS + 1))
fi

# ------------------------------------------------------------------------------ rotation
say "rotation"
patch_jwks() { # patch_jwks <kid>...: rebuild the JWKS with instance-1 and the listed kids
  local args=(--out "$A0_STATE_DIR/keys/jwks.json" --key "instance-1=$A0_STATE_DIR/keys/instance-1.pem")
  local kid
  for kid in "$@"; do
    args+=(--key "$kid=$A0_STATE_DIR/k2/$kid.pub.pem")
  done
  python3 "$TOKENS" jwks "${args[@]}"
  k -n af-a create configmap airflow-jwks --from-file=jwks.json="$A0_STATE_DIR/keys/jwks.json" \
    --dry-run=client -o yaml | k apply -f - >/dev/null
}
wait_jwks_has() { # wait_jwks_has <kid>
  local i content
  for i in $(seq 45); do
    content="$(k -n af-a exec deploy/airflow-api-server -c api-server -- \
      cat /etc/airflow/jwks/jwks.json 2>/dev/null || true)"
    if printf '%s' "$content" | grep -q "\"kid\": \"$1\""; then return 0; fi
    sleep 2
  done
  return 1
}
restart_api_server() {
  k -n af-a rollout restart deploy/airflow-api-server >/dev/null
  k -n af-a rollout status deploy/airflow-api-server --timeout=300s >/dev/null
}
poll_code() { # poll_code <token> <want> <seconds>: print seconds or "timeout"
  local token="$1" want="$2" limit="$3" i
  for i in $(seq 1 "$limit"); do
    if [ "$(code_of GET /api/v2/dags "$token")" = "$want" ]; then echo "$i"; return 0; fi
    sleep 1
  done
  echo "timeout"
}

# Add egret-2 to the ConfigMap: measure until a token signed by egret-2 is accepted.
patch_jwks egret-1 egret-2
wait_jwks_has egret-2 || true
EGRET2="$(python3 "$TOKENS" sign --key "$A0_STATE_DIR/k2/egret-2.pem" --kid egret-2 \
  --aud "$AUD" --iss "$ISS" --workspace "$WORKSPACE" --sub u-1 --email ada@example.com \
  --op read --exp-in 3600)"
accept_secs="$(poll_code "$EGRET2" 200 "$ROTATION_WAIT")"
accept_mode="without a restart"
if [ "$accept_secs" = timeout ]; then
  restart_api_server
  accept_secs="$(poll_code "$EGRET2" 200 60)"
  accept_mode="after a restart of the API server"
fi
if [ "$accept_secs" = timeout ]; then
  fail "rotation_add_egret2 (egret-2 still refused after a restart)"
  accept_record="refused after restart"
else
  pass "rotation_add_egret2 (accepted after ${accept_secs}s, ${accept_mode})"
  accept_record="${accept_secs}s ${accept_mode}"
fi

# Remove egret-1 from the ConfigMap: measure until a token signed by egret-1 is refused.
patch_jwks egret-2
EGRET1_LONG="$(mint --op read --exp-in 3600)"
# wait until the mounted file no longer holds egret-1
for _ in $(seq 45); do
  if ! k -n af-a exec deploy/airflow-api-server -c api-server -- \
      cat /etc/airflow/jwks/jwks.json 2>/dev/null | grep -q '"kid": "egret-1"'; then break; fi
  sleep 2
done
refuse_secs="$(poll_code "$EGRET1_LONG" 401 "$ROTATION_WAIT")"
refuse_mode="without a restart"
if [ "$refuse_secs" = timeout ]; then
  restart_api_server
  refuse_secs="$(poll_code "$EGRET1_LONG" 401 60)"
  refuse_mode="after a restart of the API server"
fi
if [ "$refuse_secs" = timeout ]; then
  fail "rotation_remove_egret1 (egret-1 still accepted after a restart)"
  refuse_record="accepted after restart"
else
  pass "rotation_remove_egret1 (refused after ${refuse_secs}s, ${refuse_mode})"
  refuse_record="${refuse_secs}s ${refuse_mode}"
fi
{
  printf 'egret2_accepted=%s\n' "$accept_record"
  printf 'egret1_refused=%s\n' "$refuse_record"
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
        "aud": aud, "iss": iss, "iat": now, "nbf": now, "exp": now + 300,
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
