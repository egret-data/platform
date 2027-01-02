#!/usr/bin/env bash
# stack.sh up|down — K-10's stack, plus a triggerer and a second API server (k10-xapi) that only the tasks talk to,
# so that pausing it holds a task in `queued` while the public API goes on answering.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
k10="$here/../k10"
export K10_WORK=${K10_WORK:-/tmp/a5-clear}
image=${K10_IMAGE:-egret-airflow:3.4.1}
if [ "${1:-up}" = down ]; then
  docker rm -vf k10-xapi k10-trig >/dev/null 2>&1 || true
  bash "$k10/stack.sh" down
  # the containers wrote releases/seen.log as another user
  [ -d "$K10_WORK" ] && docker run --rm -v "$K10_WORK:/w" --entrypoint sh -u 0 "$image" -c 'rm -rf /w/* /w/.[!.]*' && rmdir "$K10_WORK"
  exit 0
fi
"$0" down
# K-10's DAG processor exits when there is no pointer at its start
mkdir -p "$K10_WORK/releases/empty" && printf empty >"$K10_WORK/releases/current"
bash "$k10/stack.sh" up
envfile=$K10_WORK/env
docker inspect k10-api --format '{{range .Config.Env}}{{println .}}{{end}}' \
  | grep '^AIRFLOW__\|^PYTHONPATH=' | grep -v EXECUTION_API_SERVER_URL >"$envfile"
run=(docker run -d --network k10 -v "$K10_WORK/releases:/releases" -v "$(cd "$k10" && pwd):/spike:ro" --env-file "$envfile"
  -e AIRFLOW__CORE__EXECUTION_API_SERVER_URL=http://k10-xapi:8080/execution/)
"${run[@]}" --name k10-xapi "$image" airflow api-server >/dev/null
docker rm -vf k10-sched >/dev/null
"${run[@]}" --name k10-sched "$image" airflow scheduler >/dev/null
"${run[@]}" --name k10-trig "$image" airflow triggerer >/dev/null
for _ in $(seq 60); do docker exec k10-xapi curl -fs http://127.0.0.1:8080/api/v2/monitor/health >/dev/null 2>&1 && break; sleep 1; done
echo up with triggerer and task API
