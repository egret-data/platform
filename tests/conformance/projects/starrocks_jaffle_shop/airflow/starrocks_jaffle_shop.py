# Written by the Egret team for the starrocks_jaffle_shop conformance project.
# Adapted from astronomer/astronomer-cosmos dev/dags/basic_cosmos_dag.py
# (astronomer-cosmos-v1.16.0, commit af5c1b52a36455c2e886a99c8ff41557014942aa,
# Apache-2.0), with a StarRocks profile mapping instead of Postgres.
# Recorded golden results come from this DAG on Airflow 3.4.1 + Cosmos 1.16.0.

"""
An example DAG that uses Cosmos to render the jaffle_shop dbt project on StarRocks.
"""

import os
from datetime import datetime
from pathlib import Path

from cosmos import DbtDag, ProfileConfig, ProjectConfig
from cosmos.profiles import StarrocksUserPasswordProfileMapping

DEFAULT_DBT_ROOT_PATH = Path(__file__).parent / "dbt"
DBT_ROOT_PATH = Path(os.getenv("DBT_ROOT_PATH", DEFAULT_DBT_ROOT_PATH))
DBT_PROJECT_NAME = os.getenv("DBT_PROJECT_NAME", "jaffle_shop")
DBT_PROJECT_PATH = DBT_ROOT_PATH / DBT_PROJECT_NAME

profile_config = ProfileConfig(
    profile_name="default",
    target_name="dev",
    profile_mapping=StarrocksUserPasswordProfileMapping(
        conn_id="starrocks_conn",
        profile_args={"schema": "analytics", "catalog": "default_catalog"},
        disable_event_tracking=True,
    ),
)

starrocks_jaffle_shop = DbtDag(
    project_config=ProjectConfig(DBT_PROJECT_PATH),
    profile_config=profile_config,
    operator_args={
        "install_deps": True,
        "full_refresh": True,
        "emit_datasets": "{{ dag_run.run_type != 'backfill' }}",
    },
    schedule="@daily",
    start_date=datetime(2023, 1, 1),
    catchup=False,
    dag_id="starrocks_jaffle_shop",
    default_args={"retries": 0},
)
