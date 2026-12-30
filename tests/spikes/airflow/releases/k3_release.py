"""K-3 marker DAG: every task reports the release from this file and from the helper beside it."""
import json
import pathlib
import time
from datetime import timedelta

from airflow.sdk import dag, task
from egret_release_helper import MARKER as HELPER_MARKER

FILE_MARKER = "__RELEASE__"


def markers() -> dict:
    record = pathlib.Path(__file__).with_name(".egret-fetch.json")
    result = {
        "dag_file": FILE_MARKER,
        "helper": HELPER_MARKER,
        "fetch": json.loads(record.read_text()) if record.exists() else None,
    }
    print(result)
    return result


@dag(
    dag_id="k3_release",
    description=f"release {FILE_MARKER}",
    schedule=None,
    catchup=False,
    max_active_runs=16,
    is_paused_upon_creation=False,
    default_args={"retries": 8, "retry_delay": timedelta(seconds=20)},
)
def k3_release():
    @task
    def first(**context) -> dict:
        time.sleep(int((context["dag_run"].conf or {}).get("hold", 0)))
        return markers()

    @task
    def second() -> dict:
        return markers()

    first() >> second()


k3_release()
