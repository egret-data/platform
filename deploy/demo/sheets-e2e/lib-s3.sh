# shellcheck shell=bash disable=SC2034  # names used by the scripts that source this file
# E2E ONLY. Sourced (bash) by the *-s3.sh scripts after lib.sh: names and helpers of the Egret
# Sheets S3 pivots/charts fixture (R5 S3 Task E1). See "S3: pivots and charts" in README.md.
S3_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"   # before lib.sh cds to the repo
. "$S3_DIR/lib.sh"

# S3 has its own engine (one 2 GiB Trino node, same image and settings as the S1 one), so it
# neither needs the S1 fixture nor disturbs it; teardown-s3.sh removes it.
ENGINE=sheets-e2e-s3
CONTAINER=egret-engine-egret-engines-${ENGINE}-coordinator

# --- the S3 fixture's names (the contract with the Playwright specs; README "S3" section) ----
S3_SCHEMA=sheets_e2e_s3
S3_TABLE=s3_orders
S3_FQ="$CATALOG.$S3_SCHEMA.$S3_TABLE"
S3_BASE_ROWS=1800               # ids 1..1800 after seed-s3.sh
S3_MORE_ROWS=120                # ids 1801..1920 added by seed-more-s3.sh
S3_PASSWORD="${SHEETS_S3_PASSWORD:-Sheets-s3-e2e-1!}"   # DEMO ONLY, public
# Email local parts (<name>@egret.local); usernames are minted (s3_east, s3_east-2, ...).
S3_USERS=(s3_east s3_west)
S3_RULE_FILTER=sheets-e2e-s3-filter-region
S3_WORKBOOK="Sheets S3 e2e: orders pivot"
S3_DASHBOARD="Sheets S3 e2e: revenue"
S3_FIXTURE="${SHEETS_S3_FIXTURE:-${TMPDIR:-/tmp}/egret-sheets-s3-e2e.json}"
S3_USER_RE='^s3_(east|west)(-[0-9]+)?$'
SHEETS_API="/api/v1/ws/$WS/sheets"

# psql on the demo Postgres (read-only use in the scripts).
pg() { "${COMPOSE[@]}" exec -T postgres psql -U "$POSTGRES_USER" -d "$POSTGRES_DB" -At -v ON_ERROR_STOP=1 "$@" </dev/null; }

# user_login EMAIL JAR: a cookie session for a fixture user; prints the CSRF token.
user_login() {
  curl -fsS -c "$2" -H 'content-type: application/json' \
    -d "{\"email\":\"$1\",\"password\":\"$S3_PASSWORD\"}" "$BASE/api/auth/login" >/dev/null \
    || die "login as $1 failed"
  awk '$6=="egret_csrf"{print $7}' "$2"
}
# as_user JAR CSRF METHOD PATH [BODY]
as_user() { curl -sS --fail-with-body -b "$1" -H "X-Egret-CSRF: $2" -H 'content-type: application/json' \
  -X "$3" "$BASE$4" ${5:+-d "$5"}; }
