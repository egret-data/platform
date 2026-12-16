# g2_dataset_conditions — Airflow Dataset AND/OR vs Egret asset conditions

This project proves that Egret's G2 asset conditions (`all` / `any`) match Airflow's Dataset
schedule expression `(Dataset("raw_a") & Dataset("raw_b")) | Dataset("raw_c")`.

- `airflow/` is written for this repository (no upstream pin). It has three producer DAGs
  (`producer_a`, `producer_b`, `producer_c`) that build tiny dbt models and publish Datasets
  `raw_a`, `raw_b`, `raw_c`, and one `consumer` DAG scheduled on the `&` / `|` expression.
- `dbt/` is the shared tiny dbt project on Trino: models `raw_a`, `raw_b`, `raw_c` and
  `consumer`, each one deterministic row.
- `egret/pipelines/` has the four Egret pipelines. `produce_a`, `produce_b`, `produce_c` each
  run `dbt.build` and `publish_assets` their asset; `consumer` is triggered by
  `condition: {any: [{all: [{asset: raw_a}, {asset: raw_b}]}, {asset: raw_c}]}`.

| Airflow | Egret | Notes |
|---|---|---|
| `producer_a` DAG, `outlets=[Dataset("raw_a")]` | Pipeline `produce_a`, `publish_assets: [raw_a]` | One dbt step per producer. |
| `consumer` DAG, `schedule=(Dataset("raw_a") & Dataset("raw_b")) | Dataset("raw_c")` | Pipeline `consumer`, `triggers: [{kind: asset, condition: {any: [{all: [raw_a, raw_b]}, {asset: raw_c}]}}]` | `&` maps to `all`, `|` maps to `any`. |
| `schedule="@daily"`, `start_date=2026-01-01`, `catchup=False` | `partition: {kind: daily, timezone: UTC, start: 2026-01-01}` | Airflow's default time zone is UTC. |
| Dataset event on each producer run | `publish_assets` recorded per environment and partition | Airflow Dataset events are not partitioned; see `GUIDE_GAPS.md`. |

## Scenario and collected results

`scenario.yaml` drives four cases: only `raw_a` (no consumer run), `raw_a` + `raw_b` (one
consumer run), republishing `raw_a` (still one run), and `raw_c` alone on a new partition (one
run). Steps use two actions added to `lib/drive`:

- `produce`: run a pipeline now for a partition, wait for success and for its asset publication.
- `consumer`: wait (up to `timeout_s`) for the consumer pipeline's runs on the partition, settle
  for `settle_s`, then record whether the observed count equals `expect_runs`.

`collect` writes:

- `tables.json`: rows of the tables in the target schema.
- `nodes.json`: one entry per pipeline run (`<pipeline>@<partition>#<occurrence>` -> success/fail)
  and one per consumer step (`consumer_step.<step id>` -> success when the observed run count
  matched `expect_runs`, else fail).
- `assets.json`: producer publications (`{"asset": "raw_*", "event": "published",
  "partition": "..."}`) and consumer run events (`{"asset": "consumer", "event": "run",
  "partition": "...", "occurrence": 1}`).

`golden/` currently holds a **sentinel** golden validated against the Egret run; it was not
recorded from Airflow (the Airflow golden recorder is owned by a separate task). See
`golden/README.md`.
