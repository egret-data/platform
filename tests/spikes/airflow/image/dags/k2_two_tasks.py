"""Two tasks, to show the instance's own key still works (K-2 tasks_still_run)."""

from airflow.sdk import dag, task


@dag(dag_id="k2_two_tasks", schedule=None, catchup=False)
def k2_two_tasks():
    @task
    def first() -> str:
        return "ok"

    @task
    def second(value: str) -> str:
        return value + "-2"

    second(first())


k2_two_tasks()
