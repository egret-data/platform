#!/usr/bin/env bash
# E2E ONLY. Seed the Egret Sheets rights fixture (R5 S1 Task E1) on a running demo stack:
#   - engine `sheets-e2e` (Trino 483, one node, impersonation delegation, Ranger profile) on
#     catalog demo_warehouse, assigned to workspace `default` (SQL Lab database `sheets-e2e`);
#   - table demo_warehouse.sheets_e2e.orders, 1,000,000 rows, key column `id` (NOT NULL, unique);
#   - users sheet_east / sheet_west (each its own rows through one row-filter rule; sheet_east also a mask on customer_email)
#     and sheet_none (no grant on the table), all workspace members as ws_editor.
# Idempotent: every object is looked up first and created only when missing; the table is rebuilt
# only when its row count is wrong. Ends by checking the visible counts as each user (counts.sh).
# Needs the demo stack with deploy/demo/seed.sh done (just demo-up). Usage: just demo-sheets-e2e-seed
. "$(dirname "$0")/lib.sh"

CAT_ID=$(catalog_id); [ -n "$CAT_ID" ] || die "no catalog $CATALOG: run just demo-seed first"
WS_ID=$(ws_id); [ -n "$WS_ID" ] || die "no workspace $WS"

# --- 1. engine ------------------------------------------------------------------------------
EID=$(engine_id)
if [ -z "$EID" ]; then
  log "provisioning engine $ENGINE"
  # Narrow on purpose: one 2 GiB node (~300 MB query memory per node). Impersonation, not JWT, so
  # this script can load data through the delegator like egret's own query path.
  EID=$(call POST /api/control-plane/engines "{
    \"name\":\"$ENGINE\",\"imageVersion\":\"$IMAGE_VERSION\",
    \"coordinatorReplicas\":1,\"workerReplicas\":0,\"cpuMin\":\"500m\",\"cpuMax\":\"2\",\"memory\":\"2Gi\",
    \"trinoConfig\":{\"coordinator\":{},\"worker\":{\"replicas\":0},\"delegationMode\":\"impersonate\",\"auth\":{\"password\":{}}},
    \"catalogs\":[{\"catalogId\":\"$CAT_ID\",\"primary\":true}]}" | jget "d['id']")
else log "engine $ENGINE exists ($EID)"; fi
for _ in $(seq 1 100); do
  container_up && docker exec "$CONTAINER" curl -fsS http://127.0.0.1:8080/v1/info 2>/dev/null \
    | grep '"starting":false' >/dev/null && break
  sleep 3
done
docker exec "$CONTAINER" curl -fsS http://127.0.0.1:8080/v1/info 2>/dev/null | grep '"starting":false' >/dev/null \
  || die "$CONTAINER did not become ready"

# --- 2. assign to the workspace (egret materialises the delegated database) ----------------
if get "/api/admin/workspaces/$WS_ID/engines" | grep "\"$EID\"" >/dev/null; then
  log "engine assigned to $WS"
else
  call POST "/api/admin/workspaces/$WS_ID/engines" "{\"engineId\":\"$EID\"}" >/dev/null
  log "engine assigned to $WS"
fi
DB_ID=$(get "/api/ws/$WS/databases" | jget "next((x['id'] for x in d if x.get('engine_id')=='$EID'), None)")
[ -n "$DB_ID" ] || die "no workspace database for engine $ENGINE"

# --- 3. users and memberships --------------------------------------------------
# Built-in ws_editor: catalog:read and query:run today, and sheet:read/write/export once the sheets
# migration (0303) is applied. A custom workspace role cannot carry catalog:read (a legacy key the
# role API refuses), so the fixture uses ws_editor rather than a role of its own.
get /api/control-plane/permissions | grep '"sheet:read"' >/dev/null \
  || log "NOTE: this server has no sheet:* permissions yet (sheets migration not applied); ws_editor gets them with it"
MEMBERS=$(get "/api/ws/$WS/members")
for u in "${USERS[@]}"; do
  UID_=$(user_id "$u")
  if [ -z "$UID_" ]; then
    UID_=$(call POST /api/control-plane/users "{\"email\":\"$u@egret.local\",\"name\":\"Sheets e2e $u\",\"password\":\"$PASSWORD\"}" | jget "d['id']")
    log "user $u created"
  fi
  if ! grep "\"principal_id\":\"$UID_\",\"role\":\"$ROLE\"" <<<"$MEMBERS" >/dev/null; then
    grep "\"principal_id\":\"$UID_\"" <<<"$MEMBERS" >/dev/null && call DELETE "/api/ws/$WS/members/user/$UID_" >/dev/null
    call POST "/api/ws/$WS/members" "{\"principal_type\":\"user\",\"principal_id\":\"$UID_\",\"role\":\"$ROLE\"}" >/dev/null
    log "member $u as $ROLE"
  fi
done

# egret never reuses a username (spec 2026-10-23, D1): after a teardown the next seed's sheet_east
# is minted `sheet_east-2`, and so on. Users are keyed by email; policies name the minted username.
U_EAST=$(username_of sheet_east); U_WEST=$(username_of sheet_west); U_NONE=$(username_of sheet_none)
log "usernames: $U_EAST $U_WEST $U_NONE"

# --- 4. table (as the platform admin, who owns the data) -------------------------------------
ADMIN=$(admin_username)
load_delegator_password
for _ in $(seq 1 30); do trino_as "$ADMIN" "SHOW SCHEMAS FROM $CATALOG" >/dev/null 2>&1 && break; sleep 3; done
have=$(trino_as "$ADMIN" "SELECT count(*) FROM $FQ" 2>/dev/null || true)
if [ "$have" != "$ROWS" ]; then
  log "building $FQ ($ROWS rows)"
  trino_as "$ADMIN" "CREATE SCHEMA IF NOT EXISTS $CATALOG.$SCHEMA"
  trino_as "$ADMIN" "DROP TABLE IF EXISTS $FQ"
  trino_as "$ADMIN" "CREATE TABLE $FQ (
      id bigint NOT NULL COMMENT 'key: unique, 1..$ROWS',
      region varchar, amount decimal(12,2), customer_email varchar, order_date date)
    COMMENT 'E2E ONLY: Egret Sheets rights fixture; key column id'"
  # 1000 x 1000 from two sequences (sequence() stops at 10,000 entries); region by id % 10:
  # 0-2 east (300,000), 3-4 west (200,000), 5-7 north, 8-9 south. Different sizes on purpose,
  # so a swapped filter shows as a wrong count.
  trino_as "$ADMIN" "INSERT INTO $FQ
    SELECT id,
           CASE WHEN id % 10 < 3 THEN 'east' WHEN id % 10 < 5 THEN 'west'
                WHEN id % 10 < 8 THEN 'north' ELSE 'south' END,
           CAST((id * 37) % 100000 AS decimal(12,2)) / 100,
           'customer' || CAST(id AS varchar) || '@example.com',
           date_add('day', CAST(id % 730 AS integer), DATE '2024-01-01')
    FROM (SELECT a * 1000 + b + 1 AS id
          FROM UNNEST(sequence(0, 999)) AS x(a) CROSS JOIN UNNEST(sequence(0, 999)) AS y(b))" >/dev/null
  [ "$(trino_as "$ADMIN" "SELECT count(*) FROM $FQ")" = "$ROWS" ] || die "$FQ does not hold $ROWS rows"
else log "$FQ holds $ROWS rows"; fi

# --- 5. policies: grants, one row-filter rule, one mask -------------------------------------------
GRANTS=$(get /api/control-plane/perm/grants)
grant_once() { # $1 user, $2 schema, $3 table or "", $4 effect (default allow)
  local tbl=null eff=${4:-allow}; [ -n "$3" ] && tbl="\"$3\""
  if ! GRANTS="$GRANTS" python3 -I - "$CAT_ID" "$1" "$2" "$3" "$eff" <<'PY'
import json, os, sys
cat, user, schema, table, eff = sys.argv[1:]
d = json.loads(os.environ["GRANTS"]); rows = d if isinstance(d, list) else d.get("grants", d.get("items", []))
sys.exit(0 if any(g.get("effect") == eff and g["scope"].get("catalog_id") == cat
    and g["scope"].get("schema") == schema and (g["scope"].get("table") or "") == table
    and user in [p.get("ref") for p in g["principals"]["include"]] for g in rows) else 1)
PY
  then
    call POST /api/control-plane/perm/grants "{\"effect\":\"$eff\",\"actions\":[\"read\"],
      \"scope\":{\"catalog_id\":\"$CAT_ID\",\"schema\":\"$2\",\"table\":$tbl,\"column\":null},
      \"principals\":{\"include\":[{\"kind\":\"user\",\"ref\":\"$1\"}],\"exclude\":[]}}" >/dev/null
    log "grant $eff read $1 on $2${3:+.$3}"
  fi
}
for u in "$U_EAST" "$U_WEST"; do
  grant_once "$u" "$SCHEMA" "$TABLE"
  grant_once "$u" information_schema ""   # column listing reads information_schema
done
# The demo's warehouse already gives every workspace member select on all of demo_warehouse (the
# workspace's catalog grant), so "no access" has to be an explicit deny on the table.
grant_once "$U_NONE" "$SCHEMA" "$TABLE" deny
RULES=$(get /api/control-plane/perm/rules)
ADMIN_EX="{\"kind\":\"user\",\"ref\":\"$ADMIN\"}"
rule_once() { # $1 name, $2 kind json, $3 column or "", $4 extra exempt json, $5 extra exempt username
  local col=null id; [ -n "$3" ] && col="\"$3\""
  # A rule that names other usernames (users recreated since) is replaced.
  id=$(RULES="$RULES" python3 -I -c '
import json, os, sys
name, kind, exempt = sys.argv[1], json.loads(sys.argv[2]), sorted(sys.argv[3:])
d = json.loads(os.environ["RULES"]); rows = d if isinstance(d, list) else d.get("rules", d.get("items", []))
for r in rows:
    if r["name"] == name:
        same = r["kind"].get("filter_expr") == kind.get("filter_expr") and \
            sorted(p["ref"] for p in r["exempt"]["include"]) == exempt
        print(("same " if same else "stale ") + r["id"])' "$1" "$2" "$ADMIN" ${5:-})
  case "$id" in same\ *) return 0 ;; stale\ *) call DELETE "/api/control-plane/perm/rules/${id#stale }" >/dev/null; log "rule $1 stale, replaced" ;; esac
  call POST /api/control-plane/perm/rules "{\"name\":\"$1\",\"kind\":$2,
    \"selector\":{\"type\":\"path\",\"catalog_id\":\"$CAT_ID\",\"schema\":\"$SCHEMA\",\"table\":\"$TABLE\",\"column\":$col},
    \"exempt\":{\"include\":[$ADMIN_EX$4],\"exclude\":[]}}" >/dev/null
  log "rule $1"
}
# One row-filter rule per table: egret refuses a second one on the same table (409 rule_overlap,
# Ranger cannot order two row filters on one resource). So the two users get different filters
# from one rule keyed on the session user (minted usernames): sheet_east sees east, sheet_west sees west, any other
# non-exempt user sees nothing. The admin (data owner) is exempt and sees every row.
rule_once "$RULE_FILTER" "{\"type\":\"row_filter\",\"filter_expr\":\"region = CASE current_user WHEN '$U_EAST' THEN 'east' WHEN '$U_WEST' THEN 'west' ELSE '-' END\"}" "" ""
# A mask/row-filter exempt set cannot subtract (`exclude` is refused: Ranger has no exception block
# there), so the mask names who is exempt: the admin and sheet_west; it applies to sheet_east.
rule_once "$RULE_MASK" '{"type":"mask","mask_type":"MASK_SHOW_LAST_4"}' customer_email ",{\"kind\":\"user\",\"ref\":\"$U_WEST\"}" "$U_WEST"

# --- 6. wait for the engine to load the policies, then check every user's view -------------------
log "waiting for the Ranger plugin to pick up the policies (polls every 30 s)"
"$(dirname "$0")/counts.sh" --wait
echo "sheets-e2e seed done: engine $ENGINE, database $DB_ID, table $FQ (workspace $WS)"
