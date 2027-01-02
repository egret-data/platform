"""Point 4: restart of one component while a task runs."""

import time

from lib import *

names = ["k10-dagp", "k10-api", "k10-sched"]
files = {n[4:]: dag(n[4:], (("a", 25), ("b", 1))) for n in names}
deploy("m4", files)
for name in names:
    d = name[4:]
    sched(d, "active")
    trigger(d, "r1")
    until(lambda: tasks(d, "r1").get("a") == "running", 40)
    start = time.monotonic()
    restart(name)
    log(name, "docker restart took", round(time.monotonic() - start, 1), "s")
    if name == "k10-api":
        log("  API answers after", until(lambda: "_status" not in api("GET", "/api/v2/monitor/health"), 60), "s more")
    done = until(lambda: run(d, "r1").get("state") in ("success", "failed"), 60)
    log("  run ended after", done, "s:", run(d, "r1").get("state"), tasks(d, "r1"))
    if done is None:
        done = until(lambda: run(d, "r1").get("state") in ("success", "failed"), int(__import__("os").environ.get("K10_STUCK", "0")))
        log("  later:", done, run(d, "r1").get("state"), tasks(d, "r1"))
