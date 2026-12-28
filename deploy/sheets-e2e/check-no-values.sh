#!/usr/bin/env bash
# E2E ONLY. No value of the seeded table may be in the audit log or in egret's own log, whatever the tests
# did before. The e-mail addresses are the markers. Usage: just sheets-e2e-no-values
. "$(dirname "$0")/stack.sh"
MARK='mark-[0-9]{6}@example'
pg() { "${STACK[@]}" exec -T postgres psql -U egret -d egret -At -v ON_ERROR_STOP=1 -c "$1" </dev/null; }

bad=0
check() { # $1 where, $2 hits, $3 searched
  if [ "$3" -gt 0 ] && [ "$2" = 0 ]; then echo "PASS $1: no seeded value in $3 lines"
  else echo "FAIL $1: $2 hits in $3 lines"; bad=1; fi
}
# The cells of the seeded extract do hold them: the pattern finds what it should.
[ "$(pg "SELECT count(*) FROM (SELECT query_to_xml(format('SELECT * FROM %I.%I', schemaname, tablename), true, false, '')::text x
  FROM pg_tables WHERE schemaname = 'sheets') t WHERE x ~ '$MARK'")" != 0 ] || { echo "FAIL the seeded extract was not found: this check proves nothing"; bad=1; }
check "audit log" "$(pg "SELECT count(*) FROM audit.audit_log a WHERE a::text ~ '$MARK'")" "$(pg "SELECT count(*) FROM audit.audit_log")"
LOG=$(mktemp); trap 'rm -f "$LOG"' EXIT
"${STACK[@]}" logs --no-log-prefix egret >"$LOG" 2>&1
check "server log" "$(grep -cE "$MARK" "$LOG" || true)" "$(wc -l <"$LOG")"
exit $bad
