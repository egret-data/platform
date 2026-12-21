#!/usr/bin/env bash
# Static checks (yq only; no docker, no network) that images.yml publishes egret-backend-demo-dbt
# the way it publishes egret-backend-demo, and that ghcr-cleanup.yml keeps it.
# Usage: deploy/test-images-workflow.sh [images.yml [ghcr-cleanup.yml]]   (defaults: this repo's)
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
IMG="${1:-$root/.github/workflows/images.yml}"
CLEAN="${2:-$root/.github/workflows/ghcr-cleanup.yml}"
fail() { echo "FAIL: $*" >&2; exit 1; }
ok() { echo "ok: $*"; }
command -v yq >/dev/null || fail "yq (mikefarah v4) is required"
q() { yq -r "$1" "$IMG"; }
STEP='.jobs.build.steps[] | select(.id == "build-demo-dbt")'
DEMO='.jobs.build.steps[] | select(.id == "build-demo")'

# (a) the step builds target demo-dbt of the backend Dockerfile on top of the demo stage built in this job
[ "$(q "$STEP | .uses" | cut -d@ -f1)" = "docker/build-push-action" ] || fail "no build-push-action step with id build-demo-dbt"
[ "$(q "$STEP | .with.target")" = "demo-dbt" ] || fail "build-demo-dbt: target is not demo-dbt"
[ "$(q "$STEP | .with.file")" = "$(q "$DEMO | .with.file")" ] || fail "build-demo-dbt: dockerfile differs from build-demo's"
[ "$(q "$STEP | .with.context")" = "$(q "$DEMO | .with.context")" ] || fail "build-demo-dbt: context differs from build-demo's"
[ "$(q "$STEP | .with.platforms")" = "$(q "$DEMO | .with.platforms")" ] || fail "build-demo-dbt: platforms differ (must be per-arch like build-demo)"
[ "$(q "$STEP | .with[\"build-args\"]" | grep -c '^DEMO_BASE=demo$')" = 1 ] || fail "build-demo-dbt: build-args must be exactly DEMO_BASE=demo (the stage built by the previous step)"
[ "$(q "$STEP | .if")" = "matrix.image == 'egret-backend'" ] || fail "build-demo-dbt: must run only for the egret-backend matrix leg"
pos() { yq -r ".jobs.build.steps | to_entries | .[] | select(.value.id == \"$1\") | .key" "$IMG"; }
[ "$(pos build-demo-dbt)" -gt "$(pos build-demo)" ] || fail "build-demo-dbt must come after build-demo (warm layers)"
ok "(a) demo-dbt step: target, DEMO_BASE=demo, same context/file/platform, after build-demo"

# its digest is recorded and uploaded for merge, per arch
q '.jobs.build.steps[] | select(.name == "Record the digests") | .env.DEMO_DBT_DIGEST' | grep -q 'steps.build-demo-dbt.outputs.digest' \
  || fail "Record the digests does not read build-demo-dbt's digest"
q '.jobs.build.steps[] | select(.name == "Record the digests") | .run' | grep -q 'digests/demo-dbt' \
  || fail "Record the digests does not write digests/demo-dbt"
q '.jobs.build.steps[] | select(.with.name == "digests-${{ matrix.arch }}-egret-backend-demo-dbt") | .with.path' | grep -q 'digests/demo-dbt/' \
  || fail "no upload-artifact digests-<arch>-egret-backend-demo-dbt from digests/demo-dbt"
ok "(a) digest recorded and uploaded as digests-<arch>-egret-backend-demo-dbt"

# (b) merge publishes it
q '.jobs.merge.strategy.matrix.image[]' | grep -qx 'egret-backend-demo-dbt' || fail "merge matrix lacks egret-backend-demo-dbt"
ok "(b) merge lists egret-backend-demo-dbt"

# (c) same tag rules: merge derives them from one shared metadata step keyed on matrix.image,
#     with no per-image condition, and the build job's labels step does the same.
for job in merge build; do
  [ "$(q ".jobs.$job.steps[] | select(.uses == \"docker/metadata-action*\") | .with.tags")" = '${{ env.IMAGE_TAGS }}' ] \
    || fail "$job: metadata tags are not the shared env.IMAGE_TAGS"
  [ "$(q ".jobs.$job.steps[] | select(.uses == \"docker/metadata-action*\") | .if // \"\"")" = "" ] \
    || fail "$job: metadata step is conditional, so tag rules could differ per image"
done
q '.jobs.merge.steps[] | select(.id == "meta") | .with.images' | grep -qx '${{ env.IMAGE_PREFIX }}/${{ matrix.image }}' \
  || fail "merge: image name is not derived from matrix.image"
! q '.jobs.merge.steps[] | .if // ""' | grep -q 'matrix.image' || fail "merge has a step conditional on matrix.image"
[ "$(q '.env.IMAGE_TAGS')" != "null" ] || fail "env.IMAGE_TAGS missing"
ok "(c) demo-dbt and demo share one tag rule (env.IMAGE_TAGS, unconditional)"

# (d) ghcr-cleanup keeps it
yq -r '.jobs.cleanup.strategy.matrix.package[]' "$CLEAN" | grep -qx 'egret-backend-demo-dbt' \
  || fail "ghcr-cleanup.yml does not list egret-backend-demo-dbt"
ok "(d) ghcr-cleanup lists egret-backend-demo-dbt"

# negative 1: nothing is pushed on a pull request. The only push=true sits behind env.PUSH == 'true',
# the else branch is cacheonly, and there is no push input or cache write outside that guard.
OUT="$(q "$STEP | .with.outputs")"
grep -Eq "^\\$\\{\\{ env\\.PUSH == 'true' && .*push=true.* \\|\\| 'type=cacheonly' \\}\\}\$" <<<"$OUT" \
  || fail "outputs is not  env.PUSH == 'true' && <push=true> || 'type=cacheonly': $OUT"
[ "$(q "$STEP | .with.push")" = "null" ] || fail "build-demo-dbt sets a bare push input"
grep -q 'push-by-digest=true' <<<"$OUT" || fail "outputs must push by digest (merge tags the manifest list)"
q "$STEP | .with[\"cache-to\"]" | grep -Eq "^\\$\\{\\{ env\\.PUSH == 'true' && .* \\|\\| '' \\}\\}\$" \
  || fail "cache-to is not guarded by env.PUSH == 'true'"
ok "(neg) no push or cache write on pull_request"

# negative 2: cache scope distinct from the demo image's, in both directions and per arch
scope() { grep -o 'scope=[^,]*' <<<"$1" | head -1; }
S_DBT_FROM="$(scope "$(q "$STEP | .with[\"cache-from\"]")")"; S_DBT_TO="$(scope "$(q "$STEP | .with[\"cache-to\"]")")"
S_DEMO_FROM="$(scope "$(q "$DEMO | .with[\"cache-from\"]")")"; S_DEMO_TO="$(scope "$(q "$DEMO | .with[\"cache-to\"]")")"
[ -n "$S_DBT_FROM" ] && [ -n "$S_DBT_TO" ] || fail "demo-dbt cache scopes missing"
[ "$S_DBT_FROM" != "$S_DEMO_FROM" ] || fail "cache-from scope equals the demo image's ($S_DBT_FROM)"
[ "$S_DBT_TO" != "$S_DEMO_TO" ] || fail "cache-to scope equals the demo image's ($S_DBT_TO)"
q "$STEP | .with[\"cache-from\"]" | grep -q 'matrix.arch' || fail "cache-from scope is not per arch"
q "$STEP | .with[\"cache-to\"]" | grep -q 'matrix.arch' || fail "cache-to scope is not per arch"
ok "(neg) cache scopes distinct from egret-backend-demo and per arch"
echo "ALL OK"
