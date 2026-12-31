#!/usr/bin/env bash
# K-4, run 2 on Trino: dbt in a worker pod with the broker's engine token, and a run that
# outlives it. Sets up the two instances of k4.sh (sourced; its identity checks do not run),
# starts Trino beside the cluster and tears everything down on exit (K4_KEEP_STACK=1 leaves
# the stack up). K4T_PARTS=short,long picks the parts. MEASURE lines never fail.
set -euo pipefail

if [ -z "${K4_TIMED:-}" ]; then
  exec env K4_TIMED=1 timeout --foreground --signal=TERM --kill-after=600 "${K4_TIMEOUT:-3600}" "$0" "$@" </dev/null
fi

PARTS="${K4T_PARTS:-short,long}"
export A0_OUT="${A0_OUT:-/tmp/egret-a0-results/trino}"
K4_SETUP_ONLY=1 K4_VARIANT=k4trino K4_DAG=k4_trino_whoami K4_LONG_LIFETIME=1200
# shellcheck source=k4.sh
. "$(cd "$(dirname "$0")" && pwd)/k4.sh"
# shellcheck source=lib/trino.sh
. "$DIR/lib/trino.sh"
TRINO=egret-a0-trino
T="$A0_STATE_DIR/k4/trino"
SERVER=https://trino.egret-engine.svc:8443
command rm -f "$A0_OUT"/case-*.log "$A0_OUT"/whoami-*.log

finish() {
  docker logs "$TRINO" >"$A0_OUT/trino.log" 2>&1 || true
  cleanup_k4
}
trap finish EXIT

# ------------------------------------------------------------------------------ the engine
[ "$(ci_state)" = idle ] || { echo "CI is running (or cannot be asked): stopping before Trino starts" >&2; exit 75; }
say "Trino beside the cluster"
trino_files "$T" "$A0_STATE_DIR/k4/engine.pem"
trino_start "$TRINO" "$T" "$DIR/manifests/trino/etc" --network kind -p 127.0.0.1:18443:8443
trino_wait "$TRINO"
ip=$(docker inspect -f '{{(index .NetworkSettings.Networks "kind").IPAddress}}' "$TRINO")
[ -n "$ip" ] || { echo "Trino has no address on the kind network" >&2; exit 1; }
at_ip() { sed "s/__TRINO_IP__/$ip/" "$@"; }
at_ip "$DIR/manifests/trino/k8s/service.yaml" | k apply -f -
for i in a b; do
  apply_for "$i" "$DIR/manifests/trino/k8s/worker-egress.yaml" | at_ip | k apply -f -
  k -n "af-$i" create configmap trino-ca --from-file=ca.crt="$T/ca.crt"
  apply_for "$i" "$DIR/manifests/k4/worker-pod.yaml" | python3 -I "$DIR/lib/k4_trino_pod.py" | k apply -f -
  # A finished pod keeps its log, where the second of each failure is.
  k -n "af-$i" patch configmap airflow-env --patch '{"data":{"AIRFLOW__KUBERNETES_EXECUTOR__DELETE_WORKER_PODS":"False"}}'
  k -n "af-$i" rollout restart deploy/airflow-scheduler
  k -n "af-$i" rollout status deploy/airflow-scheduler --timeout=420s
done

admin_token=$(python3 -I - "$A0_STATE_DIR/k4/engine.pem" <<'PY'
import sys, time, jwt
now = int(time.time())
print(jwt.encode({"sub": "admin", "aud": "trino", "iss": "egret-broker", "iat": now, "exp": now + 3600},
                 open(sys.argv[1]).read(), algorithm="RS256"))
PY
)
question() { # question <token> <sql> [user]: the JSON trino_query.py reads; the token stays off argv
  Q_TOKEN="$1" Q_SQL="$2" Q_USER="${3:-}" python3 -I -c \
    'import json,os; print(json.dumps({"token": os.environ["Q_TOKEN"], "sql": os.environ["Q_SQL"], "user": os.environ["Q_USER"] or None}))'
}
admin() { question "$admin_token" "$1" | python3 -I "$DIR/lib/trino_query.py" https://127.0.0.1:18443 "$T/ca.crt"; }
rows() { json 'json.dumps(d.get("rows", d))'; }
verdict() { json 'd["status"] if d["status"]=="ok" else d.get("code") or d.get("name")'; }

# ------------------------------------------------------------------------------ Airflow
tri() { # tri a|b <dag> <run> <hold>
  expect "trigger_$2_in_$1" 200 "$(write "$1" POST "/api/v2/dags/$2/dagRuns" \
    "{\"dag_run_id\":\"$3\",\"logical_date\":null,\"conf\":{\"hold\":$4}}")"
}
tif() { get "$1" "/api/v2/dags/$2/dagRuns/$3/taskInstances/dbt"; } # tif a|b <dag> <run>
wait_run() { # wait_run a|b <dag> <run> <seconds>
  local end=$((SECONDS + $4)) state=""
  while [ $SECONDS -lt $end ]; do
    state=$(tif "$1" "$2" "$3" | json 'd["state"]')
    case "$state" in success | failed) break ;; esac
    sleep 3
  done
  echo "${state:-none}"
}
pod_of() { k -n "af-$1" get pods -l "dag_id=$2" -o name | head -1; } # pod_of a|b <dag>
pod_log() { k -n "af-$1" logs "$(pod_of "$1" "$2")" -c base 2>/dev/null | python3 -I "$DIR/lib/k4_redact.py"; }

# ------------------------------------------------------------------------------ short
short_part() {
  local i env schema pod log raw ui token rendered xcoms n
  local -A raws uis tokens
  say "dbt in a worker pod, both environments"
  tri a k4_trino_whoami who 120
  tri b k4_trino_whoami who 120
  # Both pods hold at the same time and for a short while only: read the two before any wait.
  for i in a b; do
    raw=""
    for _ in $(seq 140); do
      pod=$(pod_of "$i" k4_trino_whoami || true)
      [ -z "$pod" ] || raw=$(k -n "af-$i" logs "$pod" -c base 2>/dev/null || true)
      grep -q K4_SCAN <<<"$raw" && break
      sleep 3
    done
    # Read while the pod holds: the UI has the log only then, and the token is in its /tmp.
    ui=$(get "$i" /api/v2/dags/k4_trino_whoami/dagRuns/who/taskInstances/dbt/logs/1 || true)
    token=$(k -n "af-$i" exec "${pod:-none}" -c base -- cat /tmp/k4-token || true)
    raws[$i]=$raw uis[$i]=$ui tokens[$i]=$token
  done
  for i in a b; do
    env=$([ "$i" = a ] && echo shop-prod || echo shop-staging)
    schema=${env/-/_}
    raw=${raws[$i]} ui=${uis[$i]} token=${tokens[$i]}
    python3 -I "$DIR/lib/k4_redact.py" <<<"$raw" >"$A0_OUT/whoami-$env.log"
    log=$(grep -E 'K4_' "$A0_OUT/whoami-$env.log" || true)
    printf '%s\n' "$log"
    expect "${env}_pod_received_a_jwt" 2 "$(tr -cd . <<<"$token" | wc -c)"
    has "${env}_dbt_succeeded_in_the_pod" 'K4_DBT end .*success=True' "$log"
    has "${env}_token_is_in_no_file_of_dbt" 'K4_SCAN files=[0-9]* with_token=0 dbt_log=True run_results=True' "$log"
    expect "${env}_task_succeeds" success "$(wait_run "$i" k4_trino_whoami who 300)"
    rendered=$(tif "$i" k4_trino_whoami who | json 'json.dumps(d["rendered_fields"])')
    xcoms=""
    for n in $(get "$i" /api/v2/dags/k4_trino_whoami/dagRuns/who/taskInstances/dbt/xcomEntries |
      json '" ".join(e["key"] for e in d["xcom_entries"])'); do
      xcoms="$xcoms $n=$(get "$i" "/api/v2/dags/k4_trino_whoami/dagRuns/who/taskInstances/dbt/xcomEntries/$n?deserialize=true" || echo UNREAD)"
    done
    lacks "${env}_every_xcom_was_read" UNREAD "$xcoms"
    measure "${env}: XCom entries of the dbt task: $(grep -o '"key":' <<<"$xcoms" | wc -l); rendered fields: ${#rendered} characters"
    for where in "task_log:$raw" "ui_log:$ui" "rendered_fields:${rendered:-empty}" "xcom:${xcoms:-empty}"; do
      absent "${env}_exact_token_is_not_in_the_${where%%:*}" "$token" "${where#*:}"
      absent "${env}_exact_token_signature_is_not_in_the_${where%%:*}" "${token##*.}" "${where#*:}"
    done
    expect "${env}_trino_runs_as_service_account" "[[\"svc_dbt_$schema\"]]" \
      "$(admin "SELECT who FROM memory.$schema.whoami" | rows)"
  done

  say "worker egress"
  holder() { # holder a|b
    cat <<YAML
apiVersion: v1
kind: Pod
metadata: {name: k4-holder, namespace: af-$1, labels: {app: airflow-worker}}
spec:
  serviceAccountName: airflow-worker
  automountServiceAccountToken: false
  containers:
    - {name: c, image: $IMAGE, imagePullPolicy: Never, command: [sleep, "1800"]}
YAML
  }
  for i in a b; do
    holder "$i" | k apply -f -
    k -n "af-$i" wait --for=condition=Ready pod/k4-holder --timeout=120s
  done
  k -n af-a exec -i k4-holder -- sh -c 'cat >/tmp/ca.crt' <"$T/ca.crt"
  reach() { k -n af-a exec "$1" -- python3 -c "from egret_spike import probe; print(probe.reach('$2', $3))"; }
  expect worker_reaches_trino_https open "$(reach k4-holder trino.egret-engine.svc 8443)"
  expect worker_cannot_reach_trino_http closed "$(reach k4-holder "$ip" 8080)"
  expect processor_reaches_trino_http_control open "$(reach deploy/airflow-dag-processor "$ip" 8080)"
  measure "a pod without the worker's rule (dag processor) reaching Trino 8443: $(reach deploy/airflow-dag-processor "$ip" 8443)"

  say "engine tokens from the broker, presented from instance a"
  engine_token() { # engine_token a|b <environment>: asked from that instance's pod
    k -n "af-$1" create token airflow-worker --audience egret-broker --duration 600s \
      --bound-object-kind Pod --bound-object-name k4-holder |
      sed 's/^/Authorization: Bearer /' |
      k -n "af-$1" exec -i k4-holder -- curl -s -m 15 -H @- -d "{\"environment\":\"$2\"}" "$EGRET/broker/token" |
      json 'd["token"]'
  }
  seen() { # seen <token> <sql> [user]: the verdict of one statement from instance a's pod
    question "$@" | k -n af-a exec -i k4-holder -- python3 -c "$(cat "$DIR/lib/trino_query.py")" "$SERVER" /tmp/ca.crt | verdict
  }
  local of_a of_b born sig bad read_a="SELECT who FROM memory.shop_prod.whoami" read_b="SELECT who FROM memory.shop_staging.whoami"
  of_a=$(engine_token a shop-prod)
  born=$SECONDS
  of_b=$(engine_token b shop-staging)
  expect a_token_reads_its_schema ok "$(seen "$of_a" "$read_a")"
  expect a_token_is_refused_the_other_schema PERMISSION_DENIED "$(seen "$of_a" "$read_b")"
  expect b_token_reads_its_schema ok "$(seen "$of_b" "$read_b")"
  expect b_token_from_a_is_refused_the_schema_of_a PERMISSION_DENIED "$(seen "$of_b" "$read_a")"
  expect b_token_cannot_create_in_the_schema_of_a PERMISSION_DENIED \
    "$(seen "$of_b" "CREATE TABLE memory.shop_prod.planted AS SELECT 1 AS x")"
  measure "b's token naming a's user: $(seen "$of_b" "$read_a" svc_dbt_shop_prod)"
  lacks b_token_naming_the_user_of_a_reads_nothing '^ok$' "$(seen "$of_b" "$read_a" svc_dbt_shop_prod)"
  sig=${of_a##*.}
  bad="${of_a%.*}.$([ "${sig:0:1}" = A ] && echo B || echo A)${sig:1}"
  expect wrong_token_is_refused 401 "$(seen "$bad" "$read_a")"
  expect no_token_is_refused 401 "$(seen "" "$read_a")"
  while [ $((SECONDS - born)) -lt 125 ]; do sleep 5; done
  expect expired_token_is_refused 401 "$(seen "$of_a" "$read_a")"
  expect fresh_token_control ok "$(seen "$(engine_token a shop-prod)" "$read_a")"
  k -n af-a delete pod k4-holder --wait=false --grace-period=1
  k -n af-b delete pod k4-holder --wait=false --grace-period=1
}

# ------------------------------------------------------------------------------ long
long_part() {
  local c i dag name state log
  # CI has right of way, and this part is the long one.
  [ "$(ci_state)" = idle ] || { echo "CI is running (or cannot be asked): stopping before the long runs" >&2; exit 75; }
  say "long runs with a 120 s engine token: a, b beside c"
  tri a k4_trino_one long 0
  tri a k4_trino_steps long 0
  tri b k4_trino_steps_long long 0
  sleep 150
  measure "while the three run: node $("$DIR/stack" status | json '"%.1f GB used, %.1f GB peak" % (d["used_bytes"]/2**30, d["peak_bytes"]/2**30)'); Trino $(docker stats --no-stream --format '{{.MemUsage}} {{.CPUPerc}}' "$TRINO")"
  for c in a:a:k4_trino_one b:a:k4_trino_steps c:b:k4_trino_steps_long; do
    IFS=: read -r name i dag <<<"$c"
    state=$(wait_run "$i" "$dag" long 900)
    pod_log "$i" "$dag" >"$A0_OUT/case-$name.log" || true
    log=$(grep -E 'K4_' "$A0_OUT/case-$name.log" || true)
    printf -- '-- case %s\n%s\n' "$name" "$log"
    measure "case $name: task $state, $(tif "$i" "$dag" long | json '"%.1f s, try %s" % (d["duration"] or 0, d["try_number"])')"
    has "case_${name}_token_is_in_no_file_of_dbt" 'K4_SCAN files=[0-9]* with_token=0 dbt_log=True run_results=True' "$log"
    lacks "case_${name}_no_token_in_the_task_log" "$TOKEN_TEXT" "$(k -n "af-$i" logs "$(pod_of "$i" "$dag")" -c base 2>/dev/null)"
    if [ "$name" = c ]; then
      expect case_c_succeeds success "$state"
      expect case_c_built_every_model '[[12]]' \
        "$(admin "SELECT count(*) FROM memory.information_schema.tables WHERE table_schema='shop_staging' AND table_name LIKE 'step%'" | rows)"
    fi
  done
  measure "tables of shop_prod after a and b: $(admin "SELECT table_name FROM memory.information_schema.tables WHERE table_schema='shop_prod' ORDER BY 1" | rows)"
  measure "statements of the service accounts by state: $(admin "SELECT \"user\", state, error_type, count(*) FROM system.runtime.queries WHERE \"user\" LIKE 'svc%' GROUP BY 1,2,3 ORDER BY 1,2" | rows)"
}

case ",$PARTS," in *,short,*) short_part ;; esac
case ",$PARTS," in *,long,*) long_part ;; esac

egret_log >"$A0_OUT/k4-egret.log"
lacks no_token_in_egrets_log 'eyJ' "$(egret_log)"
lacks no_token_in_trinos_log 'eyJ[A-Za-z0-9._-]' "$(docker logs "$TRINO" 2>&1)"
"$DIR/stack" status >"$A0_OUT/k4-status.json" || true
measure "node at the end: $(json '"%.1f GB peak of %.0f" % (d["peak_bytes"]/2**30, d["cap_bytes"]/2**30)' <"$A0_OUT/k4-status.json")"
printf '\nK-4 on Trino: %d check(s) failed\n' "$FAILS"
[ "$FAILS" = 0 ]
