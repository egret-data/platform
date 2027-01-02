"""Row 12: PATCH a run to failed with a running, a queued, a deferred, a rescheduling and a waiting task."""

import subprocess

from common import *

D = "stop"
body = [
    "from airflow.providers.standard.sensors.bash import BashSensor",
    bash(D, "up", "create"),
    bash(D, "running", "running", secs=120),
    bash(D, "queued", "queued"),
    'from airflow.providers.standard.sensors.date_time import DateTimeSensorAsync',
    'deferred = DateTimeSensorAsync(task_id="deferred", target_time="2099-01-01T00:00:00+00:00")',
    'poking = BashSensor(task_id="rescheduling", bash_command="false", mode="reschedule", poke_interval=300, timeout=3600)',
    bash(D, "waiting", "waiting"),
    bash(D, "down", "remove", secs=3),
    "running >> waiting",
    "up >> [running, queued, deferred, poking] >> down.as_teardown(setups=up)",
    "waiting >> down",
]
plain = [bash("plain", "running", "running", secs=120), bash("plain", "waiting", "waiting"), "running >> waiting"]
deploy("m12", {D: dag_source(D, body), "plain": dag_source("plain", plain)})
active(D)
active("plain")

trigger("plain", "p1")
until(lambda: states("plain", "p1").get("running") == "running", 60)
got = api("PATCH", "/api/v2/dags/plain/dagRuns/p1", {"state": "failed"})
log("row12 no teardown: PATCH", status(got), "answer says", got.get("state"), "| right after", states("plain", "p1"))

for n in (1, 2):
    r = f"s{n}"
    trigger(D, r)
    want = {"create": "success", "running": "running", "queued": "success", "deferred": "deferred",
            "rescheduling": "up_for_reschedule"}
    until(lambda: all(states(D, r).get(k) == v for k, v in want.items()), 90)
    docker("pause", "k10-xapi")
    try:
        clear(D, body_by_ids(r, [ids(D, r)["queued"]]))
        until(lambda: states(D, r)["queued"] == "queued", 30)
        before = states(D, r)
        got = api("PATCH", f"/api/v2/dags/{D}/dagRuns/{r}", {"state": "failed"})
        after = states(D, r)
    finally:
        docker("unpause", "k10-xapi")
    log("row12", r, "before       ", before)
    log("row12", r, "PATCH", status(got), got.get("state"), detail(got))
    log("row12", r, "right after  ", after)
    log("row12", r, "teardown done and run failed after", until(lambda: run(D, r)["state"] == "failed", 60), "s")
    time.sleep(30)
    log("row12", r, "30 s later   ", states(D, r), "run", run(D, r)["state"])
    log("  rows:", sql(f"select task_id||' try '||try_number||' '||coalesce(state,'-')||' has_start_date='||(start_date is not null) "
                       f"from task_instance where dag_id='{D}' and run_id='{r}' and working_set order by task_id").split("\n"))
    procs = subprocess.run(["docker", "exec", "k10-sched", "sh", "-c", "ps -eo args | grep -c '[s]leep 120'"],
                           capture_output=True, text=True).stdout.strip()
    log("  'sleep 120' processes left in the scheduler:", procs)
