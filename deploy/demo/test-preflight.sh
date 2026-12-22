#!/usr/bin/env bash
# Tests for deploy/demo/preflight.sh.
# Each case puts fake docker/df/ss/lsof first on PATH, controlled by FAKE_* env vars.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
PREFLIGHT="$HERE/preflight.sh"
BASH_BIN="${BASH:-/bin/bash}"
ROOT="$(mktemp -d /tmp/bds-preflight-XXXXXX)"
LISTENER_PID=""
cleanup() {
  [ -z "$LISTENER_PID" ] || kill "$LISTENER_PID" 2>/dev/null || true
  rm -rf "$ROOT"
}
trap cleanup EXIT

failures=0
passes=0
skips=0

ok() { printf 'PASS: %s\n' "$1"; passes=$((passes + 1)); }
skip() { printf 'SKIP: %s\n' "$1"; skips=$((skips + 1)); }
bad() {
  printf 'FAIL: %s\n' "$1" >&2
  failures=$((failures + 1))
}
assert_eq() { # name expected actual
  if [ "$2" = "$3" ]; then ok "$1"; else
    bad "$1"
    printf '  expected: %q\n  actual:   %q\n' "$2" "$3" >&2
  fi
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

write_docker() {
  cat > "$1/docker" <<'FAKE'
#!/bin/bash
[ -z "${FAKE_LOG:-}" ] || printf '%s\n' "$*" >> "$FAKE_LOG"
if [ "${FAKE_DOCKER_DOWN:-0}" = 1 ] && [ "${1:-}" = info ]; then
  exit 1
fi
case "$*" in
  "info --format {{.MemTotal}}")
    printf '%s\n' "${FAKE_MEMTOTAL-6442450944}"
    ;;
  "info --format {{.DockerRootDir}}")
    printf '%s\n' "${FAKE_DOCKER_ROOT-/var/lib/docker}"
    ;;
  "info")
    printf 'Server Version: 27.0.0\n'
    ;;
  "compose version")
    [ "${FAKE_COMPOSE_V2:-1}" = 1 ] || exit 1
    printf 'Docker Compose version v2.29.0\n'
    ;;
  *)
    exit 1
    ;;
esac
FAKE
  chmod +x "$1/docker"
}

write_df() {
  cat > "$1/df" <<'FAKE'
#!/bin/bash
[ -z "${FAKE_LOG:-}" ] || printf 'df %s\n' "$*" >> "$FAKE_LOG"
for fail_path in ${FAKE_DF_FAIL_PATHS:-}; do
  case " $* " in
    *" $fail_path "*) exit 1 ;;
  esac
done
if [ -n "${FAKE_DF_EXPECT_PATH:-}" ]; then
  case " $* " in
    *" ${FAKE_DF_EXPECT_PATH} "*) ;;
    *) exit 2 ;;
  esac
fi
avail="${FAKE_AVAIL_KIB:-20971520}"
if [ "${FAKE_DF_MACOS:-0}" = 1 ]; then
  printf '%s\n' "Filesystem 1024-blocks Used Available Capacity iused ifree %iused Mounted on"
  printf '/dev/disk3s1s1 100000000 1000000 %s 5%% 1000 2000 3%% /System/Volumes/Data\n' "$avail"
else
  printf '%s\n' "Filesystem 1024-blocks Used Available Capacity Mounted on"
  printf '/dev/sda1 100000000 1000000 %s 5%% /var/lib/docker\n' "$avail"
fi
FAKE
  chmod +x "$1/df"
}

write_ss() {
  cat > "$1/ss" <<'FAKE'
#!/bin/bash
[ -z "${FAKE_LOG:-}" ] || printf 'ss %s\n' "$*" >> "$FAKE_LOG"
if [ "${FAKE_SS_FAIL:-0}" = 1 ]; then
  exit 1
fi
header=0
port=""
for a in "$@"; do
  case "$a" in
    -?*)
      flags="${a#-}"
      while [ -n "$flags" ]; do
        c="${flags:0:1}"
        flags="${flags:1}"
        case "$c" in
          l | t | n) ;;
          H) header=1 ;;
          *) printf 'ss: unknown flag -%s\n' "$c" >&2; exit 1 ;;
        esac
      done
      ;;
    "sport = :"*)
      port="${a#sport = :}"
      ;;
    *)
      printf 'ss: unrecognized argument: %s\n' "$a" >&2
      exit 1
      ;;
  esac
done
[ -n "$port" ] || exit 1
if [ "$header" -eq 0 ]; then
  printf 'State Recv-Q Send-Q Local Address:Port Peer Address:Port\n'
fi
for b in ${FAKE_BUSY_PORTS:-}; do
  if [ "$b" = "$port" ]; then
    printf 'LISTEN 0 128 0.0.0.0:%s 0.0.0.0:*\n' "$port"
  fi
done
exit 0
FAKE
  chmod +x "$1/ss"
}

write_lsof() {
  cat > "$1/lsof" <<'FAKE'
#!/bin/bash
[ -z "${FAKE_LOG:-}" ] || printf 'lsof %s\n' "$*" >> "$FAKE_LOG"
if [ "${FAKE_LSOF_FAIL:-0}" = 1 ]; then
  exit 2
fi
port=""
for a in "$@"; do
  case "$a" in
    -iTCP:*) port="${a#-iTCP:}" ;;
  esac
done
for b in ${FAKE_BUSY_PORTS:-}; do
  if [ "$b" = "$port" ]; then
    printf 'COMMAND PID USER FD TYPE DEVICE SIZE/OFF NODE NAME\n'
    printf 'docker 1234 root 7u IPv4 0x0 0t0 TCP *:%s (LISTEN)\n' "$port"
    exit 0
  fi
done
exit 1
FAKE
  chmod +x "$1/lsof"
}

BIN="$ROOT/bin-all"
mkdir -p "$BIN"
write_docker "$BIN"
write_df "$BIN"
write_ss "$BIN"
write_lsof "$BIN"

BIN_LSOF="$ROOT/bin-lsof"
mkdir -p "$BIN_LSOF"
write_docker "$BIN_LSOF"
write_df "$BIN_LSOF"
write_lsof "$BIN_LSOF"

BIN_TCP="$ROOT/bin-tcp"
mkdir -p "$BIN_TCP"
write_docker "$BIN_TCP"
write_df "$BIN_TCP"

TEST_HOME="$ROOT/home"
DATA_ROOT="$ROOT/docker-data"
DATA_ROOT2="$ROOT/docker-data-2"
mkdir -p "$TEST_HOME" "$DATA_ROOT" "$DATA_ROOT2"

OUT=""
CODE=0
run_case() { # path_prefix, then KEY=VAL...
  local path_prefix="$1"
  shift
  if OUT=$(env -i PATH="$path_prefix" HOME="$TEST_HOME" FAKE_DOCKER_ROOT="$DATA_ROOT" \
    "$@" "$BASH_BIN" "$PREFLIGHT" 2>&1); then
    CODE=0
  else
    CODE=$?
  fi
}

# 1. Docker down
LOG="$ROOT/log-docker-down"
run_case "$BIN" FAKE_LOG="$LOG" FAKE_DOCKER_DOWN=1
assert_eq "docker down: exit code" 1 "$CODE"
assert_eq "docker down: message" \
  "preflight: Docker is not running. Start Docker and retry." "$OUT"

# 2. No Compose v2
LOG="$ROOT/log-no-compose"
run_case "$BIN" FAKE_LOG="$LOG" FAKE_COMPOSE_V2=0
assert_eq "no compose v2: exit code" 1 "$CODE"
assert_eq "no compose v2: message" \
  "preflight: Docker Compose v2 is required (docker compose, not docker-compose)." "$OUT"

# 3. Memory 5 GiB (reported in bytes by docker info), one-decimal message
LOG="$ROOT/log-mem5"
run_case "$BIN" FAKE_LOG="$LOG" FAKE_MEMTOTAL=5368709120
assert_eq "memory 5 GiB: exit code" 1 "$CODE"
assert_eq "memory 5 GiB: message" \
  "preflight: Docker can use 5.0 GiB of memory; the demo needs 5.5 GiB." "$OUT"
assert_contains "memory: read MemTotal in bytes" "$(cat "$LOG")" "info --format {{.MemTotal}}"

# 3a. 5.5 GiB passes (Docker Desktop set to 6 GiB reports about 5.8)
run_case "$BIN" FAKE_MEMTOTAL=5905580032
assert_eq "memory 5.5 GiB: exit code" 0 "$CODE"
assert_eq "memory 5.5 GiB: silent" "" "$OUT"

# 3b. 5.4 GiB fails, one-decimal message
run_case "$BIN" FAKE_MEMTOTAL=5798205850
assert_eq "memory 5.4 GiB: exit code" 1 "$CODE"
assert_eq "memory 5.4 GiB: message" \
  "preflight: Docker can use 5.4 GiB of memory; the demo needs 5.5 GiB." "$OUT"

# 3c. 5.46 GiB fails; the shown value rounds DOWN to 5.4 so it never contradicts the verdict
run_case "$BIN" FAKE_MEMTOTAL=5862630359
assert_eq "memory 5.46 GiB: exit code" 1 "$CODE"
assert_eq "memory 5.46 GiB: message" \
  "preflight: Docker can use 5.4 GiB of memory; the demo needs 5.5 GiB." "$OUT"

# 3d. Non-numeric MemTotal fails closed
LOG="$ROOT/log-mem-nan"
run_case "$BIN" FAKE_LOG="$LOG" FAKE_MEMTOTAL=not-a-number
assert_eq "memory non-numeric: exit code" 1 "$CODE"
assert_eq "memory non-numeric: message" \
  "preflight: Docker can use 0.0 GiB of memory; the demo needs 5.5 GiB." "$OUT"

# 3e. Empty MemTotal fails closed
run_case "$BIN" FAKE_MEMTOTAL=""
assert_eq "memory empty: exit code" 1 "$CODE"
assert_eq "memory empty: message" \
  "preflight: Docker can use 0.0 GiB of memory; the demo needs 5.5 GiB." "$OUT"

# 4. Exactly 6 GiB memory passes
LOG="$ROOT/log-mem6"
run_case "$BIN" FAKE_LOG="$LOG" FAKE_MEMTOTAL=6442450944
assert_eq "memory exactly 6 GiB: exit code" 0 "$CODE"
assert_eq "memory exactly 6 GiB: silent" "" "$OUT"
assert_contains "memory 6 GiB: read MemTotal in bytes" "$(cat "$LOG")" "info --format {{.MemTotal}}"

# 5. Disk 14 GiB free fails, existing DockerRootDir
LOG="$ROOT/log-disk14"
run_case "$BIN" FAKE_LOG="$LOG" FAKE_AVAIL_KIB=14680064
assert_eq "disk 14 GiB: exit code" 1 "$CODE"
assert_eq "disk 14 GiB: message" \
  "preflight: 14 GiB free on $DATA_ROOT; the demo needs 15 GiB." "$OUT"

# 6. Exactly 15 GiB disk passes
run_case "$BIN" FAKE_AVAIL_KIB=15728640
assert_eq "disk exactly 15 GiB: exit code" 0 "$CODE"
assert_eq "disk exactly 15 GiB: silent" "" "$OUT"

# 7. DockerRootDir comes from docker info --format and df runs on that path
LOG="$ROOT/log-rootdir"
run_case "$BIN" FAKE_LOG="$LOG" FAKE_DOCKER_ROOT="$DATA_ROOT2" \
  FAKE_DF_EXPECT_PATH="$DATA_ROOT2" FAKE_AVAIL_KIB=14680064
assert_eq "docker rootdir: exit code" 1 "$CODE"
assert_eq "docker rootdir: message names the data root" \
  "preflight: 14 GiB free on $DATA_ROOT2; the demo needs 15 GiB." "$OUT"
assert_contains "docker rootdir: queried DockerRootDir" "$(cat "$LOG")" \
  "info --format {{.DockerRootDir}}"
assert_contains "docker rootdir: df called on the data root" "$(cat "$LOG")" \
  "df -Pk $DATA_ROOT2"

# 8. macOS df -k output format (extra columns)
run_case "$BIN" FAKE_DF_MACOS=1 FAKE_AVAIL_KIB=14680064
assert_eq "macOS df format: exit code" 1 "$CODE"
assert_eq "macOS df format: message" \
  "preflight: 14 GiB free on $DATA_ROOT; the demo needs 15 GiB." "$OUT"
run_case "$BIN" FAKE_DF_MACOS=1 FAKE_AVAIL_KIB=15728640
assert_eq "macOS df format 15 GiB: exit code" 0 "$CODE"

# 8a. Empty DockerRootDir falls back to $HOME
LOG="$ROOT/log-root-empty"
run_case "$BIN" FAKE_LOG="$LOG" FAKE_DOCKER_ROOT="" FAKE_AVAIL_KIB=14680064
assert_eq "empty rootdir: exit code" 1 "$CODE"
assert_eq "empty rootdir: message names HOME" \
  "preflight: 14 GiB free on $TEST_HOME; the demo needs 15 GiB." "$OUT"
assert_contains "empty rootdir: df called on HOME" "$(cat "$LOG")" "df -Pk $TEST_HOME"

# 8b. DockerRootDir missing on the host (Docker Desktop / Colima) falls back to $HOME
LOG="$ROOT/log-root-missing"
MISSING_ROOT="$ROOT/no-such-docker-root"
run_case "$BIN" FAKE_LOG="$LOG" FAKE_DOCKER_ROOT="$MISSING_ROOT" FAKE_AVAIL_KIB=14680064
assert_eq "missing rootdir: exit code" 1 "$CODE"
assert_eq "missing rootdir: message names HOME" \
  "preflight: 14 GiB free on $TEST_HOME; the demo needs 15 GiB." "$OUT"
assert_contains "missing rootdir: df called on HOME" "$(cat "$LOG")" "df -Pk $TEST_HOME"
assert_not_contains "missing rootdir: df not called on missing path" "$(cat "$LOG")" \
  "df -Pk $MISSING_ROOT"

# 8c. df failing on DockerRootDir falls back to $HOME and still fails for low space
LOG="$ROOT/log-df-fail"
run_case "$BIN" FAKE_LOG="$LOG" FAKE_DF_FAIL_PATHS="$DATA_ROOT" FAKE_AVAIL_KIB=14680064
assert_eq "df failure fallback: exit code" 1 "$CODE"
assert_eq "df failure fallback: message names HOME" \
  "preflight: 14 GiB free on $TEST_HOME; the demo needs 15 GiB." "$OUT"
assert_contains "df failure fallback: df called on HOME" "$(cat "$LOG")" "df -Pk $TEST_HOME"

# 8d. df failing on both DockerRootDir and $HOME fails closed
LOG="$ROOT/log-df-fail-both"
run_case "$BIN" FAKE_LOG="$LOG" FAKE_DF_FAIL_PATHS="$DATA_ROOT $TEST_HOME"
assert_eq "df failure both: exit code" 1 "$CODE"
assert_eq "df failure both: message" \
  "preflight: 0 GiB free on $TEST_HOME; the demo needs 15 GiB." "$OUT"

# 8e. df failure on the root still passes when $HOME has enough space
run_case "$BIN" FAKE_DF_FAIL_PATHS="$DATA_ROOT" FAKE_AVAIL_KIB=15728640
assert_eq "df failure fallback enough: exit code" 0 "$CODE"
assert_eq "df failure fallback enough: silent" "" "$OUT"

# 9. Default port 8080 busy (ss)
LOG="$ROOT/log-port8080"
run_case "$BIN" FAKE_LOG="$LOG" FAKE_BUSY_PORTS=8080
assert_eq "port 8080 busy: exit code" 1 "$CODE"
assert_eq "port 8080 busy: message" \
  "preflight: port 8080 is in use. Set EGRET_DEMO_PORT (see run-the-demo-stack)." "$OUT"
assert_contains "port 8080: checked with ss -H" "$(cat "$LOG")" "ss -ltnH"

# 10. EGRET_DEMO_PORT=8090 busy
LOG="$ROOT/log-port8090"
run_case "$BIN" FAKE_LOG="$LOG" FAKE_BUSY_PORTS=8090 EGRET_DEMO_PORT=8090
assert_eq "port 8090 busy: exit code" 1 "$CODE"
assert_eq "port 8090 busy: message" \
  "preflight: port 8090 is in use. Set EGRET_DEMO_PORT (see run-the-demo-stack)." "$OUT"
run_case "$BIN" FAKE_BUSY_PORTS=8080 EGRET_DEMO_PORT=8090
assert_eq "custom port checks only EGRET_DEMO_PORT" 0 "$CODE"
assert_eq "custom port 8090 free: silent" "" "$OUT"

# 11. All pass
run_case "$BIN"
assert_eq "all pass: exit code" 0 "$CODE"
assert_eq "all pass: silent" "" "$OUT"

# 12. EGRET_DEMO_SKIP_PREFLIGHT=1 skips everything (no docker calls)
LOG="$ROOT/log-skip"
run_case "$BIN" FAKE_LOG="$LOG" FAKE_DOCKER_DOWN=1 EGRET_DEMO_SKIP_PREFLIGHT=1
assert_eq "skip preflight: exit code" 0 "$CODE"
assert_eq "skip preflight: silent" "" "$OUT"
if [ -e "$LOG" ]; then
  bad "skip preflight: docker must not be called"
else
  ok "skip preflight: docker not called"
fi

# 13. lsof fallback when ss is absent
LOG="$ROOT/log-lsof"
run_case "$BIN_LSOF" FAKE_LOG="$LOG" FAKE_BUSY_PORTS=8080
assert_eq "lsof fallback busy: exit code" 1 "$CODE"
assert_eq "lsof fallback busy: message" \
  "preflight: port 8080 is in use. Set EGRET_DEMO_PORT (see run-the-demo-stack)." "$OUT"
assert_contains "lsof fallback: used lsof" "$(cat "$LOG")" "lsof "
run_case "$BIN_LSOF" FAKE_BUSY_PORTS=9000
assert_eq "lsof fallback free: exit code" 0 "$CODE"
assert_eq "lsof fallback free: silent" "" "$OUT"

# 13a. A failing ss falls back to lsof (not treated as port free)
LOG="$ROOT/log-ss-fail-lsof"
run_case "$BIN" FAKE_LOG="$LOG" FAKE_SS_FAIL=1 FAKE_BUSY_PORTS=8080
assert_eq "ss failure lsof busy: exit code" 1 "$CODE"
assert_eq "ss failure lsof busy: message" \
  "preflight: port 8080 is in use. Set EGRET_DEMO_PORT (see run-the-demo-stack)." "$OUT"
assert_contains "ss failure lsof busy: used lsof" "$(cat "$LOG")" "lsof "
run_case "$BIN" FAKE_SS_FAIL=1 FAKE_BUSY_PORTS=9000
assert_eq "ss failure lsof free: exit code" 0 "$CODE"
assert_eq "ss failure lsof free: silent" "" "$OUT"

# 14. /dev/tcp fallback when neither ss nor lsof exists or both fail
if command -v python3 >/dev/null 2>&1; then
  FREE_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')
  BUSY_PORTFILE="$ROOT/busy.port"
  python3 - "$BUSY_PORTFILE" <<'PY' &
import socket, sys, time
s = socket.socket()
s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind(("127.0.0.1", 0))
s.listen(1)
with open(sys.argv[1], "w") as f:
    f.write(str(s.getsockname()[1]))
time.sleep(60)
PY
  LISTENER_PID=$!
  wait_loops=0
  while [ ! -s "$BUSY_PORTFILE" ] && [ "$wait_loops" -lt 50 ]; do
    sleep 0.1
    wait_loops=$((wait_loops + 1))
  done

  run_case "$BIN_TCP" EGRET_DEMO_PORT="$FREE_PORT"
  assert_eq "/dev/tcp fallback free: exit code" 0 "$CODE"
  assert_eq "/dev/tcp fallback free: silent" "" "$OUT"

  BUSY_PORT=$(cat "$BUSY_PORTFILE")
  run_case "$BIN_TCP" EGRET_DEMO_PORT="$BUSY_PORT"
  assert_eq "/dev/tcp fallback busy: exit code" 1 "$CODE"
  assert_eq "/dev/tcp fallback busy: message" \
    "preflight: port ${BUSY_PORT} is in use. Set EGRET_DEMO_PORT (see run-the-demo-stack)." "$OUT"

  # Both ss and lsof failing must fall through to /dev/tcp
  run_case "$BIN" FAKE_SS_FAIL=1 FAKE_LSOF_FAIL=1 EGRET_DEMO_PORT="$FREE_PORT"
  assert_eq "/dev/tcp after ss+lsof failure free: exit code" 0 "$CODE"
  assert_eq "/dev/tcp after ss+lsof failure free: silent" "" "$OUT"
  run_case "$BIN" FAKE_SS_FAIL=1 FAKE_LSOF_FAIL=1 EGRET_DEMO_PORT="$BUSY_PORT"
  assert_eq "/dev/tcp after ss+lsof failure busy: exit code" 1 "$CODE"
  assert_eq "/dev/tcp after ss+lsof failure busy: message" \
    "preflight: port ${BUSY_PORT} is in use. Set EGRET_DEMO_PORT (see run-the-demo-stack)." "$OUT"

  kill "$LISTENER_PID" 2>/dev/null || true
  LISTENER_PID=""
else
  skip "/dev/tcp fallback free (python3 not installed)"
  skip "/dev/tcp fallback busy (python3 not installed)"
  skip "/dev/tcp after ss+lsof failure (python3 not installed)"
fi

# 15. Every failed check is reported, in table order
run_case "$BIN" FAKE_COMPOSE_V2=0 FAKE_MEMTOTAL=5368709120 \
  FAKE_AVAIL_KIB=14680064 FAKE_BUSY_PORTS=8080
assert_eq "all failures: exit code" 1 "$CODE"
assert_eq "all failures: every line reported" \
"preflight: Docker Compose v2 is required (docker compose, not docker-compose).
preflight: Docker can use 5.0 GiB of memory; the demo needs 5.5 GiB.
preflight: 14 GiB free on $DATA_ROOT; the demo needs 15 GiB.
preflight: port 8080 is in use. Set EGRET_DEMO_PORT (see run-the-demo-stack)." "$OUT"

# 16. Docker down does not hide a Compose v2 failure
run_case "$BIN" FAKE_DOCKER_DOWN=1 FAKE_COMPOSE_V2=0
assert_eq "docker down + no compose: exit code" 1 "$CODE"
assert_eq "docker down + no compose: both lines" \
"preflight: Docker is not running. Start Docker and retry.
preflight: Docker Compose v2 is required (docker compose, not docker-compose)." "$OUT"

printf '\n%s passed, %s skipped, %s failed\n' "$passes" "$skips" "$failures"
[ "$failures" -eq 0 ]
