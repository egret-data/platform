# dbt Studio: does it cover a data engineer's job? (2026-12-13)

Companion to the product audit (#1144). Question asked: *as a data engineer, can egret dbt replace what a team does
today with dbt + Airflow?* Reference: the `demo-dwh` repo (securities DWH on StarRocks + Iceberg + Polaris, dbt
1.12 + dbt-starrocks, Airflow 3 + Cosmos, Kimball layers `stg → dim/fact → agg → rpt`).

Checked against platform `main` @ `ba654c46` (code read, not a running stack).

## Verdict

**Not yet.** egret covers the *develop → review → deploy* half better than demo-dwh does by hand (Studio, change
requests, merge gate, slim CI with defer, promotion, catalog, lineage, freshness, alerts, data diff). The
*operate* half that Airflow carries in demo-dwh is thinner, and one blocker stops demo-dwh from running on egret at
all:

1. **The warehouse is not supported.** The job and session image ships only `dbt-trino` with dbt-core 1.10
   (`dbt-image/requirements.txt`); demo-dwh needs `dbt-starrocks` 1.12 plus its own adapter macro overrides. Every
   SQL egret sends itself (preview, CI data diff, CI schema drop, WAP) goes through the Trino client only (#1127).
2. Without (1) nothing else in this table matters for a StarRocks team; with (1) the gaps below decide whether a
   team can switch off Airflow.

## Capability map

✅ covered · 🟡 partly · ❌ missing. Gap IDs feed the follow-up issues.

| Area | What demo-dwh does (Airflow / dbt / scripts) | egret dbt on main | Status | Gap |
|---|---|---|---|---|
| Warehouse adapter | dbt-starrocks 1.12, Iceberg REST catalog (Polaris), overridden incremental/table/drop macros | dbt-trino 1.10 only; egret-side SQL Trino only (#1127) | ❌ | G1 |
| Develop | local stack, `make dbt-build DT=…`, scaffold `make new-model` | Studio: edit, compile, preview, lineage, Git branch/commit/PR | ✅ (better) | — |
| Review & CI | GitHub PR, CODEOWNERS, slim CI `state:modified+` on a real stack, layer/naming checks | change requests, reviews, merge gate, slim CI with defer, data diff | 🟡 no hook for repo-specific checks (`check-layers`, sqlfluff, custom scripts) | G2 |
| Deploy | image per git SHA, Helm, targets dev/ci/stg/prod | releases, environments, promotion policy, per-env deploy access | ✅ (better) | — |
| Schedule | cron 20:00 Mon–Fri, Asia/Ho_Chi_Minh | cron + IANA time zone | ✅ | — |
| Business calendar | trading-holiday seed; holidays skipped, unknown years refused | none: daily partitions include weekends and holidays | ❌ | G3 |
| Partitioned runs | partition key = business day passed as `--vars dt` | daily partitions, `pass_partition`, typed `inputs` | 🟡 daily only; no business-day partitions | G3 |
| Cross-pipeline deps | Airflow partitioned assets, `&` of several sources | `publish_assets`, asset trigger, `wait_asset` (same/previous partition) | ✅ | — |
| Wait for source | sensor polls the source with SQL until the day is closed (10 min, 4 h timeout) | `wait_asset` waits for an egret asset only; no SQL/source sensor | ❌ | G4 |
| Late-arriving data | per-day fingerprint vs source over N days, mapped rebuild of late days | none | ❌ | G5 |
| Backfill (logic fix) | form: range, selector, exclude, dry run, oldest first, 1 at a time, ≤ 90 days | plan, approve/reject, selector, max parallel ≤ 8, pause/rerun/cancel | ✅ (better: approval) | — |
| Rebuild invisible to readers | Iceberg branch `dbt_rebuild`, test on branch, fast-forward `main` | WAP exists but Trino-only | 🟡 | G1 |
| One writer at a time | Airflow pool `lake_write` (1 slot) to avoid Iceberg commit conflicts | pools moved to Later (#1132) | ❌ | G6 |
| Retries | 2 retries, 5 min delay; 0 for backfills | manual rerun of what failed (`dbt retry`) only; no automatic retry or delay in the pipeline spec | 🟡 | G7 |
| Table maintenance | weekly `run-operation iceberg_maintenance` (compaction, snapshot expiry, orphans) | `run-operation` refused in jobs; no maintenance step | ❌ | G8 |
| Data quality | tests, unit tests, contracts, reconciliation tests | runs whatever dbt runs; test results in Runs/Health | ✅ | — |
| Freshness | custom sensor (replaces `dbt source freshness`) | freshness policies, Check now, `dbt source freshness` step | ✅ | — |
| Alerting | none (manual morning check) | alerts + Inbox; `notify` step email only | 🟡 no Slack/webhook/on-call routing | G9 |
| Lineage, catalog | none (YAML + bus matrix) | catalog, lineage, health | ✅ (better) | — |
| Metrics layer | custom `warehouse/metrics.yml` + checker | none | ❌ (out of R1) | G10 |
| Non-dbt steps | Python tasks that query StarRocks; dbt CLI wrapper | step types: dbt build/run/test/seed/snapshot/source freshness, wait_asset, notify | ❌ no SQL/script step | G4, G8 |
| Ingest | JDBC catalog read by `stg` models | same pattern works if the engine is supported; egret ingest is a separate product area | 🟡 | G1 |
| Migration | — | no import of an existing dbt + Airflow project (DAG → pipeline) | ❌ | G11 |

## Gaps, ranked for a data engineer

| ID | Gap | Why it matters | Suggested release |
|---|---|---|---|
| G1 | StarRocks support: `dbt-starrocks` in the image (or per-project adapter image), StarRocks SQL executor for preview/CI/data diff/WAP (#1127) | the reference stack cannot run at all | R2, first |
| G6 | Pools / one-writer lock (#1132) | Iceberg commit conflicts under parallel runs and backfills | R2 |
| G7 | Per-step retries and retry delay | transient warehouse errors fail the night run | R2 |
| G4 | SQL check step / source sensor (poll a query until true, with timeout) | can't wait for a source to close its day | R2 |
| G3 | Business-day calendar for partitions and schedules | holidays produce empty or wrong partitions | R2 |
| G5 | Late-data rebuild (fingerprint over N partitions, rebuild changed ones) | late rows silently missing from facts | R2/R3 |
| G8 | Maintenance step (`run-operation` allow-list) | Iceberg tables degrade without compaction/expiry | R2 |
| G2 | Custom CI checks (run repo scripts like `check-layers`, sqlfluff in CI) | team standards not enforced in egret CI | R3 |
| G9 | Slack / webhook notify, alert routing | on-call needs more than email | R3 |
| G11 | Import an existing dbt + Airflow project | adoption path for teams like demo-dwh | R3 |
| G10 | Metrics / semantic layer | consumers need governed metrics | Later |

## What this does not change for R1

R1's exit bar is "every dbt screen and API complete, documented, no open S2 KI". None of G1–G11 is a regression or
an R1 screen; they are scope for the next releases. Product decision needed from PO: whether G1 (StarRocks) moves
from Later into R2.
