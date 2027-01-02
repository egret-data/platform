"""Row 13: switched on again after three missed schedules."""

from datetime import datetime, timezone

from common import *

for catchup in (True, False):
    D = f"missed_{catchup}"
    start = datetime.now(timezone.utc).isoformat()
    source = dag_source(D, ["EmptyOperator(task_id='a')"], "timedelta(seconds=20)", f", catchup={catchup}")
    deploy(f"r_{D}", {D: source.replace("datetime(2026, 1, 1)", f"datetime.fromisoformat('{start}')")})
    active(D)
    until(lambda: len(runs(D)) >= 1, 60, 0.2)
    sched(D, "paused")
    before = {r["dag_run_id"] for r in runs(D)}
    last = runs(D)[-1]["run_after"]
    time.sleep(65)
    active(D)
    time.sleep(6)
    new = [r["run_after"] for r in runs(D) if r["dag_run_id"] not in before]
    first = len(new)
    time.sleep(20)
    later = len([r for r in runs(D) if r["dag_run_id"] not in before])
    sched(D, "paused")
    log(f"row13 catchup={catchup}: {first} in the first 6 s, {later} after 26 s")
    log(f"row13 catchup={catchup}: last run_after before {last}; 65 s paused; {len(new)} runs in 6 s:", new)
