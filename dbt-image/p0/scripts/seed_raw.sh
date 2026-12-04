#!/bin/sh
# Copy a few TPC-H tiny tables into demo_warehouse.raw as the demo admin (Ranger `admin` policies),
# so the sample project reads a catalog that egret grants govern (tpch/system are not egret-governed).
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
tok=$(uv run --quiet --with 'pyjwt[crypto]' python "$here/scripts/mint_engine_token.py" admin 900)
H=${ENGINE_HOST:-egret-engine-egret-engines-dbtp0-coordinator}
run() { # one statement through the REST protocol, following nextUri until done
  docker run --rm --network egret-demo_default -e T="$tok" -e H="$H" -e SQL="$1" python:3.12-slim python -c '
import os,json,urllib.request,ssl
c=ssl._create_unverified_context(); h={"Authorization":"Bearer "+os.environ["T"],"X-Trino-User":"admin"}
r=urllib.request.Request("https://%s:8443/v1/statement"%os.environ["H"],os.environ["SQL"].encode(),h)
d=json.load(urllib.request.urlopen(r,context=c))
while "nextUri" in d: d=json.load(urllib.request.urlopen(urllib.request.Request(d["nextUri"],headers=h),context=c))
print(d.get("error") or "ok")'
}
run "create schema if not exists demo_warehouse.raw"
for t in orders customer nation; do run "create table if not exists demo_warehouse.raw.$t as select * from tpch.tiny.$t"; done
