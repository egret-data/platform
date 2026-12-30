#!/usr/bin/env bash
# Unit tests of the A0 spike code, no cluster: the pure hog decision on the host and the
# EgretAuthManager inside the spike image (Airflow 3.4.1, PyJWT, cryptography), capped at 1 GB.
set -euo pipefail
DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$DIR/.." && pwd)"
IMAGE=egret-spike-airflow:3.4.1-cosmos1.16.1

python3 -I "$DIR/hog_test.py"
docker run --rm --memory 1g --cpus 1 \
  -v "$ROOT/image:/image:ro" \
  -v "$DIR:/tests:ro" \
  --entrypoint python3 "$IMAGE" /tests/test_auth_manager.py
