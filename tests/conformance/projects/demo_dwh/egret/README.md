# demo_dwh — Egret pipeline and mapping

`egret/pipeline.yaml` is the hand-written Egret equivalent of the subset of demo-dwh's
`transform_trading` DbtDag (Airflow + Cosmos, pinned commit `fe9bcd72`). The file is installed as
`pipelines/demo_dwh.yml` in the cloned `demo_dwh` dbt project by `lib/stack`; `scenario.yaml`
runs two dbt jobs (`dbt seed --select seed_market_holidays`, then
`dbt build --select dim_date`) on a staging environment whose target catalog is `memory`.

The source repository is private (`license: null`; an anonymous clone is refused), so `dbt/` is
not tracked here: `lib/stack` clones `source.lock` into `out/demo_dwh/source/` at run time
(cloning needs a deploy key/token; CI fails exit 5 at the `source` step without one). The original Cosmos DAG's profile targets
Trino with Iceberg (`DWH_CATALOG=lake`); the conformance subset runs on Trino with the stack's
`memory` catalog, which is environment configuration, not part of `pipeline.yaml`.

| Airflow / Cosmos (commit `fe9bcd72`) | Egret | Notes |
|---|---|---|
| `DbtDag(dag_id="transform_trading", ...)` | Pipeline `demo_dwh` | A subset of one DAG becomes one pipeline file. |
| `ProjectConfig(dbt/...)` | dbt project `demo_dwh` | Cloned at the pinned SHA into `out/` at run time. |
| `ProfileConfig(profile_name="demo_dwh", target="dev", Trino lake catalog)` | Environment: Trino engine, target catalog `memory`, per-run schema | Iceberg/Lakekeeper not needed by the `seed_market_holidays` + `dim_date` subset. |
| `PartitionedAssetTimetable(assets=STG_CORE)`, `start_date=2026-11-01`, `catchup=False` | `partition: {kind: daily, timezone: Asia/Ho_Chi_Minh, start: 2026-11-01}`; schedule trigger `0 2 * * *` | Original DAG is asset-triggered per business day by `ingest_core`; this subset does not include the ingest DAG, so the trigger is a placeholder schedule in Vietnam time (guide gap). |
| `render_config(["tag:conformed", "tag:trading"])` | Step `seed_market_holidays` (`dbt.seed`, select `seed_market_holidays`), then `build_dim_date` (`dbt.build`, select `dim_date`, `after`) | The `dim_date` model (tag `conformed`) and its tests are the meaningful Trino-runnable subset; the rest needs `src_core` / Iceberg / StarRocks. |
| Cosmos WATCHER: one `dbt build` per DAG run with `vars: {dt: ...}` | Two dbt steps, no `dt` var | `seed_market_holidays` and `dim_date` do not use `get_dt()`; models that do (`stg`, `fact`, `agg`, `rpt`) are outside the subset. |
| `serialize_lake_writes(transform_trading)` (one lake writer) | No pool / `on_overlap: skip` | No Iceberg writer in the subset; one pipeline run at a time. |
| No `OperatorArgs.emit_datasets` on the DAG (assets are `STG_CORE` inputs) | No `publish_assets` | The project publishes no assets in the subset; see golden/assets gap. |
