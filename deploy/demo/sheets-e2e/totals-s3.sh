#!/usr/bin/env bash
# E2E ONLY. Expected totals of the S3 fixture's pivot (sum of amount where status = 'paid'), by a
# direct Trino query AS EACH USER (delegator impersonation, like egret's query path), so the
# row filter applies. Prints one JSON object on stdout (shape: README "S3" section); logs go to
# stderr. Flags:
#   --wait   retry up to 150 s until both users see rows and the two views differ (Ranger polls
#            every 30 s);
#   --check  also prove the same numbers through the API as each user: viz/run of the chart tab
#            (on the pivot) and of the pivot tab, and the dashboard card's data. Exit 1 on a mismatch.
# Usage: deploy/demo/sheets-e2e/totals-s3.sh [--wait] [--check]
. "$(dirname "$0")/lib-s3.sh"

WAIT=0 CHECK=0
for a in "$@"; do case "$a" in --wait) WAIT=1 ;; --check) CHECK=1 ;; *) die "unknown flag $a" ;; esac; done

load_delegator_password
U_EAST=$(username_of s3_east); U_WEST=$(username_of s3_west)
[ -n "$U_EAST" ] && [ -n "$U_WEST" ] || die "S3 fixture users missing: run seed-s3.sh"

# One row per (region, month) cell the user can see: region ('' = NULL), YYYY-MM, sum, count.
cells() {
  trino_as "$1" "SELECT coalesce(region, ''), date_format(order_date, '%Y-%m'),
                        CAST(sum(amount) AS varchar), CAST(count(*) AS varchar)
                   FROM $S3_FQ WHERE status = 'paid' GROUP BY 1, 2 ORDER BY 1, 2" | tr -d '"'
}
# Every region the user can see regardless of status (proves the row filter, not the pivot filter).
regions() { trino_as "$1" "SELECT DISTINCT coalesce(region, '') FROM $S3_FQ ORDER BY 1" | tr -d '"' | paste -sd, -; }

# A query can fail with "Cannot access catalog" until the engine's Ranger plugin has pulled the new
# grants; keep going with empty results so --wait retries and views_ok reports the state.
snapshot() {
  E_CELLS=$(cells "$U_EAST") || E_CELLS=""; W_CELLS=$(cells "$U_WEST") || W_CELLS=""
  E_REG=$(regions "$U_EAST") || E_REG=""; W_REG=$(regions "$U_WEST") || W_REG=""
}
views_ok() { [ "$E_REG" = "east,north" ] && [ "$W_REG" = ",south,west" ]; }
snapshot
if [ "$WAIT" = 1 ]; then
  for _ in $(seq 1 15); do views_ok && break; sleep 10; snapshot; done
fi
views_ok || die "row filter not in effect: s3_east sees [$E_REG] (want east,north), s3_west sees [$W_REG] (want ,south,west = NULL, south, west)"

JSON=$(E_CELLS="$E_CELLS" W_CELLS="$W_CELLS" python3 -I - "$S3_FQ" "$U_EAST" "$U_WEST" <<'PY'
import json, os, sys
from decimal import Decimal
table, u_east, u_west = sys.argv[1:]
def user(env, username):
    grand, rows, by_region, by_month, cells = Decimal(0), 0, {}, {}, {}
    for line in os.environ[env].splitlines():
        region, month, total, n = line.split("\t")
        region = region or "(blank)"   # the pivot's label for a NULL region
        t = Decimal(total)
        grand += t; rows += int(n)
        by_region[region] = by_region.get(region, Decimal(0)) + t
        by_month[month] = by_month.get(month, Decimal(0)) + t
        cells.setdefault(region, {})[month] = str(t)
    s = lambda m: {k: str(v) for k, v in sorted(m.items())}
    return {"username": username, "grand_total": str(grand), "paid_rows": rows,
            "by_region": s(by_region), "by_month": s(by_month), "cells": cells}
print(json.dumps({"table": table, "measure": "sum(amount)", "filter": {"status": "paid"},
                  "users": {"s3_east@egret.local": user("E_CELLS", u_east),
                            "s3_west@egret.local": user("W_CELLS", u_west)}}))
PY
)

if [ "$CHECK" = 1 ]; then
  [ -f "$S3_FIXTURE" ] || die "no $S3_FIXTURE: run seed-s3.sh"
  EXPECTED="$JSON" FIXTURE="$S3_FIXTURE" S3_PASSWORD="$S3_PASSWORD" python3 -I - "$BASE" "$SHEETS_API" "$WS" <<'PY' || die "API totals differ from direct SQL"
import http.cookiejar, json, os, sys, time, urllib.error, urllib.request
from decimal import Decimal
base, sheets, ws = sys.argv[1:]
exp = json.loads(os.environ["EXPECTED"]); fx = json.load(open(os.environ["FIXTURE"]))
wb, card, dash = fx["workbook_id"], fx["card_id"], fx["dashboard_id"]
fails = 0
def session(email):
    jar = http.cookiejar.CookieJar()
    op = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(jar))
    def req(method, path, body=None):
        csrf = next((c.value for c in jar if c.name == "egret_csrf"), "")
        r = urllib.request.Request(base + path, method=method, data=None if body is None else json.dumps(body).encode(),
                                   headers={"content-type": "application/json", "X-Egret-CSRF": csrf})
        for _ in range(30):
            try:
                with op.open(r, timeout=90) as resp:
                    if resp.status == 202: time.sleep(2); continue
                    return resp.status, json.loads(resp.read() or b"null")
            except urllib.error.HTTPError as e:
                return e.code, json.loads(e.read() or b"null")
        return 202, None
    s, _ = req("POST", "/api/auth/login", {"email": email, "password": os.environ["S3_PASSWORD"]})
    assert s == 200, f"login {email}: {s}"
    return req
def check(label, ok, detail):
    global fails
    print(("PASS " if ok else "FAIL ") + label + ("" if ok else f": {detail}"), file=sys.stderr)
    fails += 0 if ok else 1
for email, want in exp["users"].items():
    req = session(email)
    s, opened = req("POST", f"{sheets}/{wb}/tabs/t1/open")
    check(f"{email} open data tab", s == 200, (s, opened))
    sess = (opened or {}).get("session") or ""
    want_region = {k: Decimal(v) for k, v in want["by_region"].items()}
    # Chart on the pivot: one row per region, sum of paid amount.
    s, run = req("POST", f"{sheets}/{wb}/tabs/t3/viz/run", {"session": sess})
    if s == 200:
        names = [c["name"] for c in run["columns"]]
        ri = names.index("region"); mi = next(i for i, n in enumerate(names) if n != "region")
        got = {("(blank)" if r[ri] is None else r[ri]): Decimal(str(r[mi])) for r in run["rows"]}
        check(f"{email} chart t3 per region = SQL", got == want_region, (got, want_region))
    else: check(f"{email} chart t3 runs", False, (s, run))
    # The pivot: the leaf cells (region x month) must sum to the grand total.
    s, run = req("POST", f"{sheets}/{wb}/tabs/t2/viz/run", {"session": sess})
    if s == 200:
        names = [c["name"] for c in run["columns"]]
        print(f"   pivot columns: {names}, {len(run['rows'])} rows", file=sys.stderr)
        mi = next(i for i, n in enumerate(names) if n.startswith("sum"))
        gi = [i for i, n in enumerate(names) if n.startswith("__") or "grouping" in n.lower()]
        leaves = [r for r in run["rows"] if all((r[i] in (0, "0", None)) for i in gi)] if gi else run["rows"]
        total = sum(Decimal(str(r[mi])) for r in leaves if r[mi] is not None)
        check(f"{email} pivot t2 leaf sum = SQL grand total", total == Decimal(want["grand_total"]), (total, want["grand_total"]))
    else: check(f"{email} pivot t2 runs", False, (s, run))
    # The dashboard tile, as this user.
    s, d = req("GET", f"/api/ws/{ws}/dashboards/{dash}")
    check(f"{email} reads the dashboard", s == 200, s)
    s, run = req("POST", f"/api/ws/{ws}/dashboards/{dash}/cards/{card}/data", {})
    if s == 200:
        names = [c["name"] for c in run["columns"]]
        ri = names.index("region"); mi = next(i for i, n in enumerate(names) if n != "region")
        got = {("(blank)" if r[ri] is None else r[ri]): Decimal(str(r[mi])) for r in run["rows"]}
        check(f"{email} dashboard card per region = SQL", got == want_region, (got, want_region))
    else: check(f"{email} dashboard card runs", False, (s, run))
sys.exit(1 if fails else 0)
PY
fi
echo "$JSON"
