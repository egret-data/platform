#!/usr/bin/env bash
# E2E ONLY. Check what each user of the Sheets rights fixture sees, by a direct Trino query as that
# user (delegator impersonation, like egret's query path). Prints one PASS/FAIL line per check and
# a final `EXPECTED {...}` JSON line; exit 1 on any FAIL. `--wait` retries for up to 150 s first
# (the Ranger plugin polls egret's policy download every 30 s). Usage: just demo-sheets-e2e-counts
. "$(dirname "$0")/lib.sh"

ADMIN=$(admin_username)
load_delegator_password
U_EAST=$(username_of sheet_east); U_WEST=$(username_of sheet_west); U_NONE=$(username_of sheet_none)
[ -n "$U_EAST" ] && [ -n "$U_WEST" ] && [ -n "$U_NONE" ] || die "fixture users missing: run seed.sh"
q() { trino_as "$1" "$2" 2>&1 | tr -d '"'; }
expected_east=300000 expected_west=200000

# Each line: user, the query, the expected output.
checks() {
  printf '%s\t%s\t%s\n' \
    "$ADMIN"     "SELECT count(*) FROM $FQ"                                   "$ROWS" \
    "$U_EAST"    "SELECT count(*) FROM $FQ"                                   "$expected_east" \
    "$U_EAST"    "SELECT count(*) FROM $FQ WHERE region <> 'east'"            0 \
    "$U_EAST"    "SELECT customer_email FROM $FQ WHERE id = 1"                MASKED \
    "$U_WEST"    "SELECT count(*) FROM $FQ"                                   "$expected_west" \
    "$U_WEST"    "SELECT count(*) FROM $FQ WHERE region <> 'west'"            0 \
    "$U_WEST"    "SELECT customer_email FROM $FQ WHERE id = 3"                customer3@example.com \
    "$U_NONE"    "SELECT count(*) FROM $FQ"                                   DENIED
}
run() {
  local fails=0 user sql want got ok
  while IFS=$'\t' read -r user sql want; do
    got=$(q "$user" "$sql" || true)
    case "$want" in
      MASKED) [ -n "$got" ] && [ "$got" != customer1@example.com ] && [[ "$got" != *ERROR* ]] && [[ "$got" != *Denied* ]] && ok=1 || ok=0 ;;
      DENIED) [[ "$got" == *"Access Denied"* ]] && ok=1 || ok=0 ;;
      *) [ "$got" = "$want" ] && ok=1 || ok=0 ;;
    esac
    if [ "$ok" = 1 ]; then echo "PASS $user: $sql -> ${got:0:80}"
    else echo "FAIL $user: $sql -> ${got:0:200} (want $want)"; fails=$((fails + 1)); fi
  done < <(checks)
  return "$fails"
}

if [ "${1:-}" = --wait ]; then
  for _ in $(seq 1 15); do run >/dev/null 2>&1 && break; sleep 10; done
fi
run || die "a visible-rows check failed"
masked=$(q "$U_EAST" "SELECT customer_email FROM $FQ WHERE id = 1")
# Keyed by login email: the usernames change after each teardown.
echo "EXPECTED {\"table\":\"$FQ\",\"rows\":{\"$EGRET_ADMIN_EMAIL\":$ROWS,\"sheet_east@egret.local\":$expected_east,\"sheet_west@egret.local\":$expected_west,\"sheet_none@egret.local\":\"access denied\"},\"usernames\":[\"$U_EAST\",\"$U_WEST\",\"$U_NONE\"],\"masked\":{\"user\":\"sheet_east@egret.local\",\"column\":\"customer_email\",\"id_1\":\"$masked\"}}"
