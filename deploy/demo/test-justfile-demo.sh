#!/usr/bin/env bash
# Tests the one-command demo in justfile and the demo compose files.
# No containers and no pulls: just --dry-run, docker compose config, and a fake docker on PATH.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
JUST="${JUST:-just}"
DEMO_TAG_VALUE="$(cat "$ROOT/deploy/demo/DEMO_TAG")"

WORK="$(mktemp -d /tmp/egret-test-justfile-demo-XXXXXX)"
cleanup() { rm -rf "$WORK"; }
trap cleanup EXIT

passes=0
failures=0
ok() { printf 'PASS: %s\n' "$1"; passes=$((passes + 1)); }
bad() {
  printf 'FAIL: %s\n' "$1" >&2
  failures=$((failures + 1))
}
assert_contains() { # name haystack needle
  case "$2" in
    *"$3"*) ok "$1" ;;
    *) bad "$1"; printf '  missing %q in:\n%s\n' "$3" "$2" >&2 ;;
  esac
}
assert_not_contains() { # name haystack needle
  case "$2" in
    *"$3"*) bad "$1"; printf '  unexpected %q in:\n%s\n' "$3" "$2" >&2 ;;
    *) ok "$1" ;;
  esac
}
assert_eq() { # name expected actual
  if [ "$2" = "$3" ]; then ok "$1"; else
    bad "$1"
    printf '  expected: %q\n  actual:   %q\n' "$2" "$3" >&2
  fi
}
line_of() { # text needle -> first 1-based line number, or empty
  local n
  n=$(grep -nF -- "$2" <<<"$1" | head -1 | cut -d: -f1 || true)
  printf '%s' "$n"
}
line_after() { # text needle -> lines containing needle and not "deprecated"
  grep -F -- "$2" <<<"$1" | grep -vF -- "deprecated" || true
}

dry() {
  (cd "$ROOT" && "$JUST" --justfile "$ROOT/justfile" --dry-run "$@") 2>&1 || true
}

# ---- 1. demo-up: preflight first, GHCR images + dbt, no --build, DEMO_TAG default ----
out=$(dry demo-up)
pre_line=$(line_of "$out" "deploy/demo/preflight.sh")
up_line_no=$(line_of "$out" " up -d")
if [ -n "$pre_line" ] && [ -n "$up_line_no" ] && [ "$pre_line" -lt "$up_line_no" ]; then
  ok "demo-up runs preflight before compose"
else
  bad "demo-up runs preflight before compose (preflight line=$pre_line, compose line=$up_line_no)"
fi
up_line=$(grep -F -- " up -d" <<<"$out" | head -1 || true)
assert_contains "demo-up uses demo.yml" "$up_line" "-f deploy/docker-compose.demo.yml"
assert_contains "demo-up uses demo.ghcr.yml" "$up_line" "-f deploy/docker-compose.demo.ghcr.yml"
assert_contains "demo-up uses demo-dbt.yml" "$up_line" "-f deploy/docker-compose.demo-dbt.yml"
assert_not_contains "demo-up does not pass --build" "$out" "--build"
assert_contains "demo-up sets EGRET_TAG" "$up_line" "EGRET_TAG="
assert_contains "demo-up reads deploy/demo/DEMO_TAG" "$out" "deploy/demo/DEMO_TAG"
wait_line=$(line_of "$out" "deploy/demo/wait.sh")
seed_line=$(line_of "$out" "deploy/demo/seed.sh")
seed_dbt_line=$(line_of "$out" "deploy/demo/seed-dbt.sh")
if [ -n "$up_line_no" ] && [ -n "$wait_line" ] && [ "$up_line_no" -lt "$wait_line" ]; then
  ok "demo-up waits after compose"
else
  bad "demo-up waits after compose"
fi
if [ -n "$wait_line" ] && [ -n "$seed_line" ] && [ "$wait_line" -lt "$seed_line" ] && [ -n "$seed_dbt_line" ] && [ "$seed_line" -lt "$seed_dbt_line" ]; then
  ok "demo-up seeds then seeds dbt"
else
  bad "demo-up seeds then seeds dbt"
fi

# ---- 2. resolved config: every GHCR service is a published image with no build and pull_policy always ----
cfg=$(cd "$ROOT" && EGRET_TAG=0.1.0 docker compose --env-file deploy/demo/demo.env \
  -f deploy/docker-compose.demo.yml \
  -f deploy/docker-compose.demo.ghcr.yml \
  -f deploy/docker-compose.demo-dbt.yml config --format json 2>/dev/null || true)
ghcr_services=$(python3 -c 'import json,sys
d=json.load(sys.stdin)
print(" ".join(sorted(k for k,v in d.get("services",{}).items() if str(v.get("image","")).startswith("ghcr.io/egret-data/"))))' <<<"$cfg" 2>/dev/null || true)
assert_eq "compose config: GHCR services are egret, frontend, renderer" "egret frontend renderer" "$ghcr_services"
assert_eq "compose config: egret image is ghcr demo-dbt" \
  "ghcr.io/egret-data/egret-backend-demo-dbt:0.1.0" \
  "$(python3 -c 'import json,sys
d=json.load(sys.stdin)
print(d["services"]["egret"].get("image",""))' <<<"$cfg" 2>/dev/null || true)"
assert_eq "compose config: frontend image is ghcr frontend" \
  "ghcr.io/egret-data/egret-frontend:0.1.0" \
  "$(python3 -c 'import json,sys
d=json.load(sys.stdin)
print(d["services"]["frontend"].get("image",""))' <<<"$cfg" 2>/dev/null || true)"
assert_eq "compose config: renderer image is ghcr renderer" \
  "ghcr.io/egret-data/egret-renderer:0.1.0" \
  "$(python3 -c 'import json,sys
d=json.load(sys.stdin)
print(d["services"]["renderer"].get("image",""))' <<<"$cfg" 2>/dev/null || true)"
for svc in $ghcr_services; do
  assert_eq "compose config: $svc keeps pull_policy always" "always" \
    "$(python3 -c 'import json,sys
d=json.load(sys.stdin)
print(d["services"][sys.argv[1]].get("pull_policy",""))' "$svc" <<<"$cfg" 2>/dev/null || true)"
  assert_eq "compose config: $svc has no build" "False" \
    "$(python3 -c 'import json,sys
d=json.load(sys.stdin)
print("build" in d["services"][sys.argv[1]])' "$svc" <<<"$cfg" 2>/dev/null || true)"
done
assert_eq "compose config: dbt services are in the stack" "True" \
  "$(python3 -c 'import json,sys
d=json.load(sys.stdin)
print(all(k in d["services"] for k in ("egret","trino-tls","githost-stub","frontend","renderer")))' <<<"$cfg" 2>/dev/null || true)"
assert_eq "compose config: dbt env is in the stack" "true" \
  "$(python3 -c 'import json,sys
d=json.load(sys.stdin)
print(d["services"]["egret"].get("environment",{}).get("EGRET_DBT__ALLOW_DEV_LAUNCHER",""))' <<<"$cfg" 2>/dev/null || true)"

# ---- 3. demo-up-build: source build with dbt target and --build ----
build_out=$(dry demo-up-build)
pre_line=$(line_of "$build_out" "deploy/demo/preflight.sh")
up_line_no=$(line_of "$build_out" " up -d --build")
if [ -n "$pre_line" ] && [ -n "$up_line_no" ] && [ "$pre_line" -lt "$up_line_no" ]; then
  ok "demo-up-build runs preflight before compose"
else
  bad "demo-up-build runs preflight before compose"
fi
build_up=$(grep -F -- " up -d --build" <<<"$build_out" | head -1 || true)
assert_contains "demo-up-build uses demo.yml" "$build_up" "-f deploy/docker-compose.demo.yml"
assert_contains "demo-up-build uses demo-dbt.yml" "$build_up" "-f deploy/docker-compose.demo-dbt.yml"
assert_not_contains "demo-up-build does not use demo.ghcr.yml" "$build_out" "demo.ghcr.yml"
assert_contains "demo-up-build waits" "$build_out" "deploy/demo/wait.sh"
assert_contains "demo-up-build seeds" "$build_out" "deploy/demo/seed.sh"
assert_contains "demo-up-build seeds dbt" "$build_out" "deploy/demo/seed-dbt.sh"

build_cfg=$(cd "$ROOT" && docker compose --env-file deploy/demo/demo.env \
  -f deploy/docker-compose.demo.yml \
  -f deploy/docker-compose.demo-dbt.yml config --format json 2>/dev/null || true)
assert_eq "compose config: source build targets demo-dbt" "demo-dbt" \
  "$(python3 -c 'import json,sys
d=json.load(sys.stdin)
print(d["services"]["egret"].get("build",{}).get("target",""))' <<<"$build_cfg" 2>/dev/null || true)"
assert_eq "compose config: source build image is the local egret-dbt" "egret-demo-egret-dbt:dev" \
  "$(python3 -c 'import json,sys
d=json.load(sys.stdin)
print(d["services"]["egret"].get("image",""))' <<<"$build_cfg" 2>/dev/null || true)"

# The demo-dbt image puts dbt's python first on PATH, so a bare name starts Data Apps in the wrong
# environment (#1359). Checked on both stacks, as resolved.
pod_program() { # resolved config json -> first word of the Data App pod command
  python3 -c '
import json, sys
env = json.load(sys.stdin)["services"]["egret"]["environment"]
print(json.loads(env["EGRET_APPS__POD__COMMAND"])[0])' <<<"$1" 2>/dev/null || true
}
for stack in "published images:$cfg" "source build:$build_cfg"; do
  program=$(pod_program "${stack#*:}")
  case "$program" in
    /*) ok "compose config: ${stack%%:*} starts Data App pods with an absolute path" ;;
    *) bad "compose config: ${stack%%:*} starts Data App pods with '$program', not an absolute path" ;;
  esac
done

# ---- 4. demo-down / demo-reset include the dbt file ----
down_out=$(dry demo-down)
reset_out=$(dry demo-reset)
assert_contains "demo-down includes demo-dbt.yml" "$down_out" "-f deploy/docker-compose.demo-dbt.yml"
assert_contains "demo-down still runs down" "$down_out" "down"
assert_not_contains "demo-down has no down -v" "$down_out" "down -v"
assert_contains "demo-reset includes demo-dbt.yml" "$reset_out" "-f deploy/docker-compose.demo-dbt.yml"
assert_contains "demo-reset runs down -v" "$reset_out" "down -v"
compose_lines=$(grep -F "docker compose" <<<"$reset_out" || true)
if [ -n "$compose_lines" ] && ! grep -qF -v "deploy/docker-compose.demo-dbt.yml" <<<"$compose_lines"; then
  ok "demo-reset: every compose call includes demo-dbt.yml"
else
  bad "demo-reset: every compose call includes demo-dbt.yml"
fi

# ---- 4b. demo-logs includes the dbt compose file so dbt services are known ----
logs_out=$(dry demo-logs githost-stub)
assert_contains "demo-logs includes demo-dbt.yml" "$logs_out" "-f deploy/docker-compose.demo-dbt.yml"
assert_contains "demo-logs passes the service" "$logs_out" "logs -f githost-stub"

# ---- 5. deprecated aliases print the pointer and run the new recipe ----
check_alias() { # old new
  local old=$1 new=$2 a_out el el_run
  a_out=$(dry "$old")
  assert_contains "$old prints deprecation for $new" "$a_out" "deprecated: use just $new"
  el=$(line_of "$a_out" "deprecated: use just $new")
  el_run=$(grep -nF -- "just $new" <<<"$a_out" | grep -vF -- "deprecated" | head -1 | cut -d: -f1 || true)
  if [ -n "$el" ] && [ -n "$el_run" ] && [ "$el" -lt "$el_run" ]; then
    ok "$old runs just $new after the deprecation"
  else
    bad "$old runs just $new after the deprecation"
  fi
}
check_alias demo-up-ghcr demo-up
check_alias demo-dbt-up demo-up-build
check_alias demo-dbt-up-ghcr demo-up
check_alias demo-dbt-reset demo-reset

# ---- runtime sandbox: fake docker/df/ss on PATH, stub wait/seed/seed-dbt ----
SBX="$WORK/sbx"
mkdir -p "$SBX/deploy/demo" "$WORK/bin"
cp "$ROOT/justfile" "$SBX/justfile"
cp "$ROOT/deploy/docker-compose.demo.yml" "$ROOT/deploy/docker-compose.demo.ghcr.yml" \
  "$ROOT/deploy/docker-compose.demo-dbt.yml" "$SBX/deploy/"
cp "$ROOT/deploy/demo/DEMO_TAG" "$ROOT/deploy/demo/demo.env" "$ROOT/deploy/demo/preflight.sh" "$SBX/deploy/demo/"
: >"$SBX/.env"

cat >"$WORK/bin/docker" <<'FAKE'
#!/usr/bin/env bash
printf 'docker %s | EGRET_TAG=%s\n' "$*" "${EGRET_TAG:-}" >> "${CALL_LOG:?}"
if [ "${FAKE_DOCKER_DOWN:-0}" = 1 ] && [ "${1:-}" = info ]; then exit 1; fi
case "$*" in
  "info --format {{.MemTotal}}") echo 6442450944 ;;
  "info --format {{.DockerRootDir}}") echo "${FAKE_DOCKER_ROOT:-/data}" ;;
esac
exit 0
FAKE
cat >"$WORK/bin/df" <<'FAKE'
#!/usr/bin/env bash
printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\n'
printf 'fake 999999999 1 999999999 1%% /\n'
FAKE
cat >"$WORK/bin/ss" <<'FAKE'
#!/usr/bin/env bash
exit 0
FAKE
chmod +x "$WORK/bin/docker" "$WORK/bin/df" "$WORK/bin/ss"
for step in wait seed seed-dbt; do
  cat >"$SBX/deploy/demo/$step.sh" <<STUB
#!/usr/bin/env bash
printf '$step\n' >> "\${CALL_LOG:?}"
exit 0
STUB
  chmod +x "$SBX/deploy/demo/$step.sh"
done
chmod +x "$SBX/deploy/demo/preflight.sh"

CALL_LOG="$WORK/calls.log"
run_sbx() { # VAR=val... -- args...
  local envs=() args=()
  while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do envs+=("$1"); shift; done
  shift
  (cd "$SBX" && env PATH="$WORK/bin:$PATH" CALL_LOG="$CALL_LOG" "${envs[@]}" \
    "$JUST" --justfile "$SBX/justfile" "$@")
}

# 6a. demo-up default tag = DEMO_TAG content, preflight first, then compose, wait, seed, seed-dbt
: >"$CALL_LOG"
rc=0
run_sbx -- demo-up >"$WORK/out" 2>"$WORK/err" || rc=$?
assert_eq "demo-up exits 0" 0 "$rc"
log=$(cat "$CALL_LOG")
assert_contains "demo-up uses DEMO_TAG content as EGRET_TAG" "$log" "| EGRET_TAG=$DEMO_TAG_VALUE"
up_line=$(grep -F "compose --env-file deploy/demo/demo.env" <<<"$log" | head -1 || true)
assert_contains "demo-up compose uses demo.yml" "$up_line" "-f deploy/docker-compose.demo.yml"
assert_contains "demo-up compose uses demo.ghcr.yml" "$up_line" "-f deploy/docker-compose.demo.ghcr.yml"
assert_contains "demo-up compose uses demo-dbt.yml" "$up_line" "-f deploy/docker-compose.demo-dbt.yml"
assert_not_contains "demo-up compose does not pass --build" "$up_line" "--build"
info_line=$(grep -nF "docker info" <<<"$log" | head -1 | cut -d: -f1 || true)
up_line_no=$(grep -nF "compose --env-file deploy/demo/demo.env" <<<"$log" | head -1 | cut -d: -f1 || true)
wait_no=$(grep -nF "wait" <<<"$log" | tail -1 | cut -d: -f1 || true)
if [ -n "$info_line" ] && [ -n "$up_line_no" ] && [ "$info_line" -lt "$up_line_no" ] && [ "$up_line_no" -lt "$wait_no" ]; then
  ok "demo-up runtime: preflight before compose before wait"
else
  bad "demo-up runtime: preflight before compose before wait"
fi
assert_contains "demo-up runtime runs seed" "$log" "seed"
assert_contains "demo-up runtime runs seed-dbt" "$log" "seed-dbt"

# 6b. explicit tag wins over DEMO_TAG
: >"$CALL_LOG"
rc=0
run_sbx -- demo-up 1.2.3 >"$WORK/out" 2>"$WORK/err" || rc=$?
log=$(cat "$CALL_LOG")
assert_eq "demo-up with tag exits 0" 0 "$rc"
assert_contains "demo-up with tag uses the given tag" "$log" "| EGRET_TAG=1.2.3"

# 6c. demo-up-build runtime
: >"$CALL_LOG"
rc=0
run_sbx -- demo-up-build >"$WORK/out" 2>"$WORK/err" || rc=$?
log=$(cat "$CALL_LOG")
assert_eq "demo-up-build exits 0" 0 "$rc"
bup_line=$(grep -F "compose --env-file deploy/demo/demo.env" <<<"$log" | head -1 || true)
assert_contains "demo-up-build runtime uses demo.yml" "$bup_line" "-f deploy/docker-compose.demo.yml"
assert_contains "demo-up-build runtime uses demo-dbt.yml" "$bup_line" "-f deploy/docker-compose.demo-dbt.yml"
assert_not_contains "demo-up-build runtime has no ghcr file" "$bup_line" "demo.ghcr.yml"
assert_contains "demo-up-build runtime passes --build" "$bup_line" "--build"
assert_contains "demo-up-build runtime runs seed-dbt" "$log" "seed-dbt"
info_line=$(grep -nF "docker info" <<<"$log" | head -1 | cut -d: -f1 || true)
bup_no=$(grep -nF "compose --env-file deploy/demo/demo.env" <<<"$log" | head -1 | cut -d: -f1 || true)
if [ -n "$info_line" ] && [ -n "$bup_no" ] && [ "$info_line" -lt "$bup_no" ]; then
  ok "demo-up-build runtime: preflight before compose"
else
  bad "demo-up-build runtime: preflight before compose"
fi

# 6d. alias runtime: deprecation on stderr, new recipe still runs
: >"$CALL_LOG"
rc=0
run_sbx -- demo-up-ghcr 1.2.3 >"$WORK/out" 2>"$WORK/err" || rc=$?
err=$(cat "$WORK/err")
log=$(cat "$CALL_LOG")
assert_eq "demo-up-ghcr alias exits 0" 0 "$rc"
assert_contains "demo-up-ghcr prints deprecation" "$err" "deprecated: use just demo-up"
assert_contains "demo-up-ghcr runs demo-up with the tag" "$log" "| EGRET_TAG=1.2.3"

# 6e. demo-dbt-up-ghcr alias passes its tag through to the GHCR stack
: >"$CALL_LOG"
rc=0
run_sbx -- demo-dbt-up-ghcr 1.2.3 >"$WORK/out" 2>"$WORK/err" || rc=$?
err=$(cat "$WORK/err")
log=$(cat "$CALL_LOG")
assert_eq "demo-dbt-up-ghcr alias exits 0" 0 "$rc"
assert_contains "demo-dbt-up-ghcr prints deprecation" "$err" "deprecated: use just demo-up"
assert_contains "demo-dbt-up-ghcr passes the tag through" "$log" "| EGRET_TAG=1.2.3"
ghcr_up=$(grep -F "compose --env-file deploy/demo/demo.env" <<<"$log" | head -1 || true)
assert_not_contains "demo-dbt-up-ghcr does not build" "$ghcr_up" "--build"

# 6f. demo-logs runtime includes the dbt compose file (dbt services are known)
: >"$CALL_LOG"
rc=0
run_sbx -- demo-logs githost-stub >"$WORK/out" 2>"$WORK/err" || rc=$?
log=$(cat "$CALL_LOG")
assert_eq "demo-logs exits 0" 0 "$rc"
logs_line=$(grep -F " logs -f githost-stub" <<<"$log" | head -1 || true)
assert_contains "demo-logs runtime includes demo-dbt.yml" "$logs_line" "-f deploy/docker-compose.demo-dbt.yml"
assert_contains "demo-logs runtime targets the service" "$logs_line" "logs -f githost-stub"

# 7. negative: a bad tag is refused before compose (and before preflight)
for bad_tag in 'bad tag' 'edge;touch pwned' '0.1.0;' '.edge' '-edge'; do
  : >"$CALL_LOG"
  rc=0
  run_sbx -- demo-up "$bad_tag" >"$WORK/out" 2>"$WORK/err" || rc=$?
  err=$(cat "$WORK/err")
  log=$(cat "$CALL_LOG")
  if [ "$rc" -ne 0 ]; then ok "bad tag '$bad_tag' exits nonzero"; else bad "bad tag '$bad_tag' exits nonzero"; fi
  assert_not_contains "bad tag '$bad_tag' does not run compose" "$log" "compose"
  assert_not_contains "bad tag '$bad_tag' does not run preflight" "$log" "docker info"
  assert_contains "bad tag '$bad_tag' is reported" "$err" "invalid tag"
done

# 8. negative: EGRET_DEMO_SKIP_PREFLIGHT=1 skips only preflight
: >"$CALL_LOG"
rc=0
run_sbx EGRET_DEMO_SKIP_PREFLIGHT=1 -- demo-up 1.2.3 >"$WORK/out" 2>"$WORK/err" || rc=$?
log=$(cat "$CALL_LOG")
assert_eq "skip preflight exits 0" 0 "$rc"
assert_contains "skip preflight still composes" "$log" "compose --env-file deploy/demo/demo.env"
assert_contains "skip preflight still passes tag" "$log" "| EGRET_TAG=1.2.3"
assert_contains "skip preflight still seeds" "$log" "seed"
assert_contains "skip preflight still seeds dbt" "$log" "seed-dbt"
assert_not_contains "skip preflight calls no docker info" "$log" "docker info"
assert_not_contains "skip preflight calls no compose version" "$log" "compose version"

# 9. negative: a failed preflight blocks compose and keeps its stderr message
: >"$CALL_LOG"
rc=0
run_sbx FAKE_DOCKER_DOWN=1 -- demo-up 1.2.3 >"$WORK/out" 2>"$WORK/err" || rc=$?
err=$(cat "$WORK/err")
log=$(cat "$CALL_LOG")
if [ "$rc" -ne 0 ]; then ok "failed preflight fails demo-up"; else bad "failed preflight fails demo-up"; fi
assert_contains "failed preflight message is not swallowed" "$err" "preflight: Docker is not running. Start Docker and retry."
assert_not_contains "failed preflight does not run compose" "$log" "compose --env-file"

# 10. no stale old recipe names outside the deprecated aliases and historical docs
old_names='demo-dbt-up|demo-dbt-reset|demo-up-ghcr'
list="$WORK/tracked-files"
if ! (cd "$ROOT" && git ls-files) >"$list"; then
  bad "old recipe name guard: git ls-files failed"
elif [[ ! -s "$list" ]]; then
  bad "old recipe name guard: git ls-files returned no files"
else
  files=()
  while IFS= read -r f; do
    case "$f" in
      justfile|deploy/demo/test-justfile-demo.sh|docs/en/guides/demo-stack.md) continue ;;
      docs/en/reviews/*|docs/en/plans/*|docs/en/specs/*|docs/superpowers/specs/2026-10-22-ghcr-images.md) continue ;;
    esac
    files+=("$f")
  done <"$list"
  grep_rc=0
  stale=$(cd "$ROOT" && grep -nHEI "$old_names" -- "${files[@]}" 2>&1) || grep_rc=$?
  if [ "$grep_rc" -ge 2 ]; then
    bad "old recipe name guard: grep failed (exit $grep_rc)"
    printf '%s\n' "$stale" >&2
  elif [ -n "$stale" ]; then
    bad "no stale old recipe names outside deprecated aliases and historical docs"
    printf '%s\n' "$stale" >&2
  else
    ok "no stale old recipe names outside deprecated aliases and historical docs"
  fi
fi

printf '\n%d passed, %d failed\n' "$passes" "$failures"
[ "$failures" -eq 0 ]
