# ---------------------------------------------------------------- S1: what Pod Security `restricted` refuses, without the label
# A namespace the operator made may carry no Pod Security label: the policy alone has to refuse.
s1_account() {
  local rc=0 name expr out
  out=$(as_scheduler .) || { echo "  control: the template pod was refused: $out"; return 1; }
  echo "  control: the template pod is accepted"
  while IFS='|' read -r name expr; do
    if out=$(as_scheduler "$expr"); then echo "  $name: accepted"; rc=1
    elif ! grep -qE 'I7/(restricted|privilege)' <<<"$out"; then echo "  $name: refused by something else: $out"; rc=1
    else echo "  $name: refused"; fi
  done <<'CASES'
root user|.spec.securityContext.runAsUser = 0
root allowed|.spec.securityContext.runAsNonRoot = false
root container|.spec.containers[0].securityContext.runAsUser = 0
root init container|.spec.initContainers[0].securityContext.runAsUser = 0
unconfined pod|.spec.securityContext.seccompProfile.type = "Unconfined"
unconfined container|.spec.containers[0].securityContext.seccompProfile = {"type": "Unconfined"}
capabilities kept|del(.spec.containers[0].securityContext.capabilities)
apparmor|.spec.securityContext.appArmorProfile = {"type": "Unconfined"}
selinux|.spec.securityContext.seLinuxOptions = {"type": "spc_t"}
CASES
  return $rc
}
policy_without() { # the rule of this name: the policy without it
  k get validatingadmissionpolicy egret-airflow-task-pods -o json |
    yq -p=json -o=json "del(.spec.validations[] | select(.message | test(\"^$1:\"))) | del(.metadata.annotations)" | k replace -f - >/dev/null
}
s1() {
  k label namespace $A pod-security.kubernetes.io/enforce- >/dev/null
  expect pass "S1 no Pod Security label" s1_account
  policy_without I7/restricted
  until_ok 90 as_scheduler '.spec.securityContext.runAsUser = 0'
  expect fail "S1 restricted rule removed" s1_account
  restore ValidatingAdmissionPolicy
  until_ok 90 refused '.spec.securityContext.runAsUser = 0'
  restore Namespace
}
