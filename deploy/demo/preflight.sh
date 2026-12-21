#!/usr/bin/env bash
# DEMO ONLY. Check that this machine can run the demo stack; report every failed check.
# Failed-check messages go to stderr; stdout stays empty.
set -euo pipefail

if [ "${EGRET_DEMO_SKIP_PREFLIGHT:-}" = "1" ]; then
  exit 0
fi

failed=0
fail() {
  printf '%s\n' "$1" >&2
  failed=1
}

GIB=$((1024 * 1024 * 1024))
MEM_NEEDED=$((11 * GIB / 2))
DISK_NEEDED_KIB=$((15 * 1024 * 1024))

format_gib() {
  local tenths=$((($1 * 10) / GIB))
  printf '%d.%d' "$((tenths / 10))" "$((tenths % 10))"
}

port_in_use() {
  local p="$1" out="" rc=0
  if command -v ss >/dev/null 2>&1; then
    if out=$(ss -ltnH "sport = :$p" 2>/dev/null); then
      [ -n "$out" ]
      return
    fi
  fi
  if command -v lsof >/dev/null 2>&1; then
    rc=0
    lsof -nP -iTCP:"$p" -sTCP:LISTEN >/dev/null 2>&1 || rc=$?
    if [ "$rc" -eq 0 ]; then
      return 0
    fi
    if [ "$rc" -eq 1 ]; then
      return 1
    fi
  fi
  (exec 3<>"/dev/tcp/127.0.0.1/$p") 2>/dev/null
}

docker_up=1
if ! docker info >/dev/null 2>&1; then
  fail "preflight: Docker is not running. Start Docker and retry."
  docker_up=0
fi

if ! docker compose version >/dev/null 2>&1; then
  fail "preflight: Docker Compose v2 is required (docker compose, not docker-compose)."
fi

if [ "$docker_up" -eq 1 ]; then
  mem_total=$(docker info --format '{{.MemTotal}}' 2>/dev/null || true)
  case "$mem_total" in
    '' | *[!0-9]*) mem_total=0 ;;
  esac
  if [ "$mem_total" -lt "$MEM_NEEDED" ]; then
    fail "preflight: Docker can use $(format_gib "$mem_total") GiB of memory; the demo needs 5.5 GiB."
  fi

  root=$(docker info --format '{{.DockerRootDir}}' 2>/dev/null || true)
  disk_path=""
  df_out=""
  if [ -n "$root" ] && [ -d "$root" ]; then
    disk_path=$root
    df_out=$(df -Pk "$disk_path" 2>/dev/null || true)
  fi
  if [ -z "$df_out" ]; then
    disk_path=$HOME
    df_out=$(df -Pk "$disk_path" 2>/dev/null || true)
  fi
  avail_kib=""
  if [ -n "$df_out" ]; then
    {
      read -r _df_header || true
      read -r _df_fs _df_blocks _df_used avail_kib _df_rest || true
    } <<<"$df_out"
  fi
  case "$avail_kib" in
    '' | *[!0-9]*) avail_kib=0 ;;
  esac
  if [ "$avail_kib" -lt "$DISK_NEEDED_KIB" ]; then
    fail "preflight: $((avail_kib / 1024 / 1024)) GiB free on $disk_path; the demo needs 15 GiB."
  fi
fi

port="${EGRET_DEMO_PORT:-8080}"
if port_in_use "$port"; then
  fail "preflight: port $port is in use. Set EGRET_DEMO_PORT (see run-the-demo-stack)."
fi

exit "$failed"
