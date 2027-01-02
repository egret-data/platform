#!/usr/bin/env bash
# The checks of crates/egret-airflow/src/probe.rs on a throwaway kind cluster with the chart's
# walls and egret's own account: each one passes, says "open" once its wall is opened, and says
# "not checked" once its control is taken away. Then the init step that waits for the policies.
# Needs kind (a version whose network enforces policies; the run proves it), kubectl, helm, docker
# and mikefarah yq v4. Not run in CI.
#   IMAGE=egret-airflow:3.4.1   an image of airflow-image/build.sh
#   KEEP=1                      leave the cluster and the work folder behind
set -euo pipefail
cd "$(dirname "$0")"
IMAGE=${IMAGE:-egret-airflow:3.4.1}
HELM=${HELM:-helm}
cluster=airflow-probe-$$
tmp=$(mktemp -d)
instance=$(cat /proc/sys/kernel/random/uuid)
cleanup() {
  if [ -n "${KEEP:-}" ]; then echo "KEEP: cluster $cluster, folder $tmp"; return; fi
  kind delete cluster --name "$cluster" >/dev/null 2>&1 || echo "WARNING: kind cluster $cluster was not removed" >&2
  rm -rf "$tmp"
}
trap cleanup EXIT
trap 'exit 1' INT TERM
fail() { echo "FAIL: $*" >&2; exit 1; }
start=$SECONDS
rust() { (cd ../.. && cargo nextest run -j 2 --build-jobs 2 -p egret-airflow --test probe_kind --no-capture); }
rust >"$tmp/build.log" 2>&1 || { tail -30 "$tmp/build.log" >&2; fail "no test binary"; }

admin=$tmp/kubeconfig
export KUBECONFIG=$admin
kind create cluster --name "$cluster" --wait 120s >"$tmp/kind.log" 2>&1 || { tail -20 "$tmp/kind.log" >&2; fail "no cluster"; }
docker save "$IMAGE" | docker exec -i "$cluster-control-plane" ctr -n k8s.io images import - >/dev/null || fail "cannot load $IMAGE"
kubectl create namespace egret >/dev/null
kubectl -n egret create serviceaccount egret >/dev/null
api=$(kubectl get endpoints kubernetes -o json | yq -p=json -o=json -I=0 '[{"address": .subsets[0].addresses[0].ip, "port": .subsets[0].ports[0].port}]')
templates=()
for t in namespaces probe-namespace serviceaccounts rbac networkpolicies quota limitrange admission-policy; do
  templates+=(-s "templates/airflow/$t.yaml")
done
"$HELM" template egret ./egret -n egret --set deps.postgres.password=render-test --kube-version "$(kubectl version -o json | yq -p=json .serverVersion.gitVersion)" \
  "${templates[@]}" -f - >"$tmp/chart.yaml" <<YAML
airflow:
  enabled: true
  iKnowThisIsNotReleased: true
  namespaces: [af-a]
  createNamespaces: true
  maxTaskPods: 4
  image: $IMAGE
  database: { egress: [{ namespace: af-db, podSelector: { app: postgres }, port: 5432 }] }
  logs: { egress: [{ namespace: store, podSelector: { app: rustfs }, port: 9000 }] }
  kubernetesApi: $api
YAML
yq 'select(.kind == "Namespace")' "$tmp/chart.yaml" | kubectl apply -f - >/dev/null
kubectl apply -f "$tmp/chart.yaml" >"$tmp/apply.log"

# something listening on 8080, as egret's API and as the instance's
server() { # namespace name labels
  cat <<YAML
apiVersion: apps/v1
kind: Deployment
metadata: { name: $2, namespace: $1 }
spec:
  selector: { matchLabels: $3 }
  template:
    metadata: { labels: $3 }
    spec:
      automountServiceAccountToken: false
      securityContext: { runAsNonRoot: true, runAsUser: 50000, seccompProfile: { type: RuntimeDefault } }
      containers:
        - name: server
          image: $IMAGE
          imagePullPolicy: Never
          command: [python, -m, http.server, "8080", -d, /tmp]
          readinessProbe: { tcpSocket: { port: 8080 }, periodSeconds: 2 }
          securityContext: { allowPrivilegeEscalation: false, capabilities: { drop: [ALL] } }
          resources: { requests: { cpu: 50m, memory: 64Mi }, limits: { cpu: 500m, memory: 128Mi } }
---
apiVersion: v1
kind: Service
metadata: { name: $2, namespace: $1 }
spec: { selector: $3, ports: [{ port: 8080 }] }
YAML
}
api_server=airflow-api-server-$instance
server egret egret '{ app: egret }' | kubectl apply -f - >/dev/null
server af-a "$api_server" "{ egret/instance: \"$instance\", egret/component: api-server }" | kubectl apply -f - >/dev/null
kubectl -n af-a create configmap egret-airflow-admission --from-literal=image="$IMAGE" --from-literal=instance="$instance" >/dev/null
kubectl -n egret rollout status deploy/egret --timeout=180s >/dev/null
kubectl -n af-a rollout status "deploy/$api_server" --timeout=180s >/dev/null

# egret's own account, with nothing but what the chart gives it
egret=$tmp/egret.kubeconfig
cp -f "$admin" "$egret"
KUBECONFIG=$egret kubectl config set-credentials egret --token="$(kubectl -n egret create token egret --duration=2h)" >/dev/null
KUBECONFIG=$egret kubectl config set-context --current --user=egret >/dev/null

check() { # check expected what
  if KUBECONFIG=$egret EGRET_AIRFLOW_PROBE_CHECK=$1 EGRET_AIRFLOW_PROBE_EXPECT=$2 \
    EGRET_AIRFLOW_PROBE_INSTANCE=$instance EGRET_AIRFLOW_PROBE_IMAGE=$IMAGE rust >"$tmp/check.log" 2>&1; then
    echo "ok   $1 $2: $3"
  else
    tail -30 "$tmp/check.log" >&2; kubectl get pods -A >&2; fail "$1 is not $2: $3"
  fi
}
for c in namespace network api-access task-pods; do check $c passed "the chart's walls"; done
check network passed "a second run"

# I1
kubectl -n af-a create configmap somebody-elses >/dev/null
check namespace open "a foreign config map"
kubectl -n af-a delete configmap somebody-elses >/dev/null
kubectl -n af-a delete rolebinding egret-airflow >/dev/null
check namespace not-checked "egret may not read the namespace"
kubectl apply -f "$tmp/chart.yaml" >/dev/null

# I2
kubectl apply -f - >/dev/null <<'YAML'
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata: { name: opened, namespace: af-a }
spec: { podSelector: {}, policyTypes: [Egress], egress: [{}] }
YAML
check network open "all egress allowed"
kubectl -n af-a delete networkpolicy opened >/dev/null
kubectl -n egret-airflow-probe patch networkpolicy airflow-probe --type=json -p '[{"op":"remove","path":"/spec/egress"}]' >/dev/null
check network not-checked "the probe namespace reaches nothing"
kubectl apply -f "$tmp/chart.yaml" >/dev/null

# I6
kubectl apply -f - >/dev/null <<'YAML'
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata: { name: opened, namespace: af-a }
spec: { podSelector: {}, policyTypes: [Ingress], ingress: [{}] }
YAML
check api-access open "all ingress allowed"
kubectl -n af-a delete networkpolicy opened >/dev/null
kubectl -n af-a scale "deploy/$api_server" --replicas=0 >/dev/null
check api-access not-checked "no API server answers"
kubectl -n af-a scale "deploy/$api_server" --replicas=1 >/dev/null

# I7
kubectl delete validatingadmissionpolicybinding egret-airflow-task-pods >/dev/null
check task-pods open "the policy is not bound"
kubectl apply -f "$tmp/chart.yaml" >/dev/null
kubectl -n af-a delete configmap egret-airflow-admission >/dev/null
check task-pods not-checked "the template is refused too"
kubectl -n af-a create configmap egret-airflow-admission --from-literal=image="$IMAGE" --from-literal=instance="$instance" >/dev/null
check task-pods passed "closed again"

# the init step
waits() { # pod expected-phase
  kubectl -n af-a run "$1" --image="$IMAGE" --restart=Never --overrides="$(
    SCRIPT="$(cat ../../crates/egret-airflow/src/probe/wait.py)" IMAGE=$IMAGE NAME=$1 yq -n -o=json '
    .spec.securityContext = {"runAsNonRoot": true, "runAsUser": 50000, "seccompProfile": {"type": "RuntimeDefault"}} |
    .spec.containers = [{"name": strenv(NAME), "image": strenv(IMAGE), "command": ["python", "-I", "-c", strenv(SCRIPT)],
      "env": [{"name": "TARGET", "value": "egret.egret.svc:8080"}],
      "securityContext": {"allowPrivilegeEscalation": false, "capabilities": {"drop": ["ALL"]}}}]')" >/dev/null
  kubectl -n af-a wait --for=jsonpath='{.status.phase}'="$2" "pod/$1" --timeout=120s >/dev/null || fail "init step: $1 is not $2"
  echo "ok   init step $2"
  kubectl -n af-a delete pod "$1" >/dev/null
}
waits closed Succeeded
kubectl apply -f - >/dev/null <<'YAML'
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata: { name: opened, namespace: af-a }
spec: { podSelector: {}, policyTypes: [Egress], egress: [{}] }
YAML
waits open Failed
echo "PASS in $((SECONDS - start)) s"
