#!/usr/bin/env bash
# Build (or reuse cached layers for) every image tests/conformance/lib/stack needs for a
# project, without starting the demo stack. CI runs this before run.sh; locally:
#   tests/conformance/ci-build-images.sh basic_cosmos_dag
# Base images come from the stack's own pins (lib/stack base-images); the three egret-demo images
# use the same Compose files and build as `just demo-up-build`, build-only. The egret image is built
# from this checkout, so the commit checked out here is what runs. Layer and cargo-target caches
# stay in the Docker daemon between runs; CARGO_BUILD_JOBS caps the builder's memory.
set -euo pipefail

# EGRET_REPO_ROOT lets a copy of tests/conformance (the mutation test) point at the real repo's
# projects/ and deploy/ instead of resolving ROOT from the copied script's location.
ROOT="${EGRET_REPO_ROOT:-$(cd "$(dirname "$0")/../.." && pwd)}"
project="${1:-}"
if [[ -z "$project" ]]; then
  echo "usage: $(basename "$0") <project>" >&2
  exit 2
fi
project_dir="$ROOT/tests/conformance/projects/$project"
if [[ ! -d "$project_dir" ]]; then
  echo "conformance: unknown project: $project ($project_dir)" >&2
  exit 2
fi

while IFS= read -r image; do
  [[ -n "$image" ]] || continue
  docker pull "$image"
done < <(CONFORMANCE_PROJECT="$project" CONFORMANCE_PROJECT_DIR="$project_dir" \
  "$ROOT/tests/conformance/lib/stack" base-images)

cd "$ROOT"
docker compose --env-file deploy/demo/demo.env \
  -f deploy/docker-compose.demo.yml \
  -f deploy/docker-compose.demo-dbt.yml \
  build \
  --build-arg "CARGO_BUILD_JOBS=${CONFORMANCE_BUILD_JOBS:-4}" \
  --build-arg "CARGO_TARGET_CACHE=${CONFORMANCE_CARGO_TARGET_CACHE:-egret-demo}" \
  egret trino-tls githost-stub
