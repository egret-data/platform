#!/usr/bin/env bash
# DEMO / TEST ONLY. Seeds the dbt part of the demo stack (run after deploy/demo/seed.sh). Idempotent.
# Usage: both just demo-up and just demo-up-build seed this (or: ./deploy/demo/seed-dbt.sh)
set -euo pipefail
cd "$(dirname "$0")/../.."
CALLER_PORT="${DEMO_PORT:-}"
set -a; . deploy/demo/demo.env; set +a
[ -z "$CALLER_PORT" ] || DEMO_PORT="$CALLER_PORT"
BASE="${BASE:-http://${DEMO_HOST}:${DEMO_PORT}}"
WS="${WS:-default}"
PROJECT="${COMPOSE_PROJECT_NAME:-egret-demo}"
PG="${PG_CONTAINER:-$PROJECT-postgres-1}"
psql_() { docker exec -i "$PG" psql -v ON_ERROR_STOP=1 -q -U "${POSTGRES_USER:-egret}" -d "${POSTGRES_DB:-egret}" "$@"; }
JAR=$(mktemp); trap 'rm -f "$JAR"' EXIT

psql_ -v ws="$WS" < deploy/seed-dbt-demo.sql
echo "workspace $WS: dbt on, reviewer@egret.local, data-team -> ws_editor"

api_response() { # method path raw (body + newline + HTTP status)
  local method="$1" path="$2" raw="$3" code body
  code=${raw##*$'\n'}
  body=${raw%$'\n'*}
  case "$code" in
    2??) printf '%s' "$body" ;;
    *)
      printf 'API %s %s failed with HTTP %s: %s\n' "$method" "$path" "$code" "$body" >&2
      return 1
      ;;
  esac
}
get() {
  local out
  out=$(curl -sS -w $'\n%{http_code}' -b "$JAR" "$BASE$1") \
    || { printf 'API GET %s failed: curl could not reach %s\n' "$1" "$BASE" >&2; return 1; }
  api_response GET "$1" "$out"
}
call() {
  local out
  out=$(curl -sS -w $'\n%{http_code}' -b "$JAR" -H "X-Egret-CSRF: $CSRF" \
    -H 'content-type: application/json' -X "$1" -d "$3" "$BASE$2") \
    || { printf 'API %s %s failed: curl could not reach %s\n' "$1" "$2" "$BASE" >&2; return 1; }
  api_response "$1" "$2" "$out"
}
jq_() {
  python3 -c '
import json,sys
raw=sys.stdin.read()
expr, path = sys.argv[1], sys.argv[2]
if not raw.strip(): sys.exit(1)
try:
    d=json.loads(raw)
except json.JSONDecodeError:
    print(f"unexpected non-JSON response from {path}", file=sys.stderr)
    sys.exit(1)
print(eval(expr))' "$1" "${2:-the API}"
}
get_jq() { # path expression
  get "$1" | jq_ "$2" "$1"
}
call_jq() { # method path data expression
  call "$1" "$2" "$3" | jq_ "$4" "$2"
}
login_out=$(curl -sS -w $'\n%{http_code}' -c "$JAR" -H 'content-type: application/json' \
  -d "{\"email\":\"$EGRET_ADMIN_EMAIL\",\"password\":\"$EGRET_ADMIN_PASSWORD\"}" "$BASE/api/auth/login") \
  || { printf 'API POST /api/auth/login failed: curl could not reach %s\n' "$BASE" >&2; exit 1; }
api_response POST /api/auth/login "$login_out" >/dev/null || exit 1
CSRF=$(awk '$6=="egret_csrf"{print $7}' "$JAR")

# Engine: the demo Trino, linked to a Ranger-profile engine row so the project check passes
# (the real provisioner is replaced by dbt.allow_dev_provisioner in the override).
DB=$(get_jq "/api/ws/$WS/databases" 'next((x["id"] for x in (d.get("items",d) if isinstance(d,dict) else d) if x["name"]=="dbt-demo-trino"),"")')
# The API does not store `verify`; seed-dbt-engine.sql sets verify=false on this row (the trino-tls certificate is self-signed).
if [ -z "$DB" ]; then
  call POST "/api/ws/$WS/databases" '{"name":"dbt-demo-trino","engine":"trino","host":"trino-tls","port":8443,"options":{"user":"egret","http_scheme":"https","catalog":"tpch"}}' >/dev/null
fi
psql_ -v ws="$WS" < deploy/demo/seed-dbt-engine.sql

# Git credential (the stub accepts any token) and the project.
SECRET=$(get_jq "/api/ws/$WS/dbt/git-secrets" 'next((s["id"] for s in (d.get("items",d) if isinstance(d,dict) else d) if s["name"]=="githost-stub"),"")')
if [ -z "$SECRET" ]; then
  SECRET=$(call_jq POST "/api/ws/$WS/dbt/git-secrets" '{"name":"githost-stub","kind":"token","username":"egret-demo-bot","value":"stub-token"}' 'd["id"]')
fi
DB=$(get_jq "/api/ws/$WS/databases" 'next(x["id"] for x in (d.get("items",d) if isinstance(d,dict) else d) if x["name"]=="dbt-demo-trino")')
PROJ=$(get_jq "/api/ws/$WS/dbt/projects" 'next((p["id"] for p in (d.get("items",d) if isinstance(d,dict) else d) if p["name"]=="jaffle-shop"),"")')
if [ -z "$PROJ" ]; then
  PROJ=$(call_jq POST "/api/ws/$WS/dbt/projects" "{\"name\":\"jaffle-shop\",\"repo_url\":\"https://githost-stub:8443/demo/jaffle-shop.git\",\"default_branch\":\"main\",\"git_secret_id\":\"$SECRET\",\"engine_database_id\":\"$DB\",\"dev_catalog\":\"memory\"}" 'd["id"]')
  echo "project jaffle-shop $PROJ"
else echo "project jaffle-shop exists"; fi

# Environment dev_demo (catalog memory, schema jaffle_shop) and job build_all (dbt build, no schedule).
env_row() { # prints id<TAB>target_catalog<TAB>target_schema for dev_demo, or nothing
  get "/api/ws/$WS/dbt/projects/$PROJ/environments" | python3 -c '
import json,sys
raw=sys.stdin.read()
if not raw.strip(): sys.exit(1)
rows=json.loads(raw)
rows=rows.get("items",rows) if isinstance(rows,dict) else rows
e=next((e for e in rows if e.get("name")==sys.argv[1]),None)
if e: print(e.get("id",""),e.get("target_catalog",""),e.get("target_schema",""),sep="\t")' dev_demo
}
ENV_ROW=$(env_row)
ENV_ID=""; ENV_CATALOG=""; ENV_SCHEMA=""
if [ -n "$ENV_ROW" ]; then IFS=$'\t' read -r ENV_ID ENV_CATALOG ENV_SCHEMA <<<"$ENV_ROW"; fi
if [ -z "$ENV_ID" ]; then
  ENV_ID=$(call_jq POST "/api/ws/$WS/dbt/projects/$PROJ/environments" '{"name":"dev_demo","deployment_type":"staging","target_catalog":"memory","target_schema":"jaffle_shop"}' 'd["id"]')
  echo "environment dev_demo $ENV_ID"
elif [ "$ENV_CATALOG" = "memory" ] && [ "$ENV_SCHEMA" = "jaffle_shop" ]; then
  echo "environment dev_demo exists"
else
  echo "warning: environment dev_demo exists with target_catalog $ENV_CATALOG and target_schema $ENV_SCHEMA; expected memory/jaffle_shop; left untouched" >&2
fi
JOB_ID=$(get "/api/ws/$WS/dbt/projects/$PROJ/jobs" | python3 -c '
import json,sys
raw=sys.stdin.read()
if not raw.strip(): sys.exit(1)
rows=json.loads(raw)
rows=rows.get("items",rows) if isinstance(rows,dict) else rows
print(next((j["id"] for j in rows if j.get("name")==sys.argv[1]),""))' build_all)
if [ -z "$JOB_ID" ]; then
  JOB_ID=$(call_jq POST "/api/ws/$WS/dbt/projects/$PROJ/jobs" "{\"name\":\"build_all\",\"environment_id\":\"$ENV_ID\",\"steps\":[\"build\"],\"schedule\":null}" 'd["id"]')
  echo "job build_all $JOB_ID"
else
  echo "job build_all exists"
fi

# Git host: the stub's API is plain http inside the demo network (PUT git-host demands https, so a row).
psql_ <<SQL
INSERT INTO dbt.git_hosts (project_id, kind, api_base_url, token_secret_id)
VALUES ('$PROJ', 'github', 'http://githost-stub:8099', '$SECRET')
ON CONFLICT (project_id) DO UPDATE SET api_base_url = EXCLUDED.api_base_url, token_secret_id = EXCLUDED.token_secret_id;
SQL
echo "git host -> githost-stub (project $PROJ)"
echo "dbt demo ready: $BASE/pipelines/$WS — sign in as $EGRET_ADMIN_EMAIL / $EGRET_ADMIN_PASSWORD"
