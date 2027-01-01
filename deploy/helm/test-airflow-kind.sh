#!/usr/bin/env bash
# What `helm template` cannot show of Managed Airflow (slice A3), on a throwaway kind cluster:
#   - the Kubernetes API server's address is looked up from the `default/kubernetes` Endpoints;
#   - `helm upgrade --reuse-values` from a release without the `airflow` values works;
#   - a name taken out of `airflow.namespaces` keeps its walls, the same release adopts them when the
#     name comes back, and the command in the chart README removes them.
# No pod is scheduled (the node is cordoned), so no image of the chart is pulled. Not run in CI.
# Needs kind, kubectl, docker, git and mikefarah yq v4. HELMS="<helm> <helm>" runs it once per helm.
set -euo pipefail
cd "$(dirname "$0")"
HELMS=${HELMS:-helm}
# the last commit of main before the chart knew `airflow`
OLD_REF=${OLD_REF:-635264d96}
cluster=airflow-chart-$$
tmp=$(mktemp -d)
cleanup() { kind delete cluster --name "$cluster" >/dev/null 2>&1 || true; rm -rf "$tmp"; }
trap cleanup EXIT
trap 'exit 1' INT TERM
fail() { echo "FAIL: $*" >&2; exit 1; }
is() { [ "$1" = "$2" ] || fail "$3: got '$1', want '$2'"; }

mkdir "$tmp/old"
git archive "$OLD_REF" egret | tar x -C "$tmp/old"
export KUBECONFIG=$tmp/kubeconfig
kind create cluster --name "$cluster" --wait 120s >"$tmp/kind.log" 2>&1 || { tail -20 "$tmp/kind.log" >&2; fail "no cluster"; }
kubectl cordon "$cluster-control-plane" >/dev/null

cat >"$tmp/on.yaml" <<'EOF'
airflow:
  enabled: true
  iKnowThisIsNotReleased: true
  namespaces: [af-a, af-b]
  createNamespaces: true
  image: registry.example/egret-airflow:1
  database:
    egress: [{ cidr: 203.0.113.10/32, port: 5432 }]
  logs:
    egress: [{ namespace: store, podSelector: { app: rustfs }, port: 9000 }]
  clusterCidrs: [10.244.0.0/16, 10.96.0.0/16]
EOF

kept='networkpolicy/airflow-default-deny networkpolicy/airflow-egress networkpolicy/airflow-api-ingress resourcequota/airflow limitrange/airflow role/egret-airflow rolebinding/egret-airflow'
dropped='role/airflow-scheduler rolebinding/airflow-scheduler serviceaccount/airflow-scheduler serviceaccount/airflow-worker serviceaccount/airflow-component serviceaccount/airflow-probe'
# present <namespace> <object...>: how many of them exist
present() { local ns=$1; shift; kubectl -n "$ns" get "$@" --ignore-not-found -o name | wc -l; }
uids() { kubectl -n af-b get $kept -o jsonpath='{range .items[*]}{.metadata.uid}{"\n"}{end}' | sort; }
engines() { kubectl -n egret-engines get networkpolicy egret-engine-isolation -o json \
  | yq -p=json -o=json -I=0 '[.spec.ingress[].from[].namespaceSelector.matchExpressions | select(. != null) | .[].values[]]'; }

for HELM in $HELMS; do
  HELM=$(command -v "$HELM") || fail "no helm"
  echo "== helm $("$HELM" version --template '{{.Version}}')"
  run() { "$HELM" "$@" >"$tmp/helm.log" 2>&1 || { tail -20 "$tmp/helm.log" >&2; fail "helm $1 $2"; }; }
  up() { run upgrade egret ./egret -n egret --no-hooks "$@"; }
  on() { up --reset-values -f "$tmp/on.yaml" "$@"; }

  kubectl create namespace egret-engines >/dev/null
  run install egret "$tmp/old/egret" -n egret --create-namespace --no-hooks
  up --reuse-values
  echo "upgrade reusing values of a release without airflow OK"

  on
  api=$(kubectl -n default get endpoints kubernetes -o jsonpath='{.subsets[0].addresses[0].ip}/32 {.subsets[0].ports[0].port}')
  [ -n "${api% *}" ] || fail "no API server endpoint"
  for ns in af-a af-b; do
    got=$(kubectl -n $ns get networkpolicy airflow-egress -o json | CIDR=${api% *} yq -p=json '.spec.egress[] | select(.to[0].ipBlock.cidr == strenv(CIDR)) | .ports[].port')
    is "$got" "${api#* }" "looked-up API server in $ns"
  done
  echo "API server lookup OK ($api)"

  is "$(engines)" '["af-a","af-b"]' "engines admit"
  before=$(uids)
  on --set 'airflow.namespaces={af-a}'
  is "$(present af-b $kept)" 7 "kept after af-b left the list"
  is "$(present af-b $dropped)" 0 "removed after af-b left the list"
  is "$(engines)" '["af-a"]' "engines admit"
  on
  is "$(uids)" "$before" "adopted objects"
  is "$(present af-b $dropped)" 6 "recreated"
  echo "name taken out and added again OK"

  up --reset-values
  for ns in af-a af-b; do is "$(present $ns $kept)" 7 "kept in $ns with airflow off"; done
  on
  is "$(uids)" "$before" "adopted after airflow off and on"
  echo "airflow off and on again OK"

  # the README's own command, on a namespace taken out of the list
  on --set 'airflow.namespaces={af-a}'
  remove=$(sed -n '/kubectl -n <namespace> delete/,/```/p' egret/README.md | sed '$d')
  [ -n "$remove" ] || fail "no removal command in the README"
  eval "${remove//<namespace>/af-b}" >/dev/null
  is "$(present af-b $kept)" 0 "left after the README's command"
  is "$(present af-a $kept)" 7 "af-a untouched"
  on
  is "$(present af-b $kept)" 7 "created again"
  echo "README removal command OK"

  run uninstall egret -n egret --no-hooks
  is "$(present af-a $kept)" 7 "kept on uninstall"
  kubectl delete namespace egret egret-engines af-a af-b egret-airflow-probe --ignore-not-found --timeout=180s >/dev/null
done
echo "kind checks OK"
