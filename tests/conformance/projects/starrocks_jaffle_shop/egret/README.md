# starrocks_jaffle_shop — Egret pipeline and mapping

`egret/pipeline.yaml` is the hand-written Egret equivalent of
`airflow/starrocks_jaffle_shop.py`. The file is installed as
`pipelines/starrocks_jaffle_shop.yml` in the `jaffle_shop` dbt project; the pipeline name matches
that file name. `scenario.yaml` runs it once with full refresh on the StarRocks engine.

`dbt/` is the pinned `jaffle_shop` project copied verbatim from
astronomer/astronomer-cosmos `dev/dags/dbt/jaffle_shop`
(astronomer-cosmos-v1.16.0, commit `af5c1b52`, Apache-2.0, see `../NOTICE`). The Airflow DAG is
written for this project from the same repository's `basic_cosmos_dag.py` with a StarRocks
Cosmos profile mapping; `lib/stack` seeds the dbt project into the git host stub under
`conformance/starrocks_jaffle_shop.git` and adds `pipelines/starrocks_jaffle_shop.yml`.

`lib/drive` runs `seed` and `run` as dbt jobs (`dbt seed`, then `dbt build`) on a staging
environment whose target catalog is `default_catalog` and whose target schema is the run's
unique `CONFORMANCE_SCHEMA_PREFIX`, against a StarRocks 4.2.0-egret.2 all-in-one FE started by
`lib/stack`. It registers the engine through Egret's external-engine API
(`POST /api/control-plane/engines/external`, type `starrocks`), binds a StarRocks database with
the FE's self-signed certificate pinned (`options.tls_cert`), and configures the FE's JWT
security integration and the environment's `svc_dbt_...` user for dbt's OpenID Connect login
(see `tests/conformance/GUIDE_GAPS.md` for what the G0 guide does not say).

| Airflow / Cosmos | Egret | Notes |
|---|---|---|
| `DbtDag(dag_id="starrocks_jaffle_shop")` | Pipeline `starrocks_jaffle_shop` | One DAG becomes one pipeline file. |
| `ProjectConfig(dbt/jaffle_shop)` | dbt project `jaffle_shop` | Project path is the repo's dbt project, not a pipeline field. |
| `StarrocksUserPasswordProfileMapping(conn_id="starrocks_conn")` | Environment: StarRocks connection, target catalog `default_catalog`, target schema, run-as `svc_dbt_default_conformance` | dbt uses `dbt-starrocks` 1.12.3 and a per-job JWT (`openid_token_file`), not a static password. |
| `schedule="@daily"` | `triggers: [{kind: schedule, cron: "0 0 * * *", timezone: UTC}]` | UTC is Airflow's default time zone for the naive `start_date`. |
| `start_date=datetime(2023, 1, 1)`, `catchup=False` | `partition: {kind: daily, timezone: UTC, start: 2023-01-01}` | Schedules run today's partition, never missed days. |
| `operator_args.full_refresh=True` | Run-time **Full refresh** (`scenario.yaml` sets `full_refresh: true`) | The file cannot set it. |
| `default_args={"retries": 0}` | No retry configuration | Steps have no automatic retry (gap G4). |
| `operator_args.install_deps=True` | Not mapped | Guide gap; see `tests/conformance/GUIDE_GAPS.md`. |
| `operator_args.emit_datasets=...` | No `publish_assets` | `jaffle_shop` has no dbt outlets. |
| Cosmos tasks under default `TestBehavior.AFTER_EACH` (`DbtSeed` / `DbtRun` / `DbtTest`) | Step `dbt_build` (`type: dbt.build`, `params: {}`) | `dbt build` runs seeds, models and tests in dbt dependency order. |
