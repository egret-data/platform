"""The second expected DAG of a release: a confirmation needs every one of them."""
import time

from airflow.sdk import dag, task

FILE_MARKER = "__RELEASE__"
__SLOW__


@dag(dag_id="k3_other", description=f"release {FILE_MARKER}", schedule=None, catchup=False)
def k3_other():
    @task
    def only() -> str:
        return FILE_MARKER

    only()


k3_other()
