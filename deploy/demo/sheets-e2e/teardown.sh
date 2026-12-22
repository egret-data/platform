#!/usr/bin/env bash
# E2E ONLY. Remove everything deploy/demo/sheets-e2e/seed.sh made: rules, grants, the table and its
# schema, the users and their memberships, the workspace assignment and engine
# sheets-e2e (its containers too). Idempotent: whatever is already gone is skipped.
# Touches only objects with the fixture's names. Usage: just demo-sheets-e2e-teardown
. "$(dirname "$0")/lib.sh"

CAT_ID=$(catalog_id)
WS_ID=$(ws_id)
EID=$(engine_id)

# --- 1. rules and grants --------------------------------------------------------------------
for r in "$RULE_FILTER" "$RULE_MASK"; do
  id=$(get /api/control-plane/perm/rules | jget "next((x['id'] for x in d if x['name']=='$r'), None)")
  [ -z "$id" ] || { call DELETE "/api/control-plane/perm/rules/$id" >/dev/null; log "rule $r removed"; }
done
if [ -n "$CAT_ID" ]; then
  # Grants on the catalog naming only fixture users, whatever username they were minted
  # (sheet_east, sheet_east-2, ...).
  get /api/control-plane/perm/grants | python3 -I -c '
import json, re, sys
cat = sys.argv[1]
ours = re.compile(r"^sheet_(east|west|none)(-[0-9]+)?$")
d = json.load(sys.stdin); rows = d if isinstance(d, list) else d.get("grants", d.get("items", []))
for g in rows:
    refs = [p.get("ref") or "" for p in g["principals"]["include"]]
    if g["scope"].get("catalog_id") == cat and refs and all(ours.match(r) for r in refs):
        print(g["id"])' "$CAT_ID" | while read -r gid; do
    call DELETE "/api/control-plane/perm/grants/$gid" >/dev/null; log "grant $gid removed"
  done
fi

# --- 2. table and schema (needs the engine) ----------------------------------------------------
if [ -n "$EID" ] && container_up; then
  ADMIN=$(admin_username)
  load_delegator_password
  trino_as "$ADMIN" "DROP TABLE IF EXISTS $FQ" >/dev/null
  log "dropped $FQ"
  # The catalog soft-deletes a dropped table (recycle bin, purged by its GC after 7 days), and a
  # namespace holding one cannot be dropped. Not an error: the next seed recreates the table over
  # it, and `just demo-reset` removes everything.
  if out=$(trino_as "$ADMIN" "DROP SCHEMA IF EXISTS $CATALOG.$SCHEMA" 2>&1); then
    log "dropped schema $CATALOG.$SCHEMA"
  elif grep 'is not empty' <<<"$out" >/dev/null; then
    log "NOTE: schema $CATALOG.$SCHEMA kept: the recycle bin still holds dropped $TABLE (purged after 7 days)"
  else die "DROP SCHEMA $CATALOG.$SCHEMA failed: $out"; fi
elif [ -n "$EID" ]; then
  die "engine $ENGINE exists but $CONTAINER is not running: start it (or rerun seed.sh), then rerun teardown"
else log "no engine $ENGINE: table already gone with an earlier teardown"; fi

# --- 3. users and their memberships ----------------------------------------------------------------
for u in "${USERS[@]}"; do
  UID_=$(user_id "$u")
  [ -n "$UID_" ] || continue
  call DELETE "/api/ws/$WS/members/user/$UID_" >/dev/null 2>&1 || true
  call DELETE "/api/control-plane/users/$UID_" >/dev/null
  log "user $u removed"
done

# --- 4. engine: workspace assignment, then the engine and its containers -------------------------
if [ -n "$EID" ]; then
  if [ -n "$WS_ID" ] && get "/api/admin/workspaces/$WS_ID/engines" | grep "\"$EID\"" >/dev/null; then
    call DELETE "/api/admin/workspaces/$WS_ID/engines/$EID" >/dev/null; log "engine unassigned from $WS"
  fi
  call DELETE "/api/control-plane/engines/$EID" >/dev/null; log "engine $ENGINE deleted"
fi
for _ in $(seq 1 40); do container_up || break; sleep 3; done
! container_up || die "$CONTAINER is still running"
echo "sheets-e2e teardown done"
