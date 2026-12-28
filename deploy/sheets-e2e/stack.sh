# shellcheck shell=bash disable=SC2034
# E2E ONLY. Sourced by every script of this folder: names, ports and the compose command.
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
export SHEETS_E2E_PROJECT="${SHEETS_E2E_PROJECT:-egret-sheets-e2e}"
PROJECT=$SHEETS_E2E_PROJECT
# The scripts here remove containers and volumes by this name, so another project's name stops them before they touch anything.
[[ $PROJECT =~ ^egret-sheets-e2e(-[a-z0-9_-]+)?$ ]] || {
  echo "$(basename "$0"): SHEETS_E2E_PROJECT='$PROJECT' is not egret-sheets-e2e or egret-sheets-e2e-<suffix>; nothing was touched" >&2; exit 1; }
STACK_ENGINE="${SHEETS_E2E_ENGINE:-sheets-e2e-rights}" # not the demo's `sheets-e2e`: container names are global
STACK_CONTAINER=egret-engine-egret-engines-$STACK_ENGINE-coordinator
export SHEETS_E2E_PORT="${SHEETS_E2E_PORT:-28181}" SHEETS_E2E_API_PORT="${SHEETS_E2E_API_PORT:-28182}"
FIXTURE="${SHEETS_E2E_FIXTURE:-${TMPDIR:-/tmp}/egret-sheets-e2e.json}"
# Later compose calls (exec, down) need no paths: only start.sh adds the two override files.
STACK=(docker compose -p "$PROJECT" -f "$HERE/docker-compose.yml")
