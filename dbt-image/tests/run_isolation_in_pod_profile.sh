#!/usr/bin/env bash
# Runs tests/test_credential_isolation.py in a container with the pod's restrictions
# (crates/egret-bin/src/dbt_pod_k8s.rs): all capabilities dropped (the test process, root, keeps
# only SETUID/SETGID/CHOWN/KILL to start the sidecar under uid 2000 and look as uid 1000),
# no-new-privileges, read-only root filesystem, writable /tmp. Needs docker and network: it builds
# a minimal python:3.12-slim + git + openssh-client image (the same apt line as the Dockerfile,
# plus the uid 1000 `egret` and uid 2000 `gitd` users, without dbt) tagged
# egret-dbt-isolation-test, and removes it on exit.
#
#   ENFORCE=1 tests/run_isolation_in_pod_profile.sh   # not being root is a failure
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
img=egret-dbt-isolation-test
trap 'docker rmi -f "$img" >/dev/null 2>&1 || true' EXIT
docker build -q -t "$img" - <<'DOCKERFILE' >/dev/null
FROM python:3.12-slim
RUN apt-get update && apt-get install -y --no-install-recommends git openssh-client \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd --gid 1000 egret \
 && useradd --uid 1000 --gid 1000 --create-home --home-dir /home/egret egret \
 && useradd --uid 2000 --gid 1000 --no-create-home --home-dir /nonexistent gitd
DOCKERFILE
docker run --rm \
  --user 0:0 --cap-drop ALL --cap-add SETUID --cap-add SETGID --cap-add CHOWN --cap-add KILL \
  --security-opt no-new-privileges \
  --read-only --tmpfs /tmp:mode=1777 \
  -e EGRET_DBT_ENFORCE_ISOLATION="${ENFORCE:-0}" \
  -e PYTHONDONTWRITEBYTECODE=1 -e PYTHONPATH=/src \
  -v "$here":/src:ro -w /src \
  --entrypoint bash "$img" -c '
    echo "uid=$(id -u) cap=$(grep CapEff /proc/self/status | cut -f2)"
    python -m unittest -v tests.test_credential_isolation 2>&1
  '
