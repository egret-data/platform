# Gaps found while writing `g2_dataset_conditions` from the G0 guide

The migration guide (`platform/explore/dbt-studio/move-from-airflow-cosmos.md`) and `pipelines.md`
§External assets and conditions cover G2, but these semantic differences between Airflow Datasets
and Egret asset conditions are not stated and matter for conformance.

1. **Airflow triggers on every Dataset event; Egret runs at most once per partition.** In Airflow,
   every update of `raw_a` for a dataset schedule checks the expression again and starts a new
   DagRun once it is satisfied (for `(raw_a & raw_b) | raw_c`, after a run, updating `raw_a` again
   starts another consumer run). In Egret, an `asset` trigger with a `condition:` (or the single
   `asset:` form) starts the pipeline at most once per `(pipeline, partition)` forever, even if the
   earlier run failed. Republishing `raw_a` for the same partition updates `published_at` and does
   not start a second run (`once-per-partition`, documented in `pipelines.md`). To run again, use
   **Rerun** or **Backfill** for the downstream partition. The scenario's third case asserts the
   Egret rule: `expect_runs: 1` after republishing `raw_a`.

2. **Airflow Datasets are not partitioned; Egret conditions are per partition key.** Airflow
   `Dataset("raw_a")` has no partition; the consumer DAG runs for the current logical date. Egret
   asset conditions match the environment's publication for the *run's partition key*. Publishing
   `raw_c` for `2026-01-02` satisfies only that partition; an `2026-01-01` publication does not
   satisfy a `2026-01-02` consumer. Each scenario step therefore names its partition explicitly,
   and the guide should say that an Airflow Dataset schedule maps to a daily-partitioned pipeline
   whose partition day is the logical date.

3. **Airflow AND requires an update of every Dataset since the last run, not just presence.** After
   a consumer run, Airflow's `Dataset("raw_a") & Dataset("raw_b")` needs new updates of both
   datasets before it runs again; Egret's `all` is a presence check for the partition (both leaves
   published at least once), and the once-per-partition dedupe decides whether to start a run.
   That is why an Egret `wait_asset` step with `condition: all` succeeds as soon as both leaves
   exist and never waits for new events.

4. **A producer DAG running a missing partition vs Egret overwrite.** In Airflow a backfill runs
   the producer for a past interval; Dataset events feed dataset-scheduled DAGs in the same
   environment. In Egret a producer pipeline run publishes its asset for the run's partition; the
   dbt tables are single-schema tables (not partitioned by day), so the conformance scenario uses
   one partition per asset-flow case and asserts only runs and publications, not per-day table
   snapshots.

5. **`ext.` names and the publish API were not needed here.** The guide's G2 section introduces
   external assets (`ext.*`) published through the REST API; this project's Datasets are produced
   by dbt pipelines, so they map to `publish_assets` names without the `ext.` prefix, and the
   trigger condition references them directly. The guide should note that both dbt-published and
   `ext.` assets can be mixed in one condition, and that `ext.` leaves must be declared before a
   release validates.
