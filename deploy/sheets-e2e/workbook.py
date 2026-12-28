"""E2E ONLY. Makes the workbook of the Sheets e2e stack and checks what each person sees in it.

start.sh runs it. The workbook is made through the public API as `sheets_all`; the ids and the expected
numbers go to a JSON file for the Playwright specs. Any difference between what a person should see and
what the API gives them ends with exit code 1.
"""

import argparse
import http.cookiejar
import json
import sys
import time
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor

WORKBOOK = "Sheets e2e: rights"
PEOPLE = ["sheets_all", "sheets_masked", "sheets_north", "sheets_noexport"]
ROWS, NORTH = 60_000, 15_000
HIGH = "80000"  # the salary rule; nobody in the north earns that much
FEW = 40  # rows of the small table that the seed extracts


class Api:
    def __init__(self, base, email, password):
        self.base, self.etag = base, None
        self.jar = http.cookiejar.CookieJar()
        self.http = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(self.jar))
        self.ok("POST", "/api/auth/login", {"email": email, "password": password})

    def call(self, method, path, body=None, headers=None):
        csrf = next((c.value for c in self.jar if c.name.endswith("egret_csrf")), "")
        req = urllib.request.Request(
            self.base + path,
            method=method,
            data=None if body is None else json.dumps(body).encode(),
            headers={"content-type": "application/json", "X-Egret-CSRF": csrf, **(headers or {})},
        )
        try:
            with self.http.open(req, timeout=180) as r:
                text, status, self.etag = r.read(), r.status, r.headers.get("ETag")
        except urllib.error.HTTPError as e:
            text, status = e.read(), e.code
        try:
            return status, json.loads(text) if text else None
        except ValueError:
            return status, {"raw": text[:300].decode(errors="replace")}

    def ok(self, method, path, body=None, headers=None):
        status, out = self.call(method, path, body, headers)
        if status >= 300:
            sys.exit(f"workbook.py: {method} {path} answered {status}: {json.dumps(out)[:600]}")
        return out


class Book:
    """One person's view of one workbook."""

    def __init__(self, api, book):
        self.api, self.at = api, f"/api/v1/ws/default/sheets/{book}"

    def open(self, tab):
        return self.api.ok("POST", f"{self.at}/tabs/{tab}/open")

    def window(self, table, offset=0, limit=100, session=None):
        session = session or self.open(table)["session"]
        for _ in range(60):
            status, out = self.api.call(
                "POST", f"{self.at}/tabs/{table}/window", {"offset": offset, "limit": limit, "session": session})
            if status != 202:
                break
            time.sleep(1)
        if status != 200:
            sys.exit(f"workbook.py: window of {table} answered {status}: {json.dumps(out)[:600]}")
        return out

    def rev(self):
        self.api.ok("GET", self.at)
        return self.api.etag.removeprefix("W/").strip('"')

    def ops(self, tab, *ops, session=None):
        body = {"ops": list(ops)}
        if session:
            body["session"] = session
        return self.api.ok("POST", f"{self.at}/tabs/{tab}/cells", body, {"If-Match": f'"{self.rev()}"'})


def area(r0, c0, r1, c1):
    return {"r0": r0, "c0": c0, "r1": r1, "c1": c1}


def more_than(n):
    return {"kind": "number", "op": "gt", "a": n}


def scale(low="#f8696b", high="#63be7b"):
    return {"kind": "scale", "min": {"kind": "min", "color": low}, "max": {"kind": "max", "color": high}}


def rule(id, target, when, **style):
    out = {"id": id, "target": target, "when": when}
    return {**out, "style": style} if style else out


def on_cells(*ranges):
    return {"kind": "cells", "ranges": list(ranges)}


def on_columns(*columns):
    return {"kind": "columns", "columns": list(columns)}


def insert(rule, at, object=None):
    return {"op": "cond_insert", "rule": rule, "at": at, **({"object": object} if object else {})}


def pivot(id, name, anchor, measure):
    return {
        "type": "pivot", "id": id, "name": name, "anchor": anchor,
        "viz": {
            "source": {"tab": "staff"}, "viz_type": "pivot_table", "filters": [],
            "params": {
                "version": 2,
                "spec": {"metrics": [measure], "dimensions": ["region"], "columns": [], "filters": [], "orderby": [],
                         "row_limit": 10000, "rollup_groups": [["region"]], "temporal_units": {}},
                "settings": {"pivot.rows": ["region"], "pivot.cols": [], "pivot.metrics": [measure],
                             "pivot.showRowTotals": True, "pivot.showColTotals": True},
            },
        },
    }


def make(api, database, fq):
    catalog, schema, table = fq.split(".")
    source = {"type": "table", "database_id": database, "catalog": catalog, "schema": schema, "table": table}
    root = "/api/v1/ws/default/sheets"
    found = api.ok("GET", f"{root}?q=Sheets%20e2e")
    for old in found if isinstance(found, list) else found["items"]:
        if old["name"] == WORKBOOK:
            api.ok("POST", f"{root}/{old['id']}/trash")
            api.ok("DELETE", f"{root}/{old['id']}")
    tabs = [("staff1", "Staff"), ("pivots", "Pivots"), ("cells", "Cells"), ("extract", "Extract")]
    doc = {"schema": 2, "active_tab": "staff1", "tabs": [{"key": k, "name": n, "kind": "sheet"} for k, n in tabs]}
    book = api.ok("POST", root, {"name": WORKBOOK, "doc": doc})["id"]
    b = Book(api, book)

    # 1. A connected table with a rule on a column that is masked for one person, and a scale on it.
    whole = {"type": "table", "id": "staff", "name": "Staff table", "anchor": {"r": 0, "c": 0},
             "size": {"rows": 25, "cols": 7}, "source": source,
             "sort": [{"column": "id", "dir": "asc"}]}  # the same rows on every first screen
    b.ops("staff1", {"op": "object_insert", "object": whole, "auto_cols": True})
    b.ops("staff1",
          insert(rule("t_high", on_columns("salary"), more_than(HIGH), fill="#ffc7ce"), 0, "staff"),
          insert(rule("t_left", on_columns("status"), {"kind": "text", "op": "equals", "value": "left"}, strike=True), 1, "staff"),
          insert(rule("t_scale", on_columns("salary"), scale()), 2, "staff"))
    # 2. Two pivots: hours, which everyone sees, and salaries, which are masked for one person.
    b.ops("pivots", {"op": "object_insert", "object": pivot("hours", "Hours by region", {"r": 0, "c": 0}, "sum:hours")})
    b.ops("pivots", {"op": "object_insert", "object": pivot("pay", "Salary by region", {"r": 0, "c": 5}, "sum:salary")})
    # A rule over the cells of the second one.
    b.ops("pivots", insert(rule("p_pay", on_cells(area(1, 5, 12, 7)), more_than("0"), fill="#c6efce"), 0))
    # 3. Rules of each kind on plain cells, and alternating colours.
    inputs = [["Item", "Amount", "Note"]] + [[f"Item {i}", str(i * 10), "late" if i % 3 == 0 else ""] for i in range(1, 11)]
    b.ops("cells", {"op": "set_range", "r": 0, "c": 0, "inputs": inputs},
          insert(rule("c_number", on_cells(area(1, 1, 10, 1)), more_than("50"), b=True), 0),
          insert(rule("c_text", on_cells(area(1, 2, 10, 2)), {"kind": "text", "op": "contains", "value": "late"}, color="#9c0006"), 1),
          insert(rule("c_formula", on_cells(area(1, 0, 10, 0)), {"kind": "formula", "formula": "=$B2>=90"}, fill="#ffeb9c"), 2),
          insert(rule("c_scale", on_cells(area(1, 1, 10, 1)), scale()), 3),
          {"op": "band_set", "band": {"id": "c_band", "range": area(0, 0, 10, 2), "header": "#d9d9d9",
                                      "first": "#ffffff", "second": "#f3f3f3"}})
    # 4. A small table, and its rows copied into cells with a link.
    few = {"type": "table", "id": "few", "name": "Few", "anchor": {"r": 0, "c": 0}, "size": {"rows": 20, "cols": 7},
           "source": source, "filters": [{"column": "id", "op": "le", "values": [str(FEW)]}]}
    b.ops("extract", {"op": "object_insert", "object": few, "auto_cols": True})
    session, at = b.open("few")["session"], {"r": 0, "c": 9}
    seen = api.ok("POST", f"{b.at}/tabs/extract/extract/preview",
                  {"object": "few", "source_session": session, "mode": "extract", "at": at, "header": True, "extract_id": None})
    b.ops("extract", {"op": "extract", "object": "few", "source_session": session, "review": seen["review"], "at": at,
                      "header": True, "link": True, "skip_columns": seen["masked"], "accept_unknown": seen["unknown"]})
    # 5. Comments: on a row the north reads, on one it does not, and on a cell.
    api.ok("PUT", f"{b.at}/tables/staff/row-key", {"columns": ["id"]})
    session = b.open("staff")["session"]
    row = lambda key: {"kind": "table_row", "object": "staff", "session": session, "key": [key], "column": None}
    for anchor, text in [(row("4"), "Row 4 is in the north"), (row("5"), "Row 5 is in the east"),
                         ({"kind": "cell", "tab": "cells", "r": 1, "c": 1}, "A comment on a cell")]:
        api.ok("POST", f"{b.at}/comments", {"rev": int(b.rev()), "anchor": anchor, "body": text, "mentions": []})
    return book


def salary(id):
    """The formula of start.sh."""
    return (50_000 + id * 7919 % 20_000 if id % 4 == 0 else 30_000 + id * 7919 % 70_000) + 0.25


def expected(name):
    masked, north = name == "sheets_masked", name == "sheets_north"
    out = {
        "masked": ["email", "salary"] if masked else [],
        "rows": NORTH if north else ROWS,
        "salaries": not masked,
        "table_skipped": [("t_high", "masked"), ("t_scale", "masked")] if masked else [],
        "pivots": {"hours": ("ok", []), "pay": ("ok", ["salary"] if masked else [])},
        "pivot_colours": not masked,
        "pivot_skipped": [("p_pay", "masked")] if masked else [],
        "cell_colours": 15,
        "extract_has_email": True,  # an extract is plain cells: everyone reads it
        "row_comments": ["4"] if north else ["4", "5"],
        "extract": (403, "extract_forbidden") if name == "sheets_noexport" else (FEW // 4 if north else FEW, ["email", "salary"] if masked else []),
    }
    if not north:
        out["colours_at_50000"] = not masked
    return out


def compare(seen):
    wrong = []
    for name, got in seen.items():
        for key, want in expected(name).items():
            if got.get(key) != want:
                wrong.append(f"{name}: {key} is {got.get(key)!r}, not {want!r}")
        high = [] if name == "sheets_masked" else got["high_expected"]
        if got["high"] != high:
            wrong.append(f"{name}: rows coloured by the salary rule are {got['high']}, not {high}")
    if not seen["sheets_all"]["high"] or seen["sheets_north"]["high"]:
        wrong.append("the salary rule must colour rows of sheets_all and none of sheets_north")
    colours = [seen[n]["scale_of_4"] for n in ["sheets_all", "sheets_north", "sheets_masked"]]
    if None in colours[:2] or colours[0] == colours[1] or colours[2] is not None:
        wrong.append(f"colour of row 4 in the scale for all, north and masked: {colours}")
    return wrong


def look(api, book):
    """What one person sees, as plain values that can be compared."""
    b, out = Book(api, book), {}
    head = b.open("staff")
    ids = [c["id"] for c in head["columns"]]
    out["masked"] = sorted(c["id"] for c in head["columns"] if c["masked"])
    first = b.window("staff", session=head["session"])
    total = api.ok("POST", f"{b.at}/tabs/staff/count", {"session": head["session"]})["total"]
    out["rows"] = total
    out["salaries"] = any(r[ids.index("salary")].get("v") is not None for r in first["rows"])
    cond = first.get("cond") or {"styles": [], "cells": [], "skipped": []}
    out["table_skipped"] = sorted((s["rule"], s["reason"]) for s in cond["skipped"])
    fills = {(r, c): cond["styles"][s].get("fill") for r, c, s in cond["cells"]}
    pay = ids.index("salary")
    at = {int(r[ids.index("id")]["v"]): i for i, r in enumerate(first["rows"])}
    out["high"] = sorted(k for k, i in at.items() if fills.get((i, pay)) == "#ffc7ce")
    out["high_expected"] = sorted(k for k in at if salary(k) > float(HIGH))
    # The colour of id 4 in the scale: its ends come from the person's own rows.
    out["scale_of_4"] = fills.get((at[4], pay))
    if total > 50_000:
        far = b.window("staff", offset=50_000, session=head["session"]).get("cond") or {"cells": []}
        out["colours_at_50000"] = any(c == pay for _, c, _ in far["cells"])

    sheet = b.open("pivots")
    if sheet.get("pivots_pending"):
        api.ok("POST", f"{b.at}/tabs/pivots/pivots/run", {"session": sheet["session"], "pivots": []})
        sheet = b.open("pivots")
    views = {o["id"]: o["pivot"] for o in sheet["objects"]}
    out["pivots"] = {k: (v["state"], v["masked_fields"]) for k, v in sorted(views.items())}
    view = api.ok("POST", f"{b.at}/tabs/pivots/cells/format-view", {"session": sheet["session"], "range": area(0, 0, 20, 9)})
    out["pivot_colours"], out["pivot_skipped"] = len(view["cells"]) > 0, [(s["rule"], s["reason"]) for s in view["skipped"]]

    view = api.ok("POST", f"{b.at}/tabs/cells/cells/format-view", {"range": area(0, 0, 10, 2)})
    out["cell_colours"] = len(view["cells"])
    cells = api.ok("POST", f"{b.at}/tabs/extract/cells/read", {"range": area(0, 9, FEW, 15)})
    out["extract_has_email"] = "mark-000001@example.com" in json.dumps(cells)
    page = api.ok("GET", f"{b.at}/comments/rows?object=staff&session={head['session']}")
    out["row_comments"] = sorted(t["anchor"]["key"]["values"][0] for t in page["threads"])
    session = b.open("few")["session"]
    status, answer = api.call("POST", f"{b.at}/tabs/extract/extract/preview", {
        "object": "few", "source_session": session, "mode": "extract", "at": {"r": 60, "c": 0}, "header": True, "extract_id": None})
    out["extract"] = (answer["rows"], sorted(answer["masked"])) if status == 200 else (status, answer.get("code"))
    return out


def main():
    p = argparse.ArgumentParser()
    for a in ["api", "ui", "database", "table", "password", "out"]:
        p.add_argument(f"--{a}", required=True)
    a = p.parse_args()
    who = {n: Api(a.api, f"{n}@egret.local", a.password) for n in PEOPLE}
    book = make(who["sheets_all"], a.database, a.table)
    with ThreadPoolExecutor() as pool:
        seen = dict(zip(who, pool.map(lambda api: look(api, book), who.values())))
    wrong = compare(seen)
    if wrong:
        sys.exit("workbook.py: the stack is not what the tests need:\n  " + "\n  ".join(wrong))
    with open(a.out, "w") as f:
        json.dump({
            "base_url": a.ui, "api_url": a.api, "workspace": "default", "database_id": a.database, "table": a.table,
            "workbook_id": book, "workbook_name": WORKBOOK, "password": a.password,
            "tabs": {"staff": "staff1", "pivots": "pivots", "cells": "cells", "extract": "extract"},
            "objects": {"table": "staff", "pivot_hours": "hours", "pivot_salary": "pay", "small_table": "few"},
            "users": {n.removeprefix("sheets_"): {"email": f"{n}@egret.local", "sees": seen[n]} for n in PEOPLE},
        }, f, indent=1)
    for n in PEOPLE:
        s = seen[n]
        print(f"  {n:16} {s['rows']:>6} rows  masked: {', '.join(s['masked']) or '-':14} scale of row 4: {s['scale_of_4'] or '-':8} extract: {s['extract'][0]}")


if __name__ == "__main__":
    main()
