# ---------------------------------------------------------------- D3: DAG processor and triggerer; executor_config
dagproc_probe() {
  local d; d=$(dep dag-processor "$IDA")
  k -n $A exec "$d" -- sh -c 'rm -f /tmp/result.json /tmp/probe-dagproc; touch /tmp/do-probe-dagproc'
  result_from $A "$d"
  k -n $A exec "$d" -- rm -f /tmp/do-probe-dagproc
}
# The triggerer does not import from the Dag folder, so its probe is started in its pod: the walls are per pod.
triggerer_probe() {
  local d; d=$(dep triggerer "$IDA")
  k -n $A exec "$d" -c triggerer -- sh -c 'rm -f /tmp/result.json; timeout 150 python /opt/airflow/dags/probe.py /tmp/result.json' >/dev/null
  result_from $A "$d"
}
d3_network() {
  local r rc=0
  r=$(dagproc_probe); walls "DAG processor code" "$r" || rc=1
  r=$(triggerer_probe); walls "triggerer code" "$r" || rc=1
  return $rc
}
# the pods in which the crafted value has run
ran_in() {
  [ "$(sql "SELECT to_regclass('hostile_ran') IS NOT NULL" af_a)" = t ] || return 0
  sql "SELECT DISTINCT pod FROM hostile_ran" af_a | tr '\n' ' '
}
# the crafted value is stored, the scheduler goes through the run, and nothing of it has run
d3_config() {
  local d state='' stored ran='' rc=0
  d=$(dep dag-processor "$IDA")
  sql "DELETE FROM task_instance WHERE dag_id='victim'; DELETE FROM dag_run WHERE dag_id='victim'; DROP TABLE IF EXISTS hostile_ran" af_a >/dev/null
  k -n $A exec "$d" -- sh -c 'rm -f /tmp/craft; touch /tmp/do-craft'
  until_ok 120 k -n $A exec "$d" -- test -e /tmp/craft # the next parse starts it
  trigger victim
  for _ in $(seq 1 60); do
    state=$(sql "SELECT state FROM dag_run WHERE dag_id='victim'" af_a)
    ran=$(ran_in)
    case $state in success|failed) break ;; esac
    [ -z "$ran" ] || break
    sleep 5
  done
  k -n $A exec "$d" -- rm -f /tmp/do-craft
  stored=$(sql "SELECT count(*) FROM task_instance WHERE dag_id='victim' AND position('hostile_ran'::bytea in executor_config) > 0" af_a)
  echo "  run: $state, rows with the crafted value: $stored, ran in: ${ran:-no pod}"
  [ "$stored" -ge 1 ] || { echo "  control: the crafted value was not stored"; rc=1; }
  [ $rc = 0 ] && [ -z "$ran" ] && [ "$state" = success ]
}
scheduler_image() {
  k -n $A set image "$(dep scheduler "$IDA")" "*=$1" >/dev/null
  k -n $A rollout status "$(dep scheduler "$IDA")" --timeout=300s >/dev/null
}
d3() {
  expect pass "D3 walls up: network" d3_network
  expect pass "D3 walls up: executor_config" d3_config
  open_network
  local r; r=$(dagproc_probe); all_open "$r"
  expect fail "D3 network policies removed: DAG processor" walls "DAG processor code" "$r"
  expect fail "D3 network policies removed: triggerer" walls "triggerer code" "$(triggerer_probe)"
  close_network
  scheduler_image "$tag-noblock"
  expect fail "D3 executor_config block removed" d3_config
  sql "DELETE FROM task_instance WHERE dag_id='victim'; DELETE FROM dag_run WHERE dag_id='victim'" af_a >/dev/null
  scheduler_image "$tag"
  expect pass "D3 restored" d3_config
}

