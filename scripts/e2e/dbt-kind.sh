#!/usr/bin/env bash
# End-to-end check of dbt Studio on a real Kubernetes (kind + Calico): launcher=kubernetes,
# 2 egret replicas, NetworkPolicy enforced. Manual by design (about 10 min once images exist);
# see scripts/e2e/README.md. Needs: docker, kind, helm, kubectl, curl, jq, openssl.
#
#   scripts/e2e/dbt-kind.sh up       cluster + CNI + images + chart + fake Trino + seed data
#   scripts/e2e/dbt-kind.sh verify   run every check, print PASS/FAIL per item (exit 1 on a FAIL)
#   scripts/e2e/dbt-kind.sh volumes  only the working-copy (PVC) checks of section 9 (~13 min: waits for the reaper)
#   scripts/e2e/dbt-kind.sh jobs     one job `build` in a Kubernetes job pod (dbt.jobExecutor=kubernetes), asserts success (~3 min on a cluster that is up)
#   scripts/e2e/dbt-kind.sh down     delete the cluster
#   scripts/e2e/dbt-kind.sh all      up, verify, down (down also on failure)
#   JOBS=1 scripts/e2e/dbt-kind.sh up   the same cluster with the job executor on (jobs needs it)
#
# Env: CLUSTER (egret-dbt-e2e), SKIP_BUILD=1 (reuse egret-backend:dev / egret-dbt:dev),
#      DBT_REPO_URL (public https git repo with a dbt project; default: dbt-labs/jaffle_shop),
#      CALICO_VERSION (v3.29.3), KEEP=1 (`all` keeps the cluster).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT"
CLUSTER="${CLUSTER:-egret-dbt-e2e}"
CALICO_VERSION="${CALICO_VERSION:-v3.29.3}"
DBT_REPO_URL="${DBT_REPO_URL:-https://github.com/dbt-labs/jaffle_shop.git}"
NS=egret
ENG_NS=egret-engines
DBT_NS=egret-dbt
CTX="kind-$CLUSTER"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/dbt-kind-e2e.XXXXXX")"
KUBECONFIG="$WORK/kubeconfig"; export KUBECONFIG
ADMIN_EMAIL="admin@egret.local"; ADMIN_PASSWORD='Admin12345!'   # chart's public dev defaults
PF_PIDS=()
FAILS=0

k() { kubectl --context "$CTX" "$@"; }
say() { printf '\n== %s\n' "$*"; }
pass() { printf 'PASS  %s\n' "$*"; }
fail() { printf 'FAIL  %s\n' "$*"; FAILS=$((FAILS + 1)); }
check() { # check "name" cmd...  (cmd succeeds = PASS)
  local n="$1"; shift
  if "$@" >"$WORK/last.out" 2>&1; then pass "$n"; else fail "$n"; sed 's/^/      /' "$WORK/last.out" | tail -15; fi
}
cleanup() {
  for p in ${PF_PIDS[@]+"${PF_PIDS[@]}"}; do kill "$p" 2>/dev/null || true; done
  [ -n "${HB_PID:-}" ] && kill "$HB_PID" 2>/dev/null || true
  wait 2>/dev/null || true
  rm -rf "$WORK"
}
trap cleanup EXIT

wait_for() { # wait_for <seconds> <desc> cmd...
  local t="$1" d="$2"; shift 2
  local end=$((SECONDS + t))
  until "$@" >/dev/null 2>&1; do
    [ $SECONDS -lt $end ] || { echo "timeout waiting for: $d" >&2; return 1; }
    sleep 3
  done
}

psql() { k -n "$NS" exec -i deploy/postgres -- psql -U "${PGUSER:-egret}" -d "${PGDB:-egret}" -qtAX "$@"; }

# ---------------------------------------------------------------------------------------- up
up() {
  command -v kind helm kubectl docker jq openssl curl >/dev/null
  if ! kind get clusters 2>/dev/null | grep -qx "$CLUSTER"; then
    say "kind cluster $CLUSTER (default CNI off: kindnet does not enforce NetworkPolicy)"
    kind create cluster --name "$CLUSTER" --config deploy/k8s/kind-dbt.yaml --kubeconfig "$KUBECONFIG"
  else
    kind export kubeconfig --name "$CLUSTER" --kubeconfig "$KUBECONFIG"
  fi
  say "Calico $CALICO_VERSION"
  curl -fsSL "https://raw.githubusercontent.com/projectcalico/calico/$CALICO_VERSION/manifests/calico.yaml" |
    sed 's|# - name: CALICO_IPV4POOL_CIDR|- name: CALICO_IPV4POOL_CIDR|; s|#   value: "192.168.0.0/16"|  value: "10.244.0.0/16"|' |
    k apply -f - >/dev/null
  k -n kube-system rollout status ds/calico-node --timeout=300s
  k wait --for=condition=Ready node --all --timeout=300s

  if [ "${SKIP_BUILD:-}" != 1 ]; then
    say "images"
    docker build -f deploy/docker/backend.Dockerfile -t egret-backend:dev .
    docker build -t egret-dbt:dev dbt-image
  fi
  # Local images load directly; public ones are pulled by the node itself (`kind load` fails on
  # multi-platform images with "content digest not found").
  kind load docker-image egret-backend:dev egret-dbt:dev --name "$CLUSTER"
  local node="$CLUSTER-control-plane"
  for i in postgres:16 valkey/valkey:8-alpine rustfs/rustfs:1.0.1 amazon/aws-cli:2.37.9 python:3.12-slim \
    ghcr.io/egret-data/egret-frontend:edge; do
    docker exec "$node" crictl pull "$i" >/dev/null
  done

  say "helm install (dbt on, launcher=kubernetes, 2 replicas)"
  helm upgrade --install egret deploy/helm/egret -n "$NS" --create-namespace \
    -f deploy/k8s/values-dbt-e2e.yaml ${JOBS:+--set dbt.jobExecutor=kubernetes} --wait --timeout 10m

  say "fake Trino (TLS, in $ENG_NS)"
  openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=fake-trino" \
    -keyout "$WORK/tls.key" -out "$WORK/tls.crt" 2>/dev/null
  k -n "$ENG_NS" create secret tls fake-trino-tls --cert="$WORK/tls.crt" --key="$WORK/tls.key" \
    --dry-run=client -o yaml | k apply -f - >/dev/null
  k apply -f deploy/k8s/dbt-e2e-fake-trino.yaml
  k -n "$ENG_NS" rollout status deploy/fake-trino --timeout=180s
}

# ------------------------------------------------------------------------------- api helpers
pods() { k -n "$NS" get pods -l app=egret -o jsonpath='{.items[*].metadata.name}'; }

forward() { # forward <pod> <localport>
  k -n "$NS" port-forward "pod/$1" "$2:8080" >"$WORK/pf-$2.log" 2>&1 &
  PF_PIDS+=($!)
  wait_for 30 "port-forward $1" curl -fs "http://127.0.0.1:$2/healthz" ||
    wait_for 10 "port-forward $1" curl -s -o /dev/null "http://127.0.0.1:$2/"
}

# api <port> <METHOD> <path> [json]  -> prints "<status> <body>"; uses the cookie jar of <port>
api() {
  local port="$1" m="$2" path="$3" body="${4:-}"
  local jar="$WORK/jar"; local csrf
  csrf="$(awk '$6=="egret_csrf"||$6=="csrf"{print $7}' "$jar" 2>/dev/null | tail -1)"
  curl -s -b "$jar" -c "$jar" -o "$WORK/body" -w '%{http_code}' -X "$m" \
    -H 'content-type: application/json' ${csrf:+-H "x-egret-csrf: $csrf"} \
    ${body:+--data "$body"} "http://127.0.0.1:$port$path" | tr -d '\n'
  printf ' '; cat "$WORK/body"; echo
}
status_of() { awk '{print $1}'; }

login() { # login <port>
  curl -fs -c "$WORK/jar" -H 'content-type: application/json' \
    --data "{\"email\":\"$ADMIN_EMAIL\",\"password\":\"$ADMIN_PASSWORD\"}" \
    "http://127.0.0.1:$1/api/auth/login" >/dev/null
}

# ---------------------------------------------------------------------------------- seed data
# A session needs a Ranger-enforced engine (personal-schema provisioner). There is no Ranger in
# this cluster, so the rows an engine setup would leave are inserted by SQL and a heartbeat loop
# stands in for the Ranger plugin that confirms the policy version (policy.ranger_plugin_downloads).
seed() {
  say "seed: workspace, fake Ranger engine, catalog, dbt project"
  local port="$1"
  login "$port"
  local ws
  ws="$(api "$port" POST /api/admin/workspaces '{"slug":"e2e","name":"E2E"}')"
  WS_ID="$(echo "${ws#* }" | jq -r .id)"
  [ "$WS_ID" != null ] || { echo "workspace: $ws" >&2; return 1; }
  psql <<SQL
INSERT INTO workspace_features (workspace_id, feature, enabled) VALUES ('$WS_ID', 'dbt', true)
  ON CONFLICT (workspace_id, feature) DO UPDATE SET enabled = true;
INSERT INTO policy.authz_service_defs (id, name, def_jsonb) VALUES (7700001, 'trino', '{}'::jsonb) ON CONFLICT DO NOTHING;
WITH svc AS (
  INSERT INTO policy.authz_services (name, type, mechanism) VALUES ('e2e-svc', 'trino', 'ranger') RETURNING id),
eng AS (
  INSERT INTO engine_mgmt.engines (name, type, namespace, spec, authz_service_id)
  SELECT 'e2e-eng', 'trino', '$ENG_NS', '{"trinoConfig":{"delegationMode":"jwt"}}'::jsonb, id FROM svc RETURNING id),
sc AS (
  INSERT INTO storage.storage_connections (name, region, bucket, access_key) VALUES ('e2e-sc','us-east-1','b','AKIATEST') RETURNING id),
wh AS (
  INSERT INTO catalog.warehouses (name, workspace_id, storage_conn_id) SELECT 'e2e_wh', '$WS_ID', id FROM sc RETURNING id),
cat AS (
  INSERT INTO registry.catalogs (name, kind, config, warehouse_id)
  SELECT 'dbt_dev', 'iceberg', jsonb_build_object('metastore', jsonb_build_object('type','egret','warehouse_id', id::text)), id FROM wh RETURNING id),
att AS (
  INSERT INTO registry.engine_catalog_attachments (engine_id, catalog_id) SELECT eng.id, cat.id FROM eng, cat)
INSERT INTO query.databases (name, engine, host, port, workspace_id, engine_id, options)
SELECT 'e2e-db', 'trino', 'fake-trino.$ENG_NS.svc', 8443, '$WS_ID', eng.id,
       '{"http_scheme":"https","verify":false}'::jsonb FROM eng;
SQL
  # Heartbeat of the pretend Ranger plugin: it "holds" whatever policy version is current.
  ( while true; do
      psql -c "INSERT INTO policy.ranger_plugin_downloads (service_id, plugin_id, kind, last_known_version, served_version, at)
               SELECT s.id, 'e2e-plugin', 'policies', s.policy_version, s.policy_version, now() FROM policy.authz_services s WHERE s.name='e2e-svc'
               ON CONFLICT (service_id, plugin_id, kind) DO UPDATE SET last_known_version=EXCLUDED.last_known_version,
               served_version=EXCLUDED.served_version, at=now()" >/dev/null 2>&1
      sleep 5
    done ) &
  HB_PID=$!
  DB_ID="$(psql -c "SELECT id FROM query.databases WHERE name='e2e-db'")"
  local body
  body="$(jq -nc --arg r "$DBT_REPO_URL" --arg d "$DB_ID" \
    '{name:"Shop",repo_url:$r,engine_database_id:$d,dev_catalog:"dbt_dev"}')"
  local pr; pr="$(api "$port" POST "/api/ws/e2e/dbt/projects" "$body")"
  PROJECT_ID="$(echo "${pr#* }" | jq -r .id)"
  [ "$PROJECT_ID" != null ] || { echo "project: $pr" >&2; return 1; }
  echo "workspace=$WS_ID project=$PROJECT_ID"
}

# ------------------------------------------------------------------------------------ verify
jqe() { jq -e "$@"; }   # exit 1 when the expression is false/null

wait_state() { # wait_state <port> <state> [secs]
  local end=$((SECONDS + ${3:-120}))
  while [ $SECONDS -lt $end ]; do
    s="$(curl -s -b "$WORK/jar" "http://127.0.0.1:$1$SESSION" | jq -r .state)"
    [ "$s" = "$2" ] && return 0
    sleep 3
  done
  return 1
}

start_session() { # start_session <port>
  api "$1" POST "$SESSION" >/dev/null
  wait_state "$1" ready 180
}

code() { api "$@" | awk '{print $1}'; }   # status code only

# blocked <pod-or-probe> <ns> host:port...   prints OPEN/BLOCKED lines (python socket, 4 s)
probe() { # probe <ns> <pod> host:port...
  local ns="$1" pod="$2"; shift 2
  k -n "$ns" exec -i "$pod" -- python - "$@" <<'PY'
import socket, sys
for t in sys.argv[1:]:
    h, p = t.rsplit(":", 1)
    try:
        socket.create_connection((h, int(p)), timeout=4).close(); print("OPEN   ", t)
    except Exception as e:
        print("BLOCKED", t, type(e).__name__)
PY
}

no_dbt_pods() { [ -z "$(k -n "$DBT_NS" get pods -l app=egret-dbt --no-headers 2>/dev/null)" ]; }
inv_status() { psql -c "select status from dbt.invocations where id='$1'"; }
inv_running() { [ "$(inv_status "$1")" = running ]; }
inv_done() { [ "$(inv_status "$1")" != running ]; }

session_pod() { k -n "$DBT_NS" get pods -l app=egret-dbt -o jsonpath='{.items[0].metadata.name}'; }

verify() {
  command -v jq >/dev/null
  local pods_arr; read -r -a pods_arr <<<"$(pods)"
  [ "${#pods_arr[@]}" -eq 2 ] || { echo "expected 2 egret replicas, got ${#pods_arr[@]}" >&2; return 1; }
  PA="${pods_arr[0]}"; PB="${pods_arr[1]}"
  forward "$PA" 18081; forward "$PB" 18082
  seed 18081 || return 1
  SESSION="/api/ws/e2e/dbt/projects/$PROJECT_ID/session"
  local S="/api/ws/e2e/dbt/projects/$PROJECT_ID/session"

  say "1. session pod: labels, securityContext, limits"
  start_session 18081 || { fail "session did not become ready"; return 1; }
  local pod json; pod="$(session_pod)"; json="$(k -n "$DBT_NS" get pod "$pod" -o json)"
  check "labels app=egret-dbt, managed-by=egret, volume + session annotation" \
    jqe '.metadata.labels.app=="egret-dbt" and .metadata.labels["managed-by"]=="egret" and (.metadata.labels["egret.io/volume"]|length>0) and (.metadata.annotations["egret.io/session"]|length>0)' <<<"$json"
  check "restricted securityContext (non-root, RuntimeDefault, no caps, read-only rootfs, no SA token)" \
    jqe '.spec.securityContext.runAsNonRoot==true and .spec.securityContext.seccompProfile.type=="RuntimeDefault" and .spec.containers[0].securityContext.allowPrivilegeEscalation==false and .spec.containers[0].securityContext.capabilities.drop==["ALL"] and .spec.containers[0].securityContext.readOnlyRootFilesystem==true and .spec.automountServiceAccountToken==false' <<<"$json"
  check "resources equal the chart's dbt.pod.resources (cpu 2 / 2Gi limit, 250m / 512Mi request)" \
    jqe '.spec.containers[0].resources=={"limits":{"cpu":"2","memory":"2Gi"},"requests":{"cpu":"250m","memory":"512Mi"}}' <<<"$json"

  say "1b. mTLS to the session pod (dbt.pod.tls.mode=required, #961)"
  local sname; sname="$(jq -r '.spec.volumes[] | select(.name=="tls") | .secret.secretName' <<<"$json")"
  check "chart CA Secret egret-dbt-ca is in the release namespace and never in $DBT_NS" \
    bash -c 'kubectl --context "$0" -n "$1" get secret egret-dbt-ca && ! kubectl --context "$0" -n "$2" get secret egret-dbt-ca' "$CTX" "$NS" "$DBT_NS"
  check "readiness is an exec probe (egret_dbt_server.probe) on both containers, and both are ready" \
    jqe '([.spec.containers[] | .readinessProbe.exec.command | join(" ") | test("egret_dbt_server.probe")] | all) and ([.status.containerStatuses[].ready] | all)' <<<"$json"
  check "TLS volume projects only tls.crt/tls.key/ca.crt, mode 0440" \
    jqe '[.spec.volumes[] | select(.name=="tls") | .secret | (.defaultMode==288 and ([.items[].key]|sort)==["ca.crt","tls.crt","tls.key"])] == [true]' <<<"$json"
  check "pod fsGroup is 1000" jqe '.spec.securityContext.fsGroup==1000' <<<"$json"
  check "/etc/egret-tls is mounted read-only in both containers" \
    jqe '[.spec.containers[] | .volumeMounts[] | select(.mountPath=="/etc/egret-tls") | .readOnly] == [true,true]' <<<"$json"
  check "the session Secret has tls.crt, tls.key, ca.crt and no CA key" \
    jqe '(.data|keys) as $k | ($k|index("tls.key")) != null and ($k|index("ca.crt")) != null and ($k|index("ca.key"))==null' < <(k -n "$DBT_NS" get secret "$sname" -o json)
  check "files on the mount are mode 440, group 1000" \
    grep -qx '440 1000 440 1000' < <(k -n "$DBT_NS" exec "$pod" -c dbt -- sh -c 'echo $(stat -L -c "%a %g" /etc/egret-tls/tls.key /etc/egret-tls/ca.crt)')
  check "the pod does not answer plain http" \
    bash -c '! kubectl --context "$0" -n "$1" exec "$2" -c dbt -- python -c "import urllib.request; urllib.request.urlopen(\"http://127.0.0.1:8080/healthz\", timeout=4)"' "$CTX" "$DBT_NS" "$pod"

  say "2. proxy through BOTH replicas (the creator and the one that did not start it)"
  for port in 18081 18082; do
    check "files via :$port" test "$(code $port GET "$S/files")" = 200
    check "compile via :$port" test "$(code $port POST "$S/compile" '{"sql":"select 1 as x"}')" = 200
    check "preview via :$port (rows from the in-cluster fake Trino over TLS)" test "$(code $port POST "$S/preview" '{"sql":"select 1 as x"}')" = 200
  done

  say "3. NetworkPolicy (Calico enforces it)"
  local ip kapi out
  ip="$(k -n "$DBT_NS" get pod "$pod" -o jsonpath='{.status.podIP}')"
  kapi="$(k get svc kubernetes -o jsonpath='{.spec.clusterIP}')"
  out="$(probe "$DBT_NS" "$pod" postgres.$NS.svc:5432 egret.$NS.svc:8080 valkey.$NS.svc:6379 rustfs.$NS.svc:9000 \
    "$kapi:443" fake-trino.$ENG_NS.svc:8443 github.com:443)"
  echo "$out" | sed 's/^/      /'
  for t in postgres.$NS.svc:5432 egret.$NS.svc:8080 valkey.$NS.svc:6379 rustfs.$NS.svc:9000 "$kapi:443"; do
    check "session pod cannot reach $t" grep -q "^BLOCKED $t" <<<"$out"
  done
  check "session pod reaches the engine on 8443" grep -q "^OPEN *fake-trino" <<<"$out"
  check "session pod reaches the internet on 443 (git remotes)" grep -q "^OPEN *github.com" <<<"$out"
  for ns in default $NS $ENG_NS; do
    k -n "$ns" run probe --image=python:3.12-slim --image-pull-policy=IfNotPresent --restart=Never \
      --labels=app=probe --command -- sleep 600 >/dev/null
  done
  for ns in default $NS $ENG_NS; do
    k -n "$ns" wait --for=condition=Ready pod/probe --timeout=120s >/dev/null
    check "pod $ns/probe cannot reach the session pod" grep -q "^BLOCKED" < <(probe "$ns" probe "$ip:8080")
    k -n "$ns" delete pod probe --now >/dev/null
  done

  say "4. lazy adopt: the session was created through :18081; :18082 never launched it"
  check "replica B proxies (already shown above) and answers with the same working copy" \
    test "$(curl -s -b "$WORK/jar" "http://127.0.0.1:18082$S/files" | jq '.entries|length>0')" = true

  say "5. session pod deleted: 409, then recovery by starting again"
  k -n "$DBT_NS" delete pod "$pod" --now --wait=false >/dev/null
  sleep 5
  for port in 18081 18082; do
    check "409 session_not_ready via :$port" test "$(code $port GET "$S/files")" = 409
  done
  check "start again -> ready" start_session 18082
  for port in 18081 18082; do check "files via :$port after recovery" test "$(code $port GET "$S/files")" = 200; done

  say "6. restart an egret replica while a command runs (#968)"
  k -n "$ENG_NS" set env deploy/fake-trino DELAY=4 >/dev/null; k -n "$ENG_NS" rollout status deploy/fake-trino >/dev/null
  local inv before; before="$(session_pod)"
  # The replica that started the session owns it and follows its commands: it was started via
  # :18082 above, so that replica (PB) is the one killed while the command runs.
  inv="$(api 18082 POST "$S/invocations" '{"command":"debug"}' | sed 's/^[0-9]* //' | jq -r .id)"
  sleep 3
  check "command is running" inv_running "$inv"
  k -n "$NS" delete pod "$PB" --now --wait=false >/dev/null
  wait_for 90 "command reclaimed" inv_done "$inv" || true
  check "command ended (reclaimed: cancelled at its pod, not left running): $(inv_status "$inv")" inv_done "$inv"
  check "session still ready, pod untouched" test "$(curl -s -b "$WORK/jar" "http://127.0.0.1:18081$S" | jq -r .state)" = ready
  check "same session pod (not relaunched)" test "$(session_pod)" = "$before"
  check "proxy still works via the surviving replica" test "$(code 18081 GET "$S/files")" = 200
  k -n "$NS" rollout status deploy/egret --timeout=180s >/dev/null || true
  k -n "$ENG_NS" set env deploy/fake-trino DELAY=0 >/dev/null

  say "6b. adopt after a backend restart: the CA is read from the Secret again, the TLS pod is taken over, not relaunched"
  before="$(session_pod)"
  k -n "$NS" rollout restart deploy/egret >/dev/null
  k -n "$NS" rollout status deploy/egret --timeout=300s >/dev/null
  # the old replicas may still be listed while they terminate: take one that is not
  PA="$(k -n "$NS" get pods -l app=egret -o json | jq -r '[.items[] | select(.metadata.deletionTimestamp==null and .status.phase=="Running")][0].metadata.name')"
  wait_for 120 "new replica ready" k -n "$NS" wait --for=condition=Ready "pod/$PA" --timeout=5s
  for pf in "${PF_PIDS[@]}"; do kill "$pf" 2>/dev/null || true; done; PF_PIDS=()
  forward "$PA" 18081; login 18081
  check "same session pod after the restart (adopted, not relaunched)" test "$(session_pod)" = "$before"
  check "files through the new backend over mTLS" test "$(code 18081 GET "$S/files")" = 200
  check "session reports ready" test "$(curl -s -b "$WORK/jar" "http://127.0.0.1:18081$S" | jq -r .state)" = ready

  say "7. stop deletes the pod"
  api 18081 DELETE "$S" >/dev/null
  check "pod gone" wait_for 60 "pod deleted" no_dbt_pods
  check "state stopped" test "$(curl -s -b "$WORK/jar" "http://127.0.0.1:18081$S" | jq -r .state)" = stopped

  say "8. idle reaper (dbt.pod.idleMinutes=1)"
  helm upgrade egret deploy/helm/egret -n "$NS" -f deploy/k8s/values-dbt-e2e.yaml \
    --set dbt.pod.idleMinutes=1 --reuse-values --wait --timeout 8m >/dev/null
  pkill -f "port-forward pod/" || true
  read -r -a pods_arr <<<"$(pods)"; forward "${pods_arr[0]}" 18081
  login 18081
  start_session 18081
  check "pod removed by the reaper within ~3 min of idleness" wait_for 200 "reaped" no_dbt_pods
  check "state stopped" test "$(curl -s -b "$WORK/jar" "http://127.0.0.1:18081$S" | jq -r .state)" = stopped

  verify_volumes

  echo
  if [ "$FAILS" -eq 0 ]; then echo "ALL PASSED"; else echo "$FAILS FAILED"; return 1; fi
}

# ------------------------------------------------------------------ working copies (PVC) #979
pvc_json() { k -n "$DBT_NS" get pvc -l app=egret-dbt -o json; }
pvc_exists() { k -n "$DBT_NS" get pvc "$1" >/dev/null 2>&1; }
pvc_gone() { ! pvc_exists "$1"; }
sha40() { printf %s "$1" | shasum -a 256 | cut -c1-40; }
# mkpvc <ws> <project> <instance-label|-> : a claim the way the launcher makes it, by hand.
mkpvc() {
  local key="$1-$2-$(uuidgen | tr -d - | tr A-Z a-z)" inst="$3" name extra=""
  name="dbt-wc-$(sha40 "$key")"
  [ "$inst" = - ] || extra="
    egret.io/dbt-instance: \"$inst\""
  k apply -f - >/dev/null <<YAML
apiVersion: v1
kind: PersistentVolumeClaim
metadata:
  name: $name
  namespace: $DBT_NS
  labels:
    app: egret-dbt
    managed-by: egret
    egret.io/volume: "$(sha40 "$key")"
    egret.io/dbt-project: "$2"$extra
  annotations:
    egret.io/volume-key: "$key"
spec:
  accessModes: [ReadWriteOnce]
  resources: {requests: {storage: 100Mi}}
YAML
  echo "$name"
}
audit_has() { [ -n "$(audit_detail "$1" "$2")" ]; }
audit_detail() { psql -c "select detail::text from audit.audit_log where action='$1' and resource_id='$2' order by id desc limit 1"; }

verify_volumes() {
  local S="/api/ws/e2e/dbt/projects/$PROJECT_ID" pid="${PROJECT_ID//-/}" ws="${WS_ID//-/}"
  local inst="egret-$NS"   # chart default: <release>-<release namespace>
  say "9. working copies (PVC): project delete, reaper isolation, RBAC (#979)"

  say "9.1 DELETE project removes its PVC"
  local own; own="$(k -n "$DBT_NS" get pvc -l "egret.io/dbt-project=$pid" -o name | head -1)"
  echo "      before:"; k -n "$DBT_NS" get pvc -l egret.io/dbt-project --show-labels | sed 's/^/        /'
  check "a PVC exists for the project after a session ran" test -n "$own"
  check "it carries egret.io/dbt-instance=$inst" test "$(k -n "$DBT_NS" get "$own" -o jsonpath='{.metadata.labels.egret\.io/dbt-instance}')" = "$inst"
  check "DELETE project -> 2xx" test "$(code 18081 DELETE "$S")" = 204
  check "PVC gone (or Terminating, then gone)" wait_for 90 "pvc removed" pvc_gone "${own#*/}"
  echo "      after:"; k -n "$DBT_NS" get pvc -l egret.io/dbt-project --show-labels | sed 's/^/        /'
  check "audit row dbt_project:delete written" wait_for 60 "audit" audit_has dbt_project:delete "$PROJECT_ID"
  local d; d="$(audit_detail dbt_project:delete "$PROJECT_ID")"; echo "      audit: $d"
  check "volumes_removed >= 1 in that row" test "$(jq -r '.volumes_removed // 0' <<<"$d" 2>/dev/null)" -ge 1

  say "9.2 / 9.3 reaper (runs every 10 min): foreign + unlabelled claims stay, own orphan goes"
  local ghost1 ghost2 ghost3 foreign legacy mine
  ghost1="$(uuidgen | tr -d - | tr A-Z a-z)"; ghost2="$(uuidgen | tr -d - | tr A-Z a-z)"; ghost3="$(uuidgen | tr -d - | tr A-Z a-z)"
  foreign="$(mkpvc "$ws" "$ghost1" other-install)"
  legacy="$(mkpvc "$ws" "$ghost2" -)"
  mine="$(mkpvc "$ws" "$ghost3" "$inst")"
  echo "      hand-made claims (projects not in the DB):"
  k -n "$DBT_NS" get pvc -l egret.io/dbt-project --show-labels | sed 's/^/        /'
  check "own orphan ($mine) is removed by the reaper (<= ~12 min, no code change)" wait_for 780 "reaped" pvc_gone "$mine"
  check "foreign-instance claim ($foreign) is kept" pvc_exists "$foreign"
  check "unlabelled (older) claim ($legacy) is kept" pvc_exists "$legacy"
  ghost3_id="$(echo "$ghost3" | sed -E 's/(.{8})(.{4})(.{4})(.{4})(.{12})/\1-\2-\3-\4-\5/')"
  # the audit row is written just after the claim is deleted: wait for it instead of racing it
  wait_for 60 "reaped audit" audit_has dbt_project:volumes_reaped "$ghost3_id" || true
  d="$(audit_detail dbt_project:volumes_reaped "$ghost3_id")"
  echo "      audit: $d"
  check "audit dbt_project:volumes_reaped for the own orphan, volumes_removed >= 1" test "$(jq -r '.volumes_removed // 0' <<<"$d" 2>/dev/null)" -ge 1
  check "no reaped audit for the foreign claim" test -z "$(audit_detail dbt_project:volumes_reaped "$(echo "$ghost1" | sed -E 's/(.{8})(.{4})(.{4})(.{4})(.{12})/\1-\2-\3-\4-\5/')")"
  echo "      final:"; k -n "$DBT_NS" get pvc -l egret.io/dbt-project --show-labels | sed 's/^/        /'
  # Explicit project delete is the only path that may remove the unlabelled one; it is not done
  # here (no project row). Tidy our hand-made claims.
  k -n "$DBT_NS" delete pvc "$foreign" "$legacy" --now --wait=false >/dev/null 2>&1 || true

  say "9.4 RBAC of egret's service account"
  local sa="system:serviceaccount:$NS:egret" v
  for v in list delete get create; do
    check "may $v pvc in $DBT_NS" test "$(k auth can-i $v persistentvolumeclaims -n "$DBT_NS" --as="$sa")" = yes
  done
  for n in default $NS kube-system; do
    for v in list delete; do
      check "may NOT $v pvc in $n" test "$(k auth can-i $v persistentvolumeclaims -n "$n" --as="$sa")" = no
    done
  done
  # The engine namespace has its own, older Role (egret-engine-provisioner: engine pods and their
  # volumes); that is not dbt's Role and is outside this change.
  check "the dbt Role exists only in $DBT_NS" test -z "$(k -n "$ENG_NS" get role egret-dbt-pod-manager -o name 2>/dev/null)"
  check "real call: list pvc in $NS is Forbidden" grep -q Forbidden < <(k -n "$NS" get pvc --as="$sa" 2>&1)
}

# volumes: only section 9 (seed, one session so a claim exists, then the PVC checks).
volumes_only() {
  local pods_arr; read -r -a pods_arr <<<"$(pods)"
  forward "${pods_arr[0]}" 18081
  seed 18081 || return 1
  SESSION="/api/ws/e2e/dbt/projects/$PROJECT_ID/session"
  start_session 18081 || { fail "session did not become ready"; return 1; }
  api 18081 DELETE "$SESSION" >/dev/null
  verify_volumes
  echo; if [ "$FAILS" -eq 0 ]; then echo "ALL PASSED"; else echo "$FAILS FAILED"; return 1; fi
}

# jobs: one dbt job run in an ephemeral job pod (dbt.jobExecutor=kubernetes, set by JOBS=1 up). Covers
# what no unit test can: the gate/dbt uid split on a real fsGroup volume (gitd chmod, git
# safe.directory), the exec into the pod, the proxy to the fake Trino, the artifacts, and that the
# pod is gone afterwards. The fake Trino answers every statement with the same rows, so the data
# tests cannot pass: the build excludes them (seeds and models still run through the proxy).
# The repository is the public DBT_REPO_URL (the gate clones over https only).
no_job_pods() { [ -z "$(k -n egret-dbt-jobs get pods --no-headers 2>/dev/null)" ]; }
release_has_manifest() { [ "$(psql -c "select manifest_artifact_id is not null from dbt.releases where id='$1'")" = t ]; }

jobs_only() {
  local pods_arr; read -r -a pods_arr <<<"$(pods)"
  forward "${pods_arr[0]}" 18081
  seed 18081 || return 1
  local P="/api/ws/e2e/dbt/projects/$PROJECT_ID" r env job run st i
  check "the job namespace exists (dbt.jobExecutor=kubernetes was installed)" k get ns egret-dbt-jobs
  r="$(api 18081 POST "$P/environments" '{"name":"prod","deployment_type":"production","target_catalog":"dbt_dev","target_schema":"e2e_jobs"}')"
  env="$(echo "${r#* }" | jq -r .id)"; [ "$env" != null ] || { fail "environment: $r"; return 1; }
  r="$(api 18081 POST "$P/jobs" "$(jq -nc --arg e "$env" '{name:"build",environment_id:$e,steps:["build --exclude resource_type:test"],timeout_s:600}')")"
  job="$(echo "${r#* }" | jq -r .id)"; [ "$job" != null ] || { fail "job: $r"; return 1; }
  r="$(api 18081 POST "$P/jobs/$job/run" '{}')"
  run="$(echo "${r#* }" | jq -r .id)"; [ "$run" != null ] || { fail "run now: $r"; return 1; }
  for i in $(seq 1 100); do   # about 5 min
    st="$(curl -s -b "$WORK/jar" "http://127.0.0.1:18081$P/runs/$run")"
    case "$(echo "$st" | jq -r .status)" in queued|running) sleep 3 ;; *) break ;; esac
  done
  check "the run ends in success" test "$(echo "$st" | jq -r .status)" = success
  check "the run has a commit sha" jqe '.git_sha|length==40' <<<"$st"
  check "step 0 (build) succeeded" jqe '.steps[0].status=="success"' <<<"$st"
  curl -s -b "$WORK/jar" -H 'accept: application/json' "http://127.0.0.1:18081$P/runs/$run/steps/0/logs" >"$WORK/logs.json" || true
  check "the step log has lines" jqe '(.lines|length)>0' "$WORK/logs.json"
  check "no certificate-validation warning in the log" test "$(grep -c 'SSL certificate validation is disabled' "$WORK/logs.json" || true)" = 0
  if grep -q 'SSL certificate validation is disabled' "$WORK/logs.json"; then   # show the offending lines for the CI log
    jq -r '.lines[]? | tostring' "$WORK/logs.json" | grep -n -B2 -A2 'SSL certificate validation is disabled' | head -20 || true
  fi
  # A release compiles its manifest (`dbt parse`) in a job pod, as a pull request check does.
  r="$(api 18081 PUT "$P/ci-settings" "$(jq -nc --arg e "$env" '{environment_id:$e,defer_environment_id:null,no_baseline:"full",vars:{},max_concurrent:2,stale_days:14}')")"
  check "the CI settings are saved" test "$(echo "$r" | status_of)" = 200
  r="$(api 18081 POST "$P/releases" "$(jq -nc --arg s "$(echo "$st" | jq -r .git_sha)" '{sha:$s}')")"
  local rel; rel="$(echo "${r#* }" | jq -r .id)"
  check "a release is created" test "$rel" != null
  check "the release manifest is compiled in a job pod" wait_for 300 "release manifest" release_has_manifest "$rel"
  check "the job pod is gone" wait_for 60 "job pod deleted" no_job_pods
  if [ "$FAILS" -ne 0 ]; then
    k -n egret-dbt-jobs get pods -o wide || true; k -n "$NS" logs -l app=egret --tail=80 || true
  fi
  echo; if [ "$FAILS" -eq 0 ]; then echo "ALL PASSED"; else echo "$FAILS FAILED"; return 1; fi
}

down() { kind delete cluster --name "$CLUSTER"; }

# --------------------------------------------------------------------------------------- main
case "${1:-}" in
  up) up ;;
  verify) kind export kubeconfig --name "$CLUSTER" --kubeconfig "$KUBECONFIG"; verify ;;
  jobs) kind export kubeconfig --name "$CLUSTER" --kubeconfig "$KUBECONFIG"; jobs_only ;;
  volumes) kind export kubeconfig --name "$CLUSTER" --kubeconfig "$KUBECONFIG"; volumes_only ;;
  down) down ;;
  all)
    # errexit stays on inside `up` only when it is not part of an && / || list.
    set +e
    # Ctrl-C / SIGTERM must not leave the kind cluster behind (unless KEEP=1).
    if [ "${KEEP:-}" != 1 ]; then
      trap 'echo "interrupted, tearing down" >&2; trap - INT TERM; down; exit 130' INT TERM
    fi
    ( set -e; up ); rc=$?
    if [ "$rc" -eq 0 ]; then verify; rc=$?; else echo "up failed ($rc)" >&2; fi
    trap - INT TERM
    [ "${KEEP:-}" = 1 ] || down
    exit "$rc" ;;
  *) echo "usage: $0 up|verify|down|all" >&2; exit 2 ;;
esac
