#!/usr/bin/env bash
# E2E ONLY. Prove nothing evaluated was stored (spec S3: "Nothing evaluated is stored"): no
# expected total of the S3 fixture appears anywhere in the sheets.* tables or in
# analytics.dashboard_cards. Searches every row as text for each total (grand, per region, per
# month, per cell, both users, with and without trailing zeros). Pass extra totals JSON files
# (for example the seed-more-s3.sh output saved by the spec) to search those numbers too; the
# current totals-s3.sh output is always included. Exit 1 on any hit.
# Usage: deploy/demo/sheets-e2e/check-no-values-s3.sh [totals.json ...]
. "$(dirname "$0")/lib-s3.sh"

CUR=$(mktemp); trap 'rm -f "$CUR" "$JAR"' EXIT
"$S3_DIR/totals-s3.sh" >"$CUR"
NEEDLES=$(python3 -I - "$CUR" "$@" <<'PY'
import json, sys
from decimal import Decimal
out = set()
for path in sys.argv[1:]:
    d = json.load(open(path))
    for u in d["users"].values():
        vals = [u["grand_total"], *u["by_region"].values(), *u["by_month"].values()]
        vals += [v for m in u["cells"].values() for v in m.values()]
        for v in vals:
            x = Decimal(v)
            if abs(x) < 1000: continue   # short numbers collide with ids, versions and layout
            out.add(str(x)); out.add(format(x.normalize(), "f"))
print("\n".join(sorted(out)))
PY
)
[ -n "$NEEDLES" ] || die "no totals to search for"
ARR=$(printf '%s\n' "$NEEDLES" | python3 -I -c 'import sys; print("ARRAY[" + ",".join("'"'"'%" + l.strip() + "%'"'"'" for l in sys.stdin if l.strip()) + "]")')
TABLES=$(pg -c "SELECT table_schema || '.' || table_name FROM information_schema.tables
                 WHERE (table_schema = 'sheets' OR (table_schema = 'analytics' AND table_name = 'dashboard_cards'))
                   AND table_type = 'BASE TABLE' ORDER BY 1")
hits=0
for t in $TABLES; do
  n=$(pg -c "SELECT count(*) FROM $t x WHERE x::text LIKE ANY ($ARR)")
  rows=$(pg -c "SELECT count(*) FROM $t")
  if [ "$n" = 0 ]; then echo "PASS $t: none of $(wc -l <<<"$NEEDLES") totals in $rows rows"
  else echo "FAIL $t: $n rows hold an evaluated total"; hits=$((hits + 1)); fi
done
# The fixture's own workbook and card must exist, so the search ran over them.
[ "$(pg -c "SELECT count(*) FROM sheets.workbooks WHERE name = '$S3_WORKBOOK'")" = 1 ] || { echo "FAIL fixture workbook missing"; hits=$((hits + 1)); }
[ "$(pg -c "SELECT count(*) FROM analytics.dashboard_cards WHERE card_type = 'sheet_chart'")" != 0 ] || { echo "FAIL no sheet_chart card"; hits=$((hits + 1)); }
[ "$hits" = 0 ] || die "$hits check(s) failed"
echo "no evaluated value stored"
