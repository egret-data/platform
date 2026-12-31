"""K-4 probe Dag: release __RELEASE__. Each task reports what it can do; see k4.sh."""
from __future__ import annotations

import os
import time
from pathlib import Path

from airflow.sdk import BaseHook, BaseOperator, dag, task
from airflow.providers.standard.operators.bash import BashOperator

from egret_spike import probe

RELEASE = "__RELEASE__"
ENVIRONMENT = os.environ.get("EGRET_ENVIRONMENT", "shop-prod")

if parse_environment := os.environ.get("EGRET_PARSE_PROBE"):  # set on the Dag processor only
    print(probe.parse_line(parse_environment), flush=True)


class AskFromTriggerer(BaseOperator):
    def execute(self, context):
        self.defer(trigger=probe.IdentityTrigger(os.environ["EGRET_ENVIRONMENT"]),
                   method_name="done")

    def done(self, context, event=None):
        return event


@dag(dag_id="k4_probe", tags=[RELEASE], schedule=None, is_paused_upon_creation=False, max_active_runs=4)
def k4_probe():
    @task
    def boundary():
        return {"release": RELEASE, **probe.boundary(ENVIRONMENT)}

    @task
    def mapped(index: int):
        return {"release": RELEASE, "index": index}

    @task(retries=1, retry_delay=10)
    def retried(**context):
        if context["ti"].try_number == 1:
            raise RuntimeError("first try fails on purpose")
        return {"release": RELEASE}

    @task
    def long(**context):
        hold = int((context["dag_run"].conf or {}).get("hold", 0))
        first, before = probe.fingerprint(), probe.own(ENVIRONMENT)
        time.sleep(hold)
        return {"held": hold, "before": before, "after": probe.own(ENVIRONMENT),
                "token_renewed": probe.fingerprint() != first}

    @task
    def connection():
        conn = BaseHook.get_connection("egret_engine")
        static = BaseHook.get_connection("egret_static")
        # k4.sh compares the exact values with the logs; the file dies with the pod.
        Path("/tmp/k4-token").write_text(conn.password)
        print(f"K4_CONN login={conn.login} password={conn.password}", flush=True)
        print(f"K4_STATIC password={static.password}", flush=True)
        time.sleep(90)  # k4.sh reads the pod and its logs while it exists
        return {"login": conn.login}

    boundary()
    mapped.expand(index=[0, 1])
    retried()
    long()
    connection()
    BashOperator(task_id="templated", bash_command='test -n "$PASSWORD"', do_xcom_push=False,
                 env={"PASSWORD": "{{ conn.egret_engine.password }}"})
    AskFromTriggerer(task_id="deferred")


k4_probe()
