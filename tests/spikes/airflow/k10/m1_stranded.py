"""Point 1: a run of a paused DAG, and a run whose DAG left the release."""

import time

from lib import *

files = {"paused_dag": dag("paused_dag"), "gone_dag": dag("gone_dag"), "keep": dag("keep")}
deploy("m1a", files)
for d in ("paused_dag", "gone_dag"):
    sched(d, "active")
    trigger(d, "r1")
    log(d, "a running after", until(lambda: tasks(d, "r1").get("a") == "running", 40), "s")
sched("paused_dag", "paused")
deploy("m1b", {k: v for k, v in files.items() if k != "gone_dag"})
log("gone_dag stale after", until(lambda: state("gone_dag").get("is_stale") or state("gone_dag").get("_status"), 60), "s")
time.sleep(45)
for d in ("paused_dag", "gone_dag"):
    log(d, "45 s later: run", run(d, "r1").get("state"), tasks(d, "r1"), state(d))
trigger("paused_dag", "r_paused")
time.sleep(10)
log("trigger while paused:", run("paused_dag", "r_paused").get("state"), tasks("paused_dag", "r_paused"))
sched("paused_dag", "active")
log("paused_dag resumed, success after", until(lambda: run("paused_dag", "r1").get("state") == "success", 60), "s")
deploy("m1c", files)
log("gone_dag back:", state("gone_dag"), "success after", until(lambda: run("gone_dag", "r1").get("state") == "success", 60),
    "s", run("gone_dag", "r1").get("state"), tasks("gone_dag", "r1"), "b ran", task_release("gone_dag", "r1", "b"))
