"""Shared by the K-10 measurements. Standard library only."""

import json
import os
import re
import shutil
import subprocess
import time
import urllib.error
import urllib.request
from pathlib import Path

BASE = "http://127.0.0.1:18080"
RELEASES = Path(os.environ.get("K10_WORK", "/tmp/k10")) / "releases"
_token = None


def api(method, path, body=None):
    global _token
    if _token is None and path != "/auth/token":
        _token = api("GET", "/auth/token")["access_token"]
    req = urllib.request.Request(BASE + path, method=method, data=None if body is None else json.dumps(body).encode())
    req.add_header("Content-Type", "application/json")
    if _token:
        req.add_header("Authorization", f"Bearer {_token}")
    try:
        with urllib.request.urlopen(req, timeout=30) as resp:
            return json.loads(resp.read() or "null")
    except urllib.error.HTTPError as e:
        return {"_status": e.code, "_detail": e.read().decode()[:300]}
    except OSError as e:
        return {"_status": 0, "_detail": str(e)}


def dag(dag_id, tasks=(("a", 20), ("b", 3)), schedule="None", extra="", retries=0):
    """Source of a DAG whose tasks sleep one after the other and print the release they run from."""
    lines = [
        "from datetime import datetime, timedelta",
        "from airflow.sdk import DAG",
        "from airflow.providers.standard.operators.bash import BashOperator",
        f'with DAG("{dag_id}", schedule={schedule}, start_date=datetime(2026, 1, 1){extra}) as d:',
    ]
    for name, secs in tasks:
        lines.append(
            f'    {name} = BashOperator(task_id="{name}", retries={retries}, '
            f'bash_command="echo RELEASE=$(basename $(dirname {{{{ dag.fileloc }}}})); sleep {secs}")'
        )
    if len(tasks) > 1:
        lines.append("    " + " >> ".join(n for n, _ in tasks))
    return "\n".join(lines) + "\n"


def release(version, files):
    d = RELEASES / version
    shutil.rmtree(d, ignore_errors=True)
    d.mkdir(parents=True)
    for name, source in files.items():
        (d / f"{name}.py").write_text(source)


def point(version):
    tmp = RELEASES / "current.tmp"
    tmp.write_text(version)
    tmp.replace(RELEASES / "current")


def until(check, limit=90, step=0.5):
    """Seconds until check() is truthy, or None after `limit`."""
    start = time.monotonic()
    while time.monotonic() - start < limit:
        if check():
            return round(time.monotonic() - start, 1)
        time.sleep(step)
    return None


def loaded(version, ids):
    got = api("GET", f"/api/v2/dags?bundle_name=proj&bundle_version={version}&limit=100")
    have = {d["dag_id"] for d in got.get("dags", []) if not d["is_stale"]}
    return set(ids) <= have


def deploy(version, files, ids=None, limit=90):
    release(version, files)
    point(version)
    ids = list(files) if ids is None else ids
    secs = until(lambda: loaded(version, ids), limit)
    log(f"deployed {version}: confirmed after {secs} s")
    return secs


def state(dag_id):
    d = api("GET", f"/api/v2/dags/{dag_id}")
    return {k: d.get(k) for k in ("is_paused", "scheduling_state", "is_stale", "_status") if k in d}


def sched(dag_id, value):
    return api("PATCH", f"/api/v2/dags/{dag_id}", {"scheduling_state": value})


def trigger(dag_id, run_id, **body):
    return api("POST", f"/api/v2/dags/{dag_id}/dagRuns", {"dag_run_id": run_id, "logical_date": None, **body})


def run(dag_id, run_id):
    return api("GET", f"/api/v2/dags/{dag_id}/dagRuns/{run_id}")


def runs(dag_id):
    return api("GET", f"/api/v2/dags/{dag_id}/dagRuns?limit=100&order_by=run_after").get("dag_runs", [])


def tasks(dag_id, run_id):
    got = api("GET", f"/api/v2/dags/{dag_id}/dagRuns/{run_id}/taskInstances")
    return {t["task_id"]: t["state"] for t in got.get("task_instances", [])}


def task_release(dag_id, run_id, task, attempt=1):
    """The release a task ran from, out of its log file (LocalExecutor keeps it beside the scheduler)."""
    path = f"/opt/airflow/logs/dag_id={dag_id}/run_id={run_id}/task_id={task}/attempt={attempt}.log"
    got = subprocess.run(["docker", "exec", "k10-sched", "cat", path], capture_output=True, text=True)
    found = re.findall(r"RELEASE=(m\w+)", got.stdout)
    return found[-1] if found else None


def sql(query):
    return subprocess.run(
        ["docker", "exec", "k10-pg", "psql", "-U", "postgres", "-Atc", query], capture_output=True, text=True, check=True
    ).stdout.strip()


def restart(*names):
    subprocess.run(["docker", "restart", *names], check=True, capture_output=True)


def log(*parts):
    print(time.strftime("%H:%M:%S"), *parts, flush=True)
