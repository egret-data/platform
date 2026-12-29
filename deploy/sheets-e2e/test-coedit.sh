#!/usr/bin/env bash
# E2E ONLY. Co-editing browser tests (T17) on the stack of start.sh.
# Needs the switch-on server (coedit::READY = true) and a frontend built with the co-editing screens.
# Usage: just sheets-e2e-coedit [arguments of `playwright test`]
. "$(dirname "$0")/stack.sh"
[ -f "$FIXTURE" ] || { echo "test-coedit.sh: no $FIXTURE: run just sheets-e2e-start first" >&2; exit 1; }
export EGRET_E2E_SHEETS_RIGHTS="$FIXTURE" EGRET_E2E_BASE_URL="http://127.0.0.1:$SHEETS_E2E_PORT" EGRET_E2E_SHEETS_COEDIT=1
cd "$HERE/../../frontend" && npx playwright test sheets-coedit-live "$@"
