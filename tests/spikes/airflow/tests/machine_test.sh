#!/usr/bin/env bash
# Tests of lib/machine.sh. docker, df, sleep, /proc/meminfo and the cgroup tree are stubs:
# nothing here starts or stops a real container.
set -uo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
MACHINE="$HERE/../lib/machine.sh"
T="$(mktemp -d "${TMPDIR:-/tmp}/a0-machine-test.XXXXXX")"
trap 'command rm -rf "$T"' EXIT
PASSED=0
FAILED=0

mkdir -p "$T/bin"
cat >"$T/bin/docker" <<'STUB'
#!/usr/bin/env bash
echo "docker $*" >>"$STUB_LOG"
case "$1 $2" in
  "inspect -f") echo "${STUB_RUNNER_UP:-true}" ;;
  "exec egret-runners-runner1-1") exit "${STUB_PGREP:-1}" ;;
  "ps -aq" | "ps -q")
    case "$*" in
      *io.x-k8s.kind.cluster=egret-airflow-a0*) printf '%s' "${STUB_NODE_IDS:-}" ;;
      *label=egret.io/spike=airflow-a0*) printf '%s' "${STUB_LABEL_IDS:-}" ;;
      *) printf 'egret-demo-egret-1\negret-runners-runner1-1\n' ;;
    esac ;;
esac
STUB
cat >"$T/bin/df" <<'STUB'
#!/usr/bin/env bash
printf 'Avail\n%sG\n' "${STUB_DISK_GB:-800}"
STUB
# Each sleep moves the fake meminfo to the next value of STUB_SEQ.
cat >"$T/bin/sleep" <<'STUB'
#!/usr/bin/env bash
n=$(cat "$STUB_DIR/tick" 2>/dev/null || echo 1)
read -ra seq <<<"${STUB_SEQ:-}"
[ "$n" -lt "${#seq[@]}" ] && printf 'MemAvailable: %d kB\n' $((seq[n] * 1048576)) >"$STUB_DIR/meminfo"
echo $((n + 1)) >"$STUB_DIR/tick"
STUB
chmod +x "$T/bin/"*

reset() { # reset <MemAvailable GB>
  command rm -rf "$T/cg" "$T/tick" "$T/log" "$T/reason"
  mkdir -p "$T/cg"
  : >"$T/log"
  printf 'MemAvailable: %d kB\n' $(($1 * 1048576)) >"$T/meminfo"
}
run() { # run <args...>, stubs on; extra STUB_* come from the caller's environment
  PATH="$T/bin:$PATH" STUB_DIR="$T" STUB_LOG="$T/log" A0_MEMINFO="$T/meminfo" \
    A0_USER_CGROUP="$T/cg" A0_REASON_FILE="$T/reason" bash "$MACHINE" "$@"
}
ok() { PASSED=$((PASSED + 1)); printf 'ok    %s\n' "$1"; }
no() { FAILED=$((FAILED + 1)); printf 'FAIL  %s\n      %s\n' "$1" "$2"; }
expect() { # expect <name> <exit> <text or ""> <args...>
  local name="$1" want="$2" text="$3" out rc
  shift 3
  out=$(run "$@" 2>&1)
  rc=$?
  if [ "$rc" != "$want" ]; then no "$name" "exit $rc, want $want: $out"; return; fi
  if [ -n "$text" ] && ! grep -qF -- "$text" <<<"$out"; then no "$name" "no '$text' in: $out"; return; fi
  ok "$name"
}
scope() { # scope <name> <max GB> <anon GB>
  mkdir -p "$T/cg/app.slice/$1.scope"
  echo $(($2 * 1073741824)) >"$T/cg/app.slice/$1.scope/memory.max"
  echo "anon $(($3 * 1073741824))" >"$T/cg/app.slice/$1.scope/memory.stat"
}

reset 50
STUB_PGREP=0 expect refuses_when_ci_runs 1 "CI is running a job" preflight core
reset 50
STUB_PGREP=126 expect refuses_when_runner_cannot_be_asked 1 "cannot tell whether CI" preflight core
reset 50
STUB_RUNNER_UP=false STUB_PGREP=1 expect passes_with_the_runner_stopped 0 "" preflight core
reset 31
expect refuses_at_31gb 1 "31 GB" preflight core
reset 32
expect passes_at_32gb 0 "" preflight core
reset 50
STUB_DISK_GB=199 expect refuses_below_200gb_disk 1 "199 GB" preflight core
reset 50
STUB_LABEL_IDS=abc123 expect refuses_when_our_container_exists 1 "already exists" preflight core
reset 50
expect refuses_an_unknown_profile 64 "profile" preflight huge

# Lead's rule: what running builds may still take is not free. A node build counts to 6 GB, a
# rust build to 10 GB, any other scope to its cap; each less what it holds already.
reset 40
scope run-egret-rust-1 16 2
expect counts_a_rust_build 0 "" preflight core
scope run-egret-node-2 10 0
expect counts_every_build 1 "26 GB" preflight core

reset 11
STUB_SEQ="11 11 11 11" STUB_LABEL_IDS=$'aaa\nbbb\n' STUB_NODE_IDS=$'ccc\n' A0_WATCH_ITERATIONS=5 \
  run watchdog --min-gb 12 --samples 3 --every 5 >/dev/null 2>&1
rc=$?
kills=$(grep '^docker kill' "$T/log")
if [ "$rc" = 1 ] && grep -q aaa <<<"$kills" && grep -q bbb <<<"$kills" && grep -q ccc <<<"$kills" &&
  ! grep -qE 'egret-(demo|runners)' <<<"$kills" && grep -q 'below 12 GB' "$T/reason"; then
  ok watchdog_kills_only_our_containers
else
  no watchdog_kills_only_our_containers "exit $rc, kills: $kills"
fi

reset 11
STUB_SEQ="11 11 40 11 11 40" STUB_LABEL_IDS=$'aaa\n' A0_WATCH_ITERATIONS=6 \
  run watchdog --min-gb 12 --samples 3 --every 5 >/dev/null 2>&1
rc=$?
if [ "$rc" = 0 ] && ! grep -q '^docker kill' "$T/log"; then
  ok watchdog_ignores_two_low_samples
else
  no watchdog_ignores_two_low_samples "exit $rc: $(grep '^docker kill' "$T/log")"
fi

printf '\n%d passed, %d failed\n' "$PASSED" "$FAILED"
[ "$FAILED" = 0 ]
