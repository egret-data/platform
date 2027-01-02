"""Row 6: copies of a mapped task."""

from common import *

D = "mapped"
count = "/releases/flags/mapped.count.{{ run_id }}"
body = [
    f'make = BashOperator(task_id="make", bash_command="cat \'{count}\' 2>/dev/null || echo 3")',
    "@task",
    "def listing(n):",
    "    return list(range(int(n)))",
    "@task",
    "def copy(i):",
    "    return i",
    "items = listing(make.output)",
    "copy.expand(i=items)",
    bash(D, "after", "after"),
    "items >> after",
]
deploy("m6", {D: dag_source(D, body)})
active(D)


def one(label, r, wanted, **over):
    before = ids(D, r)
    got = clear(D, body_by_ids(r, [before[w] for w in wanted], **over))
    new = changed(before, ids(D, r))
    log("row6", label, "status", status(got), detail(got), "| new ids", new, "| run", ended(D, r), states(D, r))


assert fresh(D, "m") == "success"
log("row6 preview task_ids=copy:", sorted(preview(D, "m", task_ids=["copy"], only_failed=False)))
one("one copy", "m", ["copy[1]"])
one("all copies", "m", ["copy[0]", "copy[1]", "copy[2]"])
one("one copy, named in whole_expansion_ids", "m", ["copy[1]"], whole_expansion_ids=[ids(D, "m")["copy[1]"]])

assert fresh(D, "shrink") == "success"
old = ids(D, "shrink")
FLAGS.mkdir(exist_ok=True)
(FLAGS / "mapped.count.shrink").write_text("2")
one("make, listing and all copies, the list now has 2", "shrink", ["make", "listing", "copy[0]", "copy[1]", "copy[2]"])
log("  rows of copy:", sql("select region_index||' '||coalesce(state,'-')||' try '||try_number||' working '||working_set from "
                           "task_instance where dag_id='mapped' and run_id='shrink' and task_id='copy' and working_set order by region_index, try_number").split("\n"))
for label, wanted in (("the old id of the copy that is gone", [old["copy[2]"]]),
                      ("the present id of the gone copy's row", [ids(D, "shrink").get("copy[2]")]),
                      ("a live copy together with the old id", [ids(D, "shrink")["copy[0]"], old["copy[2]"]])):
    if None in wanted:
        log("row6", label, ": the gone copy is not listed any more")
        continue
    before = ids(D, "shrink")
    got = clear(D, body_by_ids("shrink", wanted))
    log("row6", label, "status", status(got), detail(got), "| cleared", got.get("total_entries"),
        "| new ids", changed(before, ids(D, "shrink")), "| run", ended(D, "shrink"), states(D, "shrink"))
