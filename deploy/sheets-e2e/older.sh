#!/usr/bin/env bash
# E2E ONLY. Runs a script of the older Sheets fixtures (deploy/demo/sheets-e2e) on the stack of start.sh instead of the demo stack.
# Usage: deploy/sheets-e2e/older.sh seed.sh | seed-s3.sh | seed-10m-s3.sh | totals-s3.sh --check | check-no-values-s3.sh
# Their engines are containers of their own, 2 GiB each; stop.sh removes them with the stack.
. "$(dirname "$0")/stack.sh"
export BASE="http://127.0.0.1:$SHEETS_E2E_API_PORT" WS=default
export SHEETS_E2E_COMPOSE="${STACK[*]}"
export SHEETS_E2E_ENGINE=sheets-e2e-older   # the demo's own `sheets-e2e` may run beside it: container names are global
script=$1; shift
if [ "${script#seed}" != "$script" ]; then
  # The demo's warehouse by its name, in a bucket of its own: warehouses may not share one.
  (. "$HERE/../demo/sheets-e2e/lib.sh"
   [ -z "$(catalog_id)" ] || exit 0
   "${COMPOSE[@]}" run --rm -T -e S3_BUCKET=older rustfs-init >/dev/null
   sc=$(call POST /api/control-plane/storage '{"name":"sheets-e2e-older","provider":"s3",
     "endpoint":"http://rustfs:9000","region":"us-east-1","bucket":"older","access_key":"egret",
     "new_secret":{"name":"sheets-e2e-older-secret","value":"egretsecret"},"path_style":true}' | jget "d['id']")
   call POST /api/control-plane/warehouses "{\"name\":\"$CATALOG\",\"workspaceId\":\"$(ws_id)\",\"storageConnectionId\":\"$sc\"}" >/dev/null)
fi
exec "$HERE/../demo/sheets-e2e/$script" "$@"
