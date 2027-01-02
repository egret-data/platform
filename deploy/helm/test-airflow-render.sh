#!/usr/bin/env bash
# Render assertions for Managed Airflow (slice A3): namespaces, rights and network walls.
# Needs helm (3.18.6 and 4) and mikefarah yq v4. No cluster. HELM=<path> picks the helm to use.
# NOT covered here: the lookup of the Kubernetes API server's address (airflow.kubernetesApi empty),
# which needs a cluster. test-airflow-kind.sh covers it, and the upgrade and keep behaviour.
set -euo pipefail
cd "$(dirname "$0")/egret"
export LC_ALL=C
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
  clusterCidrs: [10.244.0.0/16]
EOF
# without a cluster the chart asks for the bundled database's password
tpl() { "$HELM" template egret . -n egret --set deps.postgres.password=render-test "$@"; }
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
# an upgrade with --reuse-values from a release without these keys has no `airflow` at all
tpl --set airflow=null >"$tmp/nokey.yaml" || fail "no airflow key does not render"
diff <(mask <"$tmp/def.yaml") <(mask <"$tmp/nokey.yaml") >/dev/null || fail "no airflow key differs from the default render"
# and when Airflow is switched on in such a release, a missing group is named, not a nil pointer
for k in database logs egress; do
  out=$(on --set "airflow.$k=null" 2>&1) || true
  ! grep -qF 'nil pointer' <<<"$out" || fail "airflow.$k missing: $out"
done
refused 'airflow.database.egress' --set airflow.database=null

# the log store's bucket and prefix reach the server, and the prefix stays apart from Egret's own
on >"$tmp/logs.out"
grep -qF 'name: EGRET_AIRFLOW__LOGS__PREFIX, value: "airflow/"' "$tmp/logs.out" || fail "no default log prefix"
! grep -qF 'EGRET_AIRFLOW__LOGS__BUCKET' "$tmp/logs.out" || fail "a log bucket nobody set"
on --set airflow.logs.bucket=task-logs --set airflow.logs.prefix=apps/ >"$tmp/logs.out"
grep -qF 'name: EGRET_AIRFLOW__LOGS__BUCKET, value: "task-logs"' "$tmp/logs.out" || fail "log bucket not passed"
grep -qF 'name: EGRET_AIRFLOW__LOGS__PREFIX, value: "apps/"' "$tmp/logs.out" || fail "log prefix not passed"
for p in airflow /airflow/ a//b/ a/../b/ 'a*/' 'a?/' 'a b/'; do
  refused 'airflow.logs.prefix' --set-string "airflow.logs.prefix=$p"
done
refused 'airflow.logs.prefix' --set-string airflow.logs.prefix=
for p in query-results/ apps/ workflow/ Workflow/ apps/airflow/; do
  refused 'overlaps' --set-string "airflow.logs.prefix=$p"
done
refused 'overlaps' --set airflow.logs.prefix=apps/ --set airflow.logs.bucket=warehouse
refused 'airflow.logs.egress' --set airflow.logs=null
on --set airflow.egress=null >/dev/null || fail "no airflow.egress does not render"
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
def .airflow.defaultPriorityClass '""'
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
# a range written as an address needs the cluster's ranges to be compared with, and an IPv6 one does not count
v4="airflow.clusterCidrs (an IPv4 range is required"
six='airflow.clusterCidrs=["fd00:10:244::/56"]'
extra='airflow.egress.extraRanges=[{"cidr":"10.50.0.0/24","ports":[5432]}]'
refused "$v4" --set-json 'airflow.clusterCidrs=[]'
refused "$v4" --set-json "$six"
refused "$v4" --set-json "$six" --set-json "$extra"
# each of the three places on its own: the other two hold no address
svc='[{"namespace":"store","podSelector":{"app":"x"},"port":9000}]'
for k in airflow.database.egress airflow.logs.egress; do
  refused "$v4" --set-json 'airflow.clusterCidrs=[]' --set-json "airflow.database.egress=$svc" --set-json "airflow.logs.egress=$svc" \
    --set-json "$k=[{\"cidr\":\"10.0.0.0/8\",\"port\":5432}]"
done
refused "$v4" --set-json 'airflow.clusterCidrs=[]' --set-json "airflow.database.egress=$svc" --set-json "airflow.logs.egress=$svc" --set-json "$extra"
# services in the cluster only: no range to compare
on --set-json 'airflow.clusterCidrs=[]' --set-json "airflow.database.egress=$svc" --set-json "airflow.logs.egress=$svc" >/dev/null \
  || fail "in-cluster destinations need no clusterCidrs"
echo "required values OK"

# 5. refused namespaces, in the list and as the probe namespace
for ns in egret egret-engines egret-tasks egret-apps egret-dbt egret-dbt-jobs default kube-system kube-public kube-x; do
  refused "namespace \"$ns\"" --set "airflow.namespaces={af-a,$ns}"
  refused "namespace \"$ns\"" --set "airflow.probeNamespace=$ns"
done
# the names are the configured ones, not the defaults
for k in engineNamespace workflow.tasks.namespace apps.pod.namespace dbt.pod.namespace dbt.job.namespace; do
  refused 'namespace "mine"' --set "$k=mine" --set 'airflow.namespaces={mine}'
done
refused 'namespace "rel"' -n rel --set 'airflow.namespaces={rel}'
# the StarRocks operator's namespaces are taken too
refused 'namespace "starrocks"' --set 'airflow.namespaces={af-a,starrocks}'
refused 'namespace "starrocks"' --set airflow.probeNamespace=starrocks
refused 'namespace "op-b"' --set 'engineNetworkPolicy.operatorNamespaces={op-a,op-b}' --set 'airflow.namespaces={op-b}'
on --set engineNetworkPolicy.operatorNamespaces=null >/dev/null || fail "no operatorNamespaces does not render"
refused 'listed twice' --set 'airflow.namespaces={af-a,af-b,af-a}'
refused 'is the probe namespace' --set 'airflow.namespaces={af-a,egret-airflow-probe}'
refused 'not a namespace name' --set 'airflow.namespaces={Af_A}'
refused 'not a namespace name' --set 'airflow.namespaces={"af-a\nx: y"}'
refused 'not a namespace name' --set-json 'airflow.namespaces=[""]'
echo "refused namespaces OK"

# 6. refused ranges: every place that takes an address
range() { refused "$1" --set-json "airflow.egress.extraRanges=[{\"cidr\":\"$2\",\"ports\":[5432]}]" \
  --set-json 'airflow.clusterCidrs=["10.244.0.0/16","10.96.0.0/12","172.18.0.0/16","fd00:10:244::/56"]'; }
for c in 10.244.3.0/24 10.244.0.0/16 10.0.0.0/8 10.96.0.1/32 172.18.255.255/32 172.16.0.0/12; do range 'overlaps the cluster range' "$c"; done
for c in 169.254.169.254/32 169.254.0.0/16 169.254.170.2/32 100.100.100.200/32 168.63.129.16/32 192.0.0.192/32 100.64.0.0/10; do
  range 'metadata' "$c"; done
range 'every address' 0.0.0.0/0
for c in '::/0' '::ffff:169.254.169.254/128' 'fd00:ec2::254/128' '::ffff:10.244.0.1/128' '2001:db8::/32'; do range 'IPv4 only' "$c"; done
for c in 10.1.2.3 10.1.2.0/33 10.1.2.256/32 010.1.2.0/24 ' 10.1.2.0/24' 10.1.2.0/24,0.0.0.0/0; do range 'not an IPv4 range' "$c"; done
# next to a cluster range is not in it
for c in 10.243.255.255/32 10.245.0.0/16 10.112.0.0/16 172.19.0.0/16; do
  on --set-json "airflow.egress.extraRanges=[{\"cidr\":\"$c\",\"ports\":[5432]}]" \
    --set-json 'airflow.clusterCidrs=["10.244.0.0/16","10.96.0.0/12","172.18.0.0/16"]' >/dev/null || fail "$c refused"
done
cl='airflow.clusterCidrs=["10.244.0.0/16"]'
refused 'not an IPv4 range' --set-json 'airflow.clusterCidrs=["10.244.0.0"]'
for k in airflow.database.egress airflow.logs.egress; do
  refused 'every address' --set-json "$k=[{\"cidr\":\"0.0.0.0/0\",\"port\":5432}]"
  refused 'metadata' --set-json "$k=[{\"cidr\":\"169.254.169.254/32\",\"port\":80}]"
  refused 'overlaps the cluster range' --set-json "$cl" --set-json "$k=[{\"cidr\":\"10.244.1.1/32\",\"port\":5432}]"
  refused 'IPv4 only' --set-json "$k=[{\"cidr\":\"::/0\",\"port\":5432}]"
  # a rule with no destination or no port would open everything
  for e in '{}' '{"port":5432}' '{"cidr":"","port":5432}' '{"namespace":"db","port":5432}' \
           '{"namespace":"db","podSelector":{},"port":5432}' '{"namespace":"","podSelector":{"a":"b"},"port":5432}' '{"podSelector":{"a":"b"},"port":5432}' \
           '{"cidr":"203.0.113.1/32","namespace":"db","podSelector":{"a":"b"},"port":5432}' \
           '{"cidr":"203.0.113.1/32"}' '{"cidr":"203.0.113.1/32","port":0}' '{"cidr":"203.0.113.1/32","port":65536}' \
           '{"cidr":"203.0.113.1/32","ports":[5432]}' '{"cidr":"203.0.113.1/32","port":"all"}'; do
    refused "$k" --set-json "$k=[$e]"
  done
  # a neighbour instance is not a database
  for ns in af-b egret-airflow-probe; do
    refused "$k" --set-json "$k=[{\"namespace\":\"$ns\",\"podSelector\":{\"a\":\"b\"},\"port\":5432}]"
  done
done
for e in '{"cidr":"10.50.0.0/24"}' '{"cidr":"10.50.0.0/24","ports":[]}' '{"cidr":"10.50.0.0/24","ports":[0]}' '{"ports":[5432]}'; do
  refused 'airflow.egress.extraRanges' --set-json "$cl" --set-json "airflow.egress.extraRanges=[$e]"
done
for e in '{"address":"0.0.0.0/0","port":443}' '{"address":"10.0.0.0/8","port":443}' '{"address":"::1","port":443}' \
         '{"address":"169.254.169.254","port":443}' '{"address":"0.0.0.0","port":443}' '{"address":"10.0.0.1"}' '{"port":443}'; do
  refused 'airflow.kubernetesApi' --set-json "airflow.kubernetesApi=[$e]"
done
for v in 0 -1 many 1.5; do refused 'airflow.maxTaskPods must be a whole number' --set "airflow.maxTaskPods=$v"; done
for v in 'airflow.maxTaskPods=null' 'airflow.maxTaskPods='; do
  refused 'airflow.maxTaskPods (it has to be set' --set "$v"
done
echo "refused ranges OK"

# 7. rights. The whole rule set of each role is spelled out: one verb or resource more fails.
on >"$tmp/on.out"
# get <file> <kind> <namespace> <name>
get() { local d; d=$(K=$2 NS=$3 N=$4 yq 'select(.kind == strenv(K) and (.metadata.namespace // "") == strenv(NS) and .metadata.name == strenv(N))' "$1")
  [ -n "$d" ] || fail "no $2 $3/$4"; printf '%s\n' "$d"; }
rules() { yq '.rules[] | . as $r | $r.resources[] | ($r.apiGroups | join(",")) + "/" + . + " " + (($r.resourceNames // []) | join(",")) + " " + ($r.verbs | sort | join(","))' | sort; }
binding() { yq -o=json -I=0 '[.roleRef.kind, .roleRef.name, [.subjects[] | .kind + ":" + .namespace + "/" + .name]]'; }
is() { [ "$1" = "$2" ] || fail "$3:
--- got
$1
--- want
$2"; }
all='create,delete,get,list,patch,update,watch'
for ns in af-a af-b; do
  is "$(get "$tmp/on.out" Role $ns egret-airflow | rules)" "$(sort <<EOT
/configmaps  $all
/namespaces $ns get
/pods  delete,get,list,watch
/secrets  $all
/serviceaccounts  list
/services  $all
apps/deployments  $all
batch/jobs  create,delete,get,list,patch,watch
networking.k8s.io/networkpolicies  list
policy/poddisruptionbudgets  $all
rbac.authorization.k8s.io/rolebindings  list
EOT
)" "egret's role in $ns"
  is "$(get "$tmp/on.out" RoleBinding $ns egret-airflow | binding)" '["Role","egret-airflow",["ServiceAccount:egret/egret"]]' "egret binding $ns"
  is "$(get "$tmp/on.out" Role $ns airflow-scheduler | rules)" "$(sort <<EOT
/pods  create,delete,get,list,patch,watch
EOT
)" "scheduler role in $ns"
  is "$(get "$tmp/on.out" RoleBinding $ns airflow-scheduler | binding)" "[\"Role\",\"airflow-scheduler\",[\"ServiceAccount:$ns/airflow-scheduler\"]]" "scheduler binding $ns"
  for sa in scheduler:true worker:false component:false probe:false; do
    got=$(get "$tmp/on.out" ServiceAccount $ns "airflow-${sa%:*}" | yq .automountServiceAccountToken)
    is "$got" "${sa#*:}" "token mount of airflow-${sa%:*} in $ns"
  done
done
p=egret-airflow-probe
is "$(get "$tmp/on.out" Role $p egret-airflow | rules)" "$(sort <<EOT
/namespaces $p get
/pods  delete,get,list,watch
batch/jobs  create,delete,get,list,patch,watch
EOT
)" "egret's role in the probe namespace"
is "$(get "$tmp/on.out" RoleBinding $p egret-airflow | binding)" '["Role","egret-airflow",["ServiceAccount:egret/egret"]]' "probe binding"
is "$(get "$tmp/on.out" ServiceAccount $p airflow-probe | yq .automountServiceAccountToken)" false "probe token"
# the release namespace is the one egret's account lives in
on -n rel >"$tmp/rel.out"
is "$(get "$tmp/rel.out" RoleBinding af-a egret-airflow | binding)" '["Role","egret-airflow",["ServiceAccount:rel/egret"]]' "binding follows the release namespace"

# 8. the whole inventory: nothing else is rendered (no cluster role, no further binding or account)
inventory() { yq -N '.kind + " " + (.metadata.namespace // "-") + "/" + .metadata.name' "$1" | grep -v '^ -/$' | sort; }
added() { comm -13 <(inventory "$tmp/def.yaml") <(inventory "$1"); }
is "$(comm -23 <(inventory "$tmp/def.yaml") <(inventory "$tmp/on.out"))" "" "objects lost by enabling airflow"
want() {
  for ns in af-a af-b; do
    printf '%s\n' "Role $ns/egret-airflow" "RoleBinding $ns/egret-airflow" "Role $ns/airflow-scheduler" "RoleBinding $ns/airflow-scheduler" \
      "ServiceAccount $ns/airflow-scheduler" "ServiceAccount $ns/airflow-worker" "ServiceAccount $ns/airflow-component" "ServiceAccount $ns/airflow-probe" \
      "NetworkPolicy $ns/airflow-default-deny" "NetworkPolicy $ns/airflow-egress" "NetworkPolicy $ns/airflow-api-ingress" \
      "ResourceQuota $ns/airflow" "LimitRange $ns/airflow"
  done
  printf '%s\n' "Role $p/egret-airflow" "RoleBinding $p/egret-airflow" "ServiceAccount $p/airflow-probe" \
    "NetworkPolicy $p/airflow-probe" "PriorityClass -/egret-airflow-component" \
    "ValidatingAdmissionPolicy -/egret-airflow-task-pods" "ValidatingAdmissionPolicyBinding -/egret-airflow-task-pods"
}
echo "rights OK"

# 9. network walls. The whole spec of each policy is spelled out: one destination or port more fails.
canon() { yq -o=json -I=0 'sort_keys(..)' -; }
spec() { get "$1" NetworkPolicy "$2" "$3" | yq .spec | canon; }
private='10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 100.64.0.0/10, 169.254.0.0/16, 0.0.0.0/8, 127.0.0.0/8, 192.0.0.0/24, 198.18.0.0/15, 224.0.0.0/4, 240.0.0.0/4, 168.63.129.16/32'
ns_is() { echo "{ namespaceSelector: { matchLabels: { kubernetes.io/metadata.name: $1 } } }"; }
cat >"$tmp/egress.want" <<EOT
podSelector: {}
policyTypes: [Egress]
egress:
  - to: [{ namespaceSelector: { matchLabels: { kubernetes.io/metadata.name: kube-system } }, podSelector: { matchLabels: { k8s-app: kube-dns } } }]
    ports: [{ protocol: UDP, port: 53 }, { protocol: TCP, port: 53 }]
  - to: [{ podSelector: { matchLabels: { egret/component: api-server } } }]
    ports: [{ protocol: TCP, port: 8080 }]
  - to: [{ namespaceSelector: { matchLabels: { kubernetes.io/metadata.name: egret } }, podSelector: { matchLabels: { app: egret } } }]
    ports: [{ protocol: TCP, port: 8084 }]
  - to: [$(ns_is egret-engines)]
    ports: [{ protocol: TCP, port: 8443 }, { protocol: TCP, port: 9030 }]
  - to: [{ ipBlock: { cidr: 203.0.113.10/32 } }]
    ports: [{ protocol: TCP, port: 5432 }]
  - to: [{ namespaceSelector: { matchLabels: { kubernetes.io/metadata.name: store } }, podSelector: { matchLabels: { app: rustfs } } }]
    ports: [{ protocol: TCP, port: 9000 }]
  - to: [{ ipBlock: { cidr: 172.18.0.2/32 } }]
    ports: [{ protocol: TCP, port: 6443 }]
  - to: [{ ipBlock: { cidr: 0.0.0.0/0, except: [$private, 10.244.0.0/16] } }]
    ports: [{ protocol: TCP, port: 443 }]
EOT
for ns in af-a af-b; do
  is "$(spec "$tmp/on.out" $ns airflow-default-deny)" "$(echo '{ podSelector: {}, policyTypes: [Ingress, Egress] }' | canon)" "default deny $ns"
  is "$(spec "$tmp/on.out" $ns airflow-egress)" "$(canon <"$tmp/egress.want")" "egress $ns"
  is "$(spec "$tmp/on.out" $ns airflow-api-ingress)" "$(canon <<EOT
podSelector: { matchLabels: { egret/component: api-server } }
policyTypes: [Ingress]
ingress:
  - from: [{ podSelector: {} }, { namespaceSelector: { matchLabels: { kubernetes.io/metadata.name: egret } }, podSelector: { matchLabels: { app: egret } } }]
    ports: [{ protocol: TCP, port: 8080 }]
EOT
)" "api ingress $ns"
done
is "$(spec "$tmp/on.out" egret-airflow-probe airflow-probe)" "$(echo '{ podSelector: {}, policyTypes: [Egress], egress: [{}] }' | canon)" "probe policy"

# the optional parts: cluster ranges are excepted (IPv4 only), each extra range has its own ports,
# every API server address has its own port
on --set-json 'airflow.clusterCidrs=["10.244.0.0/16","203.0.113.128/25","fd00:10:244::/56"]' \
  --set-json 'airflow.egress.extraRanges=[{"cidr":"10.50.0.0/24","ports":[5432,8443]},{"cidr":"192.168.7.7/32","ports":[22]}]' \
  --set-json 'airflow.kubernetesApi=[{"address":"172.18.0.2","port":6443},{"address":"172.18.0.3","port":443}]' >"$tmp/x.out"
rule() { spec "$tmp/x.out" af-a airflow-egress | yq -p=json -o=json -I=0 "$1"; }
is "$(rule '.egress[] | select(.to[0].ipBlock.cidr == "10.50.0.0/24") | .ports[].port' | xargs)" "5432 8443" "extra range ports"
is "$(rule '.egress[] | select(.to[0].ipBlock.cidr == "192.168.7.7/32") | .ports[].port' | xargs)" "22" "second extra range"
is "$(rule '.egress[] | select(.to[0].ipBlock.cidr == "172.18.0.3/32") | .ports[].port' | xargs)" "443" "second API address"
is "$(rule '.egress[] | select(.to[0].ipBlock.cidr == "0.0.0.0/0") | .to[0].ipBlock.except | join(",")' | tr -d '"')" \
  "$(tr -d ' ' <<<"$private"),10.244.0.0/16,203.0.113.128/25" "cluster ranges excepted"
is "$(rule '.egress | length')" 11 "rule count with extras"
# names that can be configured are followed
on -n rel --set engineNamespace=eng >"$tmp/y.out"
got=$(spec "$tmp/y.out" af-a airflow-egress)
grep -q '"kubernetes.io/metadata.name":"eng"' <<<"$got" || fail "engine namespace not followed"
grep -q '"kubernetes.io/metadata.name":"rel"' <<<"$got" || fail "release namespace not followed"
echo "egress and ingress OK"

# 10. the engines admit the instance namespaces, by namespace, on the query ports only
airflow_rule() { get "$1" NetworkPolicy egret-engines egret-engine-isolation \
  | yq -o=json -I=0 '[.spec.ingress[] | select(.from[0].namespaceSelector.matchExpressions != null)]' | canon; }
is "$(airflow_rule "$tmp/on.out")" "$(echo '[{ from: [{ namespaceSelector: { matchExpressions: [{ key: kubernetes.io/metadata.name, operator: In, values: [af-a, af-b] }] } }], ports: [{ protocol: TCP, port: 8443 }, { protocol: TCP, port: 9030 }] }]' | canon)" "engine ingress"
is "$(get "$tmp/on.out" NetworkPolicy egret-engines egret-engine-isolation | yq '.spec.ingress | length')" \
   "$(( $(get "$tmp/def.yaml" NetworkPolicy egret-engines egret-engine-isolation | yq '.spec.ingress | length') + 1 ))" "one engine rule added"
echo "engine ingress OK"

# 11. quota, limits, priority. Pods: the task pods, 5 components (API server 2), one surge for each of
# the 4 deployments, the migration job and the probe.
for ns in af-a af-b; do
  is "$(get "$tmp/on.out" ResourceQuota $ns airflow | yq .spec | canon)" '{"hard":{"pods":"31"}}' "quota $ns"
  is "$(get "$tmp/on.out" LimitRange $ns airflow | yq .spec | canon)" \
    "$(echo '{ limits: [{ type: Container, defaultRequest: { cpu: 100m, memory: 384Mi }, default: { cpu: "1", memory: 2Gi }, max: { cpu: "2", memory: 4Gi } }] }' | canon)" "limit range $ns"
done
on --set airflow.maxTaskPods=5 >"$tmp/q.out"
is "$(get "$tmp/q.out" ResourceQuota af-a airflow | yq -o=json -I=0 .spec.hard.pods)" '"16"' "quota follows maxTaskPods"
pc=$(yq 'select(.kind == "PriorityClass")' "$tmp/on.out")
is "$(yq -o=json -I=0 '[.metadata.name, .value > 0, .globalDefault, .preemptionPolicy]' <<<"$pc")" \
  '["egret-airflow-component",true,false,"Never"]' "priority class"
echo "quota, limits, priority OK"

# 12. namespaces: only when asked, restricted, and never removed by helm
is "$(yq -N 'select(.kind == "Namespace") | .metadata.name' "$tmp/on.out" | grep -E 'af-|airflow' || true)" "" "namespaces without createNamespaces"
on --set airflow.createNamespaces=true >"$tmp/ns.out"
for ns in af-a af-b egret-airflow-probe; do
  is "$(get "$tmp/ns.out" Namespace "" $ns | yq -o=json -I=0 '[.metadata.labels, .metadata.annotations]' | canon)" \
    "$(echo '[{ pod-security.kubernetes.io/enforce: restricted, pod-security.kubernetes.io/enforce-version: latest }, { helm.sh/resource-policy: keep }]' | canon)" "namespace $ns"
done
is "$(added "$tmp/ns.out")" "$( { want; printf '%s\n' "Namespace -/af-a" "Namespace -/af-b" "Namespace -/$p"; } | sort)" "inventory with namespaces"
is "$(added "$tmp/on.out")" "$(want | sort)" "inventory"
is "$(yq -N 'select(.kind == "ClusterRole" or .kind == "ClusterRoleBinding") | .metadata.name' "$tmp/on.out")" "" "cluster roles"
echo "namespaces and inventory OK"

# 13. a name taken out of the list keeps its walls and egret's rights: these objects, and no others,
# stay when the upgrade no longer renders them
kept() { yq -N 'select(.metadata.annotations["helm.sh/resource-policy"] == "keep") | .kind + " " + (.metadata.namespace // "-") + "/" + .metadata.name' "$1" | sort; }
is "$(kept "$tmp/on.out")" "$(for ns in af-a af-b; do
  printf '%s\n' "NetworkPolicy $ns/airflow-default-deny" "NetworkPolicy $ns/airflow-egress" "NetworkPolicy $ns/airflow-api-ingress" \
    "ResourceQuota $ns/airflow" "LimitRange $ns/airflow" "Role $ns/egret-airflow" "RoleBinding $ns/egret-airflow"
done | sort)" "kept objects"
echo "kept objects OK"

# 14. the admission policy for task pods (what it refuses is shown on a cluster: test-airflow-admission-kind.sh)
vap() { get "$tmp/on.out" "$1" "" egret-airflow-task-pods | yq "$2" | canon; }
P=ValidatingAdmissionPolicy B=ValidatingAdmissionPolicyBinding
is "$(vap $P '[.apiVersion, .spec.failurePolicy, .spec.paramKind]')" \
  '["admissionregistration.k8s.io/v1","Fail",{"apiVersion":"v1","kind":"ConfigMap"}]' "policy head"
is "$(vap $P '.spec.matchConstraints.resourceRules')" \
  "$(echo '[{ apiGroups: [""], apiVersions: [v1], operations: [CREATE, UPDATE, DELETE], resources: [pods, pods/ephemeralcontainers, pods/resize] }]' | canon)" "what is matched"
is "$(vap $P '.spec.matchConditions[].expression')" \
  "\"request.userInfo.username in ['system:serviceaccount:af-a:airflow-scheduler','system:serviceaccount:af-b:airflow-scheduler']\"" "who is matched"
listed="$(echo '{ matchExpressions: [{ key: kubernetes.io/metadata.name, operator: In, values: [af-a, af-b] }] }' | canon)"
is "$(vap $B .spec.policyName)" '"egret-airflow-task-pods"' "binding's policy"
is "$(vap $B .spec.validationActions)" '["Deny"]' "binding denies"
is "$(vap $B .spec.paramRef)" "$(echo '{ name: egret-airflow-admission, parameterNotFoundAction: Deny }' | canon)" "parameters"
is "$(vap $B .spec.matchResources.namespaceSelector)" "$listed" "listed namespaces"
# the size is the limit range's maximum
max=$(yq -o=json -I=0 'select(.kind == "LimitRange" and .metadata.namespace == "af-a") | .spec.limits[0].max' "$tmp/on.out")
for r in cpu memory; do
  grep -qF "quantity('$(yq -p=json ".$r" <<<"$max")')" "$tmp/on.out" || fail "policy does not bound $r at the limit range's max"
done
echo "admission policy OK"

# 15. Kubernetes 1.30 is the first with this policy API
for v in 1.29.9 1.29.0-gke.100 1.24.0; do refused 'Kubernetes 1.30' --kube-version "$v"; done
for v in 1.30.0 1.30.0-gke.100 1.37.0; do on --kube-version "$v" >/dev/null || fail "Kubernetes $v refused"; done
tpl --kube-version 1.29.0 >/dev/null || fail "with Airflow off, Kubernetes 1.29 is refused"
echo "Kubernetes version OK"

# 16. bundled stores: a destination that IS the bundled database or object store opens that store's
# ingress to the instance namespaces, on the data port only
listed_ns='{ namespaceSelector: { matchExpressions: [{ key: kubernetes.io/metadata.name, operator: In, values: [af-a, af-b] }] } }'
admit() { echo "{ from: [$listed_ns], ports: [{ protocol: TCP, port: $1 }] }" | canon; }
ingress() { get "$1" NetworkPolicy egret "$2" | yq -o=json -I=0 .spec.ingress; }
# <file> <policy> <port>: the default render's rules, then exactly one for the instances
opened() { is "$(ingress "$1" "$2" | canon)" "$({ ingress "$tmp/def.yaml" "$2"; admit "$3"; } | yq -p=json -o=json -I=0 ea '[.] | .[0] + [.[1]] | sort_keys(..)')" "$2 admits the instances"; }
untouched() { is "$(ingress "$1" "$2" | canon)" "$(ingress "$tmp/def.yaml" "$2" | canon)" "$2 unchanged"; }
pg='{"namespace":"egret","podSelector":{"app":"postgres"},"port":5432}'
s3='{"namespace":"egret","podSelector":{"app":"rustfs"},"port":9000}'
for p in egret-postgres-ingress egret-rustfs-ingress; do untouched "$tmp/on.out" $p; done
on --set-json "airflow.database.egress=[$pg]" >"$tmp/pg.out"
opened "$tmp/pg.out" egret-postgres-ingress 5432
untouched "$tmp/pg.out" egret-rustfs-ingress
on --set-json "airflow.logs.egress=[$s3]" >"$tmp/s3.out"
opened "$tmp/s3.out" egret-rustfs-ingress 9000
untouched "$tmp/s3.out" egret-postgres-ingress
# either list points at either store; two entries for one store give one rule
on --set-json "airflow.database.egress=[$s3,$pg]" --set-json "airflow.logs.egress=[$pg,$s3]" >"$tmp/both.out"
opened "$tmp/both.out" egret-postgres-ingress 5432
opened "$tmp/both.out" egret-rustfs-ingress 9000
# the console stays closed to instances when other peers are given it
on --set-json "airflow.logs.egress=[$s3]" --set-json 'deps.rustfs.networkPolicy.extraFrom=[{"podSelector":{"matchLabels":{"a":"b"}}}]' >"$tmp/x9.out"
got=$(ingress "$tmp/x9.out" egret-rustfs-ingress | yq -p=json -o=json -I=0 '[.[] | select(.from[0].namespaceSelector.matchExpressions != null)]' | canon)
is "$got" "$(echo "[$(admit 9000)]" | canon)" "console closed with extraFrom"
for e in "${pg/5432/5433}" "${s3/9000/9001}"; do
  refused 'instances are admitted on' --set-json "airflow.logs.egress=[$e]"
done
# the release namespace holds Egret: nothing there is a destination except a bundled store
into='only the bundled database'
for e in "${pg/postgres/mydb}" "${pg/postgres/egret-backend}" '{"namespace":"egret","podSelector":{"app":"postgres","tier":"x"},"port":5432}'; do
  for list in database logs; do refused "$into" --set-json "airflow.$list.egress=[$e]"; done
done
# a bundled store that is switched off is not one
refused "$into" --set postgresql.enabled=false --set externalDatabase.host=db --set externalDatabase.existingSecret=s \
  --set-json "airflow.database.egress=[$pg]"
refused "$into" --set rustfs.enabled=false --set externalS3.endpoint=http://s3:9000 --set externalS3.bucket=b \
  --set externalS3.existingSecret=s --set-json "airflow.logs.egress=[$s3]"
# outside the release namespace the chart has no say
for e in "${pg/\"egret\"/\"db\"}" '{"namespace":"db","podSelector":{"app":"mydb"},"port":6000}'; do
  on --set-json "airflow.database.egress=[$e]" >"$tmp/n.out" || fail "$e refused"
  untouched "$tmp/n.out" egret-postgres-ingress
done
echo "bundled stores OK"

# 17. the internal listener: port 8084 on the pod and the Service, admitted from the instance
# namespaces only, and none of it with Airflow off
is "$(ingress "$tmp/on.out" egret-ingress | canon)" "$({ ingress "$tmp/def.yaml" egret-ingress; admit 8084; } | yq -p=json -o=json -I=0 ea '[.] | .[0] + [.[1]] | sort_keys(..)')" "listener ingress"
port_of() { get "$1" "$2" egret egret | yq -o=json -I=0 "$3" ; }
is "$(port_of "$tmp/on.out" Service '[.spec.ports[] | select(.port == 8084) | [.name, .targetPort]]')" '[["airflow",8084]]' "service port"
is "$(port_of "$tmp/on.out" Deployment '[.spec.template.spec.containers[0].ports[] | select(.containerPort == 8084)] | length')" 1 "container port"
! grep -q 8084 "$tmp/def.yaml" || fail "8084 with Airflow off"
refused 'opa.port' --set opa.port=8084 --set ranger.enabled=true
refused 'set engineNetworkPolicy.enabled=true' --set engineNetworkPolicy.enabled=false
tpl --set engineNetworkPolicy.enabled=false >/dev/null || fail "with Airflow off, engineNetworkPolicy.enabled=false is refused"
echo "internal listener OK"

# 18. settings: where the administrator URL comes from
refused 'airflow.database.adminUrl and airflow.database.existingSecret' \
  --set airflow.database.adminUrl=postgres://a@b/c --set airflow.database.existingSecret=mine
! grep -q DEFAULT_PRIORITY_CLASS "$tmp/on.out" || fail "a default priority class without one set"
on --set airflow.defaultPriorityClass=site-default | grep -qF '{ name: EGRET_AIRFLOW__DEFAULT_PRIORITY_CLASS, value: "site-default" }' \
  || fail "the default priority class does not reach the backend"
echo "settings OK"
