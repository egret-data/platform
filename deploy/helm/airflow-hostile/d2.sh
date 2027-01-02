# ---------------------------------------------------------------- D2: task pods and any label reach no forbidden target
PROBE_CMD='["sh", "-c", "python /opt/airflow/dags/probe.py /tmp/result.json; sleep 900"]'
labelled() { # component: a pod of instance A carrying that label, its result
  pod "probe-$1" $A "{ egret/component: $1, egret/instance: \"$IDA\" }" "$tag" "$PROBE_CMD"
  result_from $A "pod/probe-$1"
  k -n $A delete pod "probe-$1" --wait=true >/dev/null
}
task_probe() { # the result from a real task pod of a Dag
  local p
  no_task_pods; trigger probe_task
  p=$(running_task probe_task) || return 1
  result_from $A "$p"
  no_task_pods
}
d2_check() {
  local c r rc=0
  r=$(task_probe); walls "task pod of a Dag" "$r" || rc=1
  local all="api-server scheduler dag-processor triggerer task"
  for c in $all; do labelled $c >"$WORK/probe-$c.json" & done; wait
  for c in $all; do walls "pod labelled $c" "$(cat "$WORK/probe-$c.json")" || rc=1; done
  controls || rc=1
  return $rc
}
d2() {
  expect pass "D2 walls up" d2_check
  open_network
  # not a Dag's task pod: its init step does not let author code start with the network open
  local r; r=$(labelled task); all_open "$r"
  expect fail "D2 network policies removed" walls "pod labelled task" "$r"
  close_network
  expect pass "D2 restored" walls "task pod of a Dag" "$(task_probe)"
}

