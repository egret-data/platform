# Written for this repository as the Airflow side of the `dbt.run_operation` example. It is not
# copied from another project, so it needs no NOTICE or source.lock.
"""A daily DAG that runs a dbt macro with `dbt run-operation` through Cosmos."""

from datetime import datetime

from cosmos import DbtRunOperationOperator, ProfileConfig, ProjectConfig  # noqa: F401
from airflow import DAG

with DAG(
    dag_id="cleanup_dag",
    schedule="@daily",
    start_date=datetime(2023, 1, 1),
    catchup=False,
    default_args={"retries": 0},
) as dag:
    DbtRunOperationOperator(
        task_id="purge_old_rows",
        macro_name="purge_old_rows",
        args={"retention_days": 7},
        project_dir="/opt/airflow/dbt/jaffle_shop",
    )
