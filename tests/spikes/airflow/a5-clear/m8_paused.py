"""Rows 8 and 9: clear on a run of a paused DAG, then draining, in both orders, late, and twice."""

from common import *


def case(label, order, standing, late=0, patches=1):
    D = "p_" + label
    body = [bash(D, "a", "a", secs=1), bash(D, "b", "b", secs=1), "a >> b"]
    deploy("r_" + label, {D: dag_source(D, body, "timedelta(seconds=30)", ", catchup=False")})
    flag(D, "b", "r1")
    active(D)
    trigger(D, "r1")
    assert ended(D, "r1") == "failed"
    flag(D, "b", "r1", on=False)
    if standing:
        flag(D, "a", "r2", "sleep", 8)
        trigger(D, "r2")
        until(lambda: states(D, "r2").get("a") == "running", 40)
    sched(D, "paused")
    if standing:
        time.sleep(12)
        log(" ", label, "standing run before:", run(D, "r2")["state"], states(D, "r2"))
    before = {r["dag_run_id"] for r in runs(D)}
    wanted = list(ids(D, "r1").values())

    def do_clear():
        got = clear(D, body_by_ids("r1", wanted))
        log(" ", label, "clear", status(got), "->", run(D, "r1")["state"], state(D).get("scheduling_state"))

    def do_drain():
        for _ in range(patches):
            got = sched(D, "draining")
            log(" ", label, "PATCH draining", status(got), "answer says", got.get("scheduling_state"))

    if order == "clear":
        do_clear()
        if late:
            time.sleep(late)
            log(" ", label, f"{late} s after the clear, nothing else sent:", run(D, "r1")["state"], states(D, "r1"))
        do_drain()
    else:
        do_drain()
        log(" ", label, "state right before the clear:", state(D).get("scheduling_state"))
        do_clear()
    until(lambda: state(D)["scheduling_state"] == "paused" and run(D, "r1")["state"] == "success"
          and (not standing or run(D, "r2")["state"] == "success"), 60)
    time.sleep(35)  # more than one interval: a scheduled run would show
    new = sorted(r["dag_run_id"] for r in runs(D) if r["dag_run_id"] not in before)
    log("row" + ("9" if late or patches > 1 else "8"), label, "| r1", run(D, "r1")["state"], states(D, "r1"),
        "| r2", (run(D, "r2")["state"] if standing else "-"), "| runs that appeared:", new,
        "| DAG", state(D).get("scheduling_state"))
    sched(D, "paused")


def drained_first():
    """Nothing runs: how long does `draining` last, and what does a clear sent after it get?"""
    D = "p_idle"
    deploy("r_idle", {D: dag_source(D, [bash(D, "a", "a")])})
    flag(D, "a", "r1")
    active(D)
    assert fresh(D, "r1") == "failed"
    flag(D, "a", "r1", on=False)
    secs = []
    for _ in range(5):
        sched(D, "active")
        sched(D, "draining")
        secs.append(until(lambda: state(D)["scheduling_state"] == "paused", 90, 0.2))
    log("row8 nothing running: `draining` became `paused` after", secs, "s")
    got = clear(D, body_by_ids("r1", ids(D, "r1").values()))
    time.sleep(45)
    log("row8 clear after the drain ended: status", status(got), "| 45 s later", run(D, "r1")["state"], states(D, "r1"))
    sched(D, "draining")
    log("row8 draining sent again: run", ended(D, "r1", 90), "| DAG after",
        until(lambda: state(D)["scheduling_state"] == "paused", 90), "s paused")


drained_first()
case("clear_first", "clear", False)
case("clear_first_standing", "clear", True)
case("drain_first", "drain", False)
case("drain_first_standing", "drain", True)
case("late", "clear", False, late=60)
case("late_twice", "clear", True, late=60, patches=2)
