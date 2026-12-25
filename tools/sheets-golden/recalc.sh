#!/usr/bin/env bash
# Regenerate the Egret Sheets formula goldens with LibreOffice in Docker (spec S2-14).
#   tools/sheets-golden/recalc.sh            # build image, regenerate, remove image
#   KEEP_IMAGE=1 tools/sheets-golden/recalc.sh
# Writes crates/egret-sheets-formula/tests/golden/{cases.xlsx,cases.tsv,tab_cases.tsv} and, per batch
# file g6_<name>.src.tsv, g6_<name>.{xlsx,tsv}. ONLY=<batch|main> regenerates one workbook. Needs Docker and python3;
# no LibreOffice on the host. Network is used only by `docker build` (Debian packages), never by the tests.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
golden="$root/crates/egret-sheets-formula/tests/golden"
image="egret-sheets-golden"
work="$(mktemp -d "${TMPDIR:-/tmp}/egret-sheets-golden.XXXXXX")"
cleanup() {
  rm -rf "$work"
  if [[ "${KEEP_IMAGE:-0}" != "1" ]]; then docker image rm -f "$image" >/dev/null 2>&1 || true; fi
}
trap cleanup EXIT

docker build -q -t "$image" "$here" >/dev/null

# One workbook: `main` (cases.src.tsv + tab_cases.src.tsv) or a batch (g6_*.src.tsv, G6 T3).
recalc() {
  local name="$1" book="cases" args=()
  if [[ "$name" != "main" ]]; then book="$name"; args=("$name"); fi
  rm -f "$work"/*.json
  python3 -I "$here/make_cases.py" build "$golden" "$work" "${args[@]}"
  cp "$golden/$book.xlsx" "$work/$book.xlsx"
  docker run --rm --network none --user "$(id -u):$(id -g)" -v "$work:/work" "$image" \
    "/work/$book.xlsx" /work/cells.json /work/results.json
  python3 -I "$here/make_cases.py" assemble "$golden" "$work" "${args[@]}"
}

# ONLY=g6_common regenerates one workbook (or ONLY=main); the default is all of them.
if [[ -n "${ONLY:-}" ]]; then
  recalc "$ONLY"
else
  recalc main
  for src in "$golden"/g6_*.src.tsv; do
    [[ -e "$src" ]] || continue
    b="$(basename "$src" .src.tsv)"
    recalc "$b"
  done
fi
echo "goldens written to $golden"
