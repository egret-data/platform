# Golden results — basic_cosmos_dag

Recorded with `tests/conformance/run.sh --record-golden basic_cosmos_dag` on 2026-12-16 from
Airflow 3.4.1 + astronomer-cosmos 1.16.0 + dbt-core 1.10.23 + dbt-trino 1.10.6 against the same
throw-away Trino stack as the Egret run (fixed recording schema `conf_basic_cosmos_dag_golden`).

- `tables.json`: 8 tables, row counts and order-independent checksums.
- `nodes.json`: 23 dbt nodes (`success`), including the 15 data tests.
- `assets.json`: 5 Airflow 3 Asset events emitted by Cosmos for the dbt models; the Egret pipeline
  has no `publish_assets`. The scenario sets `expect_assets: false`, so compare skips the assets
  section on both sides (`assets: SKIPPED (expect_assets: false — see GUIDE_GAPS gap 7)`) and the
  run passes on tables + nodes (see `../egret/GUIDE_GAPS.md` gap 7).

Two consecutive recordings diffed clean (sorted keys, no timestamps/run ids).
