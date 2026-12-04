#!/bin/sh
# P0 item 4: does dbt-trino re-read the token? TTL=15 s token, runs that outlast it. DEMO ONLY.
here=$(cd "$(dirname "$0")" && pwd)
export TTL=${TTL:-15}
echo "### A. many short queries over ~60 s, token TTL=${TTL}s (one dbt invocation)"
$here/run_in_container.sh alice "dbt run-operation token_probe --args '{rounds: 8, pause_s: 0}'" 2>&1 | sed 's/\x1b\[[0-9;]*m//g' | grep -v "keyring\|deprecated\|^$" | tail -14
echo "### B. ONE long query (cross join count) with TTL=${TTL}s"
$here/run_in_container.sh alice "dbt show --inline 'select count(*) as n from demo_warehouse.raw.orders a cross join demo_warehouse.raw.orders b cross join (select 1 from demo_warehouse.raw.customer limit 400) c' --limit 1" 2>&1 | sed 's/\x1b\[[0-9;]*m//g' | grep -v "keyring\|deprecated\|^$" | tail -8
