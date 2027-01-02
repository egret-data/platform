"""Row 5: a group with setup and teardown, the task between them failed."""

from common import *

D = "with_setup"
body = [
    'with TaskGroup("g"):',
    "    " + bash(D, "up", "create", "g.create"),
    "    " + bash(D, "work", "work", "g.work"),
    "    " + bash(D, "down", "remove", "g.remove"),
    "    up >> work >> down.as_teardown(setups=up)",
    bash(D, "after", "after"),
    "work >> after",
]
deploy("m5", {D: dag_source(D, body)})
active(D)


def failed_run(r):
    flag(D, "g.work", r)
    end = fresh(D, r)
    flag(D, "g.work", r, on=False)
    log(" ", r, "run", end, states(D, r))


def finish(label, r, wanted):
    before = ids(D, r)
    got = clear(D, body_by_ids(r, [before[w] for w in wanted]))
    new = changed(before, ids(D, r))
    end = ended(D, r)
    order = sql(f"select task_id from task_instance where dag_id='{D}' and run_id='{r}' and working_set "
                f"and try_number>1 order by start_date").split()
    log("row5", label, "status", status(got), detail(got), "| new ids", new, "| run", end, states(D, r),
        "| ran again, in order of start:", order)


failed_run("only")
log("row5 preview task_ids=g.work:", sorted(preview(D, "only", task_ids=["g.work"], only_failed=False)))
log("row5 preview task_ids=g.work downstream:",
    sorted(preview(D, "only", task_ids=["g.work"], include_downstream=True, only_failed=False)))
log("row5 preview whole run only_failed:", sorted(preview(D, "only", only_failed=True)))
finish("ids of work and after", "only", ["g.work", "after"])
failed_run("with_setup_id")
finish("ids of create, work, after", "with_setup_id", ["g.create", "g.work", "after"])
failed_run("all")
finish("ids of create, work, remove, after", "all", ["g.create", "g.work", "g.remove", "after"])
