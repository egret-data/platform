#!/usr/bin/env bash
# E2E ONLY. Remove everything start.sh made: the engine, the containers, the volumes and the ids file.
# Touches project egret-sheets-e2e only. Safe to run twice, and after a start that failed half way.
# Usage: just sheets-e2e-stop
. "$(dirname "$0")/stack.sh"

# egret's provisioner made the engine, so compose does not know it. The label says whose it is.
owner=$(docker inspect -f '{{index .Config.Labels "egret.project"}}' "$STACK_CONTAINER" 2>/dev/null || true)
"${STACK[@]}" stop egret >/dev/null 2>&1 || true   # or it would start the engine again
engines=$(docker ps -aq --filter "label=egret.project=$PROJECT")   # those of older.sh too
[ -z "$engines" ] || xargs docker rm -f -v <<<"$engines" >/dev/null
if [ -n "$owner" ] && [ "$owner" != "$PROJECT" ]; then
  echo "stop.sh: $STACK_CONTAINER belongs to project $owner; left alone" >&2
fi
"${STACK[@]}" down -v --remove-orphans
rm -f "$FIXTURE"

left=$(docker ps -aq --filter "label=com.docker.compose.project=$PROJECT"; docker ps -aq --filter "label=egret.project=$PROJECT"
  docker volume ls -q --filter "label=com.docker.compose.project=$PROJECT"; docker network ls -q --filter "label=com.docker.compose.project=$PROJECT")
[ -z "$left" ] || { echo "stop.sh: still there: $left" >&2; exit 1; }
echo "sheets-e2e stack stopped: no container, volume or network left"
