#!/usr/bin/env bash
# Runs tests/test_credential_isolation.py in a container with the session pod's profile
# (crates/egret-bin/src/dbt_pod_k8s.rs): uid/gid 1000, all capabilities dropped,
# no-new-privileges, read-only root filesystem, writable /tmp. Needs docker and network: it builds
# a minimal python:3.12-slim + git + openssh-client image (the same apt line as the Dockerfile,
# plus the uid-1000 user, without dbt) tagged egret-dbt-isolation-test, and removes it on exit.
#
#   tests/run_isolation_in_pod_profile.sh          # expectedFailure mode (green while #1002 is open)
#   ENFORCE=1 tests/run_isolation_in_pod_profile.sh  # plain assertions (red until #1002 is fixed)
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
img=egret-dbt-isolation-test
trap 'docker rmi -f "$img" >/dev/null 2>&1 || true' EXIT
docker build -q -t "$img" - <<'DOCKERFILE' >/dev/null
FROM python:3.12-slim
RUN apt-get update && apt-get install -y --no-install-recommends git openssh-client \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --uid 1000 --create-home --home-dir /home/egret egret
DOCKERFILE
docker run --rm \
  --user 1000:1000 --cap-drop ALL --security-opt no-new-privileges \
  --read-only --tmpfs /tmp:uid=1000,gid=1000,mode=1777 \
  -e EGRET_DBT_ENFORCE_ISOLATION="${ENFORCE:-0}" \
  -e PYTHONDONTWRITEBYTECODE=1 -e PYTHONPATH=/src \
  -v "$here":/src:ro -w /src \
  --entrypoint bash "$img" -c '
    echo "uid=$(id -u) gid=$(id -g) cap=$(grep CapEff /proc/self/status | cut -f2) hidepid=$(grep " /proc " /proc/mounts | grep -o hidepid=[0-9] || echo none)"
    python -m unittest -v tests.test_credential_isolation 2>&1
  '
