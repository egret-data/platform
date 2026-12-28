#!/usr/bin/env bash
# The scripts here remove containers and volumes by compose project name, so they refuse any name that is not the suite's own
# before they touch anything. `docker` is a stand-in that only writes down that it was called: nothing real is reached.
# Usage: deploy/sheets-e2e/guard-test.sh
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
printf '#!/bin/sh\necho "$@" >>"%s/calls"\n' "$tmp" >"$tmp/docker"; chmod +x "$tmp/docker"
bad=0
run() { # $1 project name, then a script of this folder
  : >"$tmp/calls"; : >"$tmp/fixture"
  status=0; PATH="$tmp:$PATH" SHEETS_E2E_PROJECT="$1" SHEETS_E2E_FIXTURE="$tmp/fixture" SHEETS_E2E_BIN=/bin/true \
    SHEETS_E2E_OLD_BIN=/bin/true SHEETS_E2E_OLD_DIST="$tmp" timeout 20 "$here/$2" seed.sh >"$tmp/out" 2>&1 || status=$?
}
for script in stop.sh start.sh upgrade.sh older.sh test.sh check-no-values.sh; do
  for name in egret-demo egret-dev sheets-e2e egret-sheets-e2eother 'egret-sheets-e2e x'; do
    run "$name" "$script"
    if [ "$status" = 0 ] || [ -s "$tmp/calls" ] || [ ! -f "$tmp/fixture" ] || ! grep -q 'SHEETS_E2E_PROJECT' "$tmp/out"; then
      echo "FAIL $script took the project name '$name' (exit $status, $(wc -l <"$tmp/calls") docker calls)"; bad=1
    fi
  done
done
for name in egret-sheets-e2e egret-sheets-e2e-second; do
  run "$name" stop.sh
  if [ "$status" != 0 ] || ! grep -q "compose -p $name " "$tmp/calls"; then echo "FAIL stop.sh refused '$name' (exit $status)"; bad=1; fi
done
[ "$bad" != 0 ] || echo "guard-test: ok"
exit "$bad"
