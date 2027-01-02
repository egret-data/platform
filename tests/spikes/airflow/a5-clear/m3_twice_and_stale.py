"""Rows 3 and 4: the same clear again and ten at once; a stale, a running and a queued execution among five."""

import re
import subprocess
from collections import Counter

from common import *

D = "five"
T = "abcde"
deploy("m3", {D: dag_source(D, [bash(D, t, t) for t in T])})
active(D)

assert fresh(D, "twice") == "success"
sent = body_by_ids("twice", ids(D, "twice").values())
first, secs = timed(lambda: clear(D, sent))
log("row3 first", status(first), f"{secs}s", "cleared", first.get("total_entries"))
for label in ("at once after", "after the run ended again"):
    if label.startswith("after"):
        ended(D, "twice")
    again, secs = timed(lambda: clear(D, sent))
    log("row3 same request", label, status(again), f"{secs}s", detail(again))

for n in (1, 2, 3):
    r = f"ten{n}"
    assert fresh(D, r) == "success"
    sent = body_by_ids(r, ids(D, r).values())
    got = at_once(10, lambda: clear(D, sent))
    log("row3 ten at once", n, dict(Counter(status(a) for a, _ in got)),
        "cleared counts", [a.get("total_entries") for a, _ in got if status(a) == 200],
        "seconds", min(s for _, s in got), "to", max(s for _, s in got), {detail(a) for a, _ in got if status(a) != 200})
    ended(D, r)
    log("  tries of a:", tis(D, r)[("a", -1)]["try_number"])

# one of five is stale
assert fresh(D, "stale") == "success"
old = ids(D, "stale")
clear(D, body_by_ids("stale", [old["e"]]))
ended(D, "stale")
before = ids(D, "stale")
for dry in (True, False):
    got = clear(D, body_by_ids("stale", [old[t] for t in T], dry_run=dry))
    log(f"row4 one of five stale, dry_run={dry}", status(got), detail(got), "| changed:", changed(before, ids(D, "stale")))

# one of five is running
assert fresh(D, "running") == "success"
flag(D, "e", "running", "sleep", 25)
clear(D, body_by_ids("running", [ids(D, "running")["e"]]))
until(lambda: states(D, "running")["e"] == "running", 40)
before = ids(D, "running")
for dry, prevent in ((True, True), (False, True)):
    got = clear(D, body_by_ids("running", before.values(), dry_run=dry, prevent_running_task=prevent))
    log(f"row4 one of five running, dry_run={dry} prevent_running_task={prevent}", status(got), detail(got),
        "| changed:", changed(before, ids(D, "running")), "| e", states(D, "running")["e"])
log("  run ends", ended(D, "running"), states(D, "running"))

# one of five is queued: the task API is paused, so the worker cannot report the start
assert fresh(D, "queued") == "success"
docker("pause", "k10-xapi")
try:
    clear(D, body_by_ids("queued", [ids(D, "queued")["e"]]))
    until(lambda: states(D, "queued")["e"] == "queued", 40)
    before = ids(D, "queued")
    log("row4 states before:", states(D, "queued"))
    held = before["e"]
    got = clear(D, body_by_ids("queued", before.values()))
    log("row4 one of five queued", status(got), detail(got), "| cleared", got.get("total_entries"),
        "| changed:", changed(before, ids(D, "queued")), "| e", states(D, "queued")["e"])
finally:
    docker("unpause", "k10-xapi")
log("  run ends", ended(D, "queued"), states(D, "queued"), "tries", {name(k): t["try_number"] for k, t in tis(D, "queued").items()})
log("  executions of e (try, state, current, started):",
    sql("select concat_ws(' ', try_number, coalesce(state,'-'), 'current='||coalesce(working_set,false), 'started='||(start_date is not null)) "
        "from task_instance where dag_id='five' and run_id='queued' and task_id='e' order by try_number").split("\n"))
time.sleep(3)
got = subprocess.run(["docker", "logs", "k10-xapi"], capture_output=True, text=True)
log("  the held worker's calls:", sorted(set(re.findall(rf"method=(\w+) path=/execution/task-instances/{held}/(\w+) query= status_code=(\d+)",
                                                     got.stdout + got.stderr))))
