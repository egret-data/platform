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
    case "$1" in
      port)
        if [[ "${3:-}" == "8080" ]]; then
          if [[ "${2:-}" == "egret" ]]; then echo "127.0.0.1:41001"; else echo "127.0.0.1:41002"; fi
        fi ;;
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
  unset FAKE_DOCKER_MISSING FAKE_STALE_PROJECT CONFORMANCE_STACK_TIMEOUT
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
has "$FAKE_DOCKER_LOG" 'up -d --wait --wait-timeout 30'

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
lacks "$FAKE_DOCKER_LOG" 'label=com.docker.compose.project=egretconf-proj-$$'

# 6. the real project's scenario: the `seeds:` list under the first step is not another step
eq "steps: nested seeds list is not a step" \
  "$("$SRC/lib/steps" "$PROJECT/scenario.yaml" | wc -l | tr -d ' ')" 2

# 7. drive decisions (terminal failure, collect, sql) with a fake client
if ! python3 "$HERE/test_drive.py" "$SRC"; then
  bad "drive unit tests"
else
  ok "drive unit tests"
fi

printf '\nstack/drive tests: %d passed, %d failed\n' "$PASS" "$FAIL"
(( FAIL == 0 ))
