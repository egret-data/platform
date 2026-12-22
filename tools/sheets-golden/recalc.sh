#!/usr/bin/env bash
# Regenerate the Egret Sheets formula goldens with LibreOffice in Docker (spec S2-14).
#   tools/sheets-golden/recalc.sh            # build image, regenerate, remove image
#   KEEP_IMAGE=1 tools/sheets-golden/recalc.sh
# Writes crates/egret-sheets-formula/tests/golden/{cases.xlsx,cases.tsv,tab_cases.tsv}. Needs Docker and python3;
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
python3 -I "$here/make_cases.py" build "$golden" "$work"
cp "$golden/cases.xlsx" "$work/cases.xlsx"
docker run --rm --network none --user "$(id -u):$(id -g)" -v "$work:/work" "$image" \
  /work/cases.xlsx /work/cells.json /work/results.json
python3 -I "$here/make_cases.py" assemble "$golden" "$work"
echo "goldens written to $golden"
