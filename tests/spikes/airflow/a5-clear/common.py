"""Shared by the A5 clear measurements, on top of K-10's lib.py."""

import os
import subprocess
import sys
import threading
import time
from pathlib import Path

os.environ.setdefault("K10_WORK", "/tmp/a5-clear")
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "k10"))

from lib import RELEASES, api, deploy, log, run, runs, sched, sql, state, trigger, until  # noqa: E402,F401

FLAGS = RELEASES / "flags"
HEADER = """from datetime import datetime, timedelta
from airflow.sdk import DAG, Param, TaskGroup, task
from airflow.providers.standard.operators.bash import BashOperator
from airflow.providers.standard.operators.empty import EmptyOperator
"""


def cmd(dag_id, name, secs=0):
    """A task that fails while `<dag>.<task>.<run>.fail` exists and sleeps what `….sleep` says."""
    f = f"/releases/flags/{dag_id}.{name}.{{{{ run_id }}}}"
    return f"sleep $(cat '{f}.sleep' 2>/dev/null || echo {secs}); test ! -e '{f}.fail'"


def bash(dag_id, var, name, full=None, secs=0, extra=""):
    return f'{var} = BashOperator(task_id="{name}", bash_command="{cmd(dag_id, full or name, secs)}"{extra})'


def dag_source(dag_id, body, schedule="None", extra=""):
    head = f'with DAG("{dag_id}", schedule={schedule}, start_date=datetime(2026, 1, 1){extra}):'
    return HEADER + head + "\n" + "".join(f"    {line}\n" for line in body)


def flag(dag_id, task, run_id, kind="fail", value="", on=True):
    FLAGS.mkdir(exist_ok=True)
    f = FLAGS / f"{dag_id}.{task}.{run_id}.{kind}"
    if on:
        f.write_text(str(value))
    else:
        f.unlink(missing_ok=True)


def tis(dag_id, run_id):
    """{(task_id, map_index): task instance} as the public API lists them."""
    out, offset = {}, 0
    while True:
        got = api("GET", f"/api/v2/dags/{dag_id}/dagRuns/{run_id}/taskInstances?limit=100&offset={offset}")
        page = got["task_instances"]
        out.update({(t["task_id"], t["map_index"]): t for t in page})
        offset += len(page)
        if not page or offset >= got["total_entries"]:
            return out


def name(key):
    return key[0] if key[1] < 0 else f"{key[0]}[{key[1]}]"


def states(dag_id, run_id):
    return {name(k): t["state"] for k, t in sorted(tis(dag_id, run_id).items())}


def ids(dag_id, run_id):
    return {name(k): t["id"] for k, t in sorted(tis(dag_id, run_id).items())}


def changed(before, after):
    return sorted(k for k in before if after.get(k) != before[k])


def ended(dag_id, run_id, limit=120):
    until(lambda: run(dag_id, run_id).get("state") in ("success", "failed"), limit)
    return run(dag_id, run_id).get("state")


def body_by_ids(run_id, wanted, dry_run=False, **over):
    """What section 7.1 of the design says Egret sends."""
    return {
        "dry_run": dry_run, "dag_run_id": run_id, "task_instance_ids": list(wanted), "only_failed": False,
        "only_running": False, "include_upstream": False, "include_downstream": False,
        "include_later_loop_iterations": False, "run_on_latest_version": False, "prevent_running_task": True, **over,
    }


def clear(dag_id, body):
    return api("POST", f"/api/v2/dags/{dag_id}/clearTaskInstances", body)


def preview(dag_id, run_id, **body):
    got = clear(dag_id, {"dry_run": True, "dag_run_id": run_id, "run_on_latest_version": False, **body})
    return {name((t["task_id"], t["map_index"])): t["id"] for t in got.get("task_instances", [])} or got


def status(got):
    return got.get("_status", 200) if isinstance(got, dict) else 200


def detail(got):
    return got.get("_detail", "")[:160] if isinstance(got, dict) else ""


def timed(call):
    start = time.monotonic()
    got = call()
    return got, round(time.monotonic() - start, 3)


def at_once(n, call):
    """n calls released together: [(answer, seconds)]."""
    gate, out = threading.Barrier(n), [None] * n

    def one(i):
        gate.wait()
        out[i] = timed(call)

    threads = [threading.Thread(target=one, args=(i,)) for i in range(n)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    return out


def docker(*args):
    subprocess.run(["docker", *args], check=True, capture_output=True)


def active(dag_id):
    sched(dag_id, "active")


def fresh(dag_id, run_id, limit=120):
    trigger(dag_id, run_id)
    return ended(dag_id, run_id, limit)
