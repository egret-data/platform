#!/usr/bin/env bash
# E2E ONLY. From workbook format 1 to 2 and back: beside the server of start.sh (format 2, the default) it starts, on the same database,
# the previous release with its web app, a new server set back to 1, and a new server with the workflow worker. Then it runs
# frontend/tests/e2e/sheets-schema2-upgrade-real.spec.ts and removes the four containers. Run start.sh first, with SHEETS_E2E_BIN.
#   SHEETS_E2E_OLD_BIN=/path/egret    the previous release's server
#   SHEETS_E2E_OLD_DIST=/path/dist    the previous release's frontend/dist
#   SHEETS_E2E_BIN=/path/egret        the new server, as for start.sh
# A release has no way back to an older program once the database is migrated (restore the backup). What this runs is the rolling
# upgrade: an old replica that was already up. When the new release added migrations, set
#   SHEETS_E2E_OLD_SCHEMA=314         the previous release's last migration
# and the later ones are hidden from the old server while it boots, then put back.
. "$(dirname "$0")/stack.sh"
: "${SHEETS_E2E_OLD_BIN:?}" "${SHEETS_E2E_OLD_DIST:?}" "${SHEETS_E2E_BIN:?}"
[ -f "$FIXTURE" ] || { echo "upgrade.sh: no $FIXTURE: run just sheets-e2e-start first" >&2; exit 1; }
image="${SHEETS_E2E_BIN_IMAGE:-debian:trixie-slim}" tmp=$(mktemp -d); names=(old old-ui back sched)
sql() { "${STACK[@]}" exec -T postgres psql -v ON_ERROR_STOP=1 -qU egret -d egret -c "$1" >/dev/null; }
hidden=''
show() {
  [ -z "$hidden" ] || sql 'BEGIN; INSERT INTO _sqlx_migrations SELECT * FROM _e2e_hidden_migrations; DROP TABLE _e2e_hidden_migrations; COMMIT'
  hidden=''
}
clean() { show || echo "upgrade.sh: the hidden migrations are still in _e2e_hidden_migrations" >&2; docker rm -f "${names[@]/#/$PROJECT-}" >/dev/null 2>&1 || true; rm -rf "$tmp"; }
trap clean EXIT
docker rm -f "${names[@]/#/$PROJECT-}" >/dev/null 2>&1 || true
"${STACK[@]}" exec -T egret env | grep -E '^(EGRET_|POSTGRES_|S3_|DEMO_)' | grep -v '^EGRET_SHEETS__DOC_SCHEMA=' >"$tmp/env"
common=(-d --network "${PROJECT}_default" --label "com.docker.compose.project=$PROJECT")
server() { # $1 name, $2 port, $3 program, then more settings
  local name=$1 port=$2 bin; bin=$(realpath "$3"); shift 3
  docker run "${common[@]}" --name "$PROJECT-$name" --env-file "$tmp/env" -p "127.0.0.1:$port:8080" "$@" -v "$bin:/usr/local/bin/egret:ro" \
    -v /etc/ssl/certs/ca-certificates.crt:/etc/ssl/certs/ca-certificates.crt:ro "$image" egret serve >/dev/null
  for _ in $(seq 60); do curl -fsS "http://127.0.0.1:$port/readyz" >/dev/null 2>&1 && return; sleep 1; done
  echo "upgrade.sh: $name is not ready" >&2; exit 1
}
base=$SHEETS_E2E_API_PORT
if [ -n "${SHEETS_E2E_OLD_SCHEMA:-}" ]; then
  [[ $SHEETS_E2E_OLD_SCHEMA =~ ^[0-9]+$ ]] || { echo "upgrade.sh: SHEETS_E2E_OLD_SCHEMA is not a number" >&2; exit 1; }
  sql "BEGIN; CREATE TABLE _e2e_hidden_migrations AS SELECT * FROM _sqlx_migrations WHERE version > $SHEETS_E2E_OLD_SCHEMA;
       DELETE FROM _sqlx_migrations WHERE version > $SHEETS_E2E_OLD_SCHEMA; COMMIT"
  hidden=1
fi
server old $((base + 10)) "$SHEETS_E2E_OLD_BIN"
show
server back $((base + 11)) "$SHEETS_E2E_BIN" -e EGRET_SHEETS__DOC_SCHEMA=1
server sched $((base + 12)) "$SHEETS_E2E_BIN" -e EGRET_WORKFLOW__WORKER_ENABLED=true -e EGRET_WORKFLOW__SCHEDULER_ENABLED=true
# Its address is only the source of the files: the spec sends the API requests where it wants them.
docker run "${common[@]}" --name "$PROJECT-old-ui" -p "127.0.0.1:$((base + 13)):80" -e NGINX_ENVSUBST_FILTER=^APPS_ -e APPS_ORIGIN= \
  -v "$(realpath "$SHEETS_E2E_OLD_DIST"):/usr/share/nginx/html:ro" \
  -v "$(realpath "$HERE/../../frontend/nginx-prod.conf"):/etc/nginx/templates/default.conf.template:ro" nginx:1.27-alpine >/dev/null
at=http://127.0.0.1
export EGRET_E2E_SHEETS_UPGRADE="{\"old\":\"$at:$((base + 10))\",\"back\":\"$at:$((base + 11))\",\"sched\":\"$at:$((base + 12))\",\"oldUi\":\"$at:$((base + 13))\"}"
export EGRET_E2E_SHEETS_RIGHTS="$FIXTURE" EGRET_E2E_BASE_URL="$at:$SHEETS_E2E_PORT"
cd "$HERE/../../frontend" && npx playwright test sheets-schema2-upgrade --workers="${SHEETS_E2E_WORKERS:-4}" "$@"
