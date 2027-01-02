"""Point 3: what a task of a run on the older release is given after the DAG's version row moved on."""

from lib import *

files = {"vd": dag("vd", (("a", 12), ("b", 1)))}
(RELEASES / "seen.log").unlink(missing_ok=True)
deploy("m3c", {**files, "other": dag("other")})
sched("vd", "active")
trigger("vd", "r1")
until(lambda: tasks("vd", "r1").get("a") == "running", 40)
deploy("m3d", {**files, "other": dag("other", (("a", 1),))})
until(lambda: run("vd", "r1").get("state") == "success", 60)
log("bundle as given to tasks a, b (version, version_data):", (RELEASES / "seen.log").read_text().split("\n")[:-1])
log("a ran", task_release("vd", "r1", "a"), "b ran", task_release("vd", "r1", "b"))
