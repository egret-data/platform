"""A scheduled Dag, so that K-2 has something to backfill."""

from datetime import datetime

from airflow.sdk import dag, task


@dag(dag_id="k2_scheduled", schedule="@daily", start_date=datetime(2026, 1, 1), catchup=False)
def k2_scheduled():
    @task
    def noop() -> None:
        return None

    noop()


k2_scheduled()
