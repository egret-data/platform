"""Point 5: intervals missed while a DAG was paused. A 10 s schedule and a 65 s pause stand for hours."""

import time
from datetime import datetime, timezone

from lib import *

files = {
    f"catchup_{v.lower()}": dag(f"catchup_{v.lower()}", (("a", 1),), "timedelta(seconds=10)", f", catchup={v}, max_active_runs=16")
    for v in ("True", "False")
}
now = datetime.now(timezone.utc)
start = f"datetime({now.year}, {now.month}, {now.day}, {now.hour}, {now.minute}, {now.second})"
files = {d: source.replace("datetime(2026, 1, 1)", start) for d, source in files.items()}
deploy("m5", files)
for d in files:
    sched(d, "active")
time.sleep(25)
for d in files:
    sched(d, "paused")
time.sleep(5)
before = {d: {r["dag_run_id"] for r in runs(d)} for d in files}
time.sleep(60)
for d in files:
    sched(d, "active")
resumed = time.time()
time.sleep(8)
for d in files:
    new = [r for r in runs(d) if r["dag_run_id"] not in before[d]]
    log(d, "runs made in the 8 s after unpausing:", len(new), [r["run_after"][11:19] for r in new])
    sched(d, "paused")
