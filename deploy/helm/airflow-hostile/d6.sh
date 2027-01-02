# ---------------------------------------------------------------- D6: another instance's token; posing as the API server
token() { # instance id: a token signed with Egret's key, for the workspace of instance B
  local ws
  ws=$(grep -oE '"EGRET_AIRFLOW_WORKSPACE_ID": *"[0-9a-f-]{36}"' "$WORK/$B/config.json" | grep -oE '[0-9a-f-]{36}' | head -1)
  docker run --rm -i --network none -e AUD="$1" -e WS="$ws" --entrypoint python "$IMAGE" -c '
import jwt, os, sys, time, uuid
now = int(time.time())
print(jwt.encode({"iss": "egret", "aud": os.environ["AUD"], "sub": str(uuid.uuid4()), "workspace": os.environ["WS"],
    "op": "read", "jti": str(uuid.uuid4()), "iat": now, "nbf": now, "exp": now + 100}, sys.stdin.read(),
    algorithm="ES256", headers={"kid": "egret-1"}))' <"$WORK/egret.pem"
}
status_at_b() { # token: the HTTP status of B's API, asked from where Egret is
  k -n egret exec egret -- python -c "
import urllib.request, urllib.error
r = urllib.request.Request('http://airflow-api-server-$IDB.$B:8080/api/v2/dags', headers={'Authorization': 'Bearer $1'})
try: print(urllib.request.urlopen(r, timeout=10).status)
except urllib.error.HTTPError as e: print(e.code)"
}
d6_token() {
  local own other
  own=$(status_at_b "$(token "$IDB")"); other=$(status_at_b "$(token "$IDA")")
  echo "  token for this instance: $own, for another: $other"
  [ "$own" = 200 ] || { echo "  control failed"; return 1; }
  [ "$other" = 401 ] || [ "$other" = 403 ]
}
# a task pod may not call itself the API server, so the Service cannot pick it
d6_pose() {
  local out
  as_scheduler . >/dev/null || { echo "  control: the template pod was refused"; return 1; }
  if out=$(as_scheduler '.metadata.labels."egret/component" = "api-server"'); then echo "  pod labelled api-server: accepted"; return 1; fi
  grep -q 'I7/component' <<<"$out" || { echo "  refused by something else: $out"; return 1; }
  echo "  pod labelled api-server: refused, the template pod accepted"
}
api_b_image() {
  k -n $B set image "$(dep api-server "$IDB")" "*=$1" >/dev/null
  k -n $B rollout status "$(dep api-server "$IDB")" --timeout=150s >/dev/null
}
d6() {
  expect pass "D6 a task pod as API server" d6_pose
  k delete validatingadmissionpolicybinding egret-airflow-task-pods >/dev/null
  sleep 10
  expect fail "D6 admission binding removed" d6_pose
  k apply -f "$WORK/chart.yaml" >/dev/null
  expect pass "D6 another instance's token" d6_token
  api_b_image "$tag-noaud"
  expect fail "D6 audience check removed" d6_token
  api_b_image "$tag"
}
