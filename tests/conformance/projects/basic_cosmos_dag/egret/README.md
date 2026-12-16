# basic_cosmos_dag — Egret pipeline and mapping

`egret/pipeline.yaml` is the hand-written Egret equivalent of `airflow/basic_cosmos_dag.py`.
The file is installed as `pipelines/basic_cosmos_dag.yml` in the `jaffle_shop` dbt project; the
pipeline name matches that file name. `scenario.yaml` runs it once with full refresh.
The original DAG's Cosmos `ProfileConfig` targets Postgres; the conformance matrix runs this
project on Trino per the R1.5 plan section 7. The profile is environment configuration, not part
of `pipeline.yaml`.

`dbt/` is the pinned `jaffle_shop` project copied from the source commit (Apache-2.0, see
`../NOTICE`). `lib/stack` seeds it into the git host stub under
`conformance/basic_cosmos_dag.git` and adds `pipelines/basic_cosmos_dag.yml`. `lib/drive` runs
`seed` and `run` as dbt jobs (`dbt seed`, then `dbt build`) on a staging environment whose target
catalog is `memory` and whose target schema is the run's unique `CONFORMANCE_SCHEMA_PREFIX`.
`dbt/packages.yml` is not copied: nothing in the project uses dbt_utils, and the demo image does
not run `dbt deps` (gap 3 below).

| Airflow / Cosmos (commit `af5c1b52`) | Egret | Notes |
|---|---|---|
| `DbtDag(dag_id="basic_cosmos_dag")` | Pipeline `basic_cosmos_dag` | One DAG becomes one pipeline file. |
| `ProjectConfig(dev/dags/dbt/jaffle_shop)` | dbt project `jaffle_shop` | Project path is the repo's dbt project, not a pipeline field. |
| `ProfileConfig(profile_name="default", target_name="dev", Postgres...)` | Environment: Trino engine, target catalog and schema, run-as service account | The conformance project substitutes Trino for the DAG's Postgres profile; the profile is environment configuration, not in `pipeline.yaml`. |
| `schedule="@daily"` | `triggers: [{kind: schedule, cron: "0 0 * * *", timezone: UTC}]` | UTC is Airflow's default time zone for the DAG's naive `start_date`. |
| `start_date=datetime(2023, 1, 1)`, `catchup=False` | `partition: {kind: daily, timezone: UTC, start: 2023-01-01}` | Schedules run today's partition, never missed days. |
| `operator_args.full_refresh=True` | Run-time **Full refresh** (`scenario.yaml` sets `full_refresh: true`) | The file cannot set it; the guide refuses `full_refresh: true` in YAML. |
| `default_args={"retries": 0}` | No retry configuration | Steps have no automatic retry (gap G4). |
| `operator_args.install_deps=True` | Not mapped | Guide gap; see `GUIDE_GAPS.md`. |
| `operator_args.emit_datasets=...` | No `publish_assets` | `jaffle_shop` has no dbt outlets; guide gap listed in `GUIDE_GAPS.md`. |
| Cosmos tasks under default `TestBehavior.AFTER_EACH`: `DbtSeed` for `raw_customers`, `raw_orders`, `raw_payments` | Step `dbt_build` (`type: dbt.build`, `params: {}`) | `dbt build` runs the seeds first. |
| `DbtRun` for `stg_customers`, `stg_orders`, `stg_payments`, `customers`, `orders` | Same `dbt_build` step | `dbt build` runs all models in dependency order. |
| `DbtTest` for the schema `unique` / `not_null` tests | Same `dbt_build` step | `dbt build` runs each test after its resource, matching the DAG's tested result. |
