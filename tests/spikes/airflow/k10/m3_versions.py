"""Point 3: a DAG that did not change between releases. Also: Clear of a run after a drain has ended."""

import time

from lib import *

files = {"same": dag("same"), "drained": dag("drained", (("a", 3), ("b", 3)))}
deploy("m3a", {**files, "other": dag("other")})
sched("same", "active")
trigger("same", "r1")
until(lambda: tasks("same", "r1").get("a") == "running", 40)
deploy("m3b", {**files, "other": dag("other", (("a", 1),))})


def show(label):
    r = run("same", "r1")
    log(label, "run", r.get("state"), "bundle_version", r.get("bundle_version"), "dag_versions",
        [(v["version_number"], v["bundle_version"]) for v in r.get("dag_versions", [])])
    log("  dag_version rows:", sql("select version_number||':'||coalesce(bundle_version,'-') from dag_version where dag_id='same' order by 1"))


until(lambda: run("same", "r1").get("state") == "success", 60)
show("finished after m3b;")
log("  a ran", task_release("same", "r1", "a"), "| b (started after m3b) ran", task_release("same", "r1", "b"))
attempt = 1
for latest in (False, None, True):
    attempt += 1
    body = {"dry_run": False} if latest is None else {"dry_run": False, "run_on_latest_version": latest}
    api("POST", "/api/v2/dags/same/dagRuns/r1/clear", body)
    time.sleep(2)
    until(lambda: run("same", "r1").get("state") == "success", 60)
    show(f"clear run_on_latest_version={latest};")
    log("  a ran", task_release("same", "r1", "a", attempt), "b ran", task_release("same", "r1", "b", attempt))

sched("drained", "active")
trigger("drained", "r1", drain_dag=True)
until(lambda: state("drained")["scheduling_state"] == "paused", 60)
api("POST", "/api/v2/dags/drained/dagRuns/r1/clear", {"dry_run": False})
time.sleep(30)
log("clear after the drain ended, 30 s:", run("drained", "r1").get("state"), tasks("drained", "r1"), state("drained"))
