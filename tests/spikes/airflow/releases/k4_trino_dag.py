"""K-4 on Trino: release __RELEASE__. dbt in a worker pod with the broker's engine token, as
Cosmos's TrinoJWTProfileMapping takes it from the connection. See k4_trino.sh.

The operator prints what a finished pod's log must show: `K4_DBT` (when each model ended,
counted from the token's `iat`) and `K4_SCAN` (the files under /tmp that hold the token).
"""
from __future__ import annotations

import base64
import json
import os
import re
import time
from datetime import timedelta
from pathlib import Path

from airflow.sdk import dag
from cosmos import ProfileConfig
from cosmos.operators.local import DbtRunLocalOperator
from cosmos.profiles.trino import TrinoJWTProfileMapping

RELEASE = "__RELEASE__"
ENVIRONMENT = os.environ.get("EGRET_ENVIRONMENT", "shop-prod")
SCHEMA = ENVIRONMENT.replace("-", "_")
CA = os.environ.get("EGRET_TRINO_CA", "/etc/egret/trino/ca.crt")
TOKEN_ENV = TrinoJWTProfileMapping.get_env_var_name("jwt_token")
TOKEN_COPY = Path("/tmp/k4-token")  # k4_trino.sh compares the exact value; dies with the pod
# The lines of dbt.log that say when something ran, failed or was refused.
TOLD = re.compile(r"(\d+ of \d+ (OK|ERROR|SKIP)|error 401|Database Error|Runtime Error)")


def claims(token: str) -> dict:
    part = token.split(".")[1]
    return json.loads(base64.urlsafe_b64decode(part + "=" * (-len(part) % 4)))


def scan(root: Path, token: str, skip: Path = TOKEN_COPY) -> dict:
    """Which files under `root` hold the token or its signature."""
    needles = (token.encode(), token.rsplit(".", 1)[-1].encode())
    files, hits, names = 0, [], set()
    for path in root.rglob("*"):
        if path == skip or path.is_symlink() or not path.is_file():
            continue
        try:
            data = path.read_bytes()
        except OSError:
            continue
        files += 1
        names.add(path.name)
        if any(needle in data for needle in needles):
            hits.append(str(path))
    return {"files": files, "with_token": hits, "dbt_log": "dbt.log" in names,
            "run_results": "run_results.json" in names}


def told(log: str, issued: int) -> list[str]:
    """dbt.log's telling lines, each with the second since the token was issued."""
    out = []
    for line in re.sub(r"\x1b\[[0-9;]*m", "", log).splitlines():
        stamp = re.match(r"(\d\d):(\d\d):(\d\d)\.(\d+)", line)
        if stamp and TOLD.search(line):
            hours, minutes, seconds = (int(stamp.group(i)) for i in (1, 2, 3))
            of_day = hours * 3600 + minutes * 60 + seconds + float("0." + stamp.group(4))
            out.append(f"t+{(of_day - issued % 86400) % 86400:.1f} {line[stamp.end():].strip()[:300]}")
    return out


class Watched(DbtRunLocalOperator):
    """DbtRunLocalOperator that looks at the project folder before Cosmos removes it."""

    def invoke_dbt(self, command, env, cwd, **kwargs):
        token = env[TOKEN_ENV]
        TOKEN_COPY.write_text(token)
        issued, expires = claims(token)["iat"], claims(token)["exp"]
        print(f"K4_DBT start t+{time.time() - issued:.1f} lifetime={expires - issued}", flush=True)
        try:
            result = super().invoke_dbt(command=command, env=env, cwd=cwd, **kwargs)
            print(f"K4_DBT end t+{time.time() - issued:.1f} success={getattr(result, 'success', None)}", flush=True)
            if failure := getattr(result, "exception", None):
                print(f"K4_DBT exception {type(failure).__name__}: {str(failure)[:300]}", flush=True)
            return result
        finally:
            log = Path(cwd, "logs", "dbt.log")
            for line in told(log.read_text(errors="replace"), issued) if log.is_file() else []:
                print(f"K4_DBT log {line}", flush=True)
            found = scan(Path("/tmp"), token)
            print(f"K4_SCAN files={found['files']} with_token={len(found['with_token'])} "
                  f"dbt_log={found['dbt_log']} run_results={found['run_results']} {found['with_token']}", flush=True)
            time.sleep(int(kwargs["context"]["dag_run"].conf.get("hold", 0)))  # for k4_trino.sh


def model(dag_id: str, select: str, conn_id: str = "egret_engine"):
    @dag(dag_id=dag_id, tags=[RELEASE], schedule=None, is_paused_upon_creation=False)
    def build():
        Watched(
            task_id="dbt", select=[select], project_dir=str(Path(__file__).parent / "dbt"),
            profile_config=ProfileConfig(
                profile_name="egret", target_name="run",
                profile_mapping=TrinoJWTProfileMapping(conn_id=conn_id, profile_args={
                    "database": "memory", "schema": SCHEMA, "cert": CA, "threads": 1})),
            install_deps=False, emit_datasets=False, retries=0, execution_timeout=timedelta(seconds=900),
        )

    return build()


model("k4_trino_whoami", "whoami")
model("k4_trino_one", "tag:one")  # case a
model("k4_trino_steps", "tag:steps")  # case b
model("k4_trino_steps_long", "tag:steps", "egret_engine_long")  # case c
