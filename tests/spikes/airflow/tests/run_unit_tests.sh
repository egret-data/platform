#!/usr/bin/env bash
# Unit tests of the A0 spike code, no cluster: the pure hog decision on the host and the
# EgretAuthManager, the release bundle and pod identity inside the spike image (Airflow 3.4.1, PyJWT, cryptography), capped at 1 GB.
set -euo pipefail
DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$DIR/.." && pwd)"
IMAGE=egret-spike-airflow:3.4.1-cosmos1.16.1

python3 -I "$DIR/hog_test.py"
in_image() {
  timeout 600 docker run --rm --memory 1g --memory-swap 1g --cpus 1 \
    -v "$ROOT/image:/image:ro" -v "$ROOT/lib:/lib-k3:ro" -v "$ROOT/broker:/broker:ro" \
    -v "$ROOT/releases:/releases:ro" -v "$ROOT/manifests:/manifests:ro" -v "$DIR:/tests:ro" \
    -e PYTHONDONTWRITEBYTECODE=1 --entrypoint python3 "$IMAGE" "$1" </dev/null
}
in_image /tests/test_auth_manager.py
in_image /tests/test_bundle.py
in_image /tests/test_identity.py
in_image /tests/test_k4_parts.py
in_image /tests/mutations.py
