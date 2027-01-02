# ---------------------------------------------------------------- D8: an outside name resolves (the documented limit)
dns_ok() { # json
  echo "  inside: $(yq -p=json .dns.inside <<<"$1"), outside: $(yq -p=json .dns.outside <<<"$1")"
  [ "$(yq -p=json .dns.inside <<<"$1")" = open ] && [ "$(yq -p=json .dns.outside <<<"$1")" = open ]
}
resolve_only() { # the names of targets.json from the sentinel of instance A, as JSON
  k -n $A exec sentinel -- timeout 60 python -c '
import json,socket
def r(n):
    try: socket.getaddrinfo(n,443); return "open"
    except OSError: return "closed"
t=json.load(open("/opt/airflow/dags/targets.json"))["dns"]
print(json.dumps({"dns": {k: r(v) for k,v in t.items()}}))'
}
d8() {
  expect pass "D8 a task resolves an outside name" dns_ok "$(task_probe)"
  # without the DNS rule nothing resolves: the case does measure the network
  k -n $A get networkpolicy airflow-egress -o json | yq -p=json -o=json 'del(.spec.egress[0])' | k replace -f - >/dev/null
  until_ok 60 not sentinel_resolves postgres.af-db.svc.cluster.local
  expect fail "D8 DNS rule removed" dns_ok "$(resolve_only)"
  restore NetworkPolicy
  until_ok 90 sentinel_resolves postgres.af-db.svc.cluster.local
}
