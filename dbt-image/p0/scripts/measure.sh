#!/bin/sh
# P0 item 3: container cold start and dbt parse first/second time (demo stack up, DEMO ONLY).
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
tok=$(uv run --quiet --with 'pyjwt[crypto]' python "$here/scripts/mint_engine_token.py" alice 900)
now() { python3 -c 'import time;print(time.time())'; }
dur() { python3 -c "print(round($2-$1,2))"; }
docker rm -f egret-dbt-p0-m >/dev/null 2>&1 || true
docker volume rm -f egret-dbt-p0-m-ws >/dev/null
docker run --rm -v egret-dbt-p0-m-ws:/workspace -v "$here/sample:/src:ro" alpine sh -c 'mkdir /workspace/sample && cp -r /src/. /workspace/sample/ && rm -rf /workspace/sample/target /workspace/sample/logs && chown -R 1000:1000 /workspace'
t0=$(now)
docker run -d --name egret-dbt-p0-m --network egret-demo_default -e PYTHONWARNINGS=ignore -e DBT_PROFILES_DIR=/workspace/sample \
  -e EGRET_ENGINE_TOKEN="$tok" -e EGRET_ENGINE_USER=alice -e EGRET_ENGINE_HOST=egret-engine-egret-engines-dbtp0-coordinator \
  --read-only --tmpfs /tmp:uid=1000 --tmpfs /home/egret/.dbt:uid=1000 -v egret-dbt-p0-m-ws:/workspace \
  egret-dbt:p0 >/dev/null
docker exec egret-dbt-p0-m true; t1=$(now); echo "container start -> first exec: $(dur $t0 $t1)s"
x() { docker exec -w /workspace/sample egret-dbt-p0-m sh -c "$1" 2>&1 | sed 's/\x1b\[[0-9;]*m//g' | grep -v "keyring\|deprecated\|^$" | tail -${2:-3}; }
a=$(now); x 'dbt --version' 1 >/dev/null; b=$(now); echo "dbt --version (python+dbt import): $(dur $a $b)s"
a=$(now); x 'dbt parse' 2; b=$(now); echo "dbt parse #1 (no target/): $(dur $a $b)s"
a=$(now); x 'dbt parse' 2; b=$(now); echo "dbt parse #2 (partial parse): $(dur $a $b)s"
docker exec -w /workspace/sample egret-dbt-p0-m touch models/marts/nation_revenue.sql
a=$(now); x 'dbt parse' 2; b=$(now); echo "dbt parse #3 (1 file touched): $(dur $a $b)s"
a=$(now); x 'dbt compile --select nation_revenue' 1; b=$(now); echo "dbt compile one model: $(dur $a $b)s"
a=$(now); x 'dbt show --inline "select 1 as x" --limit 1' 4; b=$(now); echo "dbt show --inline (preview): $(dur $a $b)s"
docker exec egret-dbt-p0-m sh -c 'ls /workspace/sample/target; du -sh /workspace/sample/target'
echo "RSS of dbt parse:"; docker exec -w /workspace/sample egret-dbt-p0-m sh -c 'dbt --debug parse 2>&1 | grep -o "process_mem_max_rss\": \"[0-9]*"'
docker rm -f egret-dbt-p0-m >/dev/null; docker volume rm egret-dbt-p0-m-ws >/dev/null
