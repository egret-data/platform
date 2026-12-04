#!/bin/sh
# usage: run_in_container.sh USERNAME 'dbt ...'   (demo stack must be up; DEMO ONLY)
# Runs one command in a fresh egret-dbt container on the demo network with a fresh engine token.
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
user=$1; shift
ttl=${TTL:-900}
tok=$(uv run --quiet --with 'pyjwt[crypto]' python "$here/scripts/mint_engine_token.py" "$user" "$ttl")
docker run --rm -e PYTHONWARNINGS=ignore --network egret-demo_default \
  -e EGRET_ENGINE_TOKEN="$tok" -e EGRET_ENGINE_USER="$user" \
  -e EGRET_ENGINE_HOST=${ENGINE_HOST:-egret-engine-egret-engines-dbtp0-coordinator} \
  -v "$here/sample:/workspace/sample" -v "$here/sample/profiles.yml:/home/egret/.dbt/profiles.yml:ro" \
  -v egret-dbt-p0-work:/workspace/work \
  -w /workspace/sample ${IMAGE:-egret-dbt:p0} sh -c "$*"
