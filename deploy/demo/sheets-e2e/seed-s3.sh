#!/usr/bin/env bash
# E2E ONLY. Seed the Egret Sheets S3 pivots/charts fixture (R5 S3 Task E1) on a running demo stack
# (just demo-up), independent of the S1 fixture:
#   - engine sheets-e2e-s3 (Trino 483, one 2 GiB node, impersonation), assigned to workspace default;
#   - table demo_warehouse.sheets_e2e_s3.s3_orders, 1,800 rows (4 regions + NULL, 12 months of
#     2026, status paid/pending/refunded, DECIMAL amount); rebuilt when it does not hold exactly
#     the base rows (so a run after seed-more-s3.sh starts clean again);
#   - users s3_east / s3_west (ws_editor), one row-filter rule giving them different rows;
#   - a workbook (as the admin, readable by every ws_editor): data tab t1 on the table, pivot tab
#     t2 (region x order month, sum of amount, filter status = paid), bar chart tab t3 on the pivot;
#   - a dashboard holding t3 as a sheet_chart card.
# Writes the ids to $SHEETS_S3_FIXTURE (default /tmp/egret-sheets-s3-e2e.json) and ends with
# totals-s3.sh --check (direct SQL per user, then the same totals through viz/run as that user).
# Idempotent. Usage: deploy/demo/sheets-e2e/seed-s3.sh
. "$(dirname "$0")/lib-s3.sh"

CAT_ID=$(catalog_id); [ -n "$CAT_ID" ] || die "no catalog $CATALOG: run just demo-seed first"
WS_ID=$(ws_id); [ -n "$WS_ID" ] || die "no workspace $WS"
# --- 0. engine, assigned to the workspace (as seed.sh does for S1) ------------------------------
EID=$(engine_id)
if [ -z "$EID" ]; then
  log "provisioning engine $ENGINE"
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
get "/api/admin/workspaces/$WS_ID/engines" | grep "\"$EID\"" >/dev/null \
  || { call POST "/api/admin/workspaces/$WS_ID/engines" "{\"engineId\":\"$EID\"}" >/dev/null; log "engine assigned to $WS"; }
DB_ID=$(get "/api/ws/$WS/databases" | jget "next((x['id'] for x in d if x.get('engine_id')=='$EID'), None)")
[ -n "$DB_ID" ] || die "no workspace database for engine $ENGINE"
get /api/control-plane/permissions | grep '"sheet:read"' >/dev/null || die "this server has no sheet:* permissions"

# --- 1. users and memberships -----------------------------------------------------------------
MEMBERS=$(get "/api/ws/$WS/members")
for u in "${S3_USERS[@]}"; do
  UID_=$(user_id "$u")
  if [ -z "$UID_" ]; then
    UID_=$(call POST /api/control-plane/users "{\"email\":\"$u@egret.local\",\"name\":\"Sheets S3 e2e $u\",\"password\":\"$S3_PASSWORD\"}" | jget "d['id']")
    log "user $u created"
  fi
  if ! grep "\"principal_id\":\"$UID_\",\"role\":\"$ROLE\"" <<<"$MEMBERS" >/dev/null; then
    grep "\"principal_id\":\"$UID_\"" <<<"$MEMBERS" >/dev/null && call DELETE "/api/ws/$WS/members/user/$UID_" >/dev/null
    call POST "/api/ws/$WS/members" "{\"principal_type\":\"user\",\"principal_id\":\"$UID_\",\"role\":\"$ROLE\"}" >/dev/null
    log "member $u as $ROLE"
  fi
done
U_EAST=$(username_of s3_east); U_WEST=$(username_of s3_west)
log "usernames: $U_EAST $U_WEST"

# --- 2. table (as the admin, who owns the data) ------------------------------------------------
ADMIN=$(admin_username)
load_delegator_password
for _ in $(seq 1 30); do trino_as "$ADMIN" "SHOW SCHEMAS FROM $CATALOG" >/dev/null 2>&1 && break; sleep 3; done
have=$(trino_as "$ADMIN" "SELECT CAST(count(*) AS varchar) || '/' || CAST(coalesce(max(id), 0) AS varchar) FROM $S3_FQ" 2>/dev/null | tr -d '"' || true)
if [ "$have" != "$S3_BASE_ROWS/$S3_BASE_ROWS" ]; then
  log "building $S3_FQ ($S3_BASE_ROWS rows; had ${have:-none})"
  trino_as "$ADMIN" "CREATE SCHEMA IF NOT EXISTS $CATALOG.$S3_SCHEMA"
  trino_as "$ADMIN" "DROP TABLE IF EXISTS $S3_FQ"
  trino_as "$ADMIN" "CREATE TABLE $S3_FQ (
      id bigint NOT NULL COMMENT 'key: unique',
      region varchar, order_date date, status varchar, amount decimal(12,2), customer varchar)
    COMMENT 'E2E ONLY: Egret Sheets S3 pivots/charts fixture'"
  # region by id % 9: 0-1 east, 2-3 west, 4-5 north, 6-7 south, 8 NULL (200 rows: the "(blank)"
  # row); status by id % 5: 0-2 paid, 3 pending, 4 refunded; order_date spread over 2026 (12 months).
  trino_as "$ADMIN" "INSERT INTO $S3_FQ
    SELECT id,
           CASE id % 9 WHEN 0 THEN 'east' WHEN 1 THEN 'east' WHEN 2 THEN 'west' WHEN 3 THEN 'west'
                       WHEN 4 THEN 'north' WHEN 5 THEN 'north' WHEN 6 THEN 'south' WHEN 7 THEN 'south' END,
           date_add('day', CAST((id * 7) % 365 AS integer), DATE '2026-01-01'),
           CASE WHEN id % 5 < 3 THEN 'paid' WHEN id % 5 = 3 THEN 'pending' ELSE 'refunded' END,
           CAST((id * 37) % 50000 AS decimal(12,2)) / 100 + DECIMAL '5.25',
           'customer' || CAST(id % 97 AS varchar)
    FROM UNNEST(sequence(1, $S3_BASE_ROWS)) AS t(id)" >/dev/null
  [ "$(trino_as "$ADMIN" "SELECT count(*) FROM $S3_FQ")" = "\"$S3_BASE_ROWS\"" ] \
    || [ "$(trino_as "$ADMIN" "SELECT count(*) FROM $S3_FQ")" = "$S3_BASE_ROWS" ] || die "$S3_FQ does not hold $S3_BASE_ROWS rows"
else log "$S3_FQ holds the $S3_BASE_ROWS base rows"; fi

# --- 3. grants and the row-filter rule ---------------------------------------------------------
GRANTS=$(get /api/control-plane/perm/grants)
grant_once() { # $1 user, $2 schema, $3 table or ""
  local tbl=null; [ -n "$3" ] && tbl="\"$3\""
  if ! GRANTS="$GRANTS" python3 -I - "$CAT_ID" "$1" "$2" "$3" <<'PY'
import json, os, sys
cat, user, schema, table = sys.argv[1:]
d = json.loads(os.environ["GRANTS"]); rows = d if isinstance(d, list) else d.get("grants", d.get("items", []))
sys.exit(0 if any(g.get("effect") == "allow" and g["scope"].get("catalog_id") == cat
    and g["scope"].get("schema") == schema and (g["scope"].get("table") or "") == table
    and user in [p.get("ref") for p in g["principals"]["include"]] for g in rows) else 1)
PY
  then
    call POST /api/control-plane/perm/grants "{\"effect\":\"allow\",\"actions\":[\"read\"],
      \"scope\":{\"catalog_id\":\"$CAT_ID\",\"schema\":\"$2\",\"table\":$tbl,\"column\":null},
      \"principals\":{\"include\":[{\"kind\":\"user\",\"ref\":\"$1\"}],\"exclude\":[]}}" >/dev/null
    log "grant read $1 on $2${3:+.$3}"
  fi
}
for u in "$U_EAST" "$U_WEST"; do
  grant_once "$u" "$S3_SCHEMA" "$S3_TABLE"
  grant_once "$u" information_schema ""
done
# One row-filter rule per table (egret: 409 rule_overlap otherwise), keyed on the session user:
# s3_east sees east + north, s3_west sees west + south + the NULL-region rows; anyone else not
# exempt sees nothing. The admin (data owner) is exempt.
FILTER="CASE current_user WHEN '$U_EAST' THEN region IN ('east', 'north') WHEN '$U_WEST' THEN (region IN ('west', 'south') OR region IS NULL) ELSE false END"
rule=$(get /api/control-plane/perm/rules | python3 -I -c '
import json, sys
name, expr, admin = sys.argv[1:]
d = json.load(sys.stdin); rows = d if isinstance(d, list) else d.get("rules", d.get("items", []))
for r in rows:
    if r["name"] == name:
        same = r["kind"].get("filter_expr") == expr and [p["ref"] for p in r["exempt"]["include"]] == [admin]
        print(("same " if same else "stale ") + r["id"])' "$S3_RULE_FILTER" "$FILTER" "$ADMIN")
case "$rule" in
  same\ *) log "rule $S3_RULE_FILTER in place" ;;
  *)
    [ -z "$rule" ] || { call DELETE "/api/control-plane/perm/rules/${rule#stale }" >/dev/null; log "rule $S3_RULE_FILTER stale, replaced"; }
    body=$(python3 -I -c 'import json,sys; print(json.dumps({"name": sys.argv[1],
      "kind": {"type": "row_filter", "filter_expr": sys.argv[2]},
      "selector": {"type": "path", "catalog_id": sys.argv[3], "schema": sys.argv[4], "table": sys.argv[5], "column": None},
      "exempt": {"include": [{"kind": "user", "ref": sys.argv[6]}], "exclude": []}}))' \
      "$S3_RULE_FILTER" "$FILTER" "$CAT_ID" "$S3_SCHEMA" "$S3_TABLE" "$ADMIN")
    call POST /api/control-plane/perm/rules "$body" >/dev/null
    log "rule $S3_RULE_FILTER" ;;
esac

# --- 4. workbook: data tab, pivot tab, chart tab on the pivot -----------------------------------
# The pivot's params are what the Sheets pivot pane writes (pivotOps.ts `write`): Explore v2,
# rollup groups [rows, cols], month grouping on the date, spec.filters [] and the tab filter in
# viz.filters.
DOC=$(python3 -I - "$DB_ID" "$CATALOG" "$S3_SCHEMA" "$S3_TABLE" <<'PY'
import json, sys
db, cat, schema, table = sys.argv[1:]
def spec(metrics, dims, groups, units):
    return {"metrics": metrics, "dimensions": dims, "columns": [], "filters": [], "orderby": [],
            "row_limit": 10000, "rollup_groups": groups, "temporal_units": units}
paid = [{"column": "status", "op": "eq", "values": ["paid"]}]
pivot_settings = {"pivot.rows": ["region"], "pivot.cols": ["order_date"], "pivot.metrics": ["sum:amount"],
                  "pivot.showRowTotals": True, "pivot.showColTotals": True, "pivot.condense": True}
tabs = [
    {"key": "t1", "name": "Orders", "kind": "data",
     "source": {"type": "table", "database_id": db, "catalog": cat, "schema": schema, "table": table}},
    {"key": "t2", "name": "Revenue by region", "kind": "pivot",
     "viz": {"source": {"tab": "t1"}, "viz_type": "pivot_table",
             "params": {"version": 2, "spec": spec(["sum:amount"], ["region", "order_date"],
                                                   [["region"], ["order_date"]], {"order_date": "month"}),
                        "settings": pivot_settings},
             "filters": paid}},
    {"key": "t3", "name": "Revenue chart", "kind": "chart",
     "viz": {"source": {"pivot": "t2"}, "viz_type": "bar",
             "params": {"version": 2, "spec": spec(["sum:amount"], ["region"], [], {}), "settings": {}},
             "filters": []}},
]
print(json.dumps({"schema": 1, "active_tab": "t2", "tabs": tabs}))
PY
)
WB=$(get "$SHEETS_API?q=$(python3 -I -c 'import sys,urllib.parse; print(urllib.parse.quote(sys.argv[1]))' "$S3_WORKBOOK")" \
  | jget "next((w['id'] for w in d if w['name']==\"$S3_WORKBOOK\"), None)")
if [ -n "$WB" ]; then
  # Reset the doc to the seeded one (a Playwright run may have edited it). PUT needs the current
  # ETag in If-Match (428 without, 412 when stale). Behind the nginx edge the ETag can come back
  # weak (W/"n"), which the backend refuses in If-Match, so the W/ prefix is stripped: the version
  # token is the same. No DELETE fallback: the dashboard card keeps the workbook in use (409).
  ETAG=$(api -o /dev/null -D - "$BASE$SHEETS_API/$WB" | tr -d '\r' | awk 'tolower($1)=="etag:"{print $2}')
  ETAG=${ETAG#W/}
  [ -n "$ETAG" ] || die "GET workbook $WB returned no ETag"
  api -X PUT -H "If-Match: $ETAG" "$BASE$SHEETS_API/$WB" -d "{\"name\":\"$S3_WORKBOOK\",\"doc\":$DOC}" >/dev/null \
    || die "could not reset workbook $WB (If-Match $ETAG)"
fi
if [ -z "$WB" ]; then
  WB=$(call POST "$SHEETS_API" "{\"name\":\"$S3_WORKBOOK\",\"doc\":$DOC}" | jget "d['id']")
  log "workbook $WB created"
else log "workbook $WB reset to the seeded doc"; fi

# --- 5. dashboard with the chart tab as a sheet_chart card -------------------------------------
DASH=$(get "/api/ws/$WS/dashboards" | jget "next((x['id'] for x in d if x['name']==\"$S3_DASHBOARD\"), None)")
[ -n "$DASH" ] || { DASH=$(call POST "/api/ws/$WS/dashboards" "{\"name\":\"$S3_DASHBOARD\",\"description\":\"E2E ONLY: Sheets S3 fixture\"}" | jget "d['id']"); log "dashboard $DASH created"; }
CARD=$(get "/api/ws/$WS/dashboards/$DASH" | jget "next((c['id'] for c in d['cards'] if c.get('card_type')=='sheet_chart' and (c.get('options') or {}).get('workbook_id')=='$WB' and (c.get('options') or {}).get('tab_key')=='t3'), None)")
[ -n "$CARD" ] || { CARD=$(call POST "/api/ws/$WS/dashboards/$DASH/cards/sheet-chart" "{\"workbook_id\":\"$WB\",\"tab_key\":\"t3\"}" | jget "d['id']"); log "card $CARD added"; }

python3 -I - "$S3_FIXTURE" <<PY
import json, sys
out = {"base_url": "$BASE", "workspace": "$WS", "database_id": "$DB_ID", "table": "$S3_FQ",
       "workbook_id": "$WB", "workbook_name": "$S3_WORKBOOK",
       "tabs": {"data": "t1", "pivot": "t2", "chart": "t3"},
       "dashboard_id": "$DASH", "dashboard_name": "$S3_DASHBOARD", "card_id": "$CARD",
       "password_env": "SHEETS_S3_PASSWORD",
       "users": [{"email": "s3_east@egret.local", "username": "$U_EAST", "regions": ["east", "north"]},
                 {"email": "s3_west@egret.local", "username": "$U_WEST", "regions": ["west", "south", "(blank)"]}]}
with open(sys.argv[1], "w") as f:
    json.dump(out, f, indent=2)
PY
log "fixture ids written to $S3_FIXTURE"

# --- 6. wait for Ranger, then prove the totals by SQL and through the API as each user ---------
log "waiting for the Ranger plugin to pick up the rule (polls every 30 s)"
"$S3_DIR/totals-s3.sh" --wait >/dev/null
# SHEETS_S3_ALLOW_CHECK_FAIL=1 keeps going when the API check fails (its FAIL lines still print),
# for a known server bug being fixed elsewhere; the default is to fail the seed.
if ! "$S3_DIR/totals-s3.sh" --check >/dev/null; then
  [ "${SHEETS_S3_ALLOW_CHECK_FAIL:-0}" = 1 ] || die "the API totals check failed (FAIL lines above)"
  log "WARNING: the API totals check failed (FAIL lines above); continuing (SHEETS_S3_ALLOW_CHECK_FAIL=1)"
fi
echo "sheets-e2e S3 seed done: table $S3_FQ, workbook $WB, dashboard $DASH (ids in $S3_FIXTURE)"
