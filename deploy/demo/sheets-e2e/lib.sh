# E2E ONLY. Sourced (bash) by seed.sh, teardown.sh and counts.sh: names, the admin session and
# the Trino CLI for the Egret Sheets rights fixture (R5 S1 Task E1). See README.md next to it.
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
cd "$REPO"
# Values already exported by the caller (for example DEMO_PORT) win over demo.env.
CALLER_PORT="${DEMO_PORT:-}"
set -a; . deploy/demo/demo.env; set +a
[ -z "$CALLER_PORT" ] || DEMO_PORT="$CALLER_PORT"
# A second egret server on a copy of the demo database (BASE pointing at it): name that copy, so
# the psql checks (check-no-values-s3.sh, the delegator secret) read what that server wrote.
[ -z "${SHEETS_E2E_PGDB:-}" ] || POSTGRES_DB="$SHEETS_E2E_PGDB"
BASE="${BASE:-http://${DEMO_HOST}:${DEMO_PORT}}"
WS="${WS:-default}"
COMPOSE=(docker compose --env-file deploy/demo/demo.env -f deploy/docker-compose.demo.yml)
[ -z "${SHEETS_E2E_COMPOSE:-}" ] || read -ra COMPOSE <<<"$SHEETS_E2E_COMPOSE"   # another stack: deploy/sheets-e2e/older.sh

# --- the fixture's names (the Playwright half reads them from README.md) -------------------
ENGINE="${SHEETS_E2E_ENGINE:-sheets-e2e}"
CONTAINER=egret-engine-egret-engines-${ENGINE}-coordinator
IMAGE_VERSION="483@sha256:db58cc93e593a2706553745f276bb119c9810e69918be56ecde088ba7ccb0534"
CATALOG=demo_warehouse          # made by deploy/demo/seed.sh (step 5)
SCHEMA=sheets_e2e
TABLE=orders
FQ="$CATALOG.$SCHEMA.$TABLE"
ROWS=1000000
ROLE=ws_editor                  # workspace role of the three test users (built in)
PASSWORD='Sheets-e2e-1!'        # DEMO ONLY, public
# email local parts (<name>@egret.local). The egret username (= Trino user = Ranger principal) is
# whatever egret mints: `sheet_east` first, `sheet_east-2` after a teardown (usernames are never reused).
USERS=(sheet_east sheet_west sheet_none)
RULE_FILTER=sheets-e2e-filter-region
RULE_MASK=sheets-e2e-mask-email-east
DELEGATOR=egret_delegator       # egret_core::engine_principals::DELEGATOR_PRINCIPAL

log() { printf '→ %s\n' "$*" >&2; }
die() { printf '%s: %s\n' "$(basename "$0")" "$*" >&2; exit 1; }
jget() { python3 -c "import sys,json; d=json.load(sys.stdin); d=d if not isinstance(d,dict) or not any(k in d for k in ('items','grants','rules','services')) else d.get('items',d.get('grants',d.get('rules',d.get('services')))); v=$1; print('' if v is None else v)"; }

JAR=$(mktemp); trap 'rm -f "$JAR"' EXIT
curl -fsS -c "$JAR" -H 'content-type: application/json' \
  -d "{\"email\":\"$EGRET_ADMIN_EMAIL\",\"password\":\"$EGRET_ADMIN_PASSWORD\"}" "$BASE/api/auth/login" >/dev/null \
  || die "admin login failed on $BASE: is the demo stack up (just demo-up)?"
CSRF=$(awk '$6=="egret_csrf"{print $7}' "$JAR")
api()  { curl -sS --fail-with-body -b "$JAR" -H "X-Egret-CSRF: $CSRF" -H 'content-type: application/json' "$@"; }
get()  { api "$BASE$1"; }
call() { api -X "$1" "$BASE$2" ${3:+-d "$3"}; }

engine_id() { get /api/control-plane/engines | jget "next((e['id'] for e in d if e['name']=='$ENGINE'), None)"; }
catalog_id() { get /api/control-plane/catalogs | jget "next((c['id'] for c in d if c['name']=='$CATALOG'), None)"; }
ws_id() { get /api/admin/workspaces | jget "next((w['id'] for w in d if w['slug']=='$WS'), None)"; }
user_id() { get /api/control-plane/users | jget "next((u['id'] for u in d if u['email']=='$1@egret.local'), None)"; }
username_of() { get /api/control-plane/users | jget "next((u['username'] for u in d if u['email']=='$1@egret.local'), None)"; }
admin_username() { get /api/control-plane/users | jget "next((u['username'] for u in d if u['email']=='$EGRET_ADMIN_EMAIL'), None)"; }
container_up() { docker ps --format '{{.Names}}' | grep -x "$CONTAINER" >/dev/null; }

# The engine's delegator password: egret never returns it over its API. It is sealed (AES-256-GCM)
# in the demo Postgres with the PUBLIC demo master key; opened as scripts/opa-e2e/trino-auth.sh does.
delegator_password() {
  local row
  row=$("${COMPOSE[@]}" exec -T postgres psql -U "$POSTGRES_USER" -d "$POSTGRES_DB" -At -F ' ' </dev/null -c \
    "SELECT encode(sd.nonce, 'hex'), encode(sd.ciphertext, 'hex')
       FROM engine_mgmt.engines e
       JOIN workspace_secrets ws ON ws.id = e.delegator_secret_id AND ws.workspace_id IS NULL
       JOIN secret_data sd ON sd.secret_id = ws.secret_ref AND sd.key IN ('value', 'password')
      WHERE e.name = '$ENGINE'") || return 1
  [ -n "$row" ] || { echo "engine $ENGINE has no delegator secret" >&2; return 1; }
  python3 -I - "$row" "$EGRET_SECRETS__MASTER_KEY" <<'PY'
import base64, subprocess, sys
nonce_hex, ct_hex = sys.argv[1].split(" ")
nonce, ct, key = bytes.fromhex(nonce_hex), bytes.fromhex(ct_hex), base64.b64decode(sys.argv[2])
iv = nonce + (2).to_bytes(4, "big")  # GCM's first counter block for a 96-bit nonce
p = subprocess.run(["openssl", "enc", "-d", "-aes-256-ctr", "-nopad", "-K", key[:32].hex(), "-iv", iv.hex()],
                   input=ct[:-16], capture_output=True, check=True)
sys.stdout.write(p.stdout.decode("utf-8"))
PY
}

# Sets TRINO_DELEGATOR_PASSWORD (not exported: it only reaches the CLI through trino_as's env).
load_delegator_password() { TRINO_DELEGATOR_PASSWORD=$(delegator_password) || die "no delegator password for $ENGINE"; }

# trino_as USER SQL: the Trino CLI inside the engine, over HTTPS 8443, as the delegator impersonating
# USER, exactly as egret's own query path does. The password goes through the environment, never argv.
trino_as() {
  [ -n "${TRINO_DELEGATOR_PASSWORD:-}" ] || die "call load_delegator_password first"
  TRINO_PASSWORD="$TRINO_DELEGATOR_PASSWORD" docker exec -e TRINO_PASSWORD "$CONTAINER" trino </dev/null \
    --server https://127.0.0.1:8443 --insecure --user "$DELEGATOR" --password --session-user "$1" \
    --output-format TSV --execute "$2"
}
