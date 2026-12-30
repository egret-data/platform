#!/usr/bin/env bash
# Tests for lib/stack and lib/drive (no Docker, no Egret).
#   run-stack-drive-tests.sh [harness-dir]   harness-dir defaults to tests/conformance of this repo
set -uo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
SRC="${1:-$(cd "$HERE/../.." && pwd)}"
STACK="$SRC/lib/stack"
PROJECT="$SRC/projects/basic_cosmos_dag"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/conformance-stack-tests.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

PASS=0
FAIL=0
ok() { printf 'PASS  %s\n' "$1"; PASS=$((PASS + 1)); }
bad() { printf 'FAIL  %s\n' "$1" >&2; FAIL=$((FAIL + 1)); }
eq() { if [[ "$2" == "$3" ]]; then ok "$1"; else bad "$1 (wanted '$3', got '$2')"; fi; }
has() { if grep -q -- "$2" "$1" 2>/dev/null; then ok "$1"; else bad "$1 (missing '$2')"; fi; }
lacks() { if grep -q -- "$2" "$1" 2>/dev/null; then bad "$1 (unexpected '$2')"; else ok "$1"; fi; }

# A docker stand-in: records every call, answers the few queries lib/stack makes.
mkdir -p "$WORK/bin"
cat >"$WORK/bin/docker" <<'FAKE'
#!/usr/bin/env bash
printf '%s\n' "$*" >>"$FAKE_DOCKER_LOG"
case "$1" in
  image)
    [[ -n "${FAKE_DOCKER_MISSING:-}" && "$3" == "$FAKE_DOCKER_MISSING" ]] && exit 1
    exit 0 ;;
  run)
    [[ -n "${FAKE_DOCKER_EMPTY_CA:-}" ]] && exit 0
    echo "-----BEGIN CERTIFICATE-----"
    echo "FAKECA"
    echo "-----END CERTIFICATE-----"
    exit 0 ;;
  ps)
    if [[ " $* " == *" label=egret.io/conformance=1 "* && -n "${FAKE_STALE_PROJECT:-}" ]]; then
      printf '%s\n' "$FAKE_STALE_PROJECT"
    fi
    exit 0 ;;
  volume|network)
    exit 0 ;;
  compose)
    shift
    while [[ $# -gt 0 ]]; do
      case "$1" in
        -p|-f) shift 2 ;;
        *) break ;;
      esac
    done
    if [[ "${1:-}" == "up" && -n "${FAKE_COMPOSE_UP_FAIL:-}" ]]; then
      echo "simulated compose up failure: starrocks never became healthy" >&2
      exit 1
    fi
    case "$1" in
      port)
        if [[ "${3:-}" == "8080" ]]; then
          if [[ "${2:-}" == "egret" ]]; then echo "127.0.0.1:41001"; else echo "127.0.0.1:41002"; fi
        fi ;;
      logs)
        [[ -n "${FAKE_COMPOSE_UP_FAIL:-}" ]] &&
          echo "simulated compose up failure: starrocks never became healthy" ;;
      *) ;;
    esac
    exit 0 ;;
esac
exit 0
FAKE
chmod +x "$WORK/bin/docker"

setup() {
  rm -rf "$WORK/out"
  mkdir -p "$WORK/out"
  export FAKE_DOCKER_LOG="$WORK/docker.log"
  : >"$FAKE_DOCKER_LOG"
  export PATH="$WORK/bin:$PATH"
  export CONFORMANCE_STACK="egretconf-proj-$$"
  export CONFORMANCE_PROJECT="proj"
  export CONFORMANCE_PROJECT_DIR="$PROJECT"
  export CONFORMANCE_OUT_DIR="$WORK/out"
  export CONFORMANCE_SCHEMA_PREFIX="conf_proj_$$"
  # Keep a mis-directed clone (mutation C2-10: own dbt dir cloned) from hitting the network for
  # minutes: the timeout turns it into a fast clone failure the tests can kill.
  export CONFORMANCE_SOURCE_TIMEOUT=5
  unset FAKE_DOCKER_MISSING FAKE_DOCKER_EMPTY_CA FAKE_STALE_PROJECT FAKE_COMPOSE_UP_FAIL \
    CONFORMANCE_STACK_TIMEOUT CONFORMANCE_ENGINE CONFORMANCE_STARROCKS_IMAGE
}

# 1. up: compose file, seed repo, no fixed host ports, stack.env
setup
CONFORMANCE_STACK_TIMEOUT=30 "$STACK" up >"$WORK/up.out" 2>&1
eq "up: exits 0" "$?" 0
has "$WORK/out/stack/docker-compose.yml" "egret-demo-egret-dbt:dev"
has "$WORK/out/stack/docker-compose.yml" '127.0.0.1::8080'
eq "up: no fixed host port" "$(grep -c 'ports:' "$WORK/out/stack/docker-compose.yml")" 2
has "$WORK/out/stack/docker-compose.yml" 'egret.io/conformance: "1"'
has "$WORK/out/stack/docker-compose.yml" 'subprocess'
has "$WORK/out/stack/seed/conformance__proj/dbt_project.yml" 'name: .jaffle_shop.'
has "$WORK/out/stack/seed/conformance__proj/pipelines/proj.yml" 'dbt.build'
has "$WORK/out/stack/stack.env" 'EGRET_BASE_URL=http://127.0.0.1:41001'
has "$WORK/out/stack/stack.env" 'TRINO_BASE_URL=http://127.0.0.1:41002'
has "$WORK/out/stack/stack.env" 'CONFORMANCE_ENGINE=trino'
has "$FAKE_DOCKER_LOG" 'up -d --wait --wait-timeout 30'
has "$WORK/out/stack/githost-stub.crt" 'BEGIN CERTIFICATE'
has "$WORK/out/stack/docker-compose.yml" 'GIT_SSL_CAINFO: /tmp/githost-stub.crt'
# A Trino project provisions no StarRocks container and needs no StarRocks image.
lacks "$WORK/out/stack/docker-compose.yml" 'egret-starrocks-allin1'
lacks "$WORK/out/stack/docker-compose.yml" 'starrocks: {'
lacks "$FAKE_DOCKER_LOG" 'egret-starrocks'

# 2. down: removes the volumes with the containers
: >"$FAKE_DOCKER_LOG"
"$STACK" down >"$WORK/down.out" 2>&1
eq "down: exits 0" "$?" 0
has "$FAKE_DOCKER_LOG" 'down -v --remove-orphans'

# 3. a missing image is provision failure, before anything is started
setup
FAKE_DOCKER_MISSING="egret-demo-egret-dbt:dev" "$STACK" up >"$WORK/missing.out" 2>&1
eq "missing image: exit 5" "$?" 5
has "$WORK/missing.out" 'missing'
lacks "$FAKE_DOCKER_LOG" 'up -d --wait'

# 3b. an empty extracted git host certificate is refused, before anything is started
setup
FAKE_DOCKER_EMPTY_CA=1 "$STACK" up >"$WORK/empty-ca.out" 2>&1
eq "empty extracted CA: exit 5" "$?" 5
has "$WORK/empty-ca.out" 'is empty'
lacks "$FAKE_DOCKER_LOG" 'up -d --wait'

# 4. a stack whose run pid is gone is removed by label, never a live one
setup
FAKE_STALE_PROJECT="egretconf-proj-999999" "$STACK" down >/dev/null 2>&1 || true
: >"$FAKE_DOCKER_LOG"
FAKE_STALE_PROJECT="egretconf-proj-999999" "$STACK" up >/dev/null 2>&1
eq "stale stack: up still exits 0" "$?" 0
has "$FAKE_DOCKER_LOG" 'label=com.docker.compose.project=egretconf-proj-999999'
has "$FAKE_DOCKER_LOG" 'volume ls'
has "$FAKE_DOCKER_LOG" 'network ls'

# 5. the stack of this very run (its pid is alive) is not swept
setup
: >"$FAKE_DOCKER_LOG"
FAKE_STALE_PROJECT="$CONFORMANCE_STACK" "$STACK" up >/dev/null 2>&1
lacks "$FAKE_DOCKER_LOG" "label=com.docker.compose.project=$CONFORMANCE_STACK"

# 5b. another labelled stack whose run pid is alive is not swept either
setup
sleep 60 &
live=$!
: >"$FAKE_DOCKER_LOG"
FAKE_STALE_PROJECT="egretconf-proj-$live" "$STACK" up >/dev/null 2>&1
eq "live stack: up still exits 0" "$?" 0
lacks "$FAKE_DOCKER_LOG" "label=com.docker.compose.project=egretconf-proj-$live"
kill "$live" 2>/dev/null || true
wait "$live" 2>/dev/null || true

# 5c. a labelled stack with a foreign prefix is not swept (even with a dead pid)
setup
: >"$FAKE_DOCKER_LOG"
FAKE_STALE_PROJECT="egretconf-other-999999" "$STACK" up >/dev/null 2>&1
lacks "$FAKE_DOCKER_LOG" 'label=com.docker.compose.project=egretconf-other-999999'

# 5d. a prefix that merely starts the same way (basic vs basic-cosmos-dag) is not swept
setup
CONFORMANCE_PROJECT="basic" CONFORMANCE_STACK="egretconf-basic-$$" \
  FAKE_STALE_PROJECT="egretconf-basic-cosmos-dag-999999" "$STACK" up >/dev/null 2>&1
lacks "$FAKE_DOCKER_LOG" 'label=com.docker.compose.project=egretconf-basic-cosmos-dag-999999'

# 5e. an uppercase/mixed project name still sweeps its dead stack (same slug as run.sh)
setup
CONFORMANCE_PROJECT="Proj-X" CONFORMANCE_STACK="egretconf-proj-x-$$" \
  FAKE_STALE_PROJECT="egretconf-proj-x-999999" "$STACK" up >/dev/null 2>&1
eq "mixed-case project: up exits 0" "$?" 0
has "$FAKE_DOCKER_LOG" 'label=com.docker.compose.project=egretconf-proj-x-999999'

# 6b. a StarRocks project starts the patched all-in-one image, health-gated, TLS-enabled,
# with no fixed host ports and no Trino services.
setup
STARROCKS_PROJECT="$SRC/projects/starrocks_jaffle_shop"
CONFORMANCE_STACK_TIMEOUT=30 CONFORMANCE_PROJECT="starrocks_jaffle_shop" \
  CONFORMANCE_PROJECT_DIR="$STARROCKS_PROJECT" \
  CONFORMANCE_STACK="egretconf-starrocks-jaffle-shop-$$" \
  CONFORMANCE_SCHEMA_PREFIX="conf_sr_$$" \
  "$STACK" up >"$WORK/sr-up.out" 2>&1
eq "starrocks up: exits 0" "$?" 0
SR_COMPOSE="$WORK/out/stack/docker-compose.yml"
has "$SR_COMPOSE" 'ghcr.io/egret-data/egret-starrocks-allin1:4.2.0-egret.2'
lacks "$SR_COMPOSE" 'starrocks/allin1-ubuntu'
has "$SR_COMPOSE" 'starrocks: { condition: service_healthy }'
has "$SR_COMPOSE" 'mysql -h127.0.0.1 -P9030 -uroot -e'
has "$SR_COMPOSE" 'EGRET_CATALOG__PUBLIC_URL: http://egret:8080'
has "$SR_COMPOSE" 'conformance-ssl.conf'
lacks "$SR_COMPOSE" 'trino-demo'
lacks "$SR_COMPOSE" 'trino-tls'
# Only the Egret service publishes a dynamic port; StarRocks publishes no fixed host port.
eq "starrocks: only one ports block (egret)" "$(grep -c 'ports:' "$SR_COMPOSE")" 1
lacks "$SR_COMPOSE" '9030:'
lacks "$SR_COMPOSE" '8030:'
has "$WORK/out/stack/stack.env" 'CONFORMANCE_ENGINE=starrocks'
has "$WORK/out/stack/stack.env" 'STARROCKS_ENGINE_HOST=starrocks'
has "$WORK/out/stack/stack.env" 'STARROCKS_TLS_CERT_FILE='
lacks "$WORK/out/stack/stack.env" 'TRINO_BASE_URL'
[[ -s "$WORK/out/stack/starrocks/cert.pem" ]] && ok "starrocks TLS certificate generated" ||
  bad "starrocks TLS certificate missing"
[[ -s "$WORK/out/stack/starrocks/keystore.p12" ]] && ok "starrocks TLS keystore generated" ||
  bad "starrocks TLS keystore missing"
has "$WORK/out/stack/starrocks/ssl.conf" 'ssl_keystore_location'
has "$WORK/out/stack/starrocks/ssl.conf" 'storage_usage_soft_limit_percent = 99'
has "$WORK/out/stack/starrocks/ssl.conf" 'storage_usage_hard_limit_percent = 100'
has "$WORK/out/stack/starrocks/ssl.conf" 'storage_usage_soft_limit_reserve_bytes = 0'
has "$WORK/out/stack/starrocks/ssl.conf" 'storage_usage_hard_limit_reserve_bytes = 0'
has "$WORK/sr-up.out" 'starrocks allin1 (healthy)'
lacks "$FAKE_DOCKER_LOG" 'trino'

# 6c. a StarRocks engine that never becomes healthy makes stack up red (exit 5) and
# dumps the compose logs for the named failure.
setup
: >"$FAKE_DOCKER_LOG"
FAKE_COMPOSE_UP_FAIL=1 CONFORMANCE_ENGINE=starrocks CONFORMANCE_STACK_TIMEOUT=30 \
  "$STACK" up >"$WORK/sr-unhealthy.out" 2>&1
eq "starrocks unhealthy: exit 5" "$?" 5
has "$WORK/sr-unhealthy.out" 'could not be started'
has "$WORK/out/stack/stack.log" 'simulated compose up failure'
has "$FAKE_DOCKER_LOG" 'up -d --wait --wait-timeout 30'

# 6d. a missing StarRocks image is refused before anything starts, and an unknown engine is
# a usage error before any stack command.
setup
: >"$FAKE_DOCKER_LOG"
FAKE_DOCKER_MISSING="ghcr.io/egret-data/egret-starrocks-allin1:4.2.0-egret.2@sha256:36ea422833129de30346da5af1b4ab0804b0d0724f5cfe265c8bc44a213605a0" \
  CONFORMANCE_ENGINE=starrocks "$STACK" up >"$WORK/sr-missing.out" 2>&1
eq "starrocks missing image: exit 5" "$?" 5
lacks "$FAKE_DOCKER_LOG" 'up -d --wait'
setup
: >"$FAKE_DOCKER_LOG"
CONFORMANCE_ENGINE="duckdb" "$STACK" up >"$WORK/unknown-engine.out" 2>&1
eq "unknown engine: stack refuses (exit 2)" "$?" 2
has "$WORK/unknown-engine.out" "unknown engine 'duckdb'"
lacks "$FAKE_DOCKER_LOG" 'up -d --wait'

# 6. lock-only project: clone the pinned SHA (also after upstream HEAD moved), overlay for dbt 1.10
source_repo="$WORK/source-repo"
mkdir -p "$source_repo/dbt/models" "$source_repo/dbt/seeds" "$source_repo/dbt/macros"
cat >"$source_repo/dbt/dbt_project.yml" <<'YAML'
name: demo_dwh
require-dbt-version: [">=1.11.0", "<1.12.0"]
YAML
echo 'packages: []' >"$source_repo/dbt/packages.yml"
echo 'packages: []' >"$source_repo/dbt/package-lock.yml"
echo '-- pinned model' >"$source_repo/dbt/models/dim_date.sql"
git -C "$source_repo" init -q -b main
git -C "$source_repo" -c user.name=test -c user.email=test@example.invalid add -A
git -C "$source_repo" -c user.name=test -c user.email=test@example.invalid commit -q -m pinned
pinned_sha="$(git -C "$source_repo" rev-parse HEAD)"
echo '-- moved HEAD' >"$source_repo/dbt/models/dim_date.sql"
git -C "$source_repo" -c user.name=test -c user.email=test@example.invalid commit -qam moved

lockproj="$WORK/lockproj"
mkdir -p "$lockproj/egret"
cat >"$lockproj/source.lock" <<LOCK
repository: $source_repo
commit: $pinned_sha
dbt_project: dbt
LOCK
printf 'name: lockproj\nsteps:\n  - id: a\n    type: dbt.build\n' >"$lockproj/egret/pipeline.yaml"
setup
export CONFORMANCE_PROJECT="lockproj" CONFORMANCE_PROJECT_DIR="$lockproj"
export CONFORMANCE_STACK="egretconf-lockproj-$$" CONFORMANCE_SCHEMA_PREFIX="conf_lockproj_$$"
: >"$FAKE_DOCKER_LOG"
CONFORMANCE_STACK_TIMEOUT=30 "$STACK" up >"$WORK/lockup.out" 2>&1
eq "lock-only up: exits 0" "$?" 0
eq "lock-only up: checked out the pinned SHA, not moved HEAD" \
  "$(git -C "$WORK/out/source" rev-parse HEAD)" "$pinned_sha"
has "$WORK/out/stack/seed/conformance__lockproj/models/dim_date.sql" 'pinned model'
lacks "$WORK/out/stack/seed/conformance__lockproj/models/dim_date.sql" 'moved HEAD'
has "$WORK/out/stack/seed/conformance__lockproj/dbt_project.yml" '>=1.10.0'
[[ ! -e "$lockproj/dbt" ]]; eq "lock-only up: nothing copied into the project" "$?" 0
[[ ! -f "$WORK/out/stack/seed/conformance__lockproj/packages.yml" ]]
eq "lock-only up: unvendored packages.yml removed by the overlay" "$?" 0
[[ ! -f "$WORK/out/stack/seed/conformance__lockproj/package-lock.yml" ]]
eq "lock-only up: package-lock.yml removed too" "$?" 0
has "$WORK/out/stack/seed/conformance__lockproj/pipelines/lockproj.yml" 'dbt.build'
has "$FAKE_DOCKER_LOG" 'up -d --wait --wait-timeout 30'

# 6b. missing / malformed / unreachable pin exits 3 before any stack is started
lock_case() { # lock_case <name> <lock-content> <want-exit> [pattern]
  local name="$1" content="$2" want="$3" pattern="${4:-}"
  setup
  local p="$WORK/$name"
  mkdir -p "$p/egret"
  printf '%s' "$content" >"$p/source.lock"
  export CONFORMANCE_PROJECT="$name" CONFORMANCE_PROJECT_DIR="$p"
  export CONFORMANCE_STACK="egretconf-$name-$$" CONFORMANCE_SCHEMA_PREFIX="conf_${name}_$$"
  : >"$FAKE_DOCKER_LOG"
  "$STACK" up >"$WORK/$name.out" 2>&1
  local rc=$?
  eq "$name: exit $want" "$rc" "$want"
  lacks "$FAKE_DOCKER_LOG" 'up -d --wait'
  if [[ -n "$pattern" ]]; then has "$WORK/$name.out" "$pattern"; fi
}
lock_case missing-sha "repository: $source_repo
" 3 'source'
lock_case bad-sha "repository: $source_repo
commit: not-a-sha
" 3 'source'
lock_case unreachable-sha "repository: $source_repo
commit: 0000000000000000000000000000000000000000
dbt_project: dbt
" 3 'not reachable'
lock_case clone-fails "repository: $WORK/does-not-exist.git
commit: $pinned_sha
dbt_project: dbt
" 5 'source: clone'
lock_case missing-source-dir "repository: $source_repo
commit: $pinned_sha
dbt_project: nope
" 3 'missing'
lock_case escape-dbt-path "repository: $source_repo
commit: $pinned_sha
dbt_project: ../evil
" 3 'may not leave the checkout'

# 6b-own-dbt. a project that ships its own dbt/ tree is used as-is (no source.lock is needed),
# and a leftover .git directory is not copied into the seed repo.
ownproj="$WORK/ownproj"
mkdir -p "$ownproj/dbt/models" "$ownproj/dbt/.git" "$ownproj/egret"
echo 'name: ownproj' >"$ownproj/dbt/dbt_project.yml"
echo '-- own model' >"$ownproj/dbt/models/customers.sql"
echo 'gitdir: leaked' >"$ownproj/dbt/.git/config"
printf 'name: ownproj\nsteps:\n  - id: a\n    type: dbt.build\n' >"$ownproj/egret/pipeline.yaml"
setup
export CONFORMANCE_PROJECT="ownproj" CONFORMANCE_PROJECT_DIR="$ownproj"
export CONFORMANCE_STACK="egretconf-ownproj-$$" CONFORMANCE_SCHEMA_PREFIX="conf_ownproj_$$"
CONFORMANCE_STACK_TIMEOUT=30 "$STACK" up >"$WORK/ownup.out" 2>&1
eq "own-dbt up: exits 0 without source.lock" "$?" 0
has "$WORK/out/stack/seed/conformance__ownproj/models/customers.sql" 'own model'
[[ ! -e "$WORK/out/stack/seed/conformance__ownproj/.git" ]]
eq "own-dbt up: leftover .git not seeded" "$?" 0

# 6b-head. a checkout whose HEAD does not match the pinned SHA is refused (exit 3).
git_bin="$(command -v git)"
mkdir -p "$WORK/badhead-bin"
cat >"$WORK/badhead-bin/git" <<SH
#!/usr/bin/env bash
if [[ "\$1" == "-C" && "\$3" == "rev-parse" && "\$4" == "HEAD" ]]; then
  echo "0000000000000000000000000000000000000000"
  exit 0
fi
exec "$git_bin" "\$@"
SH
chmod +x "$WORK/badhead-bin/git"
setup
export CONFORMANCE_PROJECT="lockproj" CONFORMANCE_PROJECT_DIR="$lockproj"
export CONFORMANCE_STACK="egretconf-lockproj-$$" CONFORMANCE_SCHEMA_PREFIX="conf_lockproj_$$"
: >"$FAKE_DOCKER_LOG"
PATH="$WORK/badhead-bin:$PATH" CONFORMANCE_STACK_TIMEOUT=30 "$STACK" up >"$WORK/head-mismatch.out" 2>&1
eq "head mismatch after checkout: exit 3" "$?" 3
has "$WORK/head-mismatch.out" 'instead of pinned commit'
lacks "$FAKE_DOCKER_LOG" 'up -d --wait'

# 6c. the real project's scenario: the `seeds:` list under the first step is not another step
eq "steps: nested seeds list is not a step" \
  "$("$SRC/lib/steps" "$PROJECT/scenario.yaml" | wc -l | tr -d ' ')" 2
cat >"$WORK/scenario-select.yaml" <<'YAML'
name: sel
engine: trino
dbt_version: "1.10"
steps:
  - id: build
    action: run
    select: dim_date
ignored_columns: {}
YAML
eq "steps: select is emitted as the fourth field" \
  "$("$SRC/lib/steps" "$WORK/scenario-select.yaml" | awk -F '\t' '{print $4}')" "dim_date"

# 6b. g2_dataset_conditions: scenario steps, multiple pipelines seeded, compose unchanged.
G2="$SRC/projects/g2_dataset_conditions"
eq "g2 scenario: eight steps" \
  "$("$SRC/lib/steps" "$G2/scenario.yaml" | wc -l | tr -d ' ')" 8
setup
CONFORMANCE_PROJECT_DIR="$G2" "$STACK" print-compose >"$WORK/g2-compose.yml" 2>/dev/null
has "$WORK/out/stack/seed/conformance__proj/pipelines/produce_a.yml" 'name: produce_a'
has "$WORK/out/stack/seed/conformance__proj/pipelines/produce_b.yml" 'name: produce_b'
has "$WORK/out/stack/seed/conformance__proj/pipelines/produce_c.yml" 'name: produce_c'
has "$WORK/out/stack/seed/conformance__proj/pipelines/consumer.yml" 'name: consumer'
setup
"$STACK" print-compose >"$WORK/basic-compose.yml" 2>/dev/null
if cmp -s "$WORK/g2-compose.yml" "$WORK/basic-compose.yml"; then
  ok "g2 compose file is unchanged from the Trino default"
else
  bad "g2 compose file differs from the Trino default"
fi

# 9. images the CI build step must pull/build before run.sh, without starting the demo stack.
setup
out="$(env -u CONFORMANCE_STACK -u CONFORMANCE_PROJECT -u CONFORMANCE_OUT_DIR \
  -u CONFORMANCE_SCHEMA_PREFIX CONFORMANCE_PROJECT_DIR="$PROJECT" "$STACK" base-images 2>&1)"
eq "base-images: trino" "$out" $'postgres:16\ntrinodb/trino:483@sha256:db58cc93e593a2706553745f276bb119c9810e69918be56ecde088ba7ccb0534'
out="$(env -u CONFORMANCE_STACK -u CONFORMANCE_PROJECT -u CONFORMANCE_OUT_DIR \
  -u CONFORMANCE_SCHEMA_PREFIX CONFORMANCE_PROJECT_DIR="$PROJECT" CONFORMANCE_ENGINE=starrocks \
  "$STACK" base-images 2>&1)"
eq "base-images: starrocks" "$out" $'postgres:16\nghcr.io/egret-data/egret-starrocks-allin1:4.2.0-egret.2@sha256:36ea422833129de30346da5af1b4ab0804b0d0724f5cfe265c8bc44a213605a0'
if grep -q 'egret-demo-' <<<"$out"; then bad "base-images: built images listed"; else ok "base-images: built images omitted"; fi

CI="$SRC/ci-build-images.sh"
ci_env=(env -u CONFORMANCE_STACK -u CONFORMANCE_PROJECT -u CONFORMANCE_PROJECT_DIR \
  -u CONFORMANCE_OUT_DIR -u CONFORMANCE_SCHEMA_PREFIX -u CONFORMANCE_ENGINE PATH="$WORK/bin:$PATH")
setup
: >"$FAKE_DOCKER_LOG"
"${ci_env[@]}" "$CI" basic_cosmos_dag >"$WORK/ci-trino.out" 2>&1
eq "ci-build trino: exits 0" "$?" 0
has "$FAKE_DOCKER_LOG" 'pull postgres:16'
has "$FAKE_DOCKER_LOG" 'pull trinodb/trino:483@sha256:db58cc93e593a2706553745f276bb119c9810e69918be56ecde088ba7ccb0534'
has "$FAKE_DOCKER_LOG" 'compose --env-file deploy/demo/demo.env -f deploy/docker-compose.demo.yml -f deploy/docker-compose.demo-dbt.yml build'
has "$FAKE_DOCKER_LOG" 'egret trino-tls githost-stub'
lacks "$FAKE_DOCKER_LOG" ' pull egret-demo'
lacks "$FAKE_DOCKER_LOG" ' up '
setup
: >"$FAKE_DOCKER_LOG"
"${ci_env[@]}" "$CI" starrocks_jaffle_shop >"$WORK/ci-starrocks.out" 2>&1
eq "ci-build starrocks: exits 0" "$?" 0
has "$FAKE_DOCKER_LOG" 'pull ghcr.io/egret-data/egret-starrocks-allin1:4.2.0-egret.2@sha256:36ea422833129de30346da5af1b4ab0804b0d0724f5cfe265c8bc44a213605a0'
lacks "$FAKE_DOCKER_LOG" 'pull trinodb/trino'
has "$FAKE_DOCKER_LOG" 'egret trino-tls githost-stub'
setup
: >"$FAKE_DOCKER_LOG"
"${ci_env[@]}" "$CI" no_such_project >"$WORK/ci-unknown.out" 2>&1
eq "ci-build unknown project: exit 2" "$?" 2
lacks "$FAKE_DOCKER_LOG" 'pull '
lacks "$FAKE_DOCKER_LOG" ' build '

# 7. drive decisions (terminal failure, collect, sql) with a fake client
if ! timeout 60 python3 "$HERE/test_drive.py" "$SRC"; then
  bad "drive unit tests"
else
  ok "drive unit tests"
fi

# 8. g2_dataset_conditions project checks (condition semantics, collect + compare)
if ! timeout 60 python3 "$HERE/test_g2_project.py" "$SRC"; then
  bad "g2 project tests"
else
  ok "g2 project tests"
fi

# 9. golden provenance: every golden was recorded from plain Airflow, compare refuses others
if ! timeout 60 python3 "$HERE/test_golden_provenance.py" "$SRC"; then
  bad "golden provenance tests"
else
  ok "golden provenance tests"
fi

printf '\nstack/drive tests: %d passed, %d failed\n' "$PASS" "$FAIL"
(( FAIL == 0 ))
