#!/usr/bin/env bash
# PERF ONLY. Seed the Egret Sheets S3 10M-row performance fixture (R5 S3 Task L1) on a running
# demo stack (just demo-up):
#   - engine sheets-perf-s3 (Trino 483, one node, $PERF_MEMORY / $PERF_CPU CPU, as the e2e engines),
#     assigned to workspace default;
#   - table demo_warehouse.sheets_perf_s3.s3_perf_10m, $PERF_ROWS rows generated inside the engine
#     (one INSERT ... SELECT over two cross-joined sequences, no per-row HTTP); rebuilt when it does
#     not hold exactly $PERF_ROWS rows;
#   - a workbook (as the admin): data tab t1 on the table, pivot tab t2 (rows region x category,
#     column order_date by month, sum of amount and count), bar chart tab t3 on the pivot and the
#     same chart on the data tab as t4.
# Writes the ids to $SHEETS_PERF_FIXTURE (default /tmp/egret-sheets-s3-perf.json). Idempotent.
# Usage: deploy/demo/sheets-e2e/seed-10m-s3.sh            seed (or reuse)
#        deploy/demo/sheets-e2e/seed-10m-s3.sh --teardown  drop workbook, table, schema, engine
. "$(dirname "$0")/lib-perf-s3.sh"

workbook_ids() { # every workbook of this fixture, live and trashed: "<trashed> <id>", one line per id
  for trash in false true; do
    get "$SHEETS_API?trash=$trash" | python3 -I -c '
import json, sys
for w in json.load(sys.stdin)["items"]:
    if w["name"] == sys.argv[1]: print(sys.argv[2], w["id"])' "$PERF_WORKBOOK" "$trash"
  done | awk '!seen[$2]++'
}

if [ "${1:-}" = --teardown ]; then
  # Both lists are read before anything is trashed: piped straight into the loop, the trash list
  # could be read after the loop trashed a live workbook and name it a second time (a 404).
  WORKBOOKS=$(workbook_ids)
  while read -r trashed id; do
    [ -n "$id" ] || continue
    [ "$trashed" = true ] || call POST "$SHEETS_API/$id/trash" >/dev/null
    call DELETE "$SHEETS_API/$id" >/dev/null; log "workbook $id deleted"
  done <<<"$WORKBOOKS"
  EID=$(engine_id); WS_ID=$(ws_id)
  if [ -n "$EID" ] && container_up; then
    ADMIN=$(admin_username); load_delegator_password
    trino_as "$ADMIN" "DROP TABLE IF EXISTS $PERF_FQ" >/dev/null; log "dropped $PERF_FQ"
    if out=$(trino_as "$ADMIN" "DROP SCHEMA IF EXISTS $CATALOG.$PERF_SCHEMA" 2>&1); then log "dropped schema $CATALOG.$PERF_SCHEMA"
    elif grep 'is not empty' <<<"$out" >/dev/null; then
      log "NOTE: schema $CATALOG.$PERF_SCHEMA kept: the recycle bin still holds the dropped table (purged after 7 days)"
    else die "DROP SCHEMA $CATALOG.$PERF_SCHEMA failed: $out"; fi
  elif [ -n "$EID" ]; then die "engine $ENGINE exists but $CONTAINER is not running: rerun the seed, then --teardown"
  fi
  if [ -n "$EID" ]; then
    if [ -n "$WS_ID" ] && get "/api/admin/workspaces/$WS_ID/engines" | grep "\"$EID\"" >/dev/null; then
      call DELETE "/api/admin/workspaces/$WS_ID/engines/$EID" >/dev/null; log "engine unassigned from $WS"
    fi
    call DELETE "/api/control-plane/engines/$EID" >/dev/null; log "engine $ENGINE deleted"
  fi
  for _ in $(seq 1 40); do container_up || break; sleep 3; done
  ! container_up || die "$CONTAINER is still running"
  rm -f "$PERF_FIXTURE"
  echo "sheets S3 perf teardown done"
  exit 0
fi

[ $((PERF_ROWS % 10000)) -eq 0 ] || die "PERF_ROWS must be a multiple of 10000"
CAT_ID=$(catalog_id); [ -n "$CAT_ID" ] || die "no catalog $CATALOG: run just demo-seed first"
WS_ID=$(ws_id); [ -n "$WS_ID" ] || die "no workspace $WS"

# --- 0. engine, assigned to the workspace ----------------------------------------------------
EID=$(engine_id)
if [ -z "$EID" ]; then
  log "provisioning engine $ENGINE ($PERF_MEMORY, $PERF_CPU CPU)"
  EID=$(call POST /api/control-plane/engines "{
    \"name\":\"$ENGINE\",\"imageVersion\":\"$IMAGE_VERSION\",
    \"coordinatorReplicas\":1,\"workerReplicas\":0,\"cpuMin\":\"500m\",\"cpuMax\":\"$PERF_CPU\",\"memory\":\"$PERF_MEMORY\",
    \"trinoConfig\":{\"coordinator\":{},\"worker\":{\"replicas\":0},\"delegationMode\":\"impersonate\",\"auth\":{\"password\":{}}},
    \"catalogs\":[{\"catalogId\":\"$CAT_ID\",\"primary\":true}]}" | jget "d['id']")
else log "engine $ENGINE exists ($EID)"; fi
wait_engine_ready
get "/api/admin/workspaces/$WS_ID/engines" | grep "\"$EID\"" >/dev/null \
  || { call POST "/api/admin/workspaces/$WS_ID/engines" "{\"engineId\":\"$EID\"}" >/dev/null; log "engine assigned to $WS"; }
DB_ID=$(get "/api/ws/$WS/databases" | jget "next((x['id'] for x in d if x.get('engine_id')=='$EID'), None)")
[ -n "$DB_ID" ] || die "no workspace database for engine $ENGINE"

# --- 1. table, generated in the engine --------------------------------------------------------
ADMIN=$(admin_username)
load_delegator_password
for _ in $(seq 1 30); do trino_as "$ADMIN" "SHOW SCHEMAS FROM $CATALOG" >/dev/null 2>&1 && break; sleep 3; done
have=$(trino_as "$ADMIN" "SELECT CAST(count(*) AS varchar) || '/' || CAST(coalesce(max(id), 0) AS varchar) FROM $PERF_FQ" 2>/dev/null | tr -d '"' || true)
if [ "$have" != "$PERF_ROWS/$PERF_ROWS" ]; then
  log "building $PERF_FQ ($PERF_ROWS rows; had ${have:-none})"
  trino_as "$ADMIN" "CREATE SCHEMA IF NOT EXISTS $CATALOG.$PERF_SCHEMA"
  trino_as "$ADMIN" "DROP TABLE IF EXISTS $PERF_FQ"
  trino_as "$ADMIN" "CREATE TABLE $PERF_FQ (
      id bigint NOT NULL COMMENT 'key: unique',
      region varchar, category varchar, order_date date, status varchar,
      amount decimal(12,2), qty integer, customer varchar)
    COMMENT 'PERF ONLY: Egret Sheets S3 10M-row measurement table (L1)'"
  # region by id % 9 (east/west/north/south, 1 in 9 NULL); 12 categories; order_date over the 365
  # days of 2026; status paid/pending/refunded; 100,000 distinct customers.
  OUTER=$((PERF_ROWS / 10000))
  trino_as "$ADMIN" "INSERT INTO $PERF_FQ
    SELECT id,
           CASE id % 9 WHEN 0 THEN 'east' WHEN 1 THEN 'east' WHEN 2 THEN 'west' WHEN 3 THEN 'west'
                       WHEN 4 THEN 'north' WHEN 5 THEN 'north' WHEN 6 THEN 'south' WHEN 7 THEN 'south' END,
           'cat' || lpad(CAST(id % 12 AS varchar), 2, '0'),
           date_add('day', CAST((id * 7) % 365 AS integer), DATE '2026-01-01'),
           CASE WHEN id % 5 < 3 THEN 'paid' WHEN id % 5 = 3 THEN 'pending' ELSE 'refunded' END,
           CAST((id * 37) % 50000 AS decimal(12,2)) / 100 + DECIMAL '5.25',
           CAST(1 + id % 7 AS integer),
           'customer' || CAST((id * 13) % 100000 AS varchar)
    FROM (SELECT o * 10000 + i AS id
            FROM UNNEST(sequence(0, $((OUTER - 1)))) AS a(o)
            CROSS JOIN UNNEST(sequence(1, 10000)) AS b(i))" >/dev/null
  have=$(trino_as "$ADMIN" "SELECT CAST(count(*) AS varchar) || '/' || CAST(max(id) AS varchar) FROM $PERF_FQ" | tr -d '"')
  [ "$have" = "$PERF_ROWS/$PERF_ROWS" ] || die "$PERF_FQ holds $have, want $PERF_ROWS/$PERF_ROWS"
else log "$PERF_FQ holds $PERF_ROWS rows"; fi

# --- 2. workbook: data tab, pivot tab (the spec §11 case), chart tab on the pivot ---------------
DOC=$(python3 -I - "$DB_ID" "$CATALOG" "$PERF_SCHEMA" "$PERF_TABLE" <<'PY'
import json, sys
db, cat, schema, table = sys.argv[1:]
spec = {"metrics": ["sum:amount", "count:*"], "dimensions": ["region", "category", "order_date"],
        "columns": [], "filters": [], "orderby": [], "row_limit": 10000,
        "rollup_groups": [["region", "category"], ["order_date"]], "temporal_units": {"order_date": "month"}}
settings = {"pivot.rows": ["region", "category"], "pivot.cols": ["order_date"],
            "pivot.metrics": ["sum:amount", "count:*"], "pivot.showRowTotals": True,
            "pivot.showColTotals": True, "pivot.condense": True}
chart = {"metrics": ["sum:amount"], "dimensions": ["region"], "columns": [], "filters": [], "orderby": [],
         "row_limit": 10000, "rollup_groups": [], "temporal_units": {}}
tabs = [
    {"key": "t1", "name": "Orders", "kind": "data",
     "source": {"type": "table", "database_id": db, "catalog": cat, "schema": schema, "table": table}},
    {"key": "t2", "name": "Pivot", "kind": "pivot",
     "viz": {"source": {"tab": "t1"}, "viz_type": "pivot_table",
             "params": {"version": 2, "spec": spec, "settings": settings}, "filters": []}},
    {"key": "t3", "name": "Chart", "kind": "chart",
     "viz": {"source": {"pivot": "t2"}, "viz_type": "bar",
             "params": {"version": 2, "spec": chart, "settings": {}}, "filters": []}},
    # The same chart on the data tab: measured instead of t3 while a chart on a pivot fails.
    {"key": "t4", "name": "Chart (data)", "kind": "chart",
     "viz": {"source": {"tab": "t1"}, "viz_type": "bar",
             "params": {"version": 2, "spec": chart, "settings": {}}, "filters": []}},
]
print(json.dumps({"schema": 1, "active_tab": "t2", "tabs": tabs}))
PY
)
WB=$(workbook_ids | awk '$1=="false"{print $2; exit}')
if [ -n "$WB" ]; then
  ETAG=$(api -o /dev/null -D - "$BASE$SHEETS_API/$WB" | tr -d '\r' | awk 'tolower($1)=="etag:"{print $2}')
  ETAG=${ETAG#W/}; [ -n "$ETAG" ] || die "GET workbook $WB returned no ETag"
  api -X PUT -H "If-Match: $ETAG" "$BASE$SHEETS_API/$WB" -d "{\"name\":\"$PERF_WORKBOOK\",\"doc\":$DOC}" >/dev/null \
    || die "could not reset workbook $WB"
  log "workbook $WB reset to the seeded doc"
else
  WB=$(call POST "$SHEETS_API" "{\"name\":\"$PERF_WORKBOOK\",\"doc\":$DOC}" | jget "d['id']")
  log "workbook $WB created"
fi
python3 -I - "$PERF_FIXTURE" <<PY
import json, sys
json.dump({"base_url": "$BASE", "workspace": "$WS", "database_id": "$DB_ID", "table": "$PERF_FQ",
           "rows": $PERF_ROWS, "engine": "$ENGINE", "container": "$CONTAINER", "admin": "$ADMIN",
           "workbook_id": "$WB", "tabs": {"data": "t1", "pivot": "t2", "chart": "t3", "chart_data": "t4"}},
          open(sys.argv[1], "w"), indent=2)
PY
echo "sheets S3 perf seed done: table $PERF_FQ ($PERF_ROWS rows), workbook $WB (ids in $PERF_FIXTURE)"
