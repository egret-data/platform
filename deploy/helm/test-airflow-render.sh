#!/usr/bin/env bash
# Render assertions for Managed Airflow (slice A3): namespaces, rights and network walls.
# Needs helm (3.18.6 and 4) and mikefarah yq v4. No cluster. HELM=<path> picks the helm to use.
set -euo pipefail
cd "$(dirname "$0")/egret"
HELM=${HELM:-helm}
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
fail() { echo "FAIL: $*" >&2; exit 1; }

cat >"$tmp/on.yaml" <<'EOF'
airflow:
  enabled: true
  iKnowThisIsNotReleased: true
  namespaces: [af-a, af-b]
  image: registry.example/egret-airflow:1
  database:
    egress: [{ cidr: 203.0.113.10/32, port: 5432 }]
  logs:
    egress: [{ namespace: store, podSelector: { app: rustfs }, port: 9000 }]
  kubernetesApi: [{ address: 172.18.0.2, port: 6443 }]
EOF
tpl() { "$HELM" template egret . -n egret "$@"; }
on() { tpl -f "$tmp/on.yaml" "$@"; }
# the render must fail and say $1
refused() { local want=$1 out; shift
  if out=$(on "$@" 2>&1); then fail "rendered, expected refusal '$want' for: $*"; fi
  grep -qF -- "$want" <<<"$out" || fail "refusal for '$*' does not say '$want': $(tail -3 <<<"$out")"; }

# 1. off: not one object of Airflow, whatever else is set; the three generated secrets differ per render
mask() { grep -v 'master-key:\|secret-key:\|catalog-auth-token:\|ca\.crt:\|ca\.key:'; }
tpl >"$tmp/def.yaml"
! grep -qi airflow "$tmp/def.yaml" || fail "default renders Airflow"
on --set airflow.enabled=false --set airflow.createNamespaces=true >"$tmp/off.yaml"
diff <(mask <"$tmp/def.yaml") <(mask <"$tmp/off.yaml") >/dev/null || fail "enabled=false differs from the default render"
echo "off OK"

# 2. on is refused until released
for v in null false yes; do
  refused 'Managed Airflow is not released yet' --set-string "airflow.iKnowThisIsNotReleased=$v"
done
on >/dev/null || fail "test switch does not render"
echo "release gate OK"

# 3. values of the design's section 10 and their defaults
def() { local got; got=$(yq -o=json -I=0 "$1" values.yaml); [ "$got" = "$2" ] || fail "values.yaml $1 is $got, not $2"; }
def .airflow.enabled false
def .airflow.namespaces '[]'
def .airflow.probeNamespace '"egret-airflow-probe"'
def .airflow.createNamespaces false
def .airflow.image '""'
def .airflow.database.adminUrl '""'
def .airflow.database.existingSecret '""'
def .airflow.database.egress '[]'
def .airflow.logs.egress '[]'
def .airflow.logs.bucket '""'
def .airflow.logs.prefix '"airflow/"'
def .airflow.kubernetesApi '[]'
def .airflow.egress.extraRanges '[]'
def .airflow.clusterCidrs '[]'
def .airflow.maxTaskPods 20
def '.airflow | has("iKnowThisIsNotReleased")' false
echo "values OK"

# 4. missing required values stop the render, and all are named
out=$(tpl --set airflow.enabled=true --set airflow.iKnowThisIsNotReleased=true 2>&1) && fail "no values accepted"
for n in airflow.namespaces airflow.image airflow.database.egress airflow.logs.egress airflow.kubernetesApi; do
  grep -qF "$n" <<<"$out" || fail "missing $n not named: $out"
done
refused 'airflow.namespaces' --set-json 'airflow.namespaces=[]'
refused 'airflow.image' --set airflow.image=
refused 'airflow.database.egress' --set-json 'airflow.database.egress=[]'
refused 'airflow.logs.egress' --set-json 'airflow.logs.egress=[]'
refused 'airflow.kubernetesApi' --set-json 'airflow.kubernetesApi=[]'
refused 'airflow.probeNamespace' --set airflow.probeNamespace=
refused 'airflow.clusterCidrs' --set-json 'airflow.egress.extraRanges=[{"cidr":"10.50.0.0/24","ports":[5432]}]'
echo "required values OK"
