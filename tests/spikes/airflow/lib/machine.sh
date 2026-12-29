#!/usr/bin/env bash
# Machine safety for the Airflow A0 spikes (plan, section "Machine safety").
#
#   machine.sh preflight <core|starrocks|multi>   0, or 1 with one reason per line
#   machine.sh watchdog [--min-gb 12] [--samples 3] [--every 5]
#                                                 kills our containers when the host runs short (exit 1)
#   machine.sh ci-state                           prints running | idle | unknown
#   machine.sh cap_node <memory GB> <cpus>        hard cap without swap on the kind node
#   machine.sh cleanup                            removes the cluster and everything labelled ours
#
# Also meant to be sourced: the functions below are what `stack` uses.

A0_CLUSTER="${A0_CLUSTER:-egret-airflow-a0}"
A0_NODE="$A0_CLUSTER-control-plane"
A0_LABEL="egret.io/spike=airflow-a0"
A0_STATE_DIR="${A0_STATE_DIR:-${XDG_RUNTIME_DIR:-/tmp}/$A0_CLUSTER}"
A0_RUNNER="${A0_RUNNER:-egret-runners-runner1-1}"
A0_MEMINFO="${A0_MEMINFO:-/proc/meminfo}"
A0_USER_CGROUP="${A0_USER_CGROUP:-/sys/fs/cgroup/user.slice/user-$(id -u).slice/user@$(id -u).service}"
A0_REASON_FILE="${A0_REASON_FILE:-$A0_STATE_DIR/watchdog.reason}"
GIB=1073741824

# `egret-ci-busy` answers "must a build wait?", which is no since two builds may run beside CI.
# The question here is whether a CI job runs at all, so ask the runner. It only reads.
ci_state() {
  local up rc
  up=$(docker inspect -f '{{.State.Running}}' "$A0_RUNNER" 2>/dev/null) || { echo unknown; return; }
  [ "$up" = true ] || { echo idle; return; }
  docker exec "$A0_RUNNER" pgrep -f Runner.Worker >/dev/null 2>&1
  rc=$?
  case "$rc" in
    0) echo running ;;
    1) echo idle ;;
    *) echo unknown ;;
  esac
}

mem_available_gb() { awk '/^MemAvailable:/{print int($2/1048576)}' "$A0_MEMINFO"; }

# What running builds will probably still take, in GB: the rule of `scope_reserve` in
# ~/.local/bin/egret-build (a rust build 10 GB, a node build 6 GB, another scope its cap,
# each less the anonymous memory it holds now).
scope_reserve_gb() {
  local d m a e total=0
  for d in "$A0_USER_CGROUP"/run-*.scope "$A0_USER_CGROUP"/app.slice/run-*.scope; do
    m=$(cat "$d/memory.max" 2>/dev/null) || continue
    [[ "$m" =~ ^[0-9]+$ ]] || continue
    case "$d" in
      */run-egret-rust-*) e=$((10 * GIB)) ;;
      */run-egret-node-*) e=$((6 * GIB)) ;;
      *) e=$m ;;
    esac
    [ "$e" -lt "$m" ] && m=$e
    a=$(awk '$1=="anon"{print $2}' "$d/memory.stat" 2>/dev/null)
    [ "$m" -gt "${a:-0}" ] && total=$((total + m - ${a:-0}))
  done
  echo $((total / GIB))
}

# Ids of our containers: those we label, and the kind node, which kind gives no way to label.
our_containers() {
  {
    docker ps -aq --filter "label=$A0_LABEL"
    echo
    docker ps -aq --filter "label=io.x-k8s.kind.cluster=$A0_CLUSTER"
    echo
  } | awk 'NF' | sort -u
}

preflight() {
  case "${1:-}" in core | starrocks | multi) ;; *) echo "unknown profile: ${1:-none}" >&2; return 64 ;; esac
  local bad=0 ci avail reserve free disk
  ci=$(ci_state)
  case "$ci" in
    running) echo "CI is running a job"; bad=1 ;;
    unknown) echo "cannot tell whether CI is running a job ($A0_RUNNER)"; bad=1 ;;
  esac
  avail=$(mem_available_gb)
  reserve=$(scope_reserve_gb)
  free=$((avail - reserve))
  if [ "$free" -lt 32 ]; then
    echo "only $free GB free (MemAvailable $avail GB, running builds may take $reserve GB); 32 GB needed"
    bad=1
  fi
  disk=$(df -BG --output=avail / | tail -1 | tr -dc '0-9')
  if [ "${disk:-0}" -lt 200 ]; then
    echo "only ${disk:-0} GB free on /; 200 GB needed"
    bad=1
  fi
  if [ -n "$(our_containers)" ]; then
    echo "a container of this spike already exists (machine.sh cleanup)"
    bad=1
  fi
  return "$bad"
}

watchdog() {
  local min=12 samples=3 every=5 low=0 i=0 avail ids ci last_ci=""
  while [ $# -gt 0 ]; do
    case "$1" in
      --min-gb) min=$2 ;;
      --samples) samples=$2 ;;
      --every) every=$2 ;;
      *) echo "watchdog: unknown option $1" >&2; return 64 ;;
    esac
    shift 2
  done
  while [ -z "${A0_WATCH_ITERATIONS:-}" ] || [ "$i" -lt "$A0_WATCH_ITERATIONS" ]; do
    i=$((i + 1))
    avail=$(mem_available_gb)
    if [ "$avail" -lt "$min" ]; then low=$((low + 1)); else low=0; fi
    if [ "$low" -ge "$samples" ]; then
      ids=$(our_containers)
      mkdir -p "$(dirname "$A0_REASON_FILE")"
      echo "$(date -Is) MemAvailable $avail GB, below $min GB for $samples samples: killing ${ids//$'\n'/ }" |
        tee "$A0_REASON_FILE"
      # shellcheck disable=SC2086
      [ -n "$ids" ] && docker kill $ids
      return 1
    fi
    # CI has right of way; `stack` acts on it between steps. Here it is only written down.
    ci=$(ci_state)
    if [ "$ci" != "$last_ci" ]; then echo "$(date -Is) CI $ci, MemAvailable $avail GB"; last_ci=$ci; fi
    sleep "$every"
  done
}

cap_node() { docker update --memory "$1g" --memory-swap "$1g" --cpus "$2" "$A0_NODE" >/dev/null; }

cleanup() {
  local ids vols
  if command -v kind >/dev/null && grep -qx "$A0_CLUSTER" <<<"$(kind get clusters 2>/dev/null)"; then
    kind delete cluster --name "$A0_CLUSTER" --kubeconfig "$A0_STATE_DIR/kubeconfig" ||
      echo "kind delete failed: removing its containers directly" >&2
  fi
  ids=$(our_containers)
  # shellcheck disable=SC2086
  [ -n "$ids" ] && docker rm -f -v $ids >/dev/null
  vols=$(docker volume ls -q --filter "label=$A0_LABEL")
  # shellcheck disable=SC2086
  [ -n "$vols" ] && docker volume rm $vols >/dev/null
  return 0
}

if [ "${BASH_SOURCE[0]}" = "$0" ]; then
  set -uo pipefail
  cmd="${1:-}"
  [ $# -gt 0 ] && shift
  case "$cmd" in
    preflight | watchdog | cap_node | cleanup) "$cmd" "$@" ;;
    ci-state) ci_state ;;
    *) sed -n '2,11p' "$0" >&2; exit 64 ;;
  esac
fi
