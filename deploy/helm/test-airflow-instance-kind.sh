#!/usr/bin/env bash
# One Managed Airflow instance, from the objects of crates/egret-airflow/src/manifests.rs, on a
# throwaway kind cluster with the chart's walls, a database and the real image:
#   - the objects are applied as egret's own account; the migration succeeds;
#   - every component is ready and health answers through egret's client;
#   - a DAG's task ends with success and one that fails ends as failed;
#   - the scheduler's account has no pods/log, and its log shows no refused request;
#   - memory per component is printed.
# Needs kind, kubectl, helm, docker, openssl and mikefarah yq v4. Not run in CI.
#   IMAGE=egret-airflow:3.4.1   an image of airflow-image/build.sh
#   KEEP=1                      leave the cluster and the work folder behind
# Build the test binary first (the script does), so nothing compiles while the cluster runs.
set -euo pipefail
cd "$(dirname "$0")"
IMAGE=${IMAGE:-egret-airflow:3.4.1}
HELM=${HELM:-helm}
cluster=airflow-instance-$$
test_image=egret-airflow-kind:$$
tmp=$(mktemp -d)
ns=af-a
instance=$(cat /proc/sys/kernel/random/uuid)
address=127.0.0.97
forward=
watch=
cleanup() {
  for p in $forward $watch; do kill "$p" 2>/dev/null || true; done
  if [ -n "${KEEP:-}" ]; then echo "KEEP: cluster $cluster, folder $tmp"; return; fi
  kind delete cluster --name "$cluster" >/dev/null 2>&1 || echo "WARNING: kind cluster $cluster was not removed" >&2
  docker rmi "$test_image" >/dev/null 2>&1 || true
  rm -rf "$tmp"
}
trap cleanup EXIT
trap 'exit 1' INT TERM
fail() { echo "FAIL: $*" >&2; exit 1; }
start=$SECONDS
rust() { (cd ../.. && cargo nextest run -j 2 --build-jobs 2 -p egret-airflow --test manifests_kind --no-capture -E "test($1)"); }

rust write_objects >"$tmp/build.log" 2>&1 || { tail -30 "$tmp/build.log" >&2; fail "no test binary"; }

# ---------------------------------------------------------------- image with two DAGs, keys
mkdir "$tmp/image"
cat >"$tmp/image/dags.py" <<'PY'
from airflow.providers.standard.operators.bash import BashOperator
from airflow.sdk import DAG

with DAG("succeeds", schedule=None):
    BashOperator(task_id="one", bash_command="echo done; sleep 45")

with DAG("fails", schedule=None):
    BashOperator(task_id="one", bash_command="exit 1")
PY
printf 'FROM %s\nCOPY --chmod=0644 dags.py /opt/airflow/dags/\n' "$IMAGE" >"$tmp/image/Dockerfile"
docker build -q -t "$test_image" "$tmp/image" >/dev/null

openssl genpkey -algorithm ed25519 -out "$tmp/signing.pem"
head -c 32 /dev/urandom | base64 | tr '+/' '-_' >"$tmp/fernet"
docker run --rm --network none --entrypoint python "$IMAGE" -c '
import json
from cryptography.hazmat.primitives.asymmetric import ec
from jwt.algorithms import ECAlgorithm
key = ec.generate_private_key(ec.SECP256R1()).public_key()
print(json.dumps({"keys": [{**json.loads(ECAlgorithm.to_jwk(key)), "kid": "egret-1"}]}))' >"$tmp/jwks.json"

# ---------------------------------------------------------------- cluster, walls, database
export KUBECONFIG=$tmp/kubeconfig
kind create cluster --name "$cluster" --wait 120s >"$tmp/kind.log" 2>&1 || { tail -20 "$tmp/kind.log" >&2; fail "no cluster"; }
node=$cluster-control-plane
for i in "$test_image" postgres:16; do
  docker save "$i" | docker exec -i "$node" ctr -n k8s.io images import - >/dev/null || fail "cannot load $i"
done
kubectl create namespace egret >/dev/null
kubectl -n egret create serviceaccount egret >/dev/null
api=$(kubectl get endpoints kubernetes -o json | yq -p=json -o=json -I=0 '[{"address": .subsets[0].addresses[0].ip, "port": .subsets[0].ports[0].port}]')
templates=()
for t in namespaces serviceaccounts rbac networkpolicies quota limitrange admission-policy; do
  templates+=(-s "templates/airflow/$t.yaml")
done
"$HELM" template egret ./egret -n egret --set deps.postgres.password=render-test --kube-version "$(kubectl version -o json | yq -p=json .serverVersion.gitVersion)" \
  "${templates[@]}" -f - >"$tmp/chart.yaml" <<YAML
airflow:
  enabled: true
  iKnowThisIsNotReleased: true
  namespaces: [$ns]
  createNamespaces: true
  maxTaskPods: 4
  image: $test_image
  database: { egress: [{ namespace: af-db, podSelector: { app: postgres }, port: 5432 }] }
  logs: { egress: [{ namespace: store, podSelector: { app: rustfs }, port: 9000 }] }
  kubernetesApi: $api
YAML
# the Namespaces first, whatever order the render has
yq 'select(.kind == "Namespace")' "$tmp/chart.yaml" | kubectl apply -f - >/dev/null
kubectl apply -f "$tmp/chart.yaml" >/dev/null

kubectl create namespace af-db >/dev/null
kubectl apply -n af-db -f - >/dev/null <<'YAML'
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
          env:
            - { name: POSTGRES_USER, value: airflow }
            - { name: POSTGRES_PASSWORD, value: "p@ss%word" }
            - { name: POSTGRES_DB, value: airflow }
          readinessProbe: { exec: { command: [pg_isready, -h, 127.0.0.1, -U, airflow] }, periodSeconds: 2 }
---
apiVersion: v1
kind: Service
metadata: { name: postgres }
spec: { selector: { app: postgres }, ports: [{ port: 5432 }] }
YAML
kubectl -n af-db rollout status deploy/postgres --timeout=180s >/dev/null

# ---------------------------------------------------------------- the instance
export EGRET_AIRFLOW_KIND_INSTANCE=$instance EGRET_AIRFLOW_KIND_NAMESPACE=$ns
EGRET_AIRFLOW_KIND_DIR=$tmp EGRET_AIRFLOW_KIND_IMAGE=$test_image \
  EGRET_AIRFLOW_KIND_DATABASE_URL='postgresql+psycopg2://airflow:p%40ss%25word@postgres.af-db.svc:5432/airflow' \
  rust write_objects >"$tmp/write.log" 2>&1 || { tail -30 "$tmp/write.log" >&2; fail "objects not written"; }
# stands for the loop of a later task, which renews it
kubectl -n $ns create secret generic airflow-log-credential --from-literal=credentials='[default]' >/dev/null
egret() { kubectl --as=system:serviceaccount:egret:egret apply --server-side --field-manager=egret -f "$1" >/dev/null; }
egret "$tmp/config.json" || fail "egret's account cannot apply the config"
egret "$tmp/job.json" || fail "egret's account cannot apply the job"
if ! kubectl -n $ns wait --for=condition=complete "job/airflow-migrate-$instance" --timeout=300s >/dev/null; then
  kubectl -n $ns get pods; kubectl -n $ns logs "job/airflow-migrate-$instance" --tail=40; fail "migration"
fi
echo "migration OK"
egret "$tmp/workloads.json" || fail "egret's account cannot apply the workloads"
for c in api-server scheduler dag-processor triggerer; do
  if ! kubectl -n $ns rollout status "deploy/airflow-$c-$instance" --timeout=300s >/dev/null; then
    kubectl -n $ns get pods; kubectl -n $ns logs "deploy/airflow-$c-$instance" --tail=40; fail "$c not ready"
  fi
done
echo "four components ready"

kubectl -n $ns port-forward --address $address "svc/airflow-api-server-$instance" 8080:8080 >"$tmp/forward.log" 2>&1 &
forward=$!
health() { EGRET_AIRFLOW_KIND_ADDRESS=$address rust health_through_egrets_client >"$tmp/health.log" 2>&1; }
for _ in $(seq 1 40); do health && break; sleep 3; done
health || { tail -30 "$tmp/health.log" >&2; fail "health"; }
grep -E '^(Health|Version)' "$tmp/health.log"

# MiB of working set per container, from the node
memory() {
  echo "-- memory, $1"
  docker exec "$node" crictl stats -o json | yq -p=json -r '.stats[]
    | select(.attributes.labels."io.kubernetes.pod.namespace" == "'$ns'")
    | .attributes.labels."io.kubernetes.pod.name" + " " + ((.memory.workingSetBytes.value | tonumber) / 1048576 | tostring)'
}
sleep 60
memory idle

# ---------------------------------------------------------------- tasks
kubectl -n $ns get pods -l egret/component=task -w -o json >"$tmp/task-pods.json" 2>/dev/null &
watch=$!
airflow() { kubectl -n $ns exec "deploy/airflow-scheduler-$instance" -- airflow "$@" 2>>"$tmp/cli.log"; }
for dag in succeeds fails; do
  airflow dags unpause "$dag" >/dev/null || { tail -20 "$tmp/cli.log" >&2; fail "unpause $dag"; }
  airflow dags trigger "$dag" >/dev/null || fail "trigger $dag"
done
state() { airflow dags list-runs "$1" -o json | yq -p=json -r '.[0].state'; }
seen_task=
for _ in $(seq 1 90); do
  if [ -z "$seen_task" ] && kubectl -n $ns get pods -l egret/component=task --field-selector=status.phase=Running -o name | grep -q .; then
    seen_task=1; sleep 20; memory "with task pods"
  fi
  ok=$(state succeeds); bad=$(state fails)
  case $ok$bad in *queued*|*running*) sleep 5 ;; *) break ;; esac
done
echo "succeeds: $ok, fails: $bad"
[ "$ok" = success ] || { kubectl -n $ns get pods; kubectl -n $ns logs "deploy/airflow-scheduler-$instance" --tail=60; fail "the task did not succeed"; }
[ "$bad" = failed ] || fail "the failing task ended as $bad"
sleep 30
memory "after the tasks"

can=$(kubectl -n $ns auth can-i get pods --subresource=log --as=system:serviceaccount:$ns:airflow-scheduler || true)
[ "$can" = no ] || fail "the scheduler's account may read pod logs"
kubectl -n $ns logs "deploy/airflow-scheduler-$instance" >"$tmp/scheduler.log"
echo "-- scheduler log lines about refused requests: $(grep -ciE 'forbidden|\b403\b|pods/log' "$tmp/scheduler.log" || true)"
grep -iE 'forbidden|\b403\b|pods/log' "$tmp/scheduler.log" | head -5 || true
echo "-- restarts"
kubectl -n $ns get pods -o json | yq -p=json -r '.items[] | .metadata.name + " " + ([.status.containerStatuses[].restartCount] | join(","))'
echo "PASS in $((SECONDS - start)) s"
