# A0 Task 2: the two missing goldens, and every golden re-recorded from plain Airflow

Task 2 of `docs/en/plans/2026-12-25-airflow-a0-spikes-plan.md`, branch `test/airflow-a0-spikes`.
Run on 2026-12-30 with the Compose recorder of `tests/conformance` (no kind cluster).

## Question

Can every conformance golden be recorded from plain Airflow 3.4.1 + Cosmos 1.16.1, including the
`dbt.run_operation` example (`example_cosmos_cleanup_dag`) and the four-DAG asset-flow project
(`g2_dataset_conditions`), and does raising Cosmos from 1.16.0 to 1.16.1 change any golden?

## Answer

**Yes.** All five goldens were recorded from Airflow 3.4.1 + Cosmos 1.16.1 and each carries
`golden/provenance.json` (recorder, versions, image digest, DAG runs, time). Raising Cosmos from
1.16.0 to 1.16.1 changed **nothing** in `tables.json`, `nodes.json` or `assets.json` of
`basic_cosmos_dag`, `starrocks_jaffle_shop` and `demo_dwh`. The two new goldens:

- `g2_dataset_conditions`: plain Airflow's `(raw_a & raw_b) | raw_c` answered exactly as the
  scenario expects (0, 1, 1, 1 consumer runs); the recorded golden equals the earlier sentinel
  golden (assets list now sorted).
- `example_cosmos_cleanup_dag`: `events` has 2 of 5 rows left, one node `macro.purge_old_rows`
  (`success`), no asset event.

`lib/compare` now requires `provenance.json` with `recorder: airflow`, a `sha256:` image digest
and at least one DAG run; a golden from Egret's own run (or without provenance) exits non-zero.

## Commands to repeat

```sh
cd tests/conformance
make test
make mutate                                  # 84 mutations, all killed
make golden PROJECT=basic_cosmos_dag         # same for starrocks_jaffle_shop, demo_dwh,
make golden PROJECT=example_cosmos_cleanup_dag   # g2_dataset_conditions
```

Airflow image: `egret-conformance-airflow:3.4.1-cosmos1.16.1-dbt1.10`
(`lib/airflow.Dockerfile`, `astronomer-cosmos==1.16.1`), digest
`sha256:0e1778807e092802859c4b8a96ff22630fc9251be443a8d7a5d5d8faa05a4867`.
The recorder's Airflow service has `mem_limit: 6g`; recordings ran one at a time.

## Differences found

No golden table/node/asset changed with Cosmos 1.16.1. Findings met while recording:

1. **`DbtRunOperationOperator` is not exported by `cosmos` 1.16.1.** The example DAG imported it
   from `cosmos`; the import error left the DAG out of Airflow entirely. It now imports from
   `cosmos.operators`.
2. **Trino's memory connector refuses `DELETE`** (`This connector does not support modifying
   table rows`). `purge_old_rows` keeps the rows inside the retention window with CTAS, drops the
   original and renames the new table. Trino also has no `date - integer` operator, so the macro
   uses `date_add('day', -retention_days, date '2026-01-15')`.
3. **Airflow `dag_run` is unique on `(dag_id, logical_date)`.** Republishing `raw_a` for the same
   partition needs a different logical date; the recorder uses `T00:00:01Z`/`T00:00:02Z` per
   occurrence within the partition day.
4. **Cosmos's model-level URI asset events** (GUIDE_GAPS gap 7) are emitted for the producer
   models too. The g2 golden records only the scenario's declared outlet assets (`raw_a`, `raw_b`,
   `raw_c`) and the consumer run events, the same vocabulary as the Egret side.
5. **`airflow version` prints a deprecation warning on stdout** before the version; the recorder
   parses version lines with a regex instead of taking the first line.
6. The first `basic_cosmos_dag` recording attempt exited 5 during startup with no captured reason;
   the immediate rerun succeeded and two consecutive recordings diffed clean. Cause not traced.

## Checks and measurements

| Check | Result |
|---|---|
| `test_golden_provenance.py` | 6 tests: every project's provenance; g2 has producers a (2 runs), b, c and exactly 2 consumer runs; compare refuses `recorder: egret`, missing provenance, bad `image_id`, empty `dag_runs` |
| `basic_cosmos_dag` 1.16.0 → 1.16.1 | tables (8), nodes (23), assets (5) byte-identical |
| `starrocks_jaffle_shop` 1.16.0 → 1.16.1 | tables (8), nodes (23), assets (0) byte-identical |
| `demo_dwh` 1.16.0 → 1.16.1 | tables (2), nodes (6), assets (1) byte-identical (private clone credential present) |
| `example_cosmos_cleanup_dag` | `events` rows 2/5, `macro.purge_old_rows: success`, assets `[]` |
| `g2_dataset_conditions` | tables (4), nodes (10), assets (6) equal to the sentinel; consumer steps 0,1,1,1 |
| guard | `assert_airflow_mode absent` (default, Egret suite) and `expected` (after a recording) tested in `run-harness-tests.sh` |
| `make test` | 132 + 47 + 100 + 55 tests passed |
| `make mutate` | 84/84 killed, 0 survived, 0 broken (10 new: compare provenance refusals, recorder provenance, guard expected, 6 GB cap, asset-flow result, macro node, harness guard) |

## What changes in the spec

Nothing. Section 7's golden rules stay as written; `g2_dataset_conditions` confirms Airflow's
`&`/`|` asset condition resets after each consumer run, so Egret's condition matches plain
Airflow on this scenario.

## Not verified

- The Egret-side `run.sh` comparison was not re-run for every project (Task 2 is the Airflow
  recording side); `g2`'s compare is covered by `test_g2_project.py` against the recorded golden.
- `example_cosmos_cleanup_dag` is not in the conformance matrix; its Egret side (`drive` runs
  `dbt build`, not the `dbt.run_operation` pipeline) was not exercised.
- The first `basic_cosmos_dag` startup failure was not diagnosed.

## Left running

Nothing. No `egret.io/conformance=1` containers or volumes remain; each recorder tore its stack
down. `df -h /` shows 710 GB free.
