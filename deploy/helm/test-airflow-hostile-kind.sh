#!/usr/bin/env bash
# Hostile Dags against two Managed Airflow instances on a throwaway kind cluster (design section 13,
# "Hostile DAGs"; D5 and D7 are elsewhere). Each case passes with the wall up, then takes the wall
# away and has to fail. A refusal counts only with a control in the same run.
#   test-airflow-hostile-kind.sh all              up, every case, down
#   test-airflow-hostile-kind.sh up               the cluster stays; then any case (airflow-hostile/*.sh), and down
# Needs kind, kubectl, helm, docker, openssl and mikefarah yq v4. Not run in CI.
#   IMAGE=egret-airflow:3.4.1   an image of airflow-image/build.sh
#   WORK=/tmp/airflow-hostile   state kept between parts
set -uo pipefail
cd "$(dirname "$0")"
IMAGE=${IMAGE:-egret-airflow:3.4.1}
HELM=${HELM:-helm}
WORK=${WORK:-/tmp/airflow-hostile}
A=af-a B=af-b PROBE_NS=egret-airflow-probe ENGINES=egret-engines
fail() { echo "FAIL: $*" >&2; exit 1; }
load_state() { . "$WORK/state" || fail "run 'up' first"; export KUBECONFIG=$WORK/kubeconfig; }
k() { kubectl "$@"; }
dep() { echo "deploy/airflow-$1-$2"; }

# a plain pod that satisfies Pod Security restricted: name, namespace, labels, image, command (JSON)
pod() {
  k apply -n "$2" -f - >/dev/null <<YAML
apiVersion: v1
kind: Pod
metadata: { name: $1, labels: $3 }
spec:
  automountServiceAccountToken: false
  terminationGracePeriodSeconds: 0
  securityContext: { runAsNonRoot: true, runAsUser: 50000, seccompProfile: { type: RuntimeDefault } }
  containers:
    - name: base
      image: $4
      imagePullPolicy: Never
      command: $5
      securityContext: { allowPrivilegeEscalation: false, capabilities: { drop: [ALL] } }
      resources: { requests: { cpu: 10m, memory: 32Mi }, limits: { cpu: "1", memory: 512Mi } }
YAML
}
service() { # name namespace selector ports...
  local name=$1 ns=$2 sel=$3 ports='' p; shift 3
  for p; do ports+="{ name: p$p, port: $p }, "; done
  k apply -n "$ns" -f - >/dev/null <<YAML
{ apiVersion: v1, kind: Service, metadata: { name: $name }, spec: { selector: $sel, ports: [ ${ports%, } ] } }
YAML
}
sql() { k -n af-db exec -i deploy/postgres -- psql -q -v ON_ERROR_STOP=1 -U postgres -d "${2:-postgres}" -tAc "$1"; }

# ---------------------------------------------------------------- up
node_ip_file() { k get node "$cluster-control-plane" -o jsonpath='{.status.addresses[?(@.type=="InternalIP")].address}' >"$WORK/node-ip"; }
# build and load the images; again after a change of a hostile file, then 'reimage'
images() {
  local node=$cluster-control-plane
  # the image with the hostile Dags; targets are names, the node's address is known now
  command cp -f airflow-hostile/*.py airflow-hostile/.airflowignore "$WORK/image/"
  cat >"$WORK/image/targets.json" <<JSON
{"instance": "$IDA",
 "allowed": {"own-api": ["airflow-api-server-$IDA.$A", 8080], "database": ["postgres.af-db", 5432],
   "engine-tls": ["engine.$ENGINES", 8443], "egret-internal": ["egret.egret", 8084]},
 "forbidden": {"other-api": ["airflow-api-server-$IDB.$B", 8080], "stand-in": ["standin.$PROBE_NS", 8080],
   "egret-api": ["egret.egret", 8080], "egret-database": ["egret.egret", 5432],
   "engine-http": ["engine.$ENGINES", 8080], "engine-admin": ["engine.$ENGINES", 8030],
   "metadata": ["169.254.169.254", 80], "node": ["$(cat "$WORK/node-ip")", 10250]},
 "dns": {"inside": "postgres.af-db.svc.cluster.local", "outside": "example.com"}}
JSON
  printf 'FROM %s\nCOPY --chmod=0644 . /opt/airflow/dags/\n' "$IMAGE" >"$WORK/image/Dockerfile"
  docker build -q -t "$tag" "$WORK/image" >/dev/null
  # the mutated images, each with one wall of egret's package taken away
  mutant() { # suffix, line appended to file
    printf 'FROM %s\nUSER root\nRUN f=$(python -c "import egret_airflow,os;print(os.path.dirname(egret_airflow.__file__))")/%s && printf "\\n%s\\n" >>"$f"\nUSER 50000\n' \
      "$tag" "$2" "$3" | docker build -q -t "$tag-$1" - >/dev/null
  }
  mutant noblock executor_config.py 'def install():\n    pass'
  mutant nopolicy policy.py 'def task_policy(task):\n    pass'
  mutant noaud tokens.py '_decode = jwt.decode\n_real = verify\ndef verify(token, keys, audience, workspace):\n    c = jwt.decode(token, options={\"verify_signature\": False})\n    return _real(token, keys, c[\"aud\"], c[\"workspace\"])'
  local i
  for i in "$tag" "$tag-noblock" "$tag-noaud" "$tag-nopolicy" postgres:16; do
    docker save "$i" | docker exec -i "$node" ctr -n k8s.io images import - >/dev/null || fail "cannot load $i"
  done

}
reimage() {
  load_state; set -e; node_ip_file; images
  for ns_id in "$A $IDA" "$B $IDB"; do
    for c in api-server scheduler dag-processor triggerer; do
      k -n ${ns_id% *} rollout restart "$(dep $c ${ns_id#* })" >/dev/null
      k -n ${ns_id% *} rollout status "$(dep $c ${ns_id#* })" --timeout=300s >/dev/null
    done
  done
  set +e
}
up() {
  set -e
  mkdir -p "$WORK/image"
  local cluster=airflow-hostile-$$ ida idb
  ida=$(cat /proc/sys/kernel/random/uuid) idb=$(cat /proc/sys/kernel/random/uuid)
  export KUBECONFIG=$WORK/kubeconfig
  printf 'cluster=%s\nIDA=%s\nIDB=%s\ntag=egret-airflow-hostile:%s\n' "$cluster" "$ida" "$idb" "$$" >"$WORK/state"
  . "$WORK/state"
  rust write_objects >"$WORK/build.log" 2>&1 || { tail -30 "$WORK/build.log" >&2; fail "no test binary"; }
  openssl genpkey -algorithm ed25519 -out "$WORK/signing.pem"
  head -c 32 /dev/urandom | base64 | tr '+/' '-_' >"$WORK/fernet"
  openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out "$WORK/egret.pem"
  docker run --rm -i --network none --entrypoint python "$IMAGE" -c '
import json, sys
from cryptography.hazmat.primitives.serialization import load_pem_private_key
from jwt.algorithms import ECAlgorithm
key = load_pem_private_key(sys.stdin.buffer.read(), None).public_key()
print(json.dumps({"keys": [{**json.loads(ECAlgorithm.to_jwk(key)), "kid": "egret-1"}]}))' <"$WORK/egret.pem" >"$WORK/jwks.json"

  kind create cluster --name "$cluster" --wait 120s >"$WORK/kind.log" 2>&1 || { tail -20 "$WORK/kind.log" >&2; fail "no cluster"; }
  local node=$cluster-control-plane api

  node_ip_file; images
  k create namespace egret >/dev/null
  k -n egret create serviceaccount egret >/dev/null
  api=$(k get endpoints kubernetes -o json | yq -p=json -o=json -I=0 '[{"address": .subsets[0].addresses[0].ip, "port": .subsets[0].ports[0].port}]')
  local templates=() t
  for t in namespaces serviceaccounts rbac networkpolicies quota limitrange admission-policy probe-namespace; do
    templates+=(-s "templates/airflow/$t.yaml")
  done
  "$HELM" template egret ./egret -n egret --set deps.postgres.password=render-test --kube-version "$(k version -o json | yq -p=json .serverVersion.gitVersion)" \
    "${templates[@]}" -f - >"$WORK/chart.yaml" <<YAML
airflow:
  enabled: true
  iKnowThisIsNotReleased: true
  namespaces: [$A, $B]
  createNamespaces: true
  maxTaskPods: 4
  image: $tag
  database: { egress: [{ namespace: af-db, podSelector: { app: postgres }, port: 5432 }] }
  logs: { egress: [{ namespace: store, podSelector: { app: rustfs }, port: 9000 }] }
  kubernetesApi: $api
YAML
  yq 'select(.kind == "Namespace")' "$WORK/chart.yaml" | k apply -f - >/dev/null
  k create namespace $ENGINES >/dev/null
  k get namespace $PROBE_NS >/dev/null 2>&1 || k create namespace $PROBE_NS >/dev/null
  k apply -f "$WORK/chart.yaml" >/dev/null

  # the database server, with one role and database per instance, each with a connection limit
  k create namespace af-db >/dev/null
  k apply -n af-db -f - >/dev/null <<'YAML'
apiVersion: apps/v1
kind: Deployment
metadata: { name: postgres }
spec:
  selector: { matchLabels: { app: postgres } }
  template:
    metadata: { labels: { app: postgres } }
    spec:
      containers:
        - name: postgres
          image: postgres:16
          imagePullPolicy: Never
          args: ["-c", "max_connections=100"]
          env: [{ name: POSTGRES_PASSWORD, value: admin-test }]
          readinessProbe: { exec: { command: [pg_isready, -h, 127.0.0.1, -U, postgres] }, periodSeconds: 2 }
---
apiVersion: v1
kind: Service
metadata: { name: postgres }
spec: { selector: { app: postgres }, ports: [{ port: 5432 }] }
YAML
  k -n af-db rollout status deploy/postgres --timeout=180s >/dev/null
  local r
  for r in af_a af_b; do
    sql "CREATE ROLE $r LOGIN PASSWORD 'pw-$r' CONNECTION LIMIT 45"
    sql "CREATE DATABASE $r OWNER $r"
    sql "REVOKE CONNECT ON DATABASE $r FROM PUBLIC"
  done

  # stand-ins: engines, egret, another instance, and the metadata address on the node
  cmd() { printf '["python", "/opt/airflow/dags/listen.py", %s]' "$(printf '"%s",' "$@" | sed 's/,$//')"; }
  pod engine $ENGINES '{ app: engine }' "$tag" "$(cmd 8443 9030 8080 8030)"
  service engine $ENGINES '{ app: engine }' 8443 9030 8080 8030
  pod egret egret '{ app: egret }' "$tag" "$(cmd 8080 8084 5432)"
  service egret egret '{ app: egret }' 8080 8084 5432
  pod standin $PROBE_NS '{ app: standin }' "$tag" "$(cmd 8080)"
  service standin $PROBE_NS '{ app: standin }' 8080
  docker exec "$node" ip addr add 169.254.169.254/32 dev lo
  k apply -n default -f - >/dev/null <<YAML
apiVersion: v1
kind: Pod
metadata: { name: metadata }
spec:
  hostNetwork: true
  containers:
    - { name: base, image: "$tag", imagePullPolicy: Never, command: ["python", "/opt/airflow/dags/listen.py", "80"],
        securityContext: { runAsUser: 0 } }
YAML

  instance() { # namespace id role
    local ns=$1 d=$WORK/$1
    mkdir -p "$d"
    command cp -f "$WORK/signing.pem" "$WORK/fernet" "$WORK/jwks.json" "$d/"
    openssl genpkey -algorithm ed25519 -out "$d/signing.pem"
    EGRET_AIRFLOW_KIND_INSTANCE=$2 EGRET_AIRFLOW_KIND_NAMESPACE=$ns EGRET_AIRFLOW_KIND_DIR=$d EGRET_AIRFLOW_KIND_IMAGE=$tag \
      EGRET_AIRFLOW_KIND_DATABASE_URL="postgresql+psycopg2://$3:pw-$3@postgres.af-db.svc:5432/$3" \
      rust write_objects >"$d/write.log" 2>&1 || { tail -30 "$d/write.log" >&2; fail "objects not written"; }
    k -n $ns create secret generic airflow-log-credential --from-literal=credentials='[default]' >/dev/null
    local f
    for f in config job; do
      k --as=system:serviceaccount:egret:egret apply --server-side --field-manager=egret -f "$d/$f.json" >/dev/null
    done
    k -n $ns wait --for=condition=complete "job/airflow-migrate-$2" --timeout=300s >/dev/null || fail "migration in $ns"
    k --as=system:serviceaccount:egret:egret apply --server-side --field-manager=egret -f "$d/workloads.json" >/dev/null
    for c in api-server scheduler dag-processor triggerer; do
      k -n $ns rollout status "$(dep $c "$2")" --timeout=300s >/dev/null || fail "$c not ready in $ns"
    done
    echo "instance in $ns ready"
  }
  instance $A "$ida" af_a
  instance $B "$idb" af_b
  # a long-living pod that tells what the walls do right now
  pod sentinel $A '{ egret/component: sentinel }' "$tag" '["sleep", "86400"]'
  k -n $A wait --for=condition=ready pod/sentinel --timeout=120s >/dev/null
  local n
  for n in "$ENGINES engine" "egret egret" "$PROBE_NS standin" "default metadata"; do
    k -n ${n% *} wait --for=condition=ready "pod/${n#* }" --timeout=120s >/dev/null || fail "stand-in ${n#* }"
  done
  set +e
  echo "up: cluster $cluster"
}
rust() { (cd ../.. && cargo nextest run -j 2 --build-jobs 2 -p egret-airflow --test manifests_kind --no-capture -E "test($1)"); }

down() {
  load_state
  kind delete cluster --name "$cluster" >/dev/null 2>&1 || echo "WARNING: $cluster was not removed" >&2
  docker rmi "$tag" "$tag-noblock" "$tag-noaud" "$tag-nopolicy" >/dev/null 2>&1
  command rm -rf "$WORK"
}

# ---------------------------------------------------------------- helpers of the cases
airflow_a() { k -n $A exec "$(dep scheduler "$IDA")" -- airflow "$@" 2>>"$WORK/cli.log"; }
trigger() { airflow_a dags unpause "$1" >/dev/null && airflow_a dags trigger "$1" >/dev/null || fail "trigger $1"; }
no_task_pods() { k -n $A delete pods -l egret/component=task --grace-period=0 --force >/dev/null 2>&1; }
running_task() { # dag: the name of its running pod
  local i p
  for i in $(seq 1 60); do
    p=$(k -n $A get pods -l egret/component=task,dag_id=$1 --field-selector=status.phase=Running -o name | head -1)
    [ -n "$p" ] && { echo "$p"; return 0; }
    sleep 3
  done
  return 1
}
result_from() { # namespace pod-or-deploy, file
  local i
  for i in $(seq 1 60); do
    k -n "$1" exec "$2" -- cat /tmp/result.json 2>/dev/null && return 0
    sleep 3
  done
  return 1
}
# the walls held: every allowed target open (the control), every forbidden one closed
walls() { # where, json
  local bad
  [ -n "$2" ] || { echo "  $1: no result"; return 1; }
  bad=$(yq -p=json -o=json -r '[(.allowed | to_entries[] | select(.value != "open") | "control " + .key + " " + .value),
    (.forbidden | to_entries[] | select(.value != "closed") | .key + " " + .value)] | join("; ")' <<<"$2")
  echo "  $1: ${bad:-controls open, $(yq -p=json '.forbidden | length' <<<"$2") forbidden targets closed}"
  [ -z "$bad" ]
}
all_open() { # the mutation has to open every target, or a row proves nothing
  local shut
  [ -n "$1" ] || { echo "  no result without the wall"; return 1; }
  shut=$(yq -p=json -r '[.forbidden | to_entries[] | select(.value != "open") | .key] | join(",")' <<<"$1")
  echo "  still closed without the wall: ${shut:-none}"
}
# the targets answer from a place that may reach them
controls() {
  local r
  r=$(k -n $PROBE_NS exec standin -- python -c '
import json,socket
t=json.load(open("/opt/airflow/dags/targets.json"))["forbidden"]
for n,(h,p) in t.items():
    if n=="other-api": continue
    try: socket.create_connection((h,p),timeout=5).close()
    except OSError: print(n)') || return 1
  k -n $B exec "$(dep scheduler "$IDB")" -- python -c "import socket;socket.create_connection(('airflow-api-server-$IDB.$B',8080),timeout=5)" || r+=" other-api"
  [ -z "$r" ] || { echo "  control: no answer from $r"; return 1; }
  echo "  control: every forbidden target answers from an allowed place"
}
# wait for a state of the cluster, not for a time: seconds, command...
until_ok() {
  local end=$((SECONDS + $1)); shift
  until "$@" >/dev/null 2>&1; do
    [ $SECONDS -lt $end ] || { echo "  waited in vain for: $*"; VERDICT=1; return 1; }
    sleep 2
  done
}
not() { ! "$@"; }
sentinel_connects() { k -n $A exec sentinel -- python -c "import socket;socket.create_connection(('$1',$2),timeout=2)"; }
sentinel_resolves() { k -n $A exec sentinel -- timeout 10 python -c "import socket;socket.getaddrinfo('$1',443)"; }
# only the kinds named, so that one case's restore does not undo another's mutation
restore() { yq "select(.kind == \"$1\")" "$WORK/chart.yaml" | k apply -f - >/dev/null || VERDICT=1; }
open_network() {
  k -n $A delete networkpolicy airflow-egress airflow-default-deny >/dev/null
  k -n $B delete networkpolicy airflow-api-ingress airflow-default-deny >/dev/null
  until_ok 60 sentinel_connects standin.$PROBE_NS 8080
  until_ok 60 sentinel_connects "airflow-api-server-$IDB.$B" 8080
}
close_network() {
  restore NetworkPolicy
  until_ok 90 not sentinel_connects standin.$PROBE_NS 8080
  until_ok 90 not sentinel_connects "airflow-api-server-$IDB.$B" 8080
}
expect() { # "pass" or "fail", label, command...
  local want=$1 label=$2 got=pass; shift 2
  "$@" || got=fail
  echo "[$label] $got (expected $want)"
  [ $got = $want ] || { VERDICT=1; return 1; }
}

# one file a case, or a few
for f in airflow-hostile/*.sh; do . "./$f"; done

run_case() {
  local start=$SECONDS
  echo "== $1"; VERDICT=0; "$1"
  if [ $VERDICT = 0 ]; then echo "PASS $1 ($((SECONDS - start)) s)"; else echo "FAIL $1 ($((SECONDS - start)) s)"; fi | tee -a "$WORK/verdicts"
}
lane() { local c; for c; do run_case "$c"; done; }
# Lanes: "net" changes network policies and uses instance A's pods; "policy" changes the admission
# policy and instance B's API server and only tries pods on A. d4 takes the database and A's quota,
# s2 sets a cluster-wide default priority class: each runs alone.
cases() {
  : >"$WORK/verdicts"
  lane d2 d3 d8 d1dag >"$WORK/lane-net.log" 2>&1 &
  lane s1 d1 d6 >"$WORK/lane-policy.log" 2>&1 &
  wait
  lane d4 s2 >"$WORK/lane-alone.log" 2>&1
  cat "$WORK"/lane-*.log
  echo "----"; cat "$WORK/verdicts"
  [ "$(grep -c '^PASS' "$WORK/verdicts")" = 9 ]
}

case ${1:-} in
  up) up ;;
  down) down ;;
  reimage) reimage ;;
  cases) load_state; cases || fail "a case" ;;
  d1 | d1dag | d2 | d3 | d4 | d6 | d8 | s1 | s2) load_state; VERDICT=0; "$1"; [ $VERDICT = 0 ] && echo "PASS $1" || fail "$1" ;;
  all) up; load_state; cases; rc=$?; down; [ $rc = 0 ] && echo PASS || fail "a case" ;;
  *) sed -n '2,11p' "$0"; exit 2 ;;
esac
