#!/usr/bin/env bash
# stack.sh up|down — PostgreSQL, API server, scheduler (LocalExecutor) and DAG processor, one container each.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
work=${K10_WORK:-/tmp/k10}
image=${K10_IMAGE:-egret-airflow:3.4.1}
down() { docker rm -vf k10-pg k10-api k10-sched k10-dagp >/dev/null 2>&1 || true; docker network rm k10 >/dev/null 2>&1 || true; }
if [ "${1:-up}" = down ]; then down; exit 0; fi
down
mkdir -p "$work/releases"; chmod -R 777 "$work"
docker network create k10 >/dev/null
docker run -d --name k10-pg --network k10 -e POSTGRES_PASSWORD=spike postgres:16-alpine >/dev/null
# The image's Egret policy and auth manager are left off (PYTHONPATH, AUTH_MANAGER): they need Egret's keys.
env=(--network k10 -v "$work/releases:/releases" -v "$here:/spike:ro" -e PYTHONPATH=/spike
  -e AIRFLOW__DATABASE__SQL_ALCHEMY_CONN=postgresql+psycopg2://postgres:spike@k10-pg/postgres
  -e AIRFLOW__CORE__EXECUTOR=LocalExecutor
  -e AIRFLOW__CORE__AUTH_MANAGER=airflow.api_fastapi.auth.managers.simple.simple_auth_manager.SimpleAuthManager
  -e AIRFLOW__CORE__SIMPLE_AUTH_MANAGER_ALL_ADMINS=True
  -e AIRFLOW__CORE__DAGS_ARE_PAUSED_AT_CREATION=True
  -e AIRFLOW__CORE__EXECUTION_API_SERVER_URL=http://k10-api:8080/execution/
  -e AIRFLOW__CORE__FERNET_KEY=MDEyMzQ1Njc4OTAxMjM0NTY3ODkwMTIzNDU2Nzg5MDE=
  -e AIRFLOW__API_AUTH__JWT_SECRET=spike-only-jwt-secret-spike-only-jwt-secret-spike-only-jwt-secret
  -e AIRFLOW__DAG_PROCESSOR__REFRESH_INTERVAL=10
  -e 'AIRFLOW__DAG_PROCESSOR__DAG_BUNDLE_CONFIG_LIST=[{"name":"proj","classpath":"spike_bundle.FolderReleaseBundle","kwargs":{}}]')
for _ in $(seq 30); do docker exec k10-pg pg_isready -q && break; sleep 1; done
sleep 2
docker run --rm "${env[@]}" "$image" airflow db migrate >"$work/migrate.log" 2>&1
docker run -d --name k10-api "${env[@]}" -p 127.0.0.1:18080:8080 "$image" airflow api-server >/dev/null
docker run -d --name k10-sched "${env[@]}" "$image" airflow scheduler >/dev/null
docker run -d --name k10-dagp "${env[@]}" "$image" airflow dag-processor >/dev/null
for _ in $(seq 60); do curl -fs http://127.0.0.1:18080/api/v2/monitor/health >/dev/null && break; sleep 1; done
echo up
