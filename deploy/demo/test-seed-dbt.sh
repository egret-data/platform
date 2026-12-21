#!/usr/bin/env bash
# Tests deploy/demo/seed-dbt.sh against a local HTTP stub: no Docker and no real stack.
# The stub records every request; docker is replaced so the psql seed steps are no-ops.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
SEED="$HERE/seed-dbt.sh"
ROOT="$(cd "$HERE/../.." && pwd)"
PYTHON="${PYTHON:-python3}"

WORK="$(mktemp -d /tmp/egret-test-seed-dbt-XXXXXX)"
STUB_PID=""
cleanup() {
  if [ -n "$STUB_PID" ]; then
    kill "$STUB_PID" 2>/dev/null || true
    wait "$STUB_PID" 2>/dev/null || true
  fi
  rm -rf "$WORK"
}
trap cleanup EXIT

failures=0
passes=0
ok() { printf 'PASS: %s\n' "$1"; passes=$((passes + 1)); }
bad() {
  printf 'FAIL: %s\n' "$1" >&2
  failures=$((failures + 1))
}
assert_eq() { # name expected actual
  if [ "$2" = "$3" ]; then ok "$1"; else
    bad "$1"
    printf '  expected: %q\n  actual:   %q\n' "$2" "$3" >&2
  fi
}
assert_contains() { # name haystack needle
  case "$2" in
    *"$3"*) ok "$1" ;;
    *) bad "$1"; printf '  missing %q in:\n%s\n' "$3" "$2" >&2 ;;
  esac
}
assert_not_contains() { # name haystack needle
  case "$2" in
    *"$3"*) bad "$1"; printf '  unexpected %q in:\n%s\n' "$3" "$2" >&2 ;;
    *) ok "$1" ;;
  esac
}

mkdir -p "$WORK/bin"
cat >"$WORK/bin/docker" <<'FAKE'
#!/usr/bin/env bash
cat >/dev/null 2>&1 || true
printf 'docker %s\n' "$*" >> "${DOCKER_LOG:-/dev/null}"
exit 0
FAKE
chmod +x "$WORK/bin/docker"

cat >"$WORK/stub.py" <<'PY'
import json
import os
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer

LOG_FILE = os.environ["LOG_FILE"]
PORT_FILE = os.environ["PORT_FILE"]
INIT_ENV = os.environ.get("INIT_ENV", "")
INIT_JOB = os.environ.get("INIT_JOB", "") == "1"
FAIL = os.environ.get("FAIL", "")
LOGIN_FAIL = os.environ.get("LOGIN_FAIL", "") == "1"
HTML_PROJECTS = os.environ.get("HTML_PROJECTS", "") == "1"

state = {"env": None, "job": None}
if INIT_ENV:
    cat, schema = INIT_ENV.split(":", 1)
    state["env"] = {
        "id": "env-1", "project_id": "proj-1", "name": "dev_demo", "kind": "deployment",
        "deployment_type": "staging", "target_catalog": cat, "target_schema": schema,
        "dbt_version": "1.9.0", "env_vars": {}, "run_as": {"principal": "svc_dbt_default_dev_demo"},
        "job_count": 0, "promotion_policy": {}, "wap": {},
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
    }
if INIT_JOB:
    state["job"] = {
        "id": "job-1", "project_id": "proj-1", "environment_id": "env-1", "name": "build_all",
        "enabled": True, "steps": ["build"], "generate_docs": False, "timeout_s": 3600,
        "api_trigger": False, "on_overlap": "skip", "notifications": {},
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
    }


def record(entry):
    with open(LOG_FILE, "a") as f:
        f.write(json.dumps(entry) + "\n")


def matches_fail(method, path):
    if not FAIL:
        return False
    want_method, suffix = FAIL.split(" ", 1)
    return method == want_method and path.endswith(suffix)


ENV_NAME_ERROR = (
    "invalid input: environment name must be lowercase letters, digits and _, "
    "start with a letter, up to 32 characters"
)
JOB_NAME_ERROR = "invalid input: name must be an identifier: letters, digits and underscores"


def env_name_ok(raw):
    n = raw.strip()
    return (
        0 < len(n) <= 32
        and "a" <= n[0] <= "z"
        and all(("a" <= c <= "z") or ("0" <= c <= "9") or c == "_" for c in n)
    )


def job_name_ok(raw):
    n = raw.strip()
    return (
        0 < len(n) <= 63
        and (("A" <= n[0] <= "Z") or ("a" <= n[0] <= "z") or n[0] == "_")
        and all(
            ("A" <= c <= "Z") or ("a" <= c <= "z") or ("0" <= c <= "9") or c == "_"
            for c in n
        )
    )


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def send_json(self, code, obj, set_cookies=None):
        body = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        for cookie in (set_cookies or []):
            self.send_header("Set-Cookie", cookie)
        self.end_headers()
        self.wfile.write(body)

    def send_text(self, code, text):
        body = text.encode()
        self.send_response(code)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def handle_any(self, method):
        length = int(self.headers.get("Content-Length") or 0)
        raw = self.rfile.read(length) if length else b""
        body = json.loads(raw) if raw else None
        path = self.path.split("?", 1)[0]
        entry = {
            "method": method,
            "path": path,
            "csrf": self.headers.get("X-Egret-CSRF", ""),
            "cookie": self.headers.get("Cookie", ""),
        }
        if not path.endswith("/api/auth/login"):
            entry["body"] = body
        record(entry)

        if method == "POST" and path == "/api/auth/login":
            if LOGIN_FAIL:
                return self.send_json(401, {"error": "unauthorized"})
            return self.send_json(200, {"ok": True}, [
                "egret_csrf=stub-csrf; Path=/; SameSite=Lax",
                "egret_session=stub-session; Path=/; HttpOnly",
            ])
        if matches_fail(method, path):
            return self.send_json(500, {"code": "internal", "message": "stub failure"})

        ws_prefix = "/api/ws/default/"
        if path == ws_prefix + "databases" and method == "GET":
            return self.send_json(200, [{"id": "db-1", "name": "dbt-demo-trino"}])
        if path == ws_prefix + "databases" and method == "POST":
            return self.send_json(201, {"id": "db-1"})
        if path == ws_prefix + "dbt/git-secrets" and method == "GET":
            return self.send_json(200, [{"id": "sec-1", "name": "githost-stub"}])
        if path == ws_prefix + "dbt/git-secrets" and method == "POST":
            return self.send_json(201, {"id": "sec-1"})
        if path == ws_prefix + "dbt/projects" and method == "GET":
            if HTML_PROJECTS:
                return self.send_text(200, "<html><body>not json</body></html>")
            return self.send_json(200, [{"id": "proj-1", "name": "jaffle-shop"}])
        if path == ws_prefix + "dbt/projects" and method == "POST":
            return self.send_json(201, {"id": "proj-1"})

        env_path = ws_prefix + "dbt/projects/proj-1/environments"
        if path == env_path and method == "GET":
            return self.send_json(200, [state["env"]] if state["env"] else [])
        if path == env_path and method == "POST":
            missing = [k for k in ("name", "deployment_type", "target_catalog", "target_schema")
                       if not isinstance(body, dict) or k not in body]
            if missing:
                return self.send_json(400, {"code": "bad_request", "message": "missing: " + ",".join(missing)})
            if not env_name_ok(body["name"]):
                return self.send_json(400, {"error": ENV_NAME_ERROR})
            state["env"] = {
                "id": "env-1", "project_id": "proj-1", "name": body["name"], "kind": "deployment",
                "deployment_type": body["deployment_type"],
                "target_catalog": body["target_catalog"],
                "target_schema": body["target_schema"],
                "dbt_version": "1.9.0", "env_vars": {}, "run_as": {"principal": "svc_dbt_default_dev_demo"},
                "job_count": 0, "promotion_policy": {}, "wap": {},
                "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
            }
            return self.send_json(201, state["env"])

        job_path = ws_prefix + "dbt/projects/proj-1/jobs"
        if path == job_path and method == "GET":
            return self.send_json(200, [state["job"]] if state["job"] else [])
        if path == job_path and method == "POST":
            missing = [k for k in ("name", "environment_id", "steps")
                       if not isinstance(body, dict) or k not in body]
            if missing:
                return self.send_json(400, {"code": "bad_request", "message": "missing: " + ",".join(missing)})
            if not job_name_ok(body["name"]):
                return self.send_json(400, {"error": JOB_NAME_ERROR})
            if state["env"] is None or body["environment_id"] != state["env"]["id"]:
                return self.send_json(400, {"code": "bad_request", "message": "unknown environment_id"})
            state["job"] = {
                "id": "job-1", "project_id": "proj-1", "environment_id": body["environment_id"],
                "name": body["name"], "enabled": True, "steps": body["steps"],
                "generate_docs": False, "timeout_s": 3600, "api_trigger": False,
                "on_overlap": "skip", "notifications": {},
                "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
            }
            return self.send_json(201, state["job"])

        if method in ("PUT", "PATCH", "DELETE"):
            return self.send_json(200, {})
        return self.send_json(404, {"code": "not_found", "message": method + " " + path})

    def do_GET(self):
        self.handle_any("GET")

    def do_POST(self):
        self.handle_any("POST")

    def do_PUT(self):
        self.handle_any("PUT")

    def do_PATCH(self):
        self.handle_any("PATCH")

    def do_DELETE(self):
        self.handle_any("DELETE")


server = HTTPServer(("127.0.0.1", 0), Handler)
with open(PORT_FILE, "w") as f:
    f.write(str(server.server_address[1]))
server.serve_forever()
PY

BASE_URL=""
REQ_LOG=""
STOP_STUB() {
  if [ -n "$STUB_PID" ]; then
    kill "$STUB_PID" 2>/dev/null || true
    wait "$STUB_PID" 2>/dev/null || true
    STUB_PID=""
  fi
}
start_stub() { # KEY=VAL... for stub environment
  STOP_STUB
  local port_file="$WORK/port" log_file="$WORK/requests.jsonl"
  : >"$log_file"
  rm -f "$port_file"
  env LOG_FILE="$log_file" PORT_FILE="$port_file" "$@" "$PYTHON" "$WORK/stub.py" \
    >"$WORK/stub.out" 2>"$WORK/stub.err" &
  STUB_PID=$!
  local loops=0
  while [ ! -s "$port_file" ] && [ "$loops" -lt 100 ]; do
    sleep 0.05
    loops=$((loops + 1))
  done
  if [ ! -s "$port_file" ]; then
    bad "stub server did not start"
    cat "$WORK/stub.err" >&2
    return 1
  fi
  BASE_URL="http://127.0.0.1:$(cat "$port_file")"
  REQ_LOG="$log_file"
}

OUT=""
ERR=""
CODE=0
SEED_FILE="$SEED"
run_seed() { # KEY=VAL... for seed environment
  local out_file="$WORK/seed.out" err_file="$WORK/seed.err"
  : >"$out_file"
  : >"$err_file"
  CODE=0
  if (cd "$ROOT" && env PATH="$WORK/bin:$PATH" BASE="$BASE_URL" \
    DOCKER_LOG="$WORK/docker.log" "$@" bash "$SEED_FILE") >"$out_file" 2>"$err_file"; then
    CODE=0
  else
    CODE=$?
  fi
  OUT=$(cat "$out_file")
  ERR=$(cat "$err_file")
}

seed_variant() { # env_name job_name -> path to a copy of seed-dbt.sh with those seeded names
  local env_name="$1" job_name="$2" dir="$WORK/variant"
  rm -rf "$dir"
  mkdir -p "$dir/deploy/demo"
  ln -s "$ROOT/deploy/seed-dbt-demo.sql" "$dir/deploy/seed-dbt-demo.sql"
  ln -s "$ROOT/deploy/demo/demo.env" "$dir/deploy/demo/demo.env"
  ln -s "$ROOT/deploy/demo/seed-dbt-engine.sql" "$dir/deploy/demo/seed-dbt-engine.sql"
  "$PYTHON" - "$SEED" "$dir/deploy/demo/seed-dbt.sh" "$env_name" "$job_name" <<'PY'
import sys
src, dst, env_name, job_name = sys.argv[1:5]
text = open(src).read().replace("dev_demo", env_name).replace("build_all", job_name)
open(dst, "w").write(text)
PY
  chmod +x "$dir/deploy/demo/seed-dbt.sh"
  printf '%s\n' "$dir/deploy/demo/seed-dbt.sh"
}

reqs() {
  "$PYTHON" - "$REQ_LOG" <<'PY'
import json, sys
for line in open(sys.argv[1]):
    r = json.loads(line)
    body = "" if "body" not in r else json.dumps(r["body"], sort_keys=True, separators=(",", ":"))
    cookie = r.get("cookie", "")
    print(f'{r["method"]} {r["path"]} csrf={r.get("csrf", "")} cookie={cookie} {body}'.strip())
PY
}

write_count() { # method path_suffix
  "$PYTHON" - "$REQ_LOG" "$1" "$2" <<'PY'
import json, sys
log, method, suffix = sys.argv[1], sys.argv[2], sys.argv[3]
n = 0
for line in open(log):
    r = json.loads(line)
    if r["method"] == method and r["path"].endswith(suffix):
        n += 1
print(n)
PY
}

project_write_count() {
  "$PYTHON" - "$REQ_LOG" <<'PY'
import json, sys
n = 0
for line in open(sys.argv[1]):
    r = json.loads(line)
    if r["method"] in ("POST", "PUT", "PATCH", "DELETE") and "/dbt/projects/proj-1/" in r["path"]:
        n += 1
print(n)
PY
}

# ---- 1. First run creates the environment and the job ----
start_stub
run_seed
assert_eq "first run exits 0" 0 "$CODE"
assert_contains "first run prints environment created" "$OUT" "environment dev_demo env-1"
assert_contains "first run prints job created" "$OUT" "job build_all job-1"
assert_contains "first run prints the spec final line" "$OUT" \
  "dbt demo ready: $BASE_URL/pipelines/default — sign in as admin@egret.local / Admin12345!"

R=$(reqs)
env_req=$(grep -F "POST /api/ws/default/dbt/projects/proj-1/environments " <<<"$R" | head -1 || true)
assert_contains "environment POST sends CSRF header" "$env_req" "csrf=stub-csrf"
assert_contains "environment POST sends the session cookie" "$env_req" "egret_session=stub-session"
assert_contains "environment POST body matches openapi dbtCreateEnvironmentRequest" "$env_req" \
  '{"deployment_type":"staging","name":"dev_demo","target_catalog":"memory","target_schema":"jaffle_shop"}'

job_req=$(grep -F "POST /api/ws/default/dbt/projects/proj-1/jobs " <<<"$R" | head -1 || true)
assert_contains "job POST sends CSRF header" "$job_req" "csrf=stub-csrf"
assert_contains "job POST body matches openapi dbtCreateJobRequest" "$job_req" \
  '{"environment_id":"env-1","name":"build_all","schedule":null,"steps":["build"]}'

assert_eq "first run creates exactly two objects" 2 "$(project_write_count)"
assert_eq "first run does one environment POST" 1 "$(write_count POST /environments)"
assert_eq "first run does one job POST" 1 "$(write_count POST /jobs)"

# ---- 2. Second run is idempotent by name: creates nothing, prints "exists" ----
run_seed
assert_eq "second run exits 0" 0 "$CODE"
assert_contains "second run prints environment exists" "$OUT" "environment dev_demo exists"
assert_contains "second run prints job exists" "$OUT" "job build_all exists"
assert_contains "second run still prints the final line" "$OUT" \
  "dbt demo ready: $BASE_URL/pipelines/default — sign in as admin@egret.local / Admin12345!"
assert_eq "second run creates nothing" 2 "$(project_write_count)"
assert_eq "second run does not POST environments again" 1 "$(write_count POST /environments)"
assert_eq "second run does not POST jobs again" 1 "$(write_count POST /jobs)"

# ---- 3. Existing environment with a different schema: warn, leave untouched, no writes ----
start_stub INIT_ENV=tpch:jaffle_shop INIT_JOB=1
run_seed
assert_eq "schema mismatch exits 0" 0 "$CODE"
assert_contains "schema mismatch prints a warning on stderr naming the actual schema" "$ERR" \
  "warning: environment dev_demo exists with target_catalog tpch and target_schema jaffle_shop; expected memory/jaffle_shop; left untouched"
assert_not_contains "schema mismatch prints no warning on stdout" "$OUT" "warning:"
assert_contains "schema mismatch keeps the job exists line" "$OUT" "job build_all exists"
assert_contains "schema mismatch still prints the final line" "$OUT" \
  "dbt demo ready: $BASE_URL/pipelines/default — sign in as admin@egret.local / Admin12345!"
assert_eq "schema mismatch makes no project writes" 0 "$(project_write_count)"
R=$(reqs)
assert_not_contains "schema mismatch sends no PATCH" "$R" "PATCH "
assert_not_contains "schema mismatch sends no PUT" "$R" "PUT "
assert_not_contains "schema mismatch sends no environment POST" "$R" "POST /api/ws/default/dbt/projects/proj-1/environments"
assert_not_contains "schema mismatch sends no job POST" "$R" "POST /api/ws/default/dbt/projects/proj-1/jobs"

# ---- 4. Existing matching environment, missing job: only the job is created ----
start_stub INIT_ENV=memory:jaffle_shop
run_seed
assert_eq "env exists, job missing exits 0" 0 "$CODE"
assert_contains "env exists prints exists" "$OUT" "environment dev_demo exists"
assert_contains "env exists creates the job" "$OUT" "job build_all job-1"
assert_eq "env exists creates only the job" 1 "$(project_write_count)"
assert_eq "env exists does not POST environments" 0 "$(write_count POST /environments)"

# ---- 5. API error on environment create fails the seed non-zero ----
start_stub FAIL="POST /environments"
run_seed
if [ "$CODE" -ne 0 ]; then ok "environment API error exits nonzero"; else bad "environment API error exits nonzero"; fi
assert_contains "environment API error surfaces the 500 on stderr" "$ERR" "500"
assert_contains "environment API error prints the API error body" "$ERR" "stub failure"
assert_not_contains "environment API error prints no Python traceback" "$ERR" "Traceback"
assert_not_contains "environment API error does not create the job" "$OUT" "job build_all"
assert_eq "environment API error makes no job POST" 0 "$(write_count POST /jobs)"

# ---- 6. API error on job create fails the seed non-zero ----
start_stub FAIL="POST /jobs"
run_seed
if [ "$CODE" -ne 0 ]; then ok "job API error exits nonzero"; else bad "job API error exits nonzero"; fi
assert_contains "job API error surfaces the 500 on stderr" "$ERR" "500"
assert_contains "job API error prints the API error body" "$ERR" "stub failure"
assert_not_contains "job API error prints no Python traceback" "$ERR" "Traceback"
assert_contains "job API error still created the environment first" "$OUT" "environment dev_demo env-1"

# ---- 7. The mock enforces the API environment-name rule: bad names are 400 ----
bad_env() { # label name expected_message
  local label="$1" name="$2" msg="$3"
  start_stub
  SEED_FILE=$(seed_variant "$name" build_all)
  run_seed
  SEED_FILE="$SEED"
  if [ "$CODE" -ne 0 ]; then ok "env name $label exits nonzero"; else bad "env name $label exits nonzero"; fi
  assert_contains "env name $label prints HTTP 400" "$ERR" "HTTP 400"
  assert_contains "env name $label prints the API error message" "$ERR" "$msg"
  assert_not_contains "env name $label prints no Python traceback" "$ERR" "Traceback"
  assert_eq "env name $label does one rejected environment POST" 1 "$(write_count POST /environments)"
  assert_eq "env name $label creates no job" 0 "$(write_count POST /jobs)"
  assert_not_contains "env name $label prints no environment created line" "$OUT" "environment $name"
}
LONG_ENV=$(printf 'a%.0s' $(seq 1 33))
bad_env hyphen "dev-demo" "environment name must be lowercase letters, digits and _, start with a letter, up to 32 characters"
bad_env uppercase "devDemo" "environment name must be lowercase letters, digits and _, start with a letter, up to 32 characters"
bad_env leading-digit "1demo" "environment name must be lowercase letters, digits and _, start with a letter, up to 32 characters"
bad_env 33-chars "$LONG_ENV" "environment name must be lowercase letters, digits and _, start with a letter, up to 32 characters"

# ---- 8. The mock enforces the API job-name rule: a hyphen is 400 ----
start_stub
SEED_FILE=$(seed_variant dev_demo "build-all")
run_seed
SEED_FILE="$SEED"
if [ "$CODE" -ne 0 ]; then ok "job name hyphen exits nonzero"; else bad "job name hyphen exits nonzero"; fi
assert_contains "job name hyphen prints HTTP 400" "$ERR" "HTTP 400"
assert_contains "job name hyphen prints the API error message" "$ERR" \
  "name must be an identifier: letters, digits and underscores"
assert_not_contains "job name hyphen prints no Python traceback" "$ERR" "Traceback"
assert_contains "job name hyphen still created the environment first" "$OUT" "environment dev_demo env-1"
assert_eq "job name hyphen does one rejected job POST" 1 "$(write_count POST /jobs)"
assert_not_contains "job name hyphen prints no job created line" "$OUT" "job build-all"

# ---- 9. Login 401 stops the seed with the API body and no further API calls ----
start_stub LOGIN_FAIL=1
run_seed
if [ "$CODE" -ne 0 ]; then ok "login 401 exits nonzero"; else bad "login 401 exits nonzero"; fi
assert_contains "login 401 prints HTTP 401" "$ERR" "HTTP 401"
assert_contains "login 401 names the login path" "$ERR" "API POST /api/auth/login failed with HTTP 401"
assert_contains "login 401 prints the API error body" "$ERR" "unauthorized"
assert_not_contains "login 401 prints no Python traceback" "$ERR" "Traceback"
assert_eq "login 401 makes no further API calls" 1 "$(wc -l < "$REQ_LOG" | tr -d ' ')"
assert_not_contains "login 401 does not reach databases" "$(reqs)" "/databases"
assert_not_contains "login 401 does not print dbt demo ready" "$OUT" "dbt demo ready"

# ---- 10. A 2xx non-JSON response fails with a readable error, not a traceback ----
start_stub HTML_PROJECTS=1
run_seed
if [ "$CODE" -ne 0 ]; then ok "non-JSON projects response exits nonzero"; else bad "non-JSON projects response exits nonzero"; fi
assert_contains "non-JSON response names the path" "$ERR" \
  "unexpected non-JSON response from /api/ws/default/dbt/projects"
assert_not_contains "non-JSON response prints no Python traceback" "$ERR" "Traceback"
assert_not_contains "non-JSON response prints no JSONDecodeError" "$ERR" "JSONDecodeError"
assert_not_contains "non-JSON response does not print project created" "$OUT" "project jaffle-shop"

printf '\n%s passed, %s failed\n' "$passes" "$failures"
[ "$failures" -eq 0 ]
