"""One task, to show that the scheduler can start a worker pod."""

from airflow.sdk import dag, task


@dag(dag_id="a0_smoke", schedule=None, catchup=False)
def a0_smoke():
    @task
    def hello() -> str:
        return "ok"

    hello()


a0_smoke()
