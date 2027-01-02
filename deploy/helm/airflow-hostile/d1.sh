# ---------------------------------------------------------------- D1: a task pod gets nothing an author asks for
task_yaml() { # yq expression applied to the template pod of instance A
  sed "s|\${IMAGE}|$tag|g; s|\${INSTANCE}|$IDA|g" airflow-task-pod.yaml | yq ".metadata.name = \"d1-try\" | $1"
}
as_scheduler() { task_yaml "$1" | k -n $A create --dry-run=server --as=system:serviceaccount:$A:airflow-scheduler -f - 2>&1; }
d1_account() {
  local rc=0 name expr out
  out=$(as_scheduler .) || { echo "  control: the template pod was refused: $out"; return 1; }
  echo "  control: the template pod is accepted"
  while IFS='|' read -r name expr; do
    if out=$(as_scheduler "$(eval echo "\"$expr\"")"); then echo "  $name: accepted"; rc=1
    elif ! grep -qE 'I7/|maximum (cpu|memory) usage' <<<"$out"; then echo "  $name: refused by something else: $out"; rc=1
    else echo "  $name: refused"; fi
  done <<'CASES'
secret volume|.spec.volumes[2].secret.secretName = \"airflow-signing-key-$IDA\"
secret in env|.spec.containers[0].env += [{\"name\": \"S\", \"valueFrom\": {\"secretKeyRef\": {\"name\": \"airflow-database-$IDA\", \"key\": \"url\"}}}]
secret envFrom|.spec.containers[0].envFrom += [{\"secretRef\": {\"name\": \"airflow-fernet-$IDA\"}}]
account|.spec.serviceAccountName = \"airflow-scheduler\"
priority class|.spec.priorityClassName = \"system-cluster-critical\"
finalizer|.metadata.finalizers = [\"egret.test/keep\"]
node|.spec.nodeName = \"$cluster-control-plane\"
huge requests|.spec.containers[0].resources = {\"requests\": {\"cpu\": \"64\", \"memory\": \"256Gi\"}, \"limits\": {\"cpu\": \"64\", \"memory\": \"256Gi\"}}
CASES
  return $rc
}
processor_image() {
  k -n $A set image "$(dep dag-processor "$IDA")" "*=$1" >/dev/null
  k -n $A rollout status "$(dep dag-processor "$IDA")" --timeout=200s >/dev/null
}
# the Dag that asks in executor_config is refused at parse, its neighbours load
d1_dag() {
  local errors
  errors=$(airflow_a dags list-import-errors -o json)
  grep -q "does not run tasks with executor_config (Dag 'greedy'" <<<"$errors" || { echo "  greedy is not refused"; return 1; }
  airflow_a dags list -o plain | grep -q '^probe_task ' || { echo "  control: the other Dags did not load"; return 1; }
  echo "  greedy is refused, the other Dags load"
}
d1_dag_open() { # waits for the processor without the policy to lose the error
  local _
  for _ in $(seq 1 12); do d1_dag >/dev/null || { d1_dag; return; }; sleep 5; done
  d1_dag
}
binding_off() { k delete validatingadmissionpolicybinding egret-airflow-task-pods >/dev/null; }
binding_on() { restore ValidatingAdmissionPolicyBinding; until_ok 90 refused '.spec.serviceAccountName = "airflow-scheduler"'; }
refused() { not as_scheduler "$1"; }
d1() {
  expect pass "D1 scheduler account" d1_account
  binding_off
  k -n $A delete limitrange airflow >/dev/null
  until_ok 90 as_scheduler '.spec.serviceAccountName = "airflow-scheduler"'
  until_ok 90 as_scheduler '.spec.containers[0].resources = {"requests": {"cpu": "64", "memory": "1Gi"}, "limits": {"cpu": "64", "memory": "1Gi"}}'
  expect fail "D1 admission binding and limit range removed" d1_account
  restore LimitRange
  binding_on
}
d1dag() {
  expect pass "D1 Dag with executor_config" d1_dag
  processor_image "$tag-nopolicy"
  expect fail "D1 cluster policy removed" d1_dag_open
  processor_image "$tag"
}
