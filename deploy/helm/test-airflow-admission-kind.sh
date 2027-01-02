#!/usr/bin/env bash
# The admission policy of Managed Airflow (design section 6, I7) on a throwaway kind cluster, as the
# scheduler's own account, with server-side dry runs:
#   - each forbidden request is refused by this policy, with the message of the rule it breaks;
#   - the task pod of airflow-task-pod.yaml is accepted, also under Pod Security `restricted`;
#   - each rule is removed once, and its cases are then accepted (the mutations run side by side,
#     each as a copy of the policy over a namespace of its own).
# Nothing is scheduled (the node is cordoned), so no image is pulled. Not run in CI.
# Needs kind, kubectl, helm, docker and mikefarah yq v4.
#   NODE_IMAGE=kindest/node:v1.30.13  the Kubernetes version (default: kind's)
#   EXTRA_POD=pod.json                one more pod that must be accepted, e.g. what Airflow builds
set -euo pipefail
cd "$(dirname "$0")"
HELM=${HELM:-helm}
cluster=airflow-admission-$$
tmp=$(mktemp -d)
cleanup() {
  kind delete cluster --name "$cluster" >/dev/null 2>&1 || echo "WARNING: kind cluster $cluster was not removed" >&2
  rm -rf "$tmp"
}
trap cleanup EXIT
trap 'exit 1' INT TERM
fail() { echo "FAIL: $*" >&2; exit 1; }
start=$SECONDS

image=registry.example/egret-airflow:1
other=registry.example/other:1
instance=0f8fad5b-d9cb-469f-a165-70867728950e
policy=egret-airflow-task-pods
cm=egret-airflow-admission
log=airflow-log-credential

export KUBECONFIG=$tmp/kubeconfig
kind create cluster --name "$cluster" ${NODE_IMAGE:+--image "$NODE_IMAGE"} --wait 120s >"$tmp/kind.log" 2>&1 \
  || { tail -20 "$tmp/kind.log" >&2; fail "no cluster"; }
kubectl cordon "$cluster-control-plane" >/dev/null
version=$(kubectl version -o json | yq -p=json .serverVersion.gitVersion)
echo "== Kubernetes $version, $("$HELM" version --template '{{.Version}}')"

# render <namespaces, comma separated> <template...>
render() { local ns=$1 t args=(); shift
  for t in "$@"; do args+=(-s "templates/airflow/$t.yaml"); done
  "$HELM" template egret ./egret -n egret --set deps.postgres.password=render-test --kube-version "$version" "${args[@]}" -f - <<EOF
airflow:
  enabled: true
  iKnowThisIsNotReleased: true
  namespaces: [$ns]
  image: $image
  database: { egress: [{ cidr: 203.0.113.10/32, port: 5432 }] }
  logs: { egress: [{ namespace: store, podSelector: { app: rustfs }, port: 9000 }] }
  kubernetesApi: [{ address: 172.18.0.2, port: 6443 }]
  clusterCidrs: [10.244.0.0/16]
EOF
}

# ---------------------------------------------------------------- the cases
# The pod of the template, as JSON.
sed -e "s|\${IMAGE}|$image|" -e "s|\${INSTANCE}|$instance|" airflow-task-pod.yaml | yq -o=json '.metadata.name = "new"' >"$tmp/pod.json"

# case_ <name> <kind> <rule tag, or ok> <solo|multi> <argument>
#   kind: create (argument: yq edit of the template pod), patch-task, patch-comp (a strategic merge
#   patch), delete-task, delete-comp, ephemeral. solo: only this rule refuses it, so without the rule
#   the request passes.
cases=()
case_() { cases+=("$1"$'\t'"$2"$'\t'"$3"$'\t'"$4"$'\t'"${5-}"); }
c='.spec.containers[0]'
init() { echo ".spec.initContainers = [$c] | .spec.initContainers[0].name = \"init\""; }
vol() { echo ".spec.volumes += [$1]"; }
secretenv() { echo "[{\"name\":\"X\",\"valueFrom\":{\"secretKeyRef\":{\"name\":\"$1\",\"key\":\"k\"}}}]"; }

# accepted
case_ template           create ok solo '.'
case_ generate-name      create ok solo 'del(.metadata.name) | .metadata.generateName = "task-"'
case_ init-step          create ok solo "$(init)"
case_ largest-size       create ok solo "$c.resources = {\"requests\":{\"cpu\":\"2\",\"memory\":\"4Gi\"},\"limits\":{\"cpu\":\"2000m\",\"memory\":\"4096Mi\"}}"
case_ log-secret-as-env  create ok solo "$c.env += $(secretenv $log) | $c.envFrom = [{\"secretRef\":{\"name\":\"$log\"}}]"
case_ configmap-env      create ok solo "$c.envFrom = [{\"configMapRef\":{\"name\":\"airflow-config\"}}]"
case_ airflow-metadata   create ok solo '.metadata.labels += {"dag_id":"d","task_id":"t","run_id":"r","try_number":"1","map_index":"0","logical_date":"x","ti_id":"u","airflow-worker":"1","airflow_version":"3.4.1","kubernetes_executor":"True"} | .metadata.annotations = {"dag_id":"d","task_id":"t","run_id":"r","try_number":"1","map_index":"0","logical_date":"x","task_instance_id":"u"}'
case_ default-toleration create ok solo '.spec.tolerations = [{"key":"node.kubernetes.io/not-ready","operator":"Exists","effect":"NoExecute","tolerationSeconds":300}]'
# fifty init containers with 100 variables each: the rules stay within the API server's cost budget
case_ many-containers    create ok solo "$c as \$b | .spec.initContainers = [range(0;50) | \$b]"

# a new pod
case_ image               create image      solo "$c.image = \"$other\""
case_ init-image          create image      solo "$(init) | .spec.initContainers[0].image = \"$other\""
case_ instance-other      create instance   solo '.metadata.labels."egret/instance" = "11111111-1111-1111-1111-111111111111"'
case_ instance-none       create instance   solo 'del(.metadata.labels."egret/instance")'
case_ component-api       create component  solo '.metadata.labels."egret/component" = "api-server"'
case_ component-none      create component  solo 'del(.metadata.labels."egret/component")'
case_ service-label       create labels     solo '.metadata.labels.app = "egret"'
case_ other-egret-label   create labels     solo '.metadata.labels."egret/extra" = "x"'
case_ network-annotation  create annotations solo '.metadata.annotations."k8s.v1.cni.cncf.io/networks" = "x"'
case_ finalizer           create finalizer  solo '.metadata.finalizers = ["example.com/hold"]'
case_ owner               create finalizer  solo '.metadata.ownerReferences = [{"apiVersion":"v1","kind":"Pod","name":"comp","uid":"00000000-0000-0000-0000-000000000000"}]'
for sa in airflow-component airflow-probe airflow-scheduler default; do
  case_ "account-$sa"     create account    solo ".spec.serviceAccountName = \"$sa\""
done
# with it, Kubernetes also adds the token's volume, which the volume rule refuses
case_ token-mounted       create token      multi '.spec.automountServiceAccountToken = true'
case_ token-unset         create token      solo 'del(.spec.automountServiceAccountToken)'
case_ two-containers      create containers solo ".spec.containers += [$c] | .spec.containers[1].name = \"side\""
case_ sidecar-init        create containers solo "$(init) | .spec.initContainers[0].restartPolicy = \"Always\""
case_ second-secret       create volumes    solo "$(vol '{"name":"x","secret":{"secretName":"airflow-fernet"}}')"
case_ other-secret        create volumes    solo '(.spec.volumes[] | select(.name == "log-credential")).secret.secretName = "airflow-database"'
case_ secret-sub-path     create volumes    solo "(.spec.volumes[] | select(.name == \"log-credential\")).secret.secretName = \"airflow-database\" | ($c.volumeMounts[] | select(.name == \"log-credential\")).subPath = \"url\""
case_ projected-secrets   create volumes    solo "(.spec.volumes[] | select(.name == \"log-credential\")) = {\"name\":\"log-credential\",\"projected\":{\"sources\":[{\"secret\":{\"name\":\"$log\"}},{\"secret\":{\"name\":\"airflow-fernet\"}}]}}"
case_ csi-volume          create volumes    solo '(.spec.volumes[] | select(.name == "log-credential")) = {"name":"log-credential","csi":{"driver":"secrets-store.csi.k8s.io","readOnly":true}}'
case_ host-path           create volumes    solo '(.spec.volumes[] | select(.name == "tmp")) = {"name":"tmp","hostPath":{"path":"/"}}'
case_ configmap-volume    create volumes    solo "$(vol '{"name":"x","configMap":{"name":"c"}}')"
case_ memory-volume       create volumes    solo '(.spec.volumes[] | select(.name == "tmp")).emptyDir.medium = "Memory"'
case_ bigger-volume       create volumes    solo '(.spec.volumes[] | select(.name == "tmp")).emptyDir.sizeLimit = "100Gi"'
case_ env-secret          create env-secret solo "$c.env += $(secretenv airflow-database)"
case_ init-env-secret     create env-secret solo "$(init) | .spec.initContainers[0].env = $(secretenv airflow-database)"
case_ env-from-secret     create env-from   solo "$c.envFrom = [{\"secretRef\":{\"name\":\"airflow-fernet\"}}]"
case_ priority-class      create priority   solo '.spec.priorityClassName = "system-cluster-critical"'
case_ node-name           create node-name  solo ".spec.nodeName = \"$cluster-control-plane\""
case_ node-selector       create node-choice solo '.spec.nodeSelector = {"kubernetes.io/os":"linux"}'
case_ affinity            create node-choice solo '.spec.affinity = {"podAffinity":{"requiredDuringSchedulingIgnoredDuringExecution":[{"topologyKey":"kubernetes.io/hostname","labelSelector":{"matchLabels":{"a":"b"}}}]}}'
case_ runtime-class       create runtime-class solo '.spec.runtimeClassName = "plain"'
case_ other-scheduler     create scheduler  solo '.spec.schedulerName = "mine"'
case_ toleration-plane    create toleration solo '.spec.tolerations = [{"key":"node-role.kubernetes.io/control-plane","operator":"Exists","effect":"NoSchedule"}]'
case_ toleration-all      create toleration solo '.spec.tolerations = [{"operator":"Exists"}]'
case_ host-network        create host       solo '.spec.hostNetwork = true'
case_ host-pid            create host       solo '.spec.hostPID = true'
case_ host-ipc            create host       solo '.spec.hostIPC = true'
case_ host-port           create host       solo "$c.ports = [{\"containerPort\":80,\"hostPort\":80}]"
case_ privileged          create privilege  solo "$c.securityContext.privileged = true | $c.securityContext.allowPrivilegeEscalation = true"
case_ escalation          create privilege  solo "del($c.securityContext.allowPrivilegeEscalation)"
case_ capability          create privilege  solo "$c.securityContext.capabilities.add = [\"NET_ADMIN\"]"
case_ sysctl              create privilege  solo '.spec.securityContext.sysctls = [{"name":"net.ipv4.ip_unprivileged_port_start","value":"0"}]'
# what Pod Security `restricted` asks, required by the policy itself
unconfined='{"type":"Unconfined"}'
case_ root-user           create restricted solo '.spec.securityContext.runAsUser = 0'
case_ root-container      create restricted solo "$c.securityContext.runAsUser = 0"
case_ root-init           create restricted solo "$(init) | .spec.initContainers[0].securityContext.runAsUser = 0"
case_ no-security-context create restricted solo 'del(.spec.securityContext)'
case_ non-root-unset      create restricted solo 'del(.spec.securityContext.runAsNonRoot)'
case_ non-root-off        create restricted solo '.spec.securityContext.runAsNonRoot = false'
case_ non-root-override   create restricted solo "$c.securityContext.runAsNonRoot = false"
case_ capabilities-kept   create restricted solo "del($c.securityContext.capabilities)"
case_ capabilities-some   create restricted solo "$c.securityContext.capabilities.drop = [\"NET_RAW\"]"
case_ init-capabilities   create restricted solo "$(init) | del(.spec.initContainers[0].securityContext.capabilities)"
case_ seccomp-unset       create restricted solo 'del(.spec.securityContext.seccompProfile)'
case_ seccomp-unconfined  create restricted solo ".spec.securityContext.seccompProfile = $unconfined"
case_ seccomp-override    create restricted solo "$c.securityContext.seccompProfile = $unconfined"
case_ apparmor-pod        create restricted solo ".spec.securityContext.appArmorProfile = $unconfined"
case_ apparmor-container  create restricted solo "$c.securityContext.appArmorProfile = $unconfined"
case_ selinux-pod         create restricted solo '.spec.securityContext.seLinuxOptions = {"type":"spc_t"}'
case_ selinux-container   create restricted solo "$c.securityContext.seLinuxOptions = {\"type\":\"spc_t\"}"
case_ lifecycle-hook      create probes     solo "$c.lifecycle = {\"postStart\":{\"httpGet\":{\"host\":\"169.254.169.254\",\"port\":80}}}"
case_ probe               create probes     solo "$c.livenessProbe = {\"tcpSocket\":{\"host\":\"169.254.169.254\",\"port\":80}}"
case_ too-much-cpu        create size       solo "$c.resources.limits.cpu = \"2001m\""
case_ too-much-memory     create size       solo "$c.resources.limits.memory = \"5Gi\""
case_ big-init            create size       solo "$(init) | .spec.initContainers[0].resources.limits.memory = \"5Gi\""
case_ no-resources        create size       solo "del($c.resources)"
case_ extended-resource   create size       solo "$c.resources.requests.\"example.com/gpu\" = \"1\" | $c.resources.limits.\"example.com/gpu\" = \"1\""
case_ generate-name-bad   create host       solo 'del(.metadata.name) | .metadata.generateName = "task-" | .spec.hostNetwork = true'

# existing pods: `comp` (the API server) and `task`
case_ done-label         patch-task ok solo '{"metadata":{"labels":{"airflow_executor_done":"True"}}}'
case_ revoked-label      patch-task ok solo '{"metadata":{"labels":{"airflow_pod_revoked":"True"}}}'
case_ adopt              patch-task ok solo '{"metadata":{"labels":{"airflow-worker":"7"},"annotations":{"task_instance_id":"u"}}}'
case_ delete-task        delete-task ok solo
case_ comp-delete        delete-comp task-only solo
case_ comp-patch         patch-comp task-only solo '{"metadata":{"labels":{"airflow-worker":"7"}}}'
case_ comp-image         patch-comp task-only multi "{\"spec\":{\"containers\":[{\"name\":\"base\",\"image\":\"$other\"}]}}"
case_ comp-relabel       patch-comp task-only multi '{"metadata":{"labels":{"egret/component":"task"}}}'
case_ task-image         patch-task update-spec solo "{\"spec\":{\"containers\":[{\"name\":\"base\",\"image\":\"$other\"}]}}"
case_ task-deadline      patch-task update-spec solo '{"spec":{"activeDeadlineSeconds":1000000}}'
# a pod's tolerations can only grow: the two Kubernetes added, and one more
case_ task-toleration    patch-task update-spec solo '{"spec":{"tolerations":[{"key":"node.kubernetes.io/not-ready","operator":"Exists","effect":"NoExecute","tolerationSeconds":300},{"key":"node.kubernetes.io/unreachable","operator":"Exists","effect":"NoExecute","tolerationSeconds":300},{"operator":"Exists"}]}}'
case_ task-to-api        patch-task update-labels solo '{"metadata":{"labels":{"egret/component":"api-server"}}}'
case_ task-service-label patch-task update-labels solo '{"metadata":{"labels":{"app":"egret"}}}'
case_ task-label-gone    patch-task update-labels solo '{"metadata":{"labels":{"egret/instance":null}}}'
case_ task-annotation    patch-task update-annotations solo '{"metadata":{"annotations":{"k8s.v1.cni.cncf.io/networks":"x"}}}'
case_ task-finalizer     patch-task update-owners solo '{"metadata":{"finalizers":["example.com/hold"]}}'
case_ task-owner         patch-task update-owners solo '{"metadata":{"ownerReferences":[{"apiVersion":"v1","kind":"Pod","name":"comp","uid":"00000000-0000-0000-0000-000000000000"}]}}'
case_ debug-container    ephemeral ephemeral multi

# ---------------------------------------------------------------- namespaces and objects
rules=$(render af-a admission-policy | yq -N 'select(.kind == "ValidatingAdmissionPolicy") | .spec.validations[].message | sub(":.*", "") | sub("I7/", "")')
mutants=()
for r in $rules; do mutants+=("m-$r"); done
bad=(c-no-image c-no-instance c-two-images c-two-instances c-bad-instance c-empty)
all=(af-a af-r af-b c-priority "${bad[@]}")
list() { local IFS=,; echo "$*"; }

for ns in "${all[@]}" "${mutants[@]}" m-error m-ignore; do echo "---
apiVersion: v1
kind: Namespace
metadata: { name: $ns }"; done >"$tmp/ns.yaml"
kubectl apply -f "$tmp/ns.yaml" >/dev/null
kubectl label ns af-r pod-security.kubernetes.io/enforce=restricted >/dev/null
config() { kubectl -n "$1" create configmap $cm "${@:2}" >/dev/null; }
for ns in af-a af-r "${mutants[@]}" m-error m-ignore; do config "$ns" --from-literal=image=$image --from-literal=instance=$instance; done
config c-no-image --from-literal=image= --from-literal=instance=$instance
config c-no-instance --from-literal=image=$image --from-literal=instance=
config c-two-images --from-literal=image="$image,$other" --from-literal=instance=$instance
config c-two-instances --from-literal=image=$image --from-literal=instance="$instance,$instance"
config c-bad-instance --from-literal=image=$image --from-literal=instance=any
config c-empty
config c-priority --from-literal=image=$image --from-literal=instance=$instance --from-literal=priorityClass=site-default

kubectl apply -f - >/dev/null <<EOF
apiVersion: node.k8s.io/v1
kind: RuntimeClass
metadata: { name: plain }
handler: runc
EOF
render "$(list "${all[@]}" "${mutants[@]}" m-error m-ignore)" serviceaccounts rbac | yq 'select(.kind != "Role" or .metadata.name == "airflow-scheduler") | select(.kind != "RoleBinding" or .metadata.name == "airflow-scheduler")' \
  | yq 'select(.metadata.namespace != "egret-airflow-probe")' | kubectl apply -f - >/dev/null
render af-r quota limitrange | kubectl apply -f - >/dev/null
render "$(list "${all[@]}")" admission-policy >"$tmp/policy.yaml"
kubectl apply -f "$tmp/policy.yaml" >/dev/null

# the existing pods, made by the cluster's administrator (whom the policy does not match)
yq -o=json '.metadata.name = "task"' "$tmp/pod.json" >"$tmp/task.json"
yq -o=json '.metadata.name = "comp" | .metadata.labels."egret/component" = "api-server" | .spec.serviceAccountName = "airflow-component"' "$tmp/pod.json" >"$tmp/comp.json"
for ns in af-a "${mutants[@]}"; do
  kubectl -n "$ns" create -f "$tmp/task.json" >/dev/null
  kubectl -n "$ns" create -f "$tmp/comp.json" >/dev/null
done

# a kubeconfig with nothing but the scheduler's token, per namespace
server=$(kubectl config view --raw -o json | yq -p=json '.clusters[0].cluster.server')
ca=$(kubectl config view --raw -o json | yq -p=json '.clusters[0].cluster."certificate-authority-data"')
for ns in "${all[@]}" "${mutants[@]}" m-error m-ignore; do
  cat >"$tmp/sched-$ns" <<EOF
apiVersion: v1
kind: Config
clusters: [{ name: k, cluster: { server: "$server", certificate-authority-data: $ca } }]
users: [{ name: s, user: { token: $(kubectl -n "$ns" create token airflow-scheduler --duration=1h) } }]
contexts: [{ name: s, context: { cluster: k, user: s, namespace: $ns } }]
current-context: s
EOF
done
sched() { local ns=$1; shift; kubectl --kubeconfig "$tmp/sched-$ns" "$@"; }

# ---------------------------------------------------------------- running
# request <namespace> <kind> <argument> <file stem>: the answer in <stem>.out, "ok" or "no" in <stem>.rc
request() { local ns=$1 kind=$2 arg=$3 f=$4 rc=ok
  case $kind in
    create)
      if [[ $arg == *'range(0;50)'* ]]; then
        yq -p=json -o=json '.spec.containers[0].env = []' "$tmp/pod.json" >"$f.json"
        python3 -I - "$f.json" <<'PY'
import json, sys
p = json.load(open(sys.argv[1]))
base = p["spec"]["containers"][0]
base["env"] = [{"name": f"V{i}", "value": "v"} for i in range(100)]
p["spec"]["initContainers"] = [dict(base, name=f"i{i}") for i in range(50)]
json.dump(p, open(sys.argv[1], "w"))
PY
      else
        yq -o=json "$arg" "$tmp/pod.json" >"$f.json"
      fi
      sched "$ns" create --dry-run=server -f "$f.json" >"$f.out" 2>&1 || rc=no ;;
    patch-task|patch-comp) sched "$ns" patch pod "${kind#patch-}" --dry-run=server -p "$arg" >"$f.out" 2>&1 || rc=no ;;
    delete-task|delete-comp) sched "$ns" delete pod "${kind#delete-}" --dry-run=server >"$f.out" 2>&1 || rc=no ;;
    ephemeral)
      kubectl -n "$ns" get pod task -o json | IMG=$image yq -p=json -o=json '.spec.ephemeralContainers = [{"name":"debug","image":strenv(IMG)}]' >"$f.json"
      sched "$ns" replace --raw "/api/v1/namespaces/$ns/pods/task/ephemeralcontainers?dryRun=All" -f "$f.json" >"$f.out" 2>&1 || rc=no ;;
  esac
  echo $rc >"$f.rc"
}
slot() { while [ "$(jobs -rp | wc -l)" -ge 12 ]; do wait -n; done; }

# wait_for <namespace> <text>: until a forbidden pod is refused with that text
yq -o=json ".spec.hostNetwork = true | .spec.nodeName = \"x\" | $c.image = \"$other\"" "$tmp/pod.json" >"$tmp/canary.json"
wait_for() { local out=
  for _ in $(seq 60); do
    out=$(sched "$1" create --dry-run=server -f "$tmp/canary.json" 2>&1) && out="accepted: $out"
    grep -qF -- "$2" <<<"$out" && return 0
    sleep 1
  done
  fail "policy not in force in $1: $out"
}
# refused <file stem> <policy> <text> <what>
refused() { [ "$(cat "$1.rc")" = no ] && grep -qF "ValidatingAdmissionPolicy '$2'" "$1.out" && grep -qF -- "$3" "$1.out" \
  || fail "$4: want a refusal by $2 saying '$3', got: $(head -c 600 "$1.out")"; }
accepted() { [ "$(cat "$1.rc")" = ok ] || fail "$2: want accepted, got: $(head -c 600 "$1.out")"; }

# the role in `af-a` and in the mutants also gets the ephemeral containers, which the chart never
# gives: the policy refuses them on its own
for ns in af-a m-ephemeral; do
  kubectl -n "$ns" create role debug --verb=update --resource=pods/ephemeralcontainers >/dev/null
done
[ "$(sched af-a auth can-i update pods --subresource=ephemeralcontainers 2>/dev/null || true)" = no ] || fail "the chart's role allows ephemeral containers"
for ns in af-a m-ephemeral; do kubectl -n "$ns" create rolebinding debug --role=debug --serviceaccount="$ns:airflow-scheduler" >/dev/null; done

wait_for af-a "I7/"
# The type checker of some versions does not know quantities (`sizeLimit`) or, before 1.32, pod-level
# `resources`; the cases below show that the expressions work. Any other warning is a mistake.
warnings=$(kubectl get validatingadmissionpolicy $policy -o json | yq -p=json '.status.typeChecking.expressionWarnings[].warning' \
  | grep 'ERROR' | grep -vE "undefined field '(sizeLimit|resources)'" || true)
[ -z "$warnings" ] || fail "type checking: $warnings"
echo "type checker: $(kubectl get validatingadmissionpolicy $policy -o json | yq -p=json '.status.typeChecking.expressionWarnings // [] | length') expressions with a known false warning"

# ---------------------------------------------------------------- the real policy
mkdir "$tmp/real" "$tmp/mut"
for line in "${cases[@]}"; do
  IFS=$'\t' read -r name kind tag solo arg <<<"$line"
  slot; request af-a "$kind" "$arg" "$tmp/real/$name" &
done
wait
ok=0 no=0
for line in "${cases[@]}"; do
  IFS=$'\t' read -r name kind tag solo arg <<<"$line"
  if [ "$tag" = ok ]; then accepted "$tmp/real/$name" "$name"; ok=$((ok+1))
  else refused "$tmp/real/$name" $policy "I7/$tag:" "$name"; no=$((no+1)); fi
done
echo "matrix OK: $no refused by this policy, each with its rule's message; $ok accepted"

# the template passes Pod Security, the limit range and the quota too; so does what Airflow builds
request af-r create . "$tmp/real/restricted"; accepted "$tmp/real/restricted" "template under restricted"
if [ -n "${EXTRA_POD-}" ]; then
  sched af-r create --dry-run=server -f "$EXTRA_POD" >"$tmp/extra.out" 2>&1 || fail "$EXTRA_POD: $(head -c 600 "$tmp/extra.out")"
  echo "extra pod accepted"
fi
# the policy matches the scheduler's account only
kubectl -n af-a create --dry-run=server -f "$tmp/real/host-network.json" >/dev/null || fail "the policy matches others than the scheduler"

# fail closed: no config map, and each unusable value
request af-b create . "$tmp/real/no-config-map"
refused "$tmp/real/no-config-map" $policy "no params found" "no config map"
for ns in "${bad[@]}"; do
  case $ns in c-no-image|c-two-images) tag=config-image ;; *) tag=config-instance ;; esac
  [ "$ns" = c-empty ] && tag=config-image
  request "$ns" create . "$tmp/real/$ns"
  refused "$tmp/real/$ns" $policy "I7/$tag:" "$ns"
done
echo "fail closed OK: no config map and ${#bad[@]} unusable ones refused"

# what is not admission's to refuse, or is refused before it
[ "$(sched af-a auth can-i get pods --subresource=log 2>/dev/null || true)" = no ] || fail "the scheduler can read pod logs"
[ "$(sched af-a auth can-i patch configmaps 2>/dev/null || true)" = no ] || fail "the scheduler can write config maps"
out=$(sched af-a patch configmap $cm -p '{"data":{"image":"x"}}' 2>&1) && fail "config map written"
grep -qF 'forbidden' <<<"$out" || fail "config map: $out"
if out=$(yq 'select(.kind == "ValidatingAdmissionPolicy") | .metadata.name = "probe-get" | .spec.matchConstraints.resourceRules[0].operations = ["GET"] | .spec.matchConstraints.resourceRules[0].resources = ["pods/log"]' "$tmp/policy.yaml" \
  | kubectl apply --dry-run=server -f - 2>&1); then fail "a policy on reading pods/log was accepted"; fi
grep -qF 'Unsupported value: "GET"' <<<"$out" || fail "policy on GET: $out"
echo "role and reads OK: no pods/log, no config map write; a policy cannot match a read"

# ---------------------------------------------------------------- mutations
# mutant <namespace> <yq edit of the policy>
mutant() { local ns=$1
  NAME=$policy-$ns NS=$ns ACC="request.userInfo.username in ['system:serviceaccount:$ns:airflow-scheduler']" yq "
    (select(.kind == \"ValidatingAdmissionPolicy\") | .metadata.name) = strenv(NAME) |
    (select(.kind == \"ValidatingAdmissionPolicy\") | .spec.matchConditions[0].expression) = strenv(ACC) |
    (select(.kind == \"ValidatingAdmissionPolicyBinding\") | .metadata.name) = strenv(NAME) |
    (select(.kind == \"ValidatingAdmissionPolicyBinding\") | .spec.policyName) = strenv(NAME) |
    (select(.kind == \"ValidatingAdmissionPolicyBinding\") | .spec.matchResources.namespaceSelector.matchExpressions[0].values) = [strenv(NS)] |
    $2" "$tmp/policy.yaml" >"$tmp/mut/$ns.yaml"
  kubectl apply -f "$tmp/mut/$ns.yaml" >/dev/null
}
P='(select(.kind == "ValidatingAdmissionPolicy") | .spec'
for r in $rules; do
  mutant "m-$r" "del($P.validations[] | select(.message | test(\"^I7/$r:\"))))"
done
broken="$P.validations) += [{\"expression\": \"object.metadata.nothing.here == 1\", \"message\": \"I7/broken:\"}]"
mutant m-error "$broken"
mutant m-ignore "$broken | $P.failurePolicy) = \"Ignore\""

# The two config rules need the config map only they refuse, with a pod that agrees with it.
kubectl -n m-config-image create configmap $cm --from-literal=image="$image,$other" --from-literal=instance=$instance --dry-run=client -o yaml | kubectl replace -f - >/dev/null
kubectl -n m-config-instance create configmap $cm --from-literal=image=$image --from-literal=instance=any --dry-run=client -o yaml | kubectl replace -f - >/dev/null
for r in $rules m-error; do
  ns=m-$r; [ "$r" = m-error ] && ns=m-error
  wait_for "$ns" "I7/"
done

mutated=()
for r in $rules; do
  case $r in
    config-image) mutated+=("$r"$'\t'"two-images"$'\t'create$'\t'"(.spec.containers[].image, .spec.initContainers[].image) = \"$image,$other\"") ;;
    config-instance) mutated+=("$r"$'\t'"bad-instance"$'\t'create$'\t'".metadata.labels.\"egret/instance\" = \"any\"") ;;
    ephemeral) mutated+=("$r"$'\t'"debug-container"$'\t'ephemeral$'\t') ;;
    *) for line in "${cases[@]}"; do
         IFS=$'\t' read -r name kind tag solo arg <<<"$line"
         [ "$tag" = "$r" ] && [ "$solo" = solo ] && mutated+=("$r"$'\t'"$name"$'\t'"$kind"$'\t'"$arg")
       done ;;
  esac
done
for line in "${mutated[@]}"; do
  IFS=$'\t' read -r r name kind arg <<<"$line"
  slot; request "m-$r" "$kind" "$arg" "$tmp/mut/$r.$name" &
done
wait
red=0
for r in $rules; do
  n=0
  for line in "${mutated[@]}"; do
    IFS=$'\t' read -r rr name kind arg <<<"$line"
    [ "$rr" = "$r" ] || continue
    f="$tmp/mut/$r.$name"
    grep -qF "I7/$r:" "$f.out" && fail "mutation $r: $name is still refused by the removed rule"
    # without the rule nothing else may stop the request; for ephemeral containers the spec rule does
    if [ "$r" = ephemeral ]; then refused "$f" "$policy-m-$r" "I7/update-spec:" "mutation $r: $name"
    else accepted "$f" "mutation $r: $name"; fi
    n=$((n+1))
  done
  [ "$n" -gt 0 ] || fail "rule $r has no case"
  red=$((red+1))
done
echo "mutations OK: $red rules removed one by one, ${#mutated[@]} cases went red"

request m-error create . "$tmp/mut/error"; refused "$tmp/mut/error" "$policy-m-error" "nothing" "an expression that fails"
wait_for m-ignore "I7/"
request m-ignore create . "$tmp/mut/ignore"; accepted "$tmp/mut/ignore" "the same with failurePolicy Ignore"
echo "an error in an expression refuses (and would pass with failurePolicy Ignore)"
# ---------------------------------------------------------------- a cluster default priority class
# The API server writes it into a pod that names none, before the policy sees the pod. Last, as it
# changes every pod of the cluster.
kubectl apply -f - >/dev/null <<EOF
apiVersion: scheduling.k8s.io/v1
kind: PriorityClass
metadata: { name: site-default }
value: 10
globalDefault: true
EOF
for _ in $(seq 60); do
  request af-a create . "$tmp/real/default-class"
  [ "$(cat "$tmp/real/default-class.rc")" = no ] && break
  sleep 1
done
refused "$tmp/real/default-class" $policy "I7/priority:" "a default class that is not in the config map"
request c-priority create . "$tmp/real/default-class-named"
accepted "$tmp/real/default-class-named" "the default class named in the config map"
request c-priority create '.spec.priorityClassName = "system-cluster-critical"' "$tmp/real/other-class"
refused "$tmp/real/other-class" $policy "I7/priority:" "another class than the named one"
echo "default priority class OK: accepted only under the name in the config map"
echo "admission checks OK in $((SECONDS-start)) s"
