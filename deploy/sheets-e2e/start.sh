#!/usr/bin/env bash
# E2E ONLY. One command to a running egret for the Sheets browser tests: its own containers and ports,
# a Trino with a mask and a row filter, four people and one workbook. See README.md next to it.
# Idempotent: a second run keeps the stack and gives a fresh workbook. Usage: just sheets-e2e-start
#   SHEETS_E2E_BIN=/path/egret       use this binary instead of building the backend image
#   SHEETS_E2E_DIST=/path/dist       use this frontend build instead of building the image
#   SHEETS_E2E_JOBS=4                compilers at a time when it builds the backend image
#   SHEETS_E2E_ENGINE_HEAP=3G        the engine's Java heap, in a pod of 4Gi; the 1G of a plain engine runs full after one or two runs of the specs
#   SHEETS_E2E_UI=0                  no web app (API tests, or your own Vite server)
. "$(dirname "$0")/stack.sh"

UP=("${STACK[@]}"); services=(egret)
if [ -n "${SHEETS_E2E_BIN:-}" ]; then
  [ -x "$SHEETS_E2E_BIN" ] || { echo "start.sh: SHEETS_E2E_BIN=$SHEETS_E2E_BIN is not a program" >&2; exit 1; }
  SHEETS_E2E_BIN=$(realpath "$SHEETS_E2E_BIN"); export SHEETS_E2E_BIN; UP+=(-f "$HERE/docker-compose.bin.yml")
fi
if [ "${SHEETS_E2E_UI:-1}" != 0 ]; then
  services+=(ui)
  if [ -n "${SHEETS_E2E_DIST:-}" ]; then
    [ -f "$SHEETS_E2E_DIST/index.html" ] || { echo "start.sh: no index.html in SHEETS_E2E_DIST=$SHEETS_E2E_DIST" >&2; exit 1; }
    SHEETS_E2E_DIST=$(realpath "$SHEETS_E2E_DIST"); export SHEETS_E2E_DIST; UP+=(-f "$HERE/docker-compose.dist.yml")
  fi
fi
owner=$(docker inspect -f '{{index .Config.Labels "egret.project"}}' "$STACK_CONTAINER" 2>/dev/null || true)
[ -z "$owner" ] || [ "$owner" = "$PROJECT" ] || { echo "start.sh: $STACK_CONTAINER belongs to project $owner" >&2; exit 1; }
# Builds an image that is missing. On a machine with `egret-build` (one queue for heavy builds, which waits for CI)
# the build takes its turn there. Its memory cap does not reach the Docker daemon, which does the work, so the
# number of parallel compilers is what limits the backend build.
image() { # $1 kind of build, $2 service, $3 its image
  local queue=()
  [ -z "$(docker image ls -q "$3")" ] || return 0
  ! command -v egret-build >/dev/null || queue=(egret-build "$1")
  echo "→ building the image of $2" >&2
  "${queue[@]}" "${STACK[@]}" build --build-arg CARGO_BUILD_JOBS="${SHEETS_E2E_JOBS:-4}" "$2"
}
[ -n "${SHEETS_E2E_BIN:-}" ] || image rust egret "$PROJECT-backend:dev"
[ "${SHEETS_E2E_UI:-1}" = 0 ] || [ -n "${SHEETS_E2E_DIST:-}" ] || image node ui "$PROJECT-frontend:dev"
"${UP[@]}" up -d --wait "${services[@]}"

# --- names and helpers of the demo fixtures, pointed at this stack -------------------------------
export BASE="http://127.0.0.1:$SHEETS_E2E_API_PORT" WS=default
. "$HERE/../demo/sheets-e2e/lib.sh"
# lib.sh reads the engine's password through it.
# shellcheck disable=SC2034
COMPOSE=("${STACK[@]}")
ENGINE=$STACK_ENGINE; CONTAINER=$STACK_CONTAINER
CATALOG=sheets_lake; SCHEMA=hr; TABLE=staff; FQ="$CATALOG.$SCHEMA.$TABLE"; ROWS=60000
PASSWORD='Sheets-rights-1!'   # E2E ONLY, public
USERS=(sheets_all sheets_masked sheets_north sheets_noexport)

# --- 1. warehouse and engine ---------------------------------------------------------------------
WS_ID=$(ws_id); [ -n "$WS_ID" ] || die "no workspace $WS"
if [ -z "$(catalog_id)" ]; then
  log "warehouse $CATALOG"
  SC=$(get /api/control-plane/storage | jget "next((c['id'] for c in d if c['name']=='sheets-e2e-rustfs'), None)")
  [ -n "$SC" ] || SC=$(call POST /api/control-plane/storage '{"name":"sheets-e2e-rustfs","provider":"s3",
    "endpoint":"http://rustfs:9000","region":"us-east-1","bucket":"warehouse","access_key":"egret",
    "new_secret":{"name":"sheets-e2e-rustfs-secret","value":"egretsecret"},"path_style":true}' | jget "d['id']")
  call POST /api/control-plane/warehouses "{\"name\":\"$CATALOG\",\"workspaceId\":\"$WS_ID\",\"storageConnectionId\":\"$SC\"}" >/dev/null
fi
CAT_ID=$(catalog_id); [ -n "$CAT_ID" ] || die "no catalog $CATALOG"
EID=$(engine_id)
if [ -z "$EID" ]; then
  log "engine $ENGINE"
  EID=$(call POST /api/control-plane/engines "{
    \"name\":\"$ENGINE\",\"imageVersion\":\"$IMAGE_VERSION\",
    \"coordinatorReplicas\":1,\"workerReplicas\":0,\"cpuMin\":\"500m\",\"cpuMax\":\"2\",\"memory\":\"4Gi\",
    \"trinoConfig\":{\"coordinator\":{\"heap\":{\"maxSize\":\"${SHEETS_E2E_ENGINE_HEAP:-3G}\"}},\"worker\":{\"replicas\":0},\"delegationMode\":\"impersonate\",\"auth\":{\"password\":{}}},
    \"catalogs\":[{\"catalogId\":\"$CAT_ID\",\"primary\":true}]}" | jget "d['id']")
fi
ready() { docker exec "$CONTAINER" curl -fsS http://127.0.0.1:8080/v1/info 2>/dev/null | grep '"starting":false' >/dev/null; }
for _ in $(seq 1 300); do ready && break; sleep 1; done
ready || die "$CONTAINER did not become ready"
get "/api/admin/workspaces/$WS_ID/engines" | grep "\"$EID\"" >/dev/null \
  || call POST "/api/admin/workspaces/$WS_ID/engines" "{\"engineId\":\"$EID\"}" >/dev/null
DB_ID=$(get "/api/ws/$WS/databases" | jget "next((x['id'] for x in d if x.get('engine_id')=='$EID'), None)")
[ -n "$DB_ID" ] || die "no workspace database for engine $ENGINE"

# --- 2. people: three editors, and one who may edit but not export -------------------------------
NOEXPORT_ROLE=sheets_no_export
RID=$(get /api/control-plane/access/roles | jget "next((r['id'] for r in d if r['name']=='$NOEXPORT_ROLE'), None)")
[ -n "$RID" ] || RID=$(call POST /api/control-plane/access/roles "{\"scope\":\"workspace\",\"name\":\"$NOEXPORT_ROLE\"}" | jget "d['id']")
call PUT "/api/control-plane/access/roles/$RID/permissions" \
  '{"permissions":["query:run","sheet:read","sheet:write","sheet:comment"]}' >/dev/null
MEMBERS=$(get "/api/ws/$WS/members")
for u in "${USERS[@]}"; do
  role=ws_editor; [ "$u" != sheets_noexport ] || role=$NOEXPORT_ROLE
  id=$(user_id "$u")
  [ -n "$id" ] || id=$(call POST /api/control-plane/users "{\"email\":\"$u@egret.local\",\"name\":\"$u\",\"password\":\"$PASSWORD\"}" | jget "d['id']")
  grep "\"$id\"" <<<"$MEMBERS" >/dev/null \
    || call POST "/api/ws/$WS/members" "{\"principal_type\":\"user\",\"principal_id\":\"$id\",\"role\":\"$role\"}" >/dev/null
done
ADMIN=$(admin_username); U_MASKED=$(username_of sheets_masked); U_NORTH=$(username_of sheets_north)

# --- 3. table ------------------------------------------------------------------------------------
# Salaries of the north lie inside those of the others, so a colour scale has other ends for the person
# with the row filter. The e-mail addresses are the markers check-no-values.sh looks for.
load_delegator_password
for _ in $(seq 1 90); do trino_as "$ADMIN" "SHOW SCHEMAS FROM $CATALOG" >/dev/null 2>&1 && break; sleep 1; done
# The number of rows, and the salary of row 1: a table of an older formula is made again.
stamp() { trino_as "$ADMIN" "SELECT CAST(count(*) AS varchar) || '/' || CAST(max(IF(id = 1, salary)) AS varchar) FROM $FQ" 2>/dev/null | tr -d '"' || true; }
count() { trino_as "$1" "SELECT count(*) FROM $FQ" 2>/dev/null | tr -d '"' || true; }
if [ "$(stamp)" != "$ROWS/37919.25" ]; then
  log "table $FQ"
  trino_as "$ADMIN" "CREATE SCHEMA IF NOT EXISTS $CATALOG.$SCHEMA" >/dev/null
  trino_as "$ADMIN" "DROP TABLE IF EXISTS $FQ" >/dev/null
  trino_as "$ADMIN" "CREATE TABLE $FQ (id bigint NOT NULL, region varchar, email varchar, salary decimal(12,2),
    hours integer, status varchar, hired_on date)" >/dev/null
  trino_as "$ADMIN" "INSERT INTO $FQ
    SELECT id, element_at(ARRAY['north','east','south','west'], CAST(id % 4 AS integer) + 1),
           'mark-' || lpad(CAST(id AS varchar), 6, '0') || '@example.com',
           CAST(IF(id % 4 = 0, 50000 + (id * 7919) % 20000, 30000 + (id * 7919) % 70000) AS decimal(12,2)) + DECIMAL '0.25',
           CAST(20 + id % 21 AS integer), IF(id % 5 = 0, 'left', 'active'),
           date_add('day', CAST(id % 1000 AS integer), DATE '2023-01-01')
    FROM (SELECT a * 1000 + b AS id FROM UNNEST(sequence(0, 59)) AS x(a) CROSS JOIN UNNEST(sequence(1, 1000)) AS y(b))" >/dev/null
  [ "$(stamp)" = "$ROWS/37919.25" ] || die "$FQ does not hold the $ROWS rows"
fi

# --- 4. rights: everyone reads; two columns are masked for one, rows filtered for another -----------
have() { get "$1" | jget "[x.get('name') or [p.get('ref') for p in x['principals']['include']] for x in d]"; }
GRANTS=$(have /api/control-plane/perm/grants)
for u in "${USERS[@]}"; do
  name=$(username_of "$u"); grep "'$name'" <<<"$GRANTS" >/dev/null && continue
  for scope in "\"schema\":\"$SCHEMA\",\"table\":\"$TABLE\"" "\"schema\":\"information_schema\",\"table\":null"; do
    call POST /api/control-plane/perm/grants "{\"effect\":\"allow\",\"actions\":[\"read\"],
      \"scope\":{\"catalog_id\":\"$CAT_ID\",$scope,\"column\":null},
      \"principals\":{\"include\":[{\"kind\":\"user\",\"ref\":\"$name\"}],\"exclude\":[]}}" >/dev/null
  done
done
RULES=$(have /api/control-plane/perm/rules)
rule() { # $1 name, $2 kind, $3 column or null, $4 the username it applies to: everyone else is exempt
  local exempt="{\"kind\":\"user\",\"ref\":\"$ADMIN\"}" u
  grep "'$1'" <<<"$RULES" >/dev/null && return
  for u in "${USERS[@]}"; do u=$(username_of "$u"); [ "$u" = "$4" ] || exempt+=",{\"kind\":\"user\",\"ref\":\"$u\"}"; done
  call POST /api/control-plane/perm/rules "{\"name\":\"$1\",\"kind\":$2,\"selector\":{\"type\":\"path\",
    \"catalog_id\":\"$CAT_ID\",\"schema\":\"$SCHEMA\",\"table\":\"$TABLE\",\"column\":$3},
    \"exempt\":{\"include\":[$exempt],\"exclude\":[]}}" >/dev/null
}
rule sheets-e2e-mask-salary '{"type":"mask","mask_type":"MASK_NULL"}' '"salary"' "$U_MASKED"
rule sheets-e2e-mask-email '{"type":"mask","mask_type":"MASK_SHOW_LAST_4"}' '"email"' "$U_MASKED"
rule sheets-e2e-north-only "{\"type\":\"row_filter\",\"filter_expr\":\"region = 'north'\"}" null "$U_NORTH"

log "waiting for Trino to load the rules (it asks every 30 s)"
ruled() { [ "$(count "$U_NORTH")" = 15000 ] \
  && [ "$(trino_as "$U_MASKED" "SELECT count(salary) FROM $FQ" 2>/dev/null | tr -d '"')" = 0 ]; }
for _ in $(seq 1 90); do ruled && break; sleep 1; done
ruled || die "Trino does not apply the mask or the row filter"

# --- 5. workbook, then what each person sees through the API --------------------------------------
UI="http://127.0.0.1:$SHEETS_E2E_PORT"; [ "${SHEETS_E2E_UI:-1}" != 0 ] || UI=$BASE
python3 -I "$HERE/workbook.py" --api "$BASE" --ui "$UI" --database "$DB_ID" --table "$FQ" --password "$PASSWORD" --out "$FIXTURE"
echo "sheets-e2e stack ready: $UI (ids in $FIXTURE); stop it with: just sheets-e2e-stop"
