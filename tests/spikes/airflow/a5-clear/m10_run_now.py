"""Rows 10 and 11: POST dagRuns with bundle_version, a fixed run id and drain_dag."""

from collections import Counter

from common import *


def files(release_name, secs=0):
    return {
        "changes": dag_source("changes", [bash("changes", "a", "a", secs=secs)]),
        "now": dag_source("now", [bash("now", "a", "a", secs=3), bash("now", "b", "b"), "a >> b"],
                          "timedelta(seconds=30)", ", catchup=False") + f"# {release_name}\n",
        "breaks": dag_source("breaks", [bash("breaks", "a", "a")]),
        "needs": dag_source("needs", [bash("needs", "a", "a")], extra=', params={"day": Param(type="string")}'),
    }


def post(dag_id, run_id, **body):
    return trigger(dag_id, run_id, **body)


def row_of(dag_id, run_id):
    got = run(dag_id, run_id)
    return got.get("_status") or (got["state"], got.get("bundle_version"))


deploy("v1", files("v1"))
for n in (1, 2, 3):
    rid = f"egret-run-{n}"
    got = at_once(10, lambda: post("now", rid, bundle_version="v1", drain_dag=True))
    log("row10", n, "ten at once", dict(Counter(status(a) for a, _ in got)), {detail(a)[:90] for a, _ in got if status(a) != 200},
        "seconds", min(s for _, s in got), "to", max(s for _, s in got), "| DAG right after", state("now").get("scheduling_state"))
    until(lambda: state("now")["scheduling_state"] == "paused", 60)
    log("  ended:", run("now", rid)["state"], "| runs now", [r["dag_run_id"] for r in runs("now")], "| DAG",
        state("now").get("scheduling_state"))
late = post("now", "egret-run-1", bundle_version="v1", drain_dag=True)
log("row10 same run id after it ended", status(late), detail(late), "| DAG", state("now").get("scheduling_state"))

active("changes")
assert fresh("changes", "in-v1") == "success"  # a version with no task instance is rewritten in place
sched("changes", "paused")
deploy("v2", files("v2", secs=1))  # "now" serializes as in v1, "changes" does not
for dag_id, what in (("now", "the DAG is the same in v1 and v2"), ("changes", "the DAG differs in v2")):
    got = post(dag_id, "older", bundle_version="v1", drain_dag=True)
    log("row10 bundle_version v1 while v2 is current;", what, "->", status(got), detail(got), got.get("bundle_version"))
    if status(got) == 200:
        log("  ends", ended(dag_id, "older"))
        until(lambda: state(dag_id)["scheduling_state"] == "paused", 60)

(RELEASES / "v9").mkdir(exist_ok=True)
(RELEASES / "v9" / "now.py").write_text(files("v9")["now"])
for label, version in (("files there, never loaded", "v9"), ("no such release", "nope")):
    rid = f"unloaded-{version}"
    got = post("now", rid, bundle_version=version, drain_dag=True)
    log("row11 version", label, status(got), detail(got), "| row right after", row_of("now", rid))
    time.sleep(20)
    log("  20 s later", row_of("now", rid), states("now", rid) if status(got) == 200 else "",
        "| DAG", state("now").get("scheduling_state"))
    if status(got) == 200:
        api("PATCH", f"/api/v2/dags/now/dagRuns/{rid}", {"state": "failed"})
        sched("now", "paused")

broken = files("v3")
broken["breaks"] = "from airflow.sdk import DAG\nimport no_such_module\n"
broken["never"] = "from airflow.sdk import DAG\nimport no_such_module\n"
deploy("v3", broken, ids=["now", "needs"])
until(lambda: api("GET", "/api/v2/importErrors")["total_entries"] >= 2, 60)
log("row11 breaks:", state("breaks"), "has_import_errors", api("GET", "/api/v2/dags/breaks").get("has_import_errors"))
for label, dag_id, version in (("file does not load, asked for v3", "breaks", "v3"),
                               ("file does not load, no version", "breaks", None),
                               ("never loaded DAG with import error", "never", "v3")):
    rid = f"err-{dag_id}-{version}"
    got = post(dag_id, rid, drain_dag=True, **({"bundle_version": version} if version else {}))
    log("row11", label, status(got), detail(got))
    if status(got) == 200:
        time.sleep(20)
        log("  20 s later", row_of(dag_id, rid), states(dag_id, rid), "| DAG", state(dag_id))

got = post("needs", "no-param", bundle_version="v3", drain_dag=True)
log("row11 parameter without default, not given", status(got), detail(got), "| row", row_of("needs", "no-param"),
    "| DAG", state("needs").get("scheduling_state"))
got = post("needs", "with-param", bundle_version="v3", drain_dag=True, conf={"day": "x"})
log("row11 the same, given", status(got), ended("needs", "with-param"))
