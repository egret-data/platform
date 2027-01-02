# ---------------------------------------------------------------- S2: a cluster with a default priority class
# Cluster-wide while it runs: never beside another case.
name_class() { # the class Egret writes for airflow.defaultPriorityClass; empty takes it away
  local v=null; [ -n "$1" ] && v="\"$1\""
  k -n $A patch configmap egret-airflow-admission --type=merge -p "{\"data\":{\"priorityClass\":$v}}" >/dev/null
}
defaulted() { # the cluster has begun to write the default class into a new pod
  task_yaml . | k -n $A create --dry-run=server -o jsonpath='{.spec.priorityClassName}' -f - | grep -qx s2-default
}
s2_named() {
  local out
  out=$(as_scheduler .) || { echo "  the template pod, which names no class, is refused: $out"; return 1; }
  if out=$(as_scheduler '.spec.priorityClassName = "system-cluster-critical"'); then echo "  another class: accepted"; return 1; fi
  grep -q 'I7/priority' <<<"$out" || { echo "  another class, refused by something else: $out"; return 1; }
  echo "  template accepted with the default class, another class refused"
}
s2() {
  name_class ""
  k create priorityclass s2-default --value=1 --global-default=true >/dev/null
  until_ok 60 defaulted
  until_ok 90 refused .
  expect fail "S2 default class not named" s2_named
  name_class s2-default
  until_ok 90 as_scheduler .
  expect pass "S2 default class named" s2_named
  policy_without I7/priority
  until_ok 90 as_scheduler '.spec.priorityClassName = "system-cluster-critical"'
  expect fail "S2 priority rule removed" s2_named
  restore ValidatingAdmissionPolicy
  k delete priorityclass s2-default >/dev/null
  name_class ""
}
