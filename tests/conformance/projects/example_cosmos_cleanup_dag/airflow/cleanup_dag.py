# Written for this repository as the Airflow side of the `dbt.run_operation` example. It is not
# copied from another project, so it needs no NOTICE or source.lock.
"""A daily DAG that runs a dbt macro with `dbt run-operation` through Cosmos."""

import os
from datetime import datetime
from pathlib import Path

from cosmos import ProfileConfig, ProjectConfig  # noqa: F401
from cosmos.operators import DbtRunOperationOperator
from cosmos.profiles import TrinoLDAPProfileMapping
from airflow import DAG

DEFAULT_DBT_ROOT_PATH = Path(__file__).parent / "dbt"
DBT_ROOT_PATH = Path(os.getenv("DBT_ROOT_PATH", DEFAULT_DBT_ROOT_PATH))
DBT_PROJECT_NAME = os.getenv("DBT_PROJECT_NAME", "cleanup_example")
DBT_PROJECT_PATH = DBT_ROOT_PATH / DBT_PROJECT_NAME

profile_config = ProfileConfig(
    profile_name="default",
    target_name="dev",
    profile_mapping=TrinoLDAPProfileMapping(
        conn_id="trino_conformance",
        profile_args={"schema": "analytics", "catalog": "memory"},
        disable_event_tracking=True,
    ),
)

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
        args={"retention_days": 7, "today": "2026-01-15"},
        project_dir=DBT_PROJECT_PATH,
        profile_config=profile_config,
    )
