# Golden results — starrocks_jaffle_shop

Recorded with `tests/conformance/run.sh --record-golden starrocks_jaffle_shop` on 2026-12-30
from Airflow 3.4.1 + astronomer-cosmos 1.16.1 + dbt-core 1.10.23 + dbt-starrocks 1.12.3 against
the same throw-away StarRocks 4.2.0-egret.2 all-in-one stack as the Egret run (fixed recording
schema `conf_starrocks_jaffle_shop_golden`).

- `tables.json`: 8 tables, row counts and order-independent checksums collected from StarRocks
  through the stack's mysql port (`lib/drive`'s typed row reader).
- `nodes.json`: 23 dbt nodes (`success`), including the 15 data tests.
- `assets.json`: `[]`. The scenario sets `expect_assets: false` (jaffle_shop has no dbt outlets
  and the Egret pipeline has no `publish_assets`; see `../../GUIDE_GAPS.md` gap 7), so compare
  skips the assets section on both sides.
- `provenance.json`: recorder `airflow`, Airflow 3.4.1, Cosmos 1.16.1, the image digest, the DAG
  run id and the recording time.

Re-recorded from Cosmos 1.16.0 on 2026-12-30: `tables.json`, `nodes.json` and `assets.json` are
byte-for-byte unchanged; only `provenance.json` is new.
