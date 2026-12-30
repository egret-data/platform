#!/usr/bin/env bash
# K-3: the Egret release bundle across DAG processor, KubernetesExecutor, reruns, rollback
# and cleanup.
#
# Brings up the `core` profile itself and tears it down on exit (K3_KEEP_STACK=1 leaves it
# up). The whole run is limited to K3_TIMEOUT seconds; the node's memory cap and the watchdog
# come from `stack up`. Keys and the bundle token are generated at run time.
set -euo pipefail

if [ -z "${K3_TIMED:-}" ]; then
  exec env K3_TIMED=1 timeout --foreground --signal=TERM --kill-after=600 "${K3_TIMEOUT:-5400}" "$0" "$@" </dev/null
fi

DIR="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=lib/machine.sh
. "$DIR/lib/machine.sh"
A0_CTX="kind-$A0_CLUSTER"
A0_KUBECONFIG="${A0_KUBECONFIG:-$A0_STATE_DIR/kubeconfig}"
A0_OUT="${A0_OUT:-/tmp/egret-a0-results}"
TOKENS="$DIR/lib/egret_tokens.py"
IMAGE=egret-spike-airflow:3.4.1-cosmos1.16.1
API_PORT="${K3_API_PORT:-18090}"
API="http://127.0.0.1:$API_PORT"
WORKSPACE=6f1d3c9a-2b4e-4d8a-9c1f-7a2b3c4d5e6f
DAGS=k3_release,k3_other
FAILS=0

k() { kubectl --kubeconfig "$A0_KUBECONFIG" --context "$A0_CTX" "$@"; }
say() { printf '\n== %s (%s)\n' "$*" "$(date +%T)"; }
pass() { printf 'PASS  %s\n' "$*"; }
fail() { printf 'FAIL  %s\n' "$*"; FAILS=$((FAILS + 1)); }
note() { printf '      %s\n' "$*"; printf '%s\n' "$*" >>"$A0_OUT/k3-notes.txt"; }
expect() { if [ "$3" = "$2" ]; then pass "$1 ($3)"; else fail "$1 (wanted $2, got ${3:-nothing})"; fi; }

PF_PID=""
stop_pf() { [ -n "$PF_PID" ] && kill "$PF_PID" 2>/dev/null || true; PF_PID=""; }
cleanup_k3() {
  stop_pf
  if [ "${K3_KEEP_STACK:-}" = 1 ]; then echo "K3_KEEP_STACK=1: leaving the stack up"
  else "$DIR/stack" down || true; fi
}
trap cleanup_k3 EXIT

# ------------------------------------------------------------------------------ REST
start_pf() { # (re)open the port-forward: it is tied to one pod and dies with it
  local health=000
  stop_pf
  for _ in $(seq 60); do
    if [ -z "$PF_PID" ] || ! kill -0 "$PF_PID" 2>/dev/null; then
      k -n af-a port-forward svc/airflow-api-server "$API_PORT:8080" >>"$A0_OUT/k3-portforward.log" 2>&1 &
      PF_PID=$!
      sleep 1
    fi
    health=$(curl -s -m 5 -o /dev/null -w '%{http_code}' "$API/api/v2/monitor/health" || true)
    [ "$health" = 200 ] && return 0
    sleep 1
  done
  echo "API server did not answer health (got $health)" >&2
  return 1
}
mint() { # mint read|operate: a fresh token per request
  local extra=()
  [ "$1" = read ] && extra=(--claims '{"read_extra":["rendered","xcom"]}')
  python3 "$TOKENS" sign --key "$A0_STATE_DIR/k3/egret-1.pem" --kid egret-1 \
    --aud egret-airflow-a --iss https://egret.example/a --workspace "$WORKSPACE" \
    --sub u-1 --email ada@example.com --op "$1" --exp-in 110 "${extra[@]}"
}
get() { curl -sf -m 30 -H "Authorization: Bearer $(mint read)" "$API$1"; }
write() { # write METHOD PATH BODY: prints the status code
  curl -s -m 30 -o "$A0_OUT/k3-write.json" -w '%{http_code}' -X "$1" "$API$2" \
    -H "Authorization: Bearer $(mint operate)" -H 'Content-Type: application/json' -d "$3" || true
}
json() { python3 -c "import json,sys; d=json.load(sys.stdin); print($1)" 2>/dev/null || true; }

# ------------------------------------------------------------------------------ releases
fx() { k -n egret-fake exec -i deploy/fake-egret -- python3 /app/fake_egret.py "$@"; }
publish() { # publish <release> <variant> [sha256 override]: upload, do not move the pointer
  local sha
  sha=$(python3 "$DIR/lib/releases.py" "$1" "$2" "$A0_STATE_DIR/k3/$1.tar.gz")
  fx put prod "$1" "${3:-$sha}" <"$A0_STATE_DIR/k3/$1.tar.gz"
}
point() { fx point prod "$1" </dev/null; }

confirm_release() { # confirm_release <release>: prints confirmed|failed, and the seconds taken
  local started=$SECONDS state verdict d versions errors
  while :; do
    versions=""
    for d in ${DAGS//,/ }; do
      versions+="\"$d\": \"$(get "/api/v2/dags/$d/details" | json '(d.get("latest_dag_version") or {}).get("bundle_version") or ""')\", "
    done
    errors=$(get '/api/v2/importErrors?limit=100' | json 'json.dumps(d["import_errors"])')
    state="{\"versions\": {${versions%, }}, \"import_errors\": ${errors:-[]}}"
    verdict=$(python3 "$DIR/lib/confirm.py" "$1" "$((SECONDS - started))" "$DAGS" <<<"$state")
    [ "$verdict" != pending ] && break
    sleep 2
  done
  printf '%s %s\n' "$verdict" "$((SECONDS - started))"
  printf '%s\n' "$state" >"$A0_OUT/k3-confirm-$1.json"
}
deploy() { # deploy <check name> <release> [limit s]: move the pointer and require confirmation
  local verdict took
  point "$2"
  read -r verdict took <<<"$(confirm_release "$2")"
  if [ "$verdict" = confirmed ] && [ "$took" -le "${3:-120}" ]; then pass "$1 ($2 confirmed in ${took}s)"
  else fail "$1 ($2 $verdict after ${took}s)"; fi
}

# ------------------------------------------------------------------------------ runs
trigger() { # trigger <run id> [hold seconds]
  local code
  code=$(write POST /api/v2/dags/k3_release/dagRuns \
    "{\"dag_run_id\":\"$1\",\"logical_date\":null,\"conf\":{\"hold\":${2:-0}}}")
  [ "$code" = 200 ] || fail "trigger $1 (HTTP $code)"
}
ti_state() { get "/api/v2/dags/k3_release/dagRuns/$1/taskInstances/$2" | json 'd["state"]'; }
wait_ti() { # wait_ti <run> <task> <states regex> <seconds>
  local end=$((SECONDS + $4)) state=""
  while [ $SECONDS -lt $end ]; do
    state=$(ti_state "$1" "$2")
    [[ "$state" =~ ^($3)$ ]] && { echo "$state"; return 0; }
    sleep 2
  done
  echo "${state:-none}"
}
wait_run() { # wait_run <run> <seconds>: success|failed|none
  local end=$((SECONDS + $2)) state=""
  while [ $SECONDS -lt $end ]; do
    state=$(get "/api/v2/dags/k3_release/dagRuns/$1" | json 'd["state"]')
    case "$state" in success | failed) break ;; esac
    sleep 3
  done
  echo "${state:-none}"
}
marker() { # marker <run> <task>: "<dag file marker>/<helper marker>" the task reported
  get "/api/v2/dags/k3_release/dagRuns/$1/taskInstances/$2/xcomEntries/return_value?deserialize=true" |
    json '"%s/%s" % ((v := json.loads(d["value"]) if isinstance(d["value"], str) else d["value"])["dag_file"], v["helper"])'
}
fetch_seconds() {
  get "/api/v2/dags/k3_release/dagRuns/$1/taskInstances/$2/xcomEntries/return_value?deserialize=true" |
    json '(json.loads(d["value"]) if isinstance(d["value"], str) else d["value"])["fetch"]["seconds"]'
}
run_reports() { # run_reports <check> <run> <release>: success and both tasks report it twice
  local state
  state=$(wait_run "$2" 420)
  expect "$1" "success $3/$3 $3/$3" "$state $(marker "$2" first) $(marker "$2" second)"
}
processor_log() { k -n af-a logs deploy/airflow-dag-processor --since=10m 2>/dev/null; }
processor_releases() {
  k -n af-a exec deploy/airflow-dag-processor -- sh -c 'ls /tmp/airflow/dag_bundles/egret/versions' 2>/dev/null |
    tr '\n' ' '
}

# ------------------------------------------------------------------------------ setup
mkdir -p "$A0_STATE_DIR/k3" "$A0_STATE_DIR/jwks-keys" "$A0_OUT"
chmod 700 "$A0_STATE_DIR" "$A0_STATE_DIR/k3"
: >"$A0_OUT/k3-notes.txt"
: >"$A0_OUT/k3-portforward.log"
python3 "$TOKENS" ec-key --out "$A0_STATE_DIR/k3/egret-1.pem"
openssl pkey -in "$A0_STATE_DIR/k3/egret-1.pem" -pubout -out "$A0_STATE_DIR/jwks-keys/egret-1.pem"
command rm -f "$A0_STATE_DIR/jwks-keys/egret-2.pem"
(umask 077 && openssl rand -hex 32 >"$A0_STATE_DIR/k3/bundle-token")

say "build the spike image and bring up the core stack"
timeout 900 docker build -q --memory 4g -t "$IMAGE" "$DIR/image" >/dev/null
"$DIR/stack" up core

say "fake Egret and the release bundle"
k create namespace egret-fake
for ns in egret-fake af-a; do
  k -n "$ns" create secret generic egret-bundle-token --from-file=token="$A0_STATE_DIR/k3/bundle-token"
done
k -n egret-fake create configmap fake-egret-app --from-file=fake_egret.py="$DIR/broker/fake_egret.py"
k apply -f "$DIR/manifests/k3/fake-egret.yaml"
k -n egret-fake rollout status deploy/fake-egret --timeout=180s
publish r-0001 ok
point r-0001
k -n af-a patch configmap airflow-env --patch-file "$DIR/manifests/k3/airflow-env-patch.yaml"
k apply -f "$DIR/manifests/k3/worker-pod.yaml"
for d in dag-processor triggerer; do
  k -n af-a patch "deploy/airflow-$d" --patch "$(sed "s/__CONTAINER__/$d/" "$DIR/manifests/k3/bundle-token-patch.yaml")"
done
k -n af-a rollout restart deploy/airflow-api-server deploy/airflow-scheduler deploy/airflow-dag-processor deploy/airflow-triggerer
for d in api-server scheduler dag-processor triggerer; do
  k -n af-a rollout status "deploy/airflow-$d" --timeout=420s
done
for _ in $(seq 60); do # the port-forward must not land on a terminating pod
  [ "$(k -n af-a get pods -l app=airflow-api-server -o name | wc -l)" = 1 ] && break
  sleep 1
done
start_pf

say "token check of the fake Egret, refusal and control"
code_at_egret() {
  k -n af-a exec deploy/airflow-dag-processor -- sh -c \
    "curl -s -o /dev/null -w '%{http_code}' -H \"Authorization: Bearer $1\" http://fake-egret.egret-fake.svc:8000/bundles/prod/current" </dev/null
}
expect download_without_the_token_is_refused 401 "$(code_at_egret wrong)"
expect download_with_the_token_works 200 "$(code_at_egret '$(cat /etc/egret/bundle/token)')"

# ------------------------------------------------------------------------------ versions
say "a release, a run that spans the next one, rerun, rollback"
read -r verdict took <<<"$(confirm_release r-0001)"
expect first_release_is_confirmed confirmed "$verdict"

trigger spans 90
expect spans_first_task_started running "$(wait_ti spans first running 240)"
publish r-0002 ok
deploy new_release_is_seen r-0002 60
expect spans_still_running_at_the_move running "$(ti_state spans first)"
run_reports running_run_keeps_its_code spans r-0001
trigger after-move
run_reports new_run_uses_the_new_release after-move r-0002

clear_second() { # clear_second <run_on_latest_version>
  write POST /api/v2/dags/k3_release/clearTaskInstances \
    "{\"dry_run\":false,\"dag_run_id\":\"spans\",\"task_ids\":[\"second\"],\"only_failed\":false,\"run_on_latest_version\":$1}"
}
expect rerun_cleared 200 "$(clear_second false)"
sleep 10
run_reports rerun_old_run spans r-0001
expect rerun_latest_cleared 200 "$(clear_second true)"
sleep 10
state=$(wait_run spans 420)
note "run_on_latest_version=true on an r-0001 run: $state first=$(marker spans first) second=$(marker spans second)"

deploy rollback_is_confirmed r-0001 60
trigger rolled-back
run_reports rollback rolled-back r-0001

# ------------------------------------------------------------------------------ cleanup
say "cleanup with the short thresholds"
note "DAG processor releases on disk before: $(processor_releases)"
trigger long 210
expect long_first_task_started running "$(wait_ti long first running 240)"
publish r-0003 ok
deploy release_during_long_run r-0003
publish r-0004 ok
deploy second_release_during_long_run r-0004
run_reports cleanup_spares_running long r-0001
note "DAG processor releases on disk after: $(processor_releases)"
# A task pod has its own disk, so an old release is always absent there and fetched again.
expect old_run_cleared 200 "$(write POST /api/v2/dags/k3_release/clearTaskInstances \
  '{"dry_run":false,"dag_run_id":"rolled-back","only_failed":false,"run_on_latest_version":false}')"
sleep 10
run_reports rerun_after_cleanup rolled-back r-0001

# ------------------------------------------------------------------------------ bad releases
say "broken import and parse timeout"
import_errors() { get '/api/v2/importErrors?limit=100' | json 'sorted(e["filename"] for e in d["import_errors"])'; }
publish r-0005 broken
point r-0005
read -r verdict took <<<"$(confirm_release r-0005)"
expect broken_release_is_not_confirmed failed "$verdict"
case "$(import_errors)" in
  *k3_release.py*) pass broken_import_is_reported ;;
  *) fail "broken_import_is_reported (importErrors: $(import_errors))" ;;
esac
note "k3_release stale while r-0005 is broken: $(get /api/v2/dags/k3_release | json 'd["is_stale"]')"
before=$FAILS limit=420
trigger while-broken
[ "$FAILS" = "$before" ] || limit=10 # no run was created: nothing to wait for
state=$(wait_run while-broken "$limit")
note "run while r-0005 is broken: $state first=$(marker while-broken first) second=$(marker while-broken second)"
expect old_version_still_runs success "$state"
publish r-0006 ok
deploy control_after_broken r-0006

publish r-0007 slow
point r-0007
read -r verdict took <<<"$(confirm_release r-0007)"
expect parse_timeout_is_not_success failed "$verdict"
[ "$took" -le 125 ] || fail "parse_timeout_confirmation_time (${took}s)"
note "importErrors after the parse timeout: $(import_errors)"
line=$(grep -m1 -i 'k3_other.*timed out\|timeout.*k3_other\|Processor for .*k3_other' <<<"$(processor_log)" || true)
if [ -n "$line" ]; then
  pass parse_timeout_reached_the_processor_timeout
  note "$line"
else fail "parse_timeout_reached_the_processor_timeout (no timeout line for k3_other in the processor log)"; fi
publish r-0008 ok
deploy control_after_parse_timeout r-0008

say "bad checksum, path escape, link: refused, then a good release is still picked up"
refused() { # refused <check> <release> <reason>
  local end=$((SECONDS + 60)) line=""
  point "$2"
  while [ $SECONDS -lt $end ]; do
    line=$(grep -m1 "refused release $2 .*$3" <<<"$(processor_log)" || true)
    [ -n "$line" ] && break
    sleep 3
  done
  if [ -n "$line" ] && ! grep -qw "$2" <<<"$(processor_releases)"; then pass "$1"
  else fail "$1 (log line: ${line:-none}; on disk: $(processor_releases))"; fi
}
publish r-0009 ok "$(printf '0%.0s' $(seq 64))"
refused bad_checksum r-0009 checksum
publish r-0010 path_escape
refused path_escape r-0010 'archive entry'
publish r-0011 link
refused link_in_archive r-0011 'archive entry'
expect nothing_written_outside "" "$(k -n af-a exec deploy/airflow-dag-processor -- \
  sh -c 'find /tmp /opt/airflow -name "egret-k3-*" 2>/dev/null' </dev/null)"
publish r-0012 ok
deploy control_after_refusals r-0012

# ------------------------------------------------------------------------------ Egret down
say "fake Egret stopped"
trigger outage 40
expect outage_first_task_started running "$(wait_ti outage first running 240)"
k -n egret-fake scale deploy/fake-egret --replicas=0
k -n egret-fake wait --for=delete pod -l app=fake-egret --timeout=120s
expect running_task_continues_without_egret success "$(wait_ti outage first 'success|failed' 180)"
# Airflow learns of a pod that ended without reporting only after the task heartbeat timeout
# (300 s), and the pod is deleted within seconds: wait longer than that, read the log meanwhile.
message="" log="" phase="" state="" started=$SECONDS
: >"$A0_OUT/k3-outage-second.log"
while [ $SECONDS -lt $((started + 420)) ]; do
  for pod in $(k -n af-a get pods -l app=airflow-worker -o name | grep k3-release-second); do
    seen=$(k -n af-a get "$pod" -o jsonpath='{.status.phase}' 2>/dev/null || true)
    [ -n "$seen" ] && phase=$seen
    log=$(k -n af-a logs "$pod" 2>/dev/null || true)
    [ -n "$log" ] && printf '%s\n' "$log" >"$A0_OUT/k3-outage-second.log"
    [ -n "$message" ] || message=$(grep -m1 -o 'cannot reach Egret for release r-0012[^"]*' <<<"$log" || true)
  done
  state=$(ti_state outage second)
  [[ "$state" =~ ^(up_for_retry|success|failed)$ ]] && break
  sleep 1
done
expect new_pod_cannot_start up_for_retry "$state"
note "second task with fake Egret stopped: $state after $((SECONDS - started))s; last pod phase seen: ${phase:-none}"
if [ -n "$message" ]; then pass "failed_pod_says_why"; note "$message"; else fail failed_pod_says_why; fi
k -n egret-fake scale deploy/fake-egret --replicas=1
k -n egret-fake rollout status deploy/fake-egret --timeout=120s
run_reports retry_succeeds_after_egret_returns outage r-0012

# ------------------------------------------------------------------------------ load
say "12 pods together"
for i in $(seq 12); do trigger "burst-$i" 20; done
ok=0
for i in $(seq 12); do
  [ "$(wait_run "burst-$i" 600) $(marker "burst-$i" first) $(marker "burst-$i" second)" = \
    "success r-0012/r-0012 r-0012/r-0012" ] && ok=$((ok + 1))
done
expect two_pods_same_node 12 "$ok"

say "1,000 models and 50 MB of packages"
publish r-0013 large
deploy large_release_is_confirmed r-0013
trigger large
run_reports large_archive_runs large r-0013
first=$(fetch_seconds large first)
second=$(fetch_seconds large second)
if python3 -c "import sys; sys.exit(0 if max($first, $second) <= 5 else 1)" 2>/dev/null; then
  pass "large_archive (fetch and unpack: ${first}s, ${second}s)"
else fail "large_archive (fetch and unpack: '${first}', '${second}')"; fi

# A pinned task pod given version_data asks for the archive and never for the release's metadata.
requests=$(k -n egret-fake logs deploy/fake-egret)
note "fake Egret since its restart: $(grep -c 'tar\.gz HTTP' <<<"$requests" || true) archive requests, $(grep -c '\.json HTTP' <<<"$requests" || true) release metadata requests"

"$DIR/stack" status >"$A0_OUT/k3-status.json" || true
printf '\nK-3: %d check(s) failed\n' "$FAILS"
[ "$FAILS" = 0 ]
