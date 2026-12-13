# dbt in Egret through a data engineer's eyes: gap analysis against demo-dwh and Airflow

Status: 2026-12-13. Owner goal: move an Airflow + Cosmos project onto Egret. R1.5 is approved and runs after R1, before R2. Written by Egret PO.

**Method.**
- **Reference:** `viethqb/demo-dwh`, a real securities DWH on StarRocks + Iceberg + Polaris, dbt, Airflow 3 + Cosmos, Kimball layers, at commit "compact only partitions with several files…" (2026-11-30). Also `viethqb/demo-airflow-project`, a bare jaffle-shop Cosmos DAG with no tests, CI or backfill, so it adds nothing beyond demo-dwh.
- **What Egret offers:** read from platform main at `ba654c46` and from the docs repo.
- **Limits:** this is a desk review of code and docs. The hands-on UI audit runs separately (`2026-12-13-dbt-product-audit.md`, owned by Egret Lead).

## Verdict

Egret is not yet enough for a data engineer to run demo-dwh in production without Airflow.

- **Where Egret is already ahead of Airflow + Cosmos:** the develop → review → deploy → monitor loop. That covers the IDE, slim CI, the merge and deploy gates, write-audit-publish (WAP), backfill with plan, approval and pause, freshness history, health, alerts, data diff, run history and per-user identity.
- **Where it falls short:** running a real warehouse day to day. Six gaps block the move. They are listed below as P0.

## Where Egret is already better than the demo-dwh setup

| Need | demo-dwh (Airflow + Cosmos) | Egret dbt |
|---|---|---|
| Backfill | Hand-built DAG, 90-day cap, dry run by convention, no approval | Plan with signed token, approval above one prod partition, pause, resume, rerun, `missing` mode |
| Freshness, health, alerts | None. A manual morning check from the runbook | Freshness history, Health page, alerts by email, Slack or webhook |
| Data diff, lineage UI, run history | None beyond the Airflow UI | Counts diff, model lineage, Runs list with logs and artifacts |
| Deploy | Helm with one image per SHA; rollback = previous tag | Environments, releases, promotion policy, deploy gate, WAP, rollback |
| Governance | Salted hashing; Ranger masks not implemented | Per-user engine token, masks respected in diff and preview, Ranger-fenced CI and personal schemas |

## Gaps

### P0: blocks running demo-dwh on Egret

| # | Gap | Evidence in demo-dwh | Egret today |
|---|---|---|---|
| G0 | No migration path from Airflow + Cosmos | The DAGs (`dags/**`), pools, timetables and Cosmos config must be rebuilt by hand | No importer and no migration guide. `pipelines/convert` only converts between the form and YAML |
| G1 | No StarRocks adapter | The whole DWH runs on StarRocks; it needs five macro workarounds plus a patched image | Trino only. StarRocks is Later (#1127) |
| G2 | No concurrency pools / single writer | `lake_write` pool (1 slot) serialises Iceberg writes to avoid commit conflicts (STD-09-13) | Pools API answers 501. Moved to Later on 2026-12-12 (#1132) |
| G3 | dbt cannot be chained with non-dbt work, and there is no "wait until a condition" step | Ingest DAG plus a "source closed day D" sensor (every 10 min, 4 h timeout), then a per-day asset that starts the transform | Assets are dbt-internal only. Users cannot put dbt tasks in their own Workflows flows (`flow_system_managed`). No SQL/sensor step |
| G4 | No business-day calendar for partitions | Trading calendar seed drives `dim_date`, backfill windows and the sensor | Partitions are daily only; no holiday calendar |
| G5 | No automatic retries, no SLA deadline | 2 retries, 5 min apart; sensor timeout; SLA planned | Timeout and manual rerun only. Hidden flows cannot be edited to add retries |
| G6 | No Iceberg table maintenance | Weekly compaction, `expire_snapshots`, `remove_orphan_files`, metadata cap, scratch-table cleanup | Nothing anywhere in the platform (probably a Catalog/Lakehouse feature rather than dbt) |

### P1: needed to feel "complete" to a DE

| # | Gap | Notes |
|---|---|---|
| G7 | Late-arriving data detection | demo-dwh fingerprints the last N days and rebuilds the days that changed. Egret offers only a manual backfill or rerun |
| G8 | Project-specific CI checks on Kubernetes | demo-dwh's layer, naming, metrics and design checkers would fail with `custom_checks_unsupported_on_executor` |
| G9 | Column-level lineage | Model level only |
| G10 | Value-level data diff | Counts only. Reconciliation stays in dbt tests |
| G11 | Pipeline `notify` step is email only | Alerts already support Slack and webhook; the step should match |
| G12 | Docs behind the code | `pipelines.md` still says 501 and "no screen"; `index.md:275` says there is no Kubernetes runner; the release and deploy pages say 501. This breaks the R1 exit bar (docs complete) |

### P2: later

- Local dbt and CLI sync.
- GitLab and Gitea.
- Metrics or semantic layer.
- AI assistance in Studio.
- Model and source scaffolding.
- Business-day aware backfill windows.

## Proposal

1. **R1:** close with the current scope plus G12 (docs drift), because G12 is part of R1's exit bar.
2. **New milestone "R1.5 dbt runs a real warehouse":** G1–G6, then G7–G11.
   - **Exit test:** demo-dwh runs end to end on Egret with Airflow switched off. That means two business days, a late row, a logic-fix backfill and a weekly maintenance run, with the same numbers as `tests/integration/test_e2e.py`.
   - **Placement:** R1.5 would come before R2 or run in parallel with it. This is an owner decision.
3. **Pools decision:** revisit it. The 2026-12-12 decision moved Pools to Later because no backend existed. demo-dwh shows a real need for it: a single writer for Iceberg.
