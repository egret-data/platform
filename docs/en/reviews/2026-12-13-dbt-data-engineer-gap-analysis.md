# dbt in Egret through a data engineer's eyes: gap analysis against Airflow + Cosmos

Status: revised 2026-12-13. Written by Egret PO.

- **Owner goal:** a team can move a dbt project that runs on Airflow + Cosmos onto Egret and switch Airflow off. R1.5 is approved and runs after R1, before R2.
- **Owner correction (same day):** `demo-dwh` is not the standard. It is one sample project. The bar is the feature set of Airflow and Cosmos.

**Method.**
- **The standard:**
  - Airflow 3.4.1 docs (`apache/airflow` main, 2026-12-12).
  - Astronomer Cosmos 1.16.0 docs and code (`astronomer/astronomer-cosmos` main, 2026-12-11).
- **Sample projects:**
  - `viethqb/demo-dwh`: StarRocks + Iceberg + Polaris, Airflow 3 + Cosmos watcher mode, Kimball layers.
  - `viethqb/demo-airflow-project`: a bare jaffle-shop `DbtDag`.
  - Cosmos's own example DAGs (`dev/dags`).
- **What Egret offers:** read from platform main at `ba654c46` and from the docs repo.
- **Limits:** this is a desk review of docs and code, not a hands-on test. The hands-on UI audit runs separately and is owned by Egret Lead.
- **Not verified:** items marked "verify" need Egret Lead to confirm.

## Verdict

Not yet. Egret beats Airflow + Cosmos on the develop → review → deploy → monitor loop. The gaps are in the orchestration that Airflow gives for free, plus a migration path.

## Where Egret already matches or beats Airflow + Cosmos

| Need | Airflow + Cosmos | Egret dbt |
|---|---|---|
| Schedule with time zone | Cron and timetables | Cron per job and pipeline, with time zone |
| Manual run with parameters | Trigger form from `params` | Run now with `vars`, `full_refresh` (confirm on prod), partition |
| Rerun what failed | Clear failed tasks and their downstream | Rerun `from: failed` (`dbt retry`) or `from: start` |
| Data-aware trigger | Assets, partitioned assets | Pipeline assets per daily partition, `wait_asset` step (dbt-only) |
| Backfill | Missing / errored / all, own `max_active_runs` | Plan + signed token, `missing`/`all`, approval on prod, pause, resume, rerun failed, `max_parallel` |
| Timeouts, overlap | `execution_timeout`, `max_active_runs` | Job and run timeout, overlap skip/queue |
| Alerts | Callbacks and notifiers | Alerts on node failed, pipeline failed, freshness, slow build; email, Slack, webhook |
| Source freshness | Freshness tasks | Freshness rules, 30-day history, Check now, late-source alerts |
| dbt docs | Docs operators + docs plugin | `generate_docs` per job, docs page per run |
| Run history, logs | Grid view, task logs | Runs list, step logs, artifacts, failing model with file and line |
| Develop, review, deploy | Not provided (left to Git, CI and Helm) | IDE, personal schemas, slim CI, merge and deploy gates, environments, WAP, rollback |
| Governance | Connections and RBAC | Per-user engine token, masks respected in diff and preview, Ranger-fenced CI and personal schemas |

## Gaps

### P0: blocks moving a typical Airflow + Cosmos project

| # | Gap | Standard (Airflow / Cosmos) | Egret today |
|---|---|---|---|
| G0 | No migration path | n/a | No importer for Cosmos DAGs (`DbtDag`/`DbtTaskGroup`, `RenderConfig.select`, `operator_args`, schedules, assets, pools) and no migration guide. `pipelines/convert` only converts between the form and YAML |
| G1 | dbt cannot sit inside a larger flow | `DbtTaskGroup` inside a DAG with ingest and reporting tasks; `TriggerDagRunOperator`; assets produced by any task | Users cannot put dbt tasks in their own Workflows flows (`flow_system_managed`). Assets are written only by dbt pipeline runs |
| G2 | No assets from outside dbt and no asset conditions | Any task, the REST API or an `AssetWatcher` can emit asset events; AND/OR expressions across assets | Only dbt runs publish; a pipeline waits on one asset |
| G3 | No "wait until" step | Sensors (SQL, S3/file, HTTP, external task) in reschedule or deferrable mode, with `timeout` and `soft_fail` | Only `wait_asset` on dbt assets. Verify whether Workflows (Kestra-compatible) already has sensors that dbt could use once G1 exists |
| G4 | No automatic retries | `retries`, `retry_delay`, exponential backoff, retry policies per error; per model through `meta.cosmos.operator_kwargs` | Manual rerun only. Hidden flows cannot be edited to add retries |
| G5 | No deadline (SLA) alerts | Deadline Alerts: "the run must finish by 06:00" or a set time after queue or start | `build_time_above` compares with the 14-day median; there is no deadline |
| G6 | No pools or concurrency limits | Pools with slots, `priority_weight`, `max_active_tasks`; teams use a 1-slot pool to serialise Iceberg writes | Pools API answers 501 (#1132). Overlap control covers one pipeline only |
| G7 | Adapter and dbt version | Cosmos maps ~25 adapters and supports dbt Core 1.8–1.12 and Fusion | Trino only (`dbt-trino` 1.10). StarRocks, Egret's own second engine, is missing (#1127). No choice of dbt version per project |
| G8 | `dbt run-operation` refused in jobs and pipelines | `DbtRunOperationOperator`, used for grants, maintenance and macros | Jobs refuse `run-operation` (`deploy_validate.rs:181`); it is not a pipeline step type |

### P1: expected by a DE once the move is done

| # | Gap | Notes |
|---|---|---|
| G9 | Partitions only daily, with no calendar | Airflow has cron-partitioned assets, mappers (hour→day rollup, fan-out) and custom timetables, for example business days and holidays |
| G10 | Pipeline steps run one at a time | DAG parallelism and dynamic task mapping. Inside `dbt build`, `threads` already gives parallelism, so this matters for multi-step pipelines |
| G11 | No per-model retry or clear | Cosmos's main selling point is one task per model, so a team can retry or clear one model. `dbt retry` covers most of it; check that the UI shows per-model state the way Airflow's grid does |
| G12 | Pipeline `notify` step is email only | Alerts already support Slack and webhook; the step should match. PagerDuty and Opsgenie can come later |
| G13 | No OpenLineage events, no artifact export | Cosmos emits OpenLineage and uploads `run_results`/`manifest` to S3 for tools such as Elementary. Egret keeps artifacts internally; add export or an API |
| G14 | No Iceberg table maintenance | Not an Airflow feature, but every Iceberg project runs a compaction / expire-snapshots / orphan-file job. If G1 and G8 land, it can run as a flow; a first-class feature belongs to the Catalog area |
| G15 | Docs behind the code | `pipelines.md` says 501 and "no screen"; `index.md:275` says there is no Kubernetes runner; the release and deploy pages say 501. Part of R1's exit bar, assigned in R1 |

### P2: beyond parity

These come from `demo-dwh` or from the product vision. They are not Airflow or Cosmos features.

- Late-arriving data detection (fingerprint the last N partitions and rerun the ones that changed).
- Custom CI checks on Kubernetes (`custom_checks_unsupported_on_executor`).
- Column-level lineage.
- Value-level data diff.
- Local dbt and CLI sync.
- GitLab and Gitea.
- Metrics or semantic layer.
- AI assistance (Cosmos has an experimental AI failure diagnosis).

## R1.5 exit test: a migration conformance suite, not one project

A set of Airflow + Cosmos projects must each run on Egret with Airflow off, with results equal to their Airflow runs:

1. **Cosmos's own examples:** jaffle_shop with `DbtDag`, `DbtTaskGroup` inside a larger DAG, source freshness, seeds, selectors, outlets/assets, and `example_cosmos_cleanup_dag` (run-operation).
2. **A partitioned, asset-driven project:** `viethqb/demo-dwh`. It covers two business days, a late row, a logic-fix backfill, a 1-slot write pool and weekly maintenance.
3. **One project on each Egret engine:** Trino and StarRocks.

The suite runs nightly in CI. Egret Lead proposes how it is built.
