#!/usr/bin/env bash
# DEMO / TEST ONLY. Seeds the dbt part of the demo stack (run after deploy/demo/seed.sh). Idempotent.
# Usage: just demo-dbt-up   (or: ./deploy/demo/seed-dbt.sh)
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

curl -fsS -c "$JAR" -H 'content-type: application/json' \
  -d "{\"email\":\"$EGRET_ADMIN_EMAIL\",\"password\":\"$EGRET_ADMIN_PASSWORD\"}" "$BASE/api/auth/login" >/dev/null
CSRF=$(awk '$6=="egret_csrf"{print $7}' "$JAR")
get()  { curl -fsS -b "$JAR" "$BASE$1"; }
call() { curl -fsS -b "$JAR" -H "X-Egret-CSRF: $CSRF" -H 'content-type: application/json' -X "$1" -d "$3" "$BASE$2"; }
jq_()  { python3 -c 'import json,sys;d=json.load(sys.stdin);print(eval(sys.argv[1]))' "$1"; }

# Engine: the demo Trino, linked to a Ranger-profile engine row so the project check passes
# (the real provisioner is replaced by dbt.allow_dev_provisioner in the override).
DB=$(get "/api/ws/$WS/databases" | jq_ 'next((x["id"] for x in (d.get("items",d) if isinstance(d,dict) else d) if x["name"]=="dbt-demo-trino"),"")')
# The API does not store `verify`; seed-dbt-engine.sql sets verify=false on this row (the trino-tls certificate is self-signed).
if [ -z "$DB" ]; then
  call POST "/api/ws/$WS/databases" '{"name":"dbt-demo-trino","engine":"trino","host":"trino-tls","port":8443,"options":{"user":"egret","http_scheme":"https","catalog":"tpch"}}' >/dev/null
fi
psql_ -v ws="$WS" < deploy/demo/seed-dbt-engine.sql

# Git credential (the stub accepts any token) and the project.
SECRET=$(get "/api/ws/$WS/dbt/git-secrets" | jq_ 'next((s["id"] for s in (d.get("items",d) if isinstance(d,dict) else d) if s["name"]=="githost-stub"),"")')
if [ -z "$SECRET" ]; then
  SECRET=$(call POST "/api/ws/$WS/dbt/git-secrets" '{"name":"githost-stub","kind":"token","username":"egret-demo-bot","value":"stub-token"}' | jq_ 'd["id"]')
fi
DB=$(get "/api/ws/$WS/databases" | jq_ 'next(x["id"] for x in (d.get("items",d) if isinstance(d,dict) else d) if x["name"]=="dbt-demo-trino")')
PROJ=$(get "/api/ws/$WS/dbt/projects" | jq_ 'next((p["id"] for p in (d.get("items",d) if isinstance(d,dict) else d) if p["name"]=="jaffle-shop"),"")')
if [ -z "$PROJ" ]; then
  PROJ=$(call POST "/api/ws/$WS/dbt/projects" "{\"name\":\"jaffle-shop\",\"repo_url\":\"https://githost-stub:8443/demo/jaffle-shop.git\",\"default_branch\":\"main\",\"git_secret_id\":\"$SECRET\",\"engine_database_id\":\"$DB\",\"dev_catalog\":\"memory\"}" | jq_ 'd["id"]')
  echo "project jaffle-shop $PROJ"
else echo "project jaffle-shop exists"; fi

# Git host: the stub's API is plain http inside the demo network (PUT git-host demands https, so a row).
psql_ <<SQL
INSERT INTO dbt.git_hosts (project_id, kind, api_base_url, token_secret_id)
VALUES ('$PROJ', 'github', 'http://githost-stub:8099', '$SECRET')
ON CONFLICT (project_id) DO UPDATE SET api_base_url = EXCLUDED.api_base_url, token_secret_id = EXCLUDED.token_secret_id;
SQL
echo "git host -> githost-stub (project $PROJ)"
echo "dbt demo ready: $BASE/pipelines/$WS (member-sso / Member12345!, reviewer@egret.local / Reviewer12345!, $EGRET_ADMIN_EMAIL)"
