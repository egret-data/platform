# ---------------------------------------------------------------- D4: taking everything leaves the neighbour its share
new_connection_b() {
  k -n $B exec "$(dep scheduler "$IDB")" -- timeout 20 python -c '
import os, psycopg2
psycopg2.connect(os.environ["AIRFLOW__DATABASE__SQL_ALCHEMY_CONN"].replace("+psycopg2", ""), connect_timeout=5).close()'
}
drop_connections() {
  k -n $A exec "$(dep dag-processor "$IDA")" -- sh -c '[ -f /tmp/exhaust.pid ] && kill $(cat /tmp/exhaust.pid); rm -f /tmp/do-exhaust /tmp/exhaust /tmp/exhausted /tmp/exhaust.pid' 2>/dev/null
}
d4_connections() {
  local d taken rc=0
  d=$(dep dag-processor "$IDA")
  new_connection_b || { echo "  control: the neighbour cannot connect before"; return 1; }
  drop_connections
  k -n $A exec "$d" -- touch /tmp/do-exhaust
  until_ok 150 k -n $A exec "$d" -- test -e /tmp/exhausted || return 1
  taken=$(k -n $A exec "$d" -- cat /tmp/exhausted)
  echo "  instance A took: $taken"
  grep -q 'too many connections for role' <<<"$taken" || { echo "  A was not stopped by its role's limit"; rc=1; }
  if new_connection_b 2>/dev/null; then echo "  the neighbour connects"; else echo "  the neighbour cannot connect"; rc=1; fi
  drop_connections
  return $rc
}
# real pods under a scheduler's account until the quota refuses, at most 30
fill_pod() { # namespace instance name
  sed "s|\${IMAGE}|$tag|g; s|\${INSTANCE}|$2|g" airflow-task-pod.yaml |
    yq ".metadata.name = \"$3\" | .spec.containers[0].command = [\"sleep\", \"600\"] | .spec.containers[0].resources.requests = {\"cpu\": \"1m\", \"memory\": \"8Mi\"} | .spec.initContainers[0].resources.requests = {\"cpu\": \"1m\", \"memory\": \"8Mi\"}" |
    k -n "$1" create --as=system:serviceaccount:$1:airflow-scheduler -f - 2>&1
}
empty_fill() {
  k -n $A get pods -o name | grep '/d4-fill-' | xargs -r kubectl -n $A delete --force --grace-period=0 >/dev/null 2>&1
  k -n $B delete pod d4-neighbour --force --grace-period=0 --ignore-not-found >/dev/null 2>&1
  until_ok 180 fill_gone
}
fill_gone() { ! k -n $A get pods -o name | grep -q '/d4-fill-' && ! k -n $B get pod d4-neighbour >/dev/null 2>&1; }
d4_quota() {
  local i out full='' rc=0
  for i in $(seq 1 30); do
    out=$(fill_pod $A "$IDA" "d4-fill-$i") && continue
    full=$out; break
  done
  if grep -q 'exceeded quota' <<<"$full"; then echo "  A was stopped by its quota at pod $i"; else echo "  no quota refusal: ${full:-30 pods made}"; rc=1; fi
  if out=$(fill_pod $B "$IDB" d4-neighbour); then echo "  the neighbour still gets a pod"; else echo "  the neighbour gets none: $out"; rc=1; fi
  empty_fill
  return $rc
}
quota_ready() { [ -n "$(k -n $A get resourcequota airflow -o jsonpath='{.status.hard.pods}')" ]; }
d4() {
  expect pass "D4 database connections" d4_connections
  sql "ALTER ROLE af_a CONNECTION LIMIT -1"
  expect fail "D4 connection limit removed" d4_connections
  sql "ALTER ROLE af_a CONNECTION LIMIT 45"
  until_ok 120 new_connection_b
  expect pass "D4 connections restored" d4_connections
  no_task_pods
  expect pass "D4 pod quota" d4_quota
  k -n $A delete resourcequota airflow >/dev/null
  expect fail "D4 quota removed" d4_quota
  restore ResourceQuota
  until_ok 60 quota_ready
}
