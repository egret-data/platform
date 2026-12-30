# Golden results — demo_dwh

Recorded with `tests/conformance/run.sh --record-golden demo_dwh` on 2026-12-30 from Airflow
3.4.1 + astronomer-cosmos 1.16.1 + dbt-core 1.10.23 + dbt-trino 1.10.6 against the same
throw-away Trino stack as the Egret run (fixed recording schema `conf_demo_dwh_golden`).

The pinned source is lock-only (`source.lock`); the recorder copies the pinned checkout under
`out/demo_dwh/source/` into its work dir at run time, narrows the DAG's Cosmos `render_config`
to the scenario's `dim_date` selection, and runs the scenario's seed selection first
(`dbt seed --select seed_market_holidays`). Nothing from upstream is committed.

- `tables.json`: 2 tables (`dim_date` 365 rows, `seed_market_holidays` 11 rows), row counts and
  order-independent checksums across the project's custom schemas `dim` and `dim_work`.
- `nodes.json`: 6 dbt nodes (`success`): `dim_date` and its 4 column tests plus the
  `assert_dim_date_settlement_t2` singular test.
- `assets.json`: 1 Airflow 3 Asset event emitted by Cosmos for the `dim_date` model; the Egret
  pipeline has no `publish_assets`. The scenario sets `expect_assets: false`, so compare skips
  the assets section on both sides (`assets: SKIPPED (expect_assets: false — see GUIDE_GAPS gap 7)`).
- `provenance.json`: recorder `airflow`, Airflow 3.4.1, Cosmos 1.16.1, the image digest, the DAG
  run id and the recording time.

Re-recorded from Cosmos 1.16.0 on 2026-12-30 (the private clone credential was present):
`tables.json`, `nodes.json` and `assets.json` are byte-for-byte unchanged; only `provenance.json`
is new.
