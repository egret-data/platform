"""Point 2: drain_dag on a trigger, and how draining ends."""

import time

from lib import *

EVERY = "timedelta(seconds=10)"
ids = ["ok", "bad", "cleared", "restarted", "ended"]
files = {i: dag(i, schedule=EVERY, extra=", catchup=False, max_active_runs=4") for i in ids}
files["bad"] = files["bad"].replace("sleep 3", "sleep 3; exit 1")
deploy("m2", files)


def scheduled(d):
    return [r for r in runs(d) if r["run_type"] == "scheduled"]


def begin(d):
    sched(d, "active")
    until(lambda: any(r["state"] == "running" for r in scheduled(d)), 40)
    resp = trigger(d, "drain", drain_dag=True)
    log(d, "trigger with drain_dag:", resp.get("_status", "ok"), resp.get("_detail", ""), state(d))
    return len(scheduled(d)), [r["dag_run_id"] for r in runs(d) if r["state"] in ("running", "queued")]


def end(d, before, active):
    secs = until(lambda: state(d)["scheduling_state"] == "paused", 90)
    log(d, "paused after", secs, "s;", "new scheduled runs:", len(scheduled(d)) - before,
        "; active then:", [run(d, r)["state"] for r in active])


for d in ("ok", "bad"):
    end(d, *begin(d))

before, active = begin("cleared")
until(lambda: run("cleared", "drain").get("state") == "success", 60)
d_state = state("cleared")
resp = api("POST", "/api/v2/dags/cleared/dagRuns/drain/clear", {"dry_run": False})
time.sleep(3)
log("clear: state before", d_state, "after clear", state("cleared"), "run", run("cleared", "drain").get("state"))
time.sleep(35)
log("35 s after clear: run", run("cleared", "drain").get("state"), tasks("cleared", "drain"), state("cleared"))

before, active = begin("restarted")
restart("k10-sched")
log("scheduler restarted while draining", state("restarted"))
end("restarted", before, active)

for how in ("active", "paused"):
    before, active = begin("ended")
    sched("ended", how)
    time.sleep(25)
    log(f"end early with {how}:", state("ended"), "new scheduled:", len(scheduled("ended")) - before,
        [run("ended", r)["state"] for r in active], tasks("ended", "drain"))
    sched("ended", "paused")
    sched("ended", "active")
    until(lambda: all(r["state"] not in ("running", "queued") for r in runs("ended")), 60)
    api("DELETE", "/api/v2/dags/ended/dagRuns/drain")
    sched("ended", "paused")
