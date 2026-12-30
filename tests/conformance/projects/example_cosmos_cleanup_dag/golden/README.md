# Golden results — example_cosmos_cleanup_dag

Recorded with `tests/conformance/run.sh --record-golden example_cosmos_cleanup_dag` on 2026-12-30
from Airflow 3.4.1 + astronomer-cosmos 1.16.1 + dbt-core 1.10.23 + dbt-trino 1.10.6 against the
same throw-away Trino stack as the Egret run (fixed recording schema
`conf_example_cosmos_cleanup_dag_golden`).

- `tables.json`: `events` 2 rows — the seed had 5 rows and `purge_old_rows(retention_days=7,
  today='2026-01-15')` removed the 3 older than 2026-01-08.
- `nodes.json`: one node, `macro.purge_old_rows` (`success`), mapped from the DAG's
  `DbtRunOperationOperator` task.
- `assets.json`: `[]` — a run-operation emits no asset event; the scenario sets
  `expect_assets: false`.
- `provenance.json`: recorder `airflow`, Airflow 3.4.1, Cosmos 1.16.1, the image digest, the DAG
  run id and the recording time.

The macro uses a CTAS + drop + rename swap because Trino's memory connector refuses `DELETE`, and
`date_add('day', -retention_days, date today)` because Trino has no `date - integer` operator.
