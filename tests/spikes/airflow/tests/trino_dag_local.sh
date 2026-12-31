#!/usr/bin/env bash
# K-4: the Trino Dags of a release against a Trino on this machine, no cluster: `airflow dags
# test` in the spike image, the connection given as the secrets backend would give it.
#
#   trino_dag_local.sh <token lifetime, s> <dag id>...     containers: Trino 4 GB, Airflow 2 GB
set -euo pipefail
DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT="$DIR/.."
. "$ROOT/lib/trino.sh"
IMAGE=egret-spike-airflow:3.4.1-cosmos1.16.1
NAME=egret-a0-trino-local
NET=egret-a0-local
lifetime=$1
shift
work=$(mktemp -d /tmp/a0-trino-dag-XXXXXX)
cleanup() {
  docker rm -f -v "$NAME" >/dev/null 2>&1 || true
  docker network rm "$NET" >/dev/null 2>&1 || true
  command rm -rf "$work"
}
trap cleanup EXIT
(umask 077 && openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 -out "$work/engine.pem" 2>/dev/null)
trino_files "$work/files" "$work/engine.pem"
docker network create "$NET" >/dev/null
trino_start "$NAME" "$work/files" "$ROOT/manifests/trino/etc" --network "$NET" --network-alias "$TRINO_HOST"
trino_wait "$NAME"
python3 "$ROOT/lib/releases.py" r-0001 k4trino "$work/release.tar.gz" >/dev/null
mkdir "$work/release" && tar -xzf "$work/release.tar.gz" -C "$work/release"
chmod -R a+rX "$work/release" "$work/files/ca.crt"
chmod 755 "$work" "$work/files"
for dag in "$@"; do
  AIRFLOW_CONN_EGRET_ENGINE=$(python3 -I "$DIR/trino_conn.py" "$ROOT" "$work/engine.pem" "$lifetime")
  export AIRFLOW_CONN_EGRET_ENGINE
  export AIRFLOW_CONN_EGRET_ENGINE_LONG="$AIRFLOW_CONN_EGRET_ENGINE"
  printf '\n== %s, token of %s s (%s)\n' "$dag" "$lifetime" "$(date +%T)"
  timeout 900 docker run --rm --network "$NET" --memory 2g --memory-swap 2g --cpus 2 \
    -e AIRFLOW_CONN_EGRET_ENGINE -e AIRFLOW_CONN_EGRET_ENGINE_LONG \
    -e EGRET_ENVIRONMENT=shop-prod -e EGRET_TRINO_CA=/ca.crt -e AIRFLOW__CORE__LOAD_EXAMPLES=False \
    -e AIRFLOW__CORE__DAGS_FOLDER=/release -e AIRFLOW__COSMOS__ENABLE_TELEMETRY=False \
    -v "$work/release:/release:ro" -v "$work/files/ca.crt:/ca.crt:ro" \
    --entrypoint bash "$IMAGE" -c "airflow db migrate >/dev/null 2>&1; airflow dags test $dag 2>&1" </dev/null |
    python3 -I "$ROOT/lib/k4_redact.py" | grep -E 'K4_|state=|ERROR|Error|401|[0-9]+ of [0-9]+|Traceback' | cut -c1-400 || true
done
