"""Rows 1 and 2: the previews for the DAG of the pictures, then a clear with exactly their ids."""

from common import *

D = "daily_sales"
body = [
    bash(D, "wait", "wait_for_orders"),
    'with TaskGroup("stg_orders"):',
    "    " + bash(D, "sr", "run", "stg_orders.run"),
    "    " + bash(D, "st", "test", "stg_orders.test"),
    'with TaskGroup("fct_sales"):',
    "    " + bash(D, "fr", "run", "fct_sales.run"),
    "    " + bash(D, "ft", "test", "fct_sales.test"),
    bash(D, "send", "send_report"),
    "wait >> sr >> st >> fr >> ft >> send",
]
deploy("m1", {D: dag_source(D, body)})
active(D)

cases = []
for down in (False, True):
    for up in (False, True):
        for failed in (False, True):
            label = f"task_ids=fct_sales.run down={down:d} up={up:d} only_failed={failed:d}"
            cases.append((label, {"task_ids": ["fct_sales.run"], "include_downstream": down, "include_upstream": up,
                                  "only_failed": failed}))
for failed in (False, True):
    cases.append((f"whole run only_failed={failed:d}", {"only_failed": failed}))

for n, (label, args) in enumerate(cases):
    r = f"c{n}"
    flag(D, "fct_sales.run", r)
    assert fresh(D, r) == "failed"
    got = preview(D, r, **args)
    log("row1", label, "->", sorted(got))
    before = ids(D, r)
    flag(D, "fct_sales.run", r, on=False)
    answer = clear(D, body_by_ids(r, got.values()))
    new = changed(before, ids(D, r))
    end = ended(D, r)
    log("row2", label, "status", status(answer), detail(answer), "| new ids exactly the preview:",
        new == sorted(got), "| run", end, "|", {k: v for k, v in states(D, r).items() if v != "success"})
