# Gaps found while writing `pipeline.yaml` from the G0 guide

The migration guide (`platform/explore/dbt-studio/move-from-airflow-cosmos.md`) covers the
dbt-only path, but these points from `basic_cosmos_dag` are not stated there. The pipeline uses
only syntax the guide shows; the open questions are recorded here for a docs follow-up.

1. **Schedule preset and default time zone.** The guide requires a five-field `cron` and an IANA
   `timezone` on a `schedule` trigger, but does not say how Airflow's `schedule="@daily"` shorthand
   expands or what to use when the DAG sets no time zone. This DAG uses Airflow's default UTC:
   `cron: "0 0 * * *"`, `timezone: UTC`.
2. **`start_date` and `catchup=False`.** The guide's example has `partition.start`, but it does not
   map Airflow's `start_date` / `catchup` settings. Here `start_date=2023-01-01` becomes
   `partition.start: 2023-01-01`; Egret schedules run today's partition and do not catch up missed
   days, which matches `catchup=False`.
3. **`operator_args.install_deps=True` (`dbt deps` / `packages.yml`).** The DAG tells Cosmos to
   install dbt packages before running; `jaffle_shop` declares `dbt_utils` in `packages.yml`. The
   guide has no pipeline field or environment instruction for installing packages.
4. **`operator_args.emit_datasets`.** The DAG sets `emit_datasets` conditionally on the run type.
   The guide maps dbt `outlets` / Airflow Datasets to `publish_assets`, but does not say how the
   Cosmos `emit_datasets` option maps or how to suppress asset emission on backfills. `jaffle_shop`
   declares no dbt outlets, so this pipeline has no `publish_assets`.
5. **`dbt.build` with no selector.** The guide's example shows `params.select` / `params.exclude`;
   it does not show how to write a build of the whole project. This pipeline uses `params: {}`
   (no `select`) and validate accepts it as a full-project `dbt build`.
6. **Cosmos default `TestBehavior.AFTER_EACH`.** The guide says `TestBehavior` maps to tests inside
   `dbt.build` or a separate `dbt.test` step with `after`, but does not state that Cosmos's default
   is `AFTER_EACH` (one seed/run/test task per dbt node). The equivalent here is one `dbt.build`
   step, which runs seeds, models and tests in dbt dependency order.
7. **Cosmos `emit_datasets` emits model-level Airflow 3 Asset events without dbt outlets.**
   `basic_cosmos_dag.py` sets `operator_args.emit_datasets` to
   `"{{ dag_run.run_type != 'backfill' }}"`. On Airflow 3, Cosmos 1.16.0 then records one Airflow
   Asset event per dbt model (URI `trino://trino-demo:8080/memory/<schema>/<model>`) even though
   `jaffle_shop` declares no dbt outlets. The recorded golden therefore has 5 asset events, while
   the Egret pipeline (no `publish_assets`, gap 4) emits `[]`. Lead decision: these events are an
   Airflow/Cosmos artifact with no Egret equivalent in a plain dbt job, so the scenario sets
   `expect_assets: false`: the recorder keeps the 5 golden events, compare skips the assets section
   on both sides and prints `assets: SKIPPED (expect_assets: false — see GUIDE_GAPS gap 7)`, and
   tables + nodes decide the exit code (`run.sh basic_cosmos_dag` exits 0). The guide must still
   say whether Cosmos's automatic model-level dataset events map to `publish_assets` or are out of
   scope, and how a migration suppresses `emit_datasets`.
