#!/usr/bin/env bash
# E2E ONLY. The browser tests of Sheets with four people on the stack of start.sh, then the search of the logs.
# Usage: just sheets-e2e-test [arguments of `playwright test`], for example: just sheets-e2e-test -g north
#   SHEETS_E2E_WORKERS=4   tests at a time
. "$(dirname "$0")/stack.sh"
[ -f "$FIXTURE" ] || { echo "test.sh: no $FIXTURE: run just sheets-e2e-start first" >&2; exit 1; }
export EGRET_E2E_SHEETS_RIGHTS="$FIXTURE" EGRET_E2E_BASE_URL="http://127.0.0.1:$SHEETS_E2E_PORT"
bad=0
(cd "$HERE/../../frontend" && npx playwright test sheets-rights- --workers="${SHEETS_E2E_WORKERS:-4}" "$@") || bad=1
"$HERE/check-no-values.sh" || bad=1
exit $bad
