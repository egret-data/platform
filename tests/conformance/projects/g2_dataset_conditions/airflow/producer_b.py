"""Producer B: build raw_b and publish the Airflow Dataset raw_b."""
from datetime import datetime
from pathlib import Path

from airflow.sdk.definitions.asset import Dataset
from cosmos import DbtDag, ProfileConfig, ProjectConfig, RenderConfig
from cosmos.profiles import TrinoLDAPProfileMapping

DBT_PROJECT_DIR = Path(__file__).resolve().parent.parent / "dbt"
PROFILE_CONFIG = ProfileConfig(
    profile_name="default",
    target_name="dev",
    profile_mapping=TrinoLDAPProfileMapping(
        conn_id="trino_conformance",
        profile_args={"schema": "analytics", "catalog": "memory"},
        disable_event_tracking=True,
    ),
)

produce_b = DbtDag(
    dag_id="produce_b",
    project_config=ProjectConfig(DBT_PROJECT_DIR),
    profile_config=PROFILE_CONFIG,
    render_config=RenderConfig(select=["raw_b"]),
    operator_args={"outlets": [Dataset("raw_b")]},
    schedule="@daily",
    start_date=datetime(2026, 1, 1),
    catchup=False,
    default_args={"retries": 0},
)
