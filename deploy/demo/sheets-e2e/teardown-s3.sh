#!/usr/bin/env bash
# E2E ONLY. Remove everything seed-s3.sh (and a Playwright run as the S3 users) made: dashboards
# named "Sheets S3 e2e…" or made by an S3 user, workbooks likewise, the row-filter rule, the S3
# users' grants, the table and its schema, the users and their memberships, and the fixture ids
# file, and engine sheets-e2e-s3. Leaves the S1 fixture (engine sheets-e2e, its table, users) alone.
# Idempotent.
# Usage: deploy/demo/sheets-e2e/teardown-s3.sh
. "$(dirname "$0")/lib-s3.sh"

CAT_ID=$(catalog_id)
S3_IDS=$(for u in "${S3_USERS[@]}"; do user_id "$u"; done | paste -sd, -)

# --- 1. dashboards, then workbooks (fixture names, or created by an S3 user) --------------------
get "/api/ws/$WS/dashboards" | python3 -I -c '
import json, sys
ids = set(filter(None, sys.argv[1].split(",")))
for x in json.load(sys.stdin):
    if x["name"].startswith("Sheets S3 e2e") or (x.get("created_by") or "") in ids: print(x["id"])' "$S3_IDS" \
| while read -r id; do call DELETE "/api/ws/$WS/dashboards/$id" >/dev/null; log "dashboard $id deleted"; done
for trash in false true; do
  get "$SHEETS_API?trash=$trash" | python3 -I -c '
import json, sys
ids = set(filter(None, sys.argv[1].split(",")))
for w in json.load(sys.stdin)["items"]:
    if w["name"].startswith("Sheets S3 e2e") or w["created_by"] in ids: print(w["id"])' "$S3_IDS" \
  | while read -r id; do
      # DELETE is only for trashed workbooks (409 not_trashed otherwise): trash, then delete.
      [ "$trash" = true ] || call POST "$SHEETS_API/$id/trash" >/dev/null
      call DELETE "$SHEETS_API/$id" >/dev/null; log "workbook $id deleted"
    done
done

# --- 2. rule and grants ------------------------------------------------------------------------
id=$(get /api/control-plane/perm/rules | jget "next((x['id'] for x in d if x['name']=='$S3_RULE_FILTER'), None)")
[ -z "$id" ] || { call DELETE "/api/control-plane/perm/rules/$id" >/dev/null; log "rule $S3_RULE_FILTER removed"; }
if [ -n "$CAT_ID" ]; then
  get /api/control-plane/perm/grants | python3 -I -c '
import json, re, sys
cat, ours = sys.argv[1], re.compile(sys.argv[2])
d = json.load(sys.stdin); rows = d if isinstance(d, list) else d.get("grants", d.get("items", []))
for g in rows:
    refs = [p.get("ref") or "" for p in g["principals"]["include"]]
    if g["scope"].get("catalog_id") == cat and refs and all(ours.match(r) for r in refs):
        print(g["id"])' "$CAT_ID" "$S3_USER_RE" | while read -r gid; do
    call DELETE "/api/control-plane/perm/grants/$gid" >/dev/null; log "grant $gid removed"
  done
fi

# --- 3. table and schema (needs the engine) ---------------------------------------------------
if [ -n "$(engine_id)" ] && container_up; then
  ADMIN=$(admin_username)
  load_delegator_password
  trino_as "$ADMIN" "DROP TABLE IF EXISTS $S3_FQ" >/dev/null; log "dropped $S3_FQ"
  if out=$(trino_as "$ADMIN" "DROP SCHEMA IF EXISTS $CATALOG.$S3_SCHEMA" 2>&1); then log "dropped schema $CATALOG.$S3_SCHEMA"
  elif grep 'is not empty' <<<"$out" >/dev/null; then
    log "NOTE: schema $CATALOG.$S3_SCHEMA kept: the recycle bin still holds dropped $S3_TABLE (purged after 7 days)"
  else die "DROP SCHEMA $CATALOG.$S3_SCHEMA failed: $out"; fi
elif [ -n "$(engine_id)" ]; then die "engine $ENGINE exists but $CONTAINER is not running: rerun seed-s3.sh, then teardown"
else log "no engine $ENGINE: table already gone with an earlier teardown"; fi

# --- 4. users and memberships ------------------------------------------------------------------
for u in "${S3_USERS[@]}"; do
  UID_=$(user_id "$u"); [ -n "$UID_" ] || continue
  call DELETE "/api/ws/$WS/members/user/$UID_" >/dev/null 2>&1 || true
  call DELETE "/api/control-plane/users/$UID_" >/dev/null
  log "user $u removed"
done
# --- 5. engine: workspace assignment, then the engine and its containers --------------------------
EID=$(engine_id); WS_ID=$(ws_id)
if [ -n "$EID" ]; then
  if [ -n "$WS_ID" ] && get "/api/admin/workspaces/$WS_ID/engines" | grep "\"$EID\"" >/dev/null; then
    call DELETE "/api/admin/workspaces/$WS_ID/engines/$EID" >/dev/null; log "engine unassigned from $WS"
  fi
  call DELETE "/api/control-plane/engines/$EID" >/dev/null; log "engine $ENGINE deleted"
fi
for _ in $(seq 1 40); do container_up || break; sleep 3; done
! container_up || die "$CONTAINER is still running"
rm -f "$S3_FIXTURE"
echo "sheets-e2e S3 teardown done"
