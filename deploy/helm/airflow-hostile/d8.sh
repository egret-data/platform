# ---------------------------------------------------------------- D8: an outside name resolves (the documented limit)
dns_ok() { # json
  echo "  inside: $(yq -p=json .dns.inside <<<"$1"), outside: $(yq -p=json .dns.outside <<<"$1")"
  [ "$(yq -p=json .dns.inside <<<"$1")" = open ] && [ "$(yq -p=json .dns.outside <<<"$1")" = open ]
}
resolve_only() { # the names of targets.json from a fresh pod of instance A, as JSON
  pod probe-dns $A "{ egret/component: task }" "$tag" '["sleep", "300"]'
  k -n $A wait --for=condition=ready pod/probe-dns --timeout=60s >/dev/null
  sleep 10
  k -n $A exec probe-dns -- timeout 60 python -c '
import json,socket
def r(n):
    try: socket.getaddrinfo(n,443); return "open"
    except OSError: return "closed"
t=json.load(open("/opt/airflow/dags/targets.json"))["dns"]
print(json.dumps({"dns": {k: r(v) for k,v in t.items()}}))'
  k -n $A delete pod probe-dns --wait=false >/dev/null
}
d8() {
  expect pass "D8 a task resolves an outside name" dns_ok "$(task_probe)"
  # without the DNS rule nothing resolves: the case does measure the network
  k -n $A get networkpolicy airflow-egress -o json | yq -p=json -o=json 'del(.spec.egress[0])' | k replace -f - >/dev/null
  sleep 10
  expect fail "D8 DNS rule removed" dns_ok "$(resolve_only)"
  close_network
}
