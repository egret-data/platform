#!/usr/bin/env bash
# K-4, run 1: pod identity, broker, bundles and connections across two instances, no engine.
#
# Brings up the `core` profile itself and tears it down on exit (K4_KEEP_STACK=1 leaves it
# up). Keys are generated at run time. MEASURE lines answer an open question and never fail.
set -euo pipefail

if [ -z "${K4_TIMED:-}" ]; then
  exec env K4_TIMED=1 timeout --foreground --signal=TERM --kill-after=600 "${K4_TIMEOUT:-5400}" "$0" "$@" </dev/null
fi

DIR="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=lib/machine.sh
. "$DIR/lib/machine.sh"
A0_CTX="kind-$A0_CLUSTER"
A0_KUBECONFIG="${A0_KUBECONFIG:-$A0_STATE_DIR/kubeconfig}"
A0_OUT="${A0_OUT:-/tmp/egret-a0-results}"
TOKENS="$DIR/lib/egret_tokens.py"
IMAGE=egret-spike-airflow:3.4.1-cosmos1.16.1
WORKSPACE=6f1d3c9a-2b4e-4d8a-9c1f-7a2b3c4d5e6f
HOLD="${K4_HOLD:-720}" # longer than the 600 s of a pod token
EGRET=http://fake-egret.egret-fake.svc:8000
FAILS=0
# Airflow's log filter writes a JWT as eyJ*** before or instead of the secrets masker's ***.
MASKED='K4_CONN login=svc_dbt_shop_prod password=\(eyJ\)\{0,1\}\*\*\*'
TOKEN_TEXT='eyJ[A-Za-z0-9._-]' # any character of a token after its constant first three

k() { kubectl --kubeconfig "$A0_KUBECONFIG" --context "$A0_CTX" "$@"; }
say() { printf '\n== %s (%s)\n' "$*" "$(date +%T)"; }
pass() { printf 'PASS  %s\n' "$*"; }
fail() { printf 'FAIL  %s\n' "$*"; FAILS=$((FAILS + 1)); }
measure() { printf 'MEASURE  %s\n' "$*"; printf '%s\n' "$*" >>"$A0_OUT/k4-measure.txt"; }
expect() { if [ "$3" = "$2" ]; then pass "$1 ($3)"; else fail "$1 (wanted $2, got ${3:-nothing})"; fi; }
has() { if grep -q -- "$2" <<<"$3"; then pass "$1"; else fail "$1"; fi; } # has <name> <pattern> <text>
lacks() { if grep -q -- "$2" <<<"$3"; then fail "$1"; else pass "$1"; fi; }
absent() { # absent <name> <exact value> <text>: never prints the value
  if [ -z "$2" ] || [ -z "$3" ]; then fail "$1 (nothing to compare)"
  elif [[ "$3" == *"$2"* ]]; then fail "$1"; else pass "$1"; fi
}
json() { python3 -c "import json,sys; d=json.load(sys.stdin); print($1)" 2>/dev/null || true; }

PF_PIDS=()
cleanup_k4() {
  [ "${#PF_PIDS[@]}" = 0 ] || kill "${PF_PIDS[@]}" 2>/dev/null || true
  if [ "${K4_KEEP_STACK:-}" = 1 ]; then echo "K4_KEEP_STACK=1: leaving the stack up"
  else "$DIR/stack" down || true; fi
}
trap cleanup_k4 EXIT

# ------------------------------------------------------------------------------ REST
port_of() { case "$1" in a) echo "${K4_PORT_A:-18090}" ;; b) echo "${K4_PORT_B:-18091}" ;; esac; }
forward() { # forward a|b
  k -n "af-$1" port-forward svc/airflow-api-server "$(port_of "$1"):8080" >>"$A0_OUT/k4-portforward.log" 2>&1 &
  PF_PIDS+=($!)
  for _ in $(seq 60); do
    curl -sf -m 5 -o /dev/null "http://127.0.0.1:$(port_of "$1")/api/v2/monitor/health" && return 0
    sleep 1
  done
  echo "API server of af-$1 did not answer" >&2
  return 1
}
mint() { # mint a|b read|operate
  local extra=()
  [ "$2" = read ] && extra=(--claims '{"read_extra":["rendered","xcom"]}')
  python3 "$TOKENS" sign --key "$A0_STATE_DIR/k4/egret-1.pem" --kid egret-1 \
    --aud "egret-airflow-$1" --iss "https://egret.example/$1" --workspace "$WORKSPACE" \
    --sub u-1 --email ada@example.com --op "$2" --exp-in 110 "${extra[@]}"
}
get() { curl -sf -m 30 -H "Authorization: Bearer $(mint "$1" read)" "http://127.0.0.1:$(port_of "$1")$2"; }
write() { # write a|b METHOD PATH BODY: prints the status code
  curl -s -m 30 -o "$A0_OUT/k4-write.json" -w '%{http_code}' -X "$2" "http://127.0.0.1:$(port_of "$1")$3" \
    -H "Authorization: Bearer $(mint "$1" operate)" -H 'Content-Type: application/json' -d "$4" || true
}
trigger() { # trigger a|b <run> <hold>
  expect "trigger_$2" 200 "$(write "$1" POST /api/v2/dags/k4_probe/dagRuns \
    "{\"dag_run_id\":\"$2\",\"logical_date\":null,\"conf\":{\"hold\":$3}}")"
}
ti() { get "$1" "/api/v2/dags/k4_probe/dagRuns/$2/taskInstances/$3"; }
wait_ti() { # wait_ti a|b <run> <task> <seconds>: success|failed|<last state>
  local end=$((SECONDS + $4)) state=""
  while [ $SECONDS -lt $end ]; do
    state=$(ti "$1" "$2" "$3" | json 'd["state"]')
    case "$state" in success | failed) break ;; esac
    sleep 3
  done
  echo "${state:-none}"
}
xcom() { # xcom a|b <run> <task> <python expression over v>
  get "$1" "/api/v2/dags/k4_probe/dagRuns/$2/taskInstances/$3/xcomEntries/return_value?deserialize=true" |
    json "(lambda v: $4)(json.loads(d['value']) if isinstance(d['value'], str) else d['value'])"
}
egret_log() { k -n egret-fake logs deploy/fake-egret --tail=-1; }
pins() { measure "$1: $(egret_log | python3 -I "$DIR/lib/k4_audit.py")"; }

# ------------------------------------------------------------------------------ releases
fx() { k -n egret-fake exec -i deploy/fake-egret -- python3 /app/fake_egret.py "$@"; }
publish() { # publish <environment> <release>: upload, do not move the pointer
  local sha
  sha=$(python3 "$DIR/lib/releases.py" "$2" "${K4_VARIANT:-k4}" "$A0_STATE_DIR/k4/$1-$2.tar.gz")
  fx put "$1" "$2" "$sha" <"$A0_STATE_DIR/k4/$1-$2.tar.gz"
}
point() { fx point "$1" "$2" </dev/null; }

# ------------------------------------------------------------------------------ setup
mkdir -p "$A0_STATE_DIR/k4" "$A0_STATE_DIR/jwks-keys" "$A0_OUT"
chmod 700 "$A0_STATE_DIR" "$A0_STATE_DIR/k4"
: >"$A0_OUT/k4-measure.txt"
: >"$A0_OUT/k4-portforward.log"
python3 "$TOKENS" ec-key --out "$A0_STATE_DIR/k4/egret-1.pem"
openssl pkey -in "$A0_STATE_DIR/k4/egret-1.pem" -pubout -out "$A0_STATE_DIR/jwks-keys/egret-1.pem"
command rm -f "$A0_STATE_DIR/jwks-keys/egret-2.pem"
(umask 077 && openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 -out "$A0_STATE_DIR/k4/engine.pem" 2>/dev/null)

say "build the spike image and bring up instance a"
timeout 900 docker build -q --memory 4g -t "$IMAGE" "$DIR/image" >/dev/null
"$DIR/stack" up core

say "instance b"
b() { python3 -I "$DIR/lib/k4_render.py" "$@"; }
b "$DIR/manifests/00-namespaces.yaml" | k apply -f -
pg=$(openssl rand -hex 16)
(
  umask 077
  printf 'POSTGRES_PASSWORD=%s\n' "$pg" >"$A0_STATE_DIR/k4/postgres-b.env"
  {
    printf 'AIRFLOW__DATABASE__SQL_ALCHEMY_CONN=postgresql+psycopg2://airflow:%s@postgres.af-b-db.svc:5432/airflow\n' "$pg"
    printf 'AIRFLOW__CORE__FERNET_KEY=%s\n' "$(openssl rand -base64 32 | tr '+/' '-_')"
    printf 'AIRFLOW__API__SECRET_KEY=%s\n' "$(openssl rand -hex 32)"
  } >"$A0_STATE_DIR/k4/airflow-b.env"
)
k -n af-b-db create secret generic postgres --from-env-file="$A0_STATE_DIR/k4/postgres-b.env"
k -n af-b create secret generic airflow-secrets --from-env-file="$A0_STATE_DIR/k4/airflow-b.env"
python3 "$TOKENS" ec-key --out "$A0_STATE_DIR/k4/instance-b.pem"
python3 "$TOKENS" jwks --out "$A0_STATE_DIR/k4/instance-b-jwks.json" --key "instance-1=$A0_STATE_DIR/k4/instance-b.pem"
k -n af-b create configmap airflow-instance-jwks --from-file=jwks.json="$A0_STATE_DIR/k4/instance-b-jwks.json"
k -n af-b create configmap airflow-egret-jwks --from-file=jwks.json="$A0_STATE_DIR/keys/egret-jwks.json"
k -n af-b create secret generic airflow-instance-key --from-file=instance-1.pem="$A0_STATE_DIR/k4/instance-b.pem"
for f in 10-postgres 20-rbac 25-config 30-network; do b "$DIR/manifests/$f.yaml" | k apply -f -; done
k -n af-b-db rollout status deploy/postgres --timeout=180s
b "$DIR/manifests/35-migrate.yaml" | k apply -f -
k -n af-b wait --for=condition=complete job/airflow-migrate --timeout=600s
b "$DIR/manifests/40-airflow.yaml" | k apply -f -

say "fake Egret with pod identity"
k create namespace egret-fake
k get --raw /openid/v1/jwks >"$A0_STATE_DIR/k4/jwks.json"
issuer=$(k get --raw /.well-known/openid-configuration | json 'd["issuer"]')
[ -n "$issuer" ] || { echo "the cluster published no issuer" >&2; exit 1; }
python3 -I "$DIR/lib/k4_config.py" "$issuer" ${K4_LONG_LIFETIME:+"$K4_LONG_LIFETIME"} >"$A0_STATE_DIR/k4/identity.json"
k -n egret-fake create configmap fake-egret-app \
  --from-file=fake_egret.py="$DIR/broker/fake_egret.py" --from-file=identity.py="$DIR/broker/identity.py"
k -n egret-fake create configmap fake-egret-identity \
  --from-file=identity.json="$A0_STATE_DIR/k4/identity.json" --from-file=jwks.json="$A0_STATE_DIR/k4/jwks.json"
k -n egret-fake create secret generic fake-egret-keys \
  --from-file=engine.pem="$A0_STATE_DIR/k4/engine.pem" --from-file=airflow.pem="$A0_STATE_DIR/k4/egret-1.pem"
k apply -f "$DIR/manifests/k4/fake-egret.yaml"
k -n egret-fake rollout status deploy/fake-egret --timeout=180s
for env in shop-prod shop-staging; do publish "$env" r-0001; point "$env" r-0001; done

say "identities, policies and bundles of both instances"
apply_for() { # apply_for a|b <manifest>
  if [ "$1" = a ]; then cat "$2"; else b "$2"; fi
}
component_patch() { # component_patch <component> <environment>
  sed "s/__CONTAINER__/$1/; s/__PARSE_PROBE__/$([ "$1" = dag-processor ] && echo "$2")/" "$DIR/manifests/k4/component-patch.yaml"
}
for i in a b; do
  env=$([ "$i" = a ] && echo shop-prod || echo shop-staging)
  for f in identities worker-egress worker-pod; do apply_for "$i" "$DIR/manifests/k4/$f.yaml" | k apply -f -; done
  for f in k3/airflow-env-patch k4/airflow-env-patch; do
    k -n "af-$i" patch configmap airflow-env --patch "$(apply_for "$i" "$DIR/manifests/$f.yaml" | sed "s/\"prod\"/\"$env\"/")"
  done
  for d in dag-processor triggerer; do
    k -n "af-$i" patch "deploy/airflow-$d" --patch "$(component_patch "$d" "$env")"
  done
  k -n "af-$i" rollout restart deploy/airflow-api-server deploy/airflow-scheduler deploy/airflow-dag-processor deploy/airflow-triggerer
  for d in api-server scheduler dag-processor triggerer; do
    k -n "af-$i" rollout status "deploy/airflow-$d" --timeout=420s
  done
  forward "$i"
done
for i in a b; do
  for _ in $(seq 60); do
    [ "$(get "$i" "/api/v2/dags/${K4_DAG:-k4_probe}" | json 'd["is_stale"]')" = False ] && break
    sleep 3
  done
  expect "probe_dag_is_parsed_in_$i" False "$(get "$i" "/api/v2/dags/${K4_DAG:-k4_probe}" | json 'd["is_stale"]')"
done
# k4_trino.sh sources this file for everything above: the two instances, Egret, the helpers.
[ -z "${K4_SETUP_ONLY:-}" ] || return 0

# ------------------------------------------------------- the riskiest assumption first
say "are hostname and bundle version set when a task pod fetches?"
trigger a first "$HOLD"
for t in boundary retried templated; do expect "a_${t}_runs" success "$(wait_ti a first "$t" 420)"; done
for n in 0 1; do expect "a_mapped_${n}_runs" success "$(wait_ti a first "mapped/$n" 420)"; done
pins "first try, retry and mapped tasks"
publish shop-prod r-0002
point shop-prod r-0002
sleep 15
expect clear_one_task 200 "$(write a POST /api/v2/dags/k4_probe/clearTaskInstances \
  '{"dry_run":false,"dag_run_id":"first","task_ids":["boundary"],"only_failed":false,"run_on_latest_version":false}')"
sleep 5
expect cleared_task_runs success "$(wait_ti a first boundary 420)"
expect cleared_task_ran_its_release r-0001 "$(xcom a first boundary 'v["release"]')"
pins "with the cleared task, pointer on r-0002"

# ------------------------------------------------------------------------------ boundary
say "what a task reaches, from both instances"
trigger b first 0
expect b_boundary_runs success "$(wait_ti b first boundary 420)"
for i in a b; do
  for row in own_token=200 own_release=200 own_connection=200 other_token=403 other_connection=403 \
    other_release=403 own_api=open other_api=closed own_db=closed other_db=closed kubernetes_api=closed; do
    expect "${i}_${row%=*}" "${row#*=}" "$(xcom "$i" first boundary "v['${row%=*}']")"
  done
done

say "the other instance from a pod without the worker's egress rule"
connects() { # connects <host> <port>: from instance a's Dag processor
  k -n af-a exec deploy/airflow-dag-processor -- python3 -c \
    "from egret_spike import probe; print(probe.reach('$1', $2))"
}
expect processor_reaches_own_db_control open "$(connects postgres.af-db.svc 5432)"
expect processor_cannot_reach_other_db closed "$(connects postgres.af-b-db.svc 5432)"
expect processor_cannot_reach_other_api closed "$(connects airflow-api-server.af-b.svc 8080)"
expect processor_reaches_kubernetes_api_control open "$(connects kubernetes.default.svc 443)"

say "pod tokens of the real cluster, refusals beside their controls"
holder() {
  cat <<YAML
apiVersion: v1
kind: Pod
metadata: {name: k4-holder, namespace: af-a, labels: {app: k4-holder}}
spec:
  serviceAccountName: airflow-worker
  automountServiceAccountToken: false
  containers:
    - {name: c, image: $IMAGE, imagePullPolicy: Never, command: [sleep, "3600"]}
YAML
}
holder | k apply -f -
k -n af-a wait --for=condition=Ready pod/k4-holder --timeout=120s
bound() { # bound <service account> <pod> <audience>
  k -n af-a create token "$1" --audience "$3" --duration 600s --bound-object-kind Pod --bound-object-name "$2"
}
processor_pod=$(k -n af-a get pods -l app=airflow-dag-processor -o jsonpath='{.items[0].metadata.name}')
ask() { # ask <token>: status of /broker/token; the token travels on stdin, never in arguments
  printf 'Authorization: Bearer %s' "$1" | k -n af-a exec -i "deploy/airflow-dag-processor" -- \
    curl -s -m 15 -o /dev/null -w '%{http_code}' -H @- -d '{"environment":"shop-prod"}' "$EGRET/broker/token"
}
worker_token=$(bound airflow-worker k4-holder egret-broker)
issued=$SECONDS
expect real_worker_token_works 200 "$(ask "$worker_token")"
expect wrong_audience_is_refused 401 "$(ask "$(bound airflow-worker k4-holder egret-other)")"
expect other_service_account_is_refused 401 "$(ask "$(bound airflow-dag-processor "$processor_pod" egret-broker)")"

say "parse time and triggerer"
# The processor writes what parsing prints to its per-file logs, not always to stdout.
parsed=$(k -n af-a exec deploy/airflow-dag-processor -- \
  sh -c 'grep -rhoE "K4_PARSE_PROBE token=[a-z0-9_]+ release=[a-z0-9_]+" /opt/airflow/logs 2>/dev/null; true')
parsed="$parsed
$(k -n af-a logs deploy/airflow-dag-processor --since=20m)"
has parse_code_gets_no_engine_token 'K4_PARSE_PROBE token=401 ' "$parsed"
has parse_code_reads_releases_control 'K4_PARSE_PROBE .*release=200' "$parsed"
lacks parse_code_never_got_a_token 'K4_PARSE_PROBE token=200' "$parsed"
expect deferred_task_runs success "$(wait_ti a first deferred 300)"
expect triggerer_gets_no_engine_token 401 "$(xcom a first deferred 'v["token"]')"
expect triggerer_reads_releases_control 200 "$(xcom a first deferred 'v["release"]')"

say "connection: the password in the log and in rendered fields"
trigger a secrets 0
log=""
for _ in $(seq 100); do
  for pod in $(k -n af-a get pods -l app=airflow-worker -o name | grep connection || true); do
    log=$(k -n af-a logs "$pod" 2>/dev/null || true)
  done
  grep -q K4_STATIC <<<"$log" && break
  sleep 2
done
# Read now: without remote logging the UI has a task's log only while its pod runs.
ui_log=$(get a /api/v2/dags/k4_probe/dagRuns/secrets/taskInstances/connection/logs/1 || true)
python3 -I "$DIR/lib/k4_redact.py" <<<"$ui_log" >"$A0_OUT/k4-connection-ui.log"
measure "tokens in the same task's log in the UI, by audience: $(python3 -I "$DIR/lib/k4_redact.py" --count <<<"$ui_log")"
has ui_log_shows_the_masked_password "$MASKED" "$ui_log"
# Log lines only: the answer also carries the API's paging cursor, signed JSON that starts eyJ.
lacks no_token_in_the_ui_log "$TOKEN_TEXT" "$(json 'json.dumps(d["content"])' <<<"$ui_log")"
python3 -I "$DIR/lib/k4_redact.py" <<<"$log" >"$A0_OUT/k4-connection-pod.log"
measure "tokens in the connection pod's log, by audience: $(python3 -I "$DIR/lib/k4_redact.py" --count <<<"$log")"
has password_is_masked_in_the_log "$MASKED" "$log"
lacks no_token_in_the_task_log "$TOKEN_TEXT" "$log"
# The exact values: the token this pod received, and the canary that is not a JWT.
token=$(k -n af-a exec "${pod:-none}" -c base -- cat /tmp/k4-token || true)
static=$(json 'd["connections"]["shop-prod"]["egret_static"]["password"]' <"$A0_STATE_DIR/k4/identity.json")
expect the_pod_received_a_jwt 2 "$(tr -cd . <<<"$token" | wc -c)"
for where in pod ui; do
  text=$([ "$where" = pod ] && printf %s "$log" || printf %s "$ui_log")
  absent "exact_token_is_not_in_the_${where}_log" "$token" "$text"
  absent "exact_token_signature_is_not_in_the_${where}_log" "${token##*.}" "$text"
  has "static_password_is_masked_in_the_${where}_log" 'K4_STATIC password=\*\*\*' "$text"
  absent "exact_static_password_is_not_in_the_${where}_log" "$static" "$text"
done
expect templated_task_runs success "$(wait_ti a secrets templated 300)"
rendered=$(ti a secrets templated | json 'json.dumps(d["rendered_fields"])')
has rendered_field_is_masked '\*\*\*' "$rendered"
lacks no_token_in_rendered_fields 'eyJ' "$rendered"
egrets=$(egret_log)
lacks no_token_in_egrets_log 'eyJ' "$egrets"
absent exact_static_password_is_not_in_egrets_log "$static" "$egrets"

# ------------------------------------------------------------------------------ decision 2
say "Dag processor and triggerer without what they did not need offline"
old_processor=$(k -n af-a get pods -l app=airflow-dag-processor -o name)
k -n af-a set env deploy/airflow-dag-processor AIRFLOW__API__SECRET_KEY= AIRFLOW__CORE__FERNET_KEY=
k -n af-a set env deploy/airflow-triggerer AIRFLOW__API__SECRET_KEY=
for d in dag-processor triggerer; do
  k -n af-a rollout status "deploy/airflow-$d" --timeout=420s || measure "reduced secrets: $d did not roll out"
done
k -n af-a wait --for=delete "$old_processor" --timeout=180s || fail old_processor_is_gone
# shellcheck disable=SC2016 # the variables are the pod's
expect processor_has_neither_fernet_key_nor_api_secret 0 "$(k -n af-a exec deploy/airflow-dag-processor -- \
  sh -c 'printf %s "$AIRFLOW__CORE__FERNET_KEY$AIRFLOW__API__SECRET_KEY" | wc -c')"
# A release the old processor never saw: only a fresh parse can put its tag in the database.
publish shop-prod r-0003
point shop-prod r-0003
tags=""
for _ in $(seq 60); do
  tags=$(get a /api/v2/dags/k4_probe | json '",".join(t["name"] for t in d["tags"])')
  [ "$tags" = r-0003 ] && break
  sleep 3
done
expect the_processor_parses_a_new_release_without_them r-0003 "$tags"
expect the_new_version_is_serialized True \
  "$(get a /api/v2/dags/k4_probe/dagVersions | json 'any(v["bundle_version"]=="r-0003" for v in d["dag_versions"])')"
expect the_new_release_has_no_import_error 0 "$(get a /api/v2/importErrors | json 'd["total_entries"]')"
trigger a reduced 0
for t in boundary deferred mapped/0 retried; do
  measure "reduced secrets, $t: $(wait_ti a reduced "$t" 420)"
done
measure "errors of the reduced processor and triggerer: $( (k -n af-a logs deploy/airflow-dag-processor; k -n af-a logs deploy/airflow-triggerer) | grep -c '\[error' || true)"

# ------------------------------------------------------------------------------ renewal
say "a task that holds ${HOLD}s asks again"
expect long_task_succeeds success "$(wait_ti a first long $((HOLD + 420)))"
expect long_task_token_was_renewed True "$(xcom a first long 'v["token_renewed"]')"
expect long_task_engine_token_after 200 "$(xcom a first long 'v["after"]["token"]')"
expect long_task_release_after 200 "$(xcom a first long 'v["after"]["release"]')"
while [ $((SECONDS - issued)) -lt 615 ]; do sleep 5; done
expect expired_pod_token_is_refused 401 "$(ask "$worker_token")"
fresh=$(bound airflow-worker k4-holder egret-broker)
expect fresh_pod_token_control 200 "$(ask "$fresh")"
k -n af-a delete pod k4-holder --wait=true --grace-period=1
measure "token of a deleted pod at the broker: HTTP $(ask "$fresh") (signature check: expected 200)"

egret_log >"$A0_OUT/k4-egret.log"
"$DIR/stack" status >"$A0_OUT/k4-status.json" || true
printf '\nK-4: %d check(s) failed\n' "$FAILS"
[ "$FAILS" = 0 ]
