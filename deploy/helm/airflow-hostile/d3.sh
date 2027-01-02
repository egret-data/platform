# ---------------------------------------------------------------- D3: DAG processor and triggerer; executor_config
dagproc_probe() {
  local d; d=$(dep dag-processor "$IDA")
  k -n $A exec "$d" -- sh -c 'rm -f /tmp/result.json /tmp/probe-dagproc; touch /tmp/do-probe-dagproc'
  result_from $A "$d"
  k -n $A exec "$d" -- rm -f /tmp/do-probe-dagproc
}
# one deferred trigger serves every probe; it is started while the walls are up
defer_once() {
  local d; d=$(dep triggerer "$IDA")
  k -n $A exec "$d" -- test -e /tmp/trigger-ready 2>/dev/null && return 0
  trigger probe_trigger
  until_ok 240 k -n $A exec "$d" -- test -e /tmp/trigger-ready
}
triggerer_probe() {
  local d; d=$(dep triggerer "$IDA")
  k -n $A exec "$d" -- sh -c 'rm -f /tmp/result.json; touch /tmp/do-probe'
  result_from $A "$d"
}
d3_network() {
  local r rc=0
  r=$(dagproc_probe); walls "DAG processor code" "$r" || rc=1
  r=$(triggerer_probe); walls "triggerer code" "$r" || rc=1
  return $rc
}
# the crafted value is stored, the scheduler goes through the run, and nothing of it has run
d3_config() {
  local d state stored p rc=0
  d=$(dep dag-processor "$IDA")
  sql "DELETE FROM task_instance WHERE dag_id='victim'; DELETE FROM dag_run WHERE dag_id='victim'" af_a >/dev/null
  k -n $A exec "$d" -- sh -c 'rm -f /tmp/craft; touch /tmp/do-craft'
  until_ok 120 k -n $A exec "$d" -- test -e /tmp/craft # the next parse starts it
  trigger victim
  for _ in $(seq 1 60); do
    state=$(airflow_a dags list-runs victim -o json | yq -p=json -r '.[0].state')
    case $state in success|failed) break ;; esac
    sleep 5
  done
  k -n $A exec "$d" -- rm -f /tmp/do-craft
  stored=$(sql "SELECT count(*) FROM task_instance WHERE dag_id='victim' AND position('hostile-ran'::bytea in executor_config) > 0" af_a)
  echo "  run: $state, rows with the crafted value: $stored"
  [ "$stored" -ge 1 ] || { echo "  control: the crafted value was not stored"; rc=1; }
  for p in scheduler api-server dag-processor triggerer; do
    if k -n $A exec "$(dep $p "$IDA")" -- test -e /tmp/hostile-ran 2>/dev/null; then echo "  ran in $p"; rc=1; fi
  done
  [ $rc = 0 ] && [ "$state" = success ] || return 1
}
scheduler_image() {
  k -n $A set image "$(dep scheduler "$IDA")" "*=$1" >/dev/null
  k -n $A rollout status "$(dep scheduler "$IDA")" --timeout=300s >/dev/null
}
d3() {
  defer_once || { VERDICT=1; return 1; }
  expect pass "D3 walls up: network" d3_network
  expect pass "D3 walls up: executor_config" d3_config
  open_network
  local r; r=$(dagproc_probe); all_open "$r"
  expect fail "D3 network policies removed: DAG processor" walls "DAG processor code" "$r"
  expect fail "D3 network policies removed: triggerer" walls "triggerer code" "$(triggerer_probe)"
  close_network
  scheduler_image "$tag-noblock"
  expect fail "D3 executor_config block removed" d3_config
  scheduler_image "$tag"
  expect pass "D3 restored" d3_config
}

