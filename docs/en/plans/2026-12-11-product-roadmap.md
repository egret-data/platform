# Egret product direction and roadmap (draft for approval)

> **Status:** APPROVED by Hoang Quoc Viet on 2026-12-11. **Date:** 2026-12-11. **Owner:** Product Owner.

## 1. Product direction (stated by the product owner, 2026-12-11)

| Topic | Decision |
|---|---|
| Vision | An all-in-one, open-source data platform: one deployment solves enterprise data needs end to end. |
| Deployment | Self-hosted by enterprises. No SaaS/cloud offering planned. |
| Audience | Many roles in one product: data engineers, data analysts, data governance, business users, developers. Simple and easy to use for each. |
| Goal for the next 6-12 months | Attract the open-source community. |
| Focus now | Finish dbt first, then revisit every existing feature and polish it (dbt is one feature among many). |
| Quality bar | Every feature must be polished ("chỉn chu"). No revenue pressure, so quality beats speed; nothing ships half-done. |
| Competitors | No single main competitor; the comparison is the set of tools Egret replaces. |
| Business model | Fully open source (Apache-2.0). No open-core split decided. |

## 2. State on 2026-12-11 (verified from repo and GitHub)

- Built: BI/Explore, Data API, Data Apps, Workflows (Kestra parity rows 1-20 done; only realtime plugin triggers remain), governance (Cedar, Ranger, audit), engine provisioning, SSO.
- dbt Studio: P0-P4.3 merged. P4.4 pipelines partly merged (Runs, run detail); P4.5 (health, catalog, freshness, alerts, data diff; #1136) and the R1 batch with backfill model counts (#1140) are merged.
- Known issues: 64 open (0 S1, 17 S2, 47 S3). Data Lineage (KI-015) is a placeholder page.
- Helm and Compose are dev tooling, not a production topology (README).
- dbt security issues open: #1027, #961, #1107.
- Heavy recent CI flake fixing.

## 3. Roadmap (revised 2026-12-11 after owner feedback)

Principle: finish one thing properly before the next. dbt is finished first, then every area already built is polished in one pass.

| Phase | Content | Exit bar |
|---|---|---|
| R1 dbt finish | Finish P4.4 and P4.5 (backfill, health, data diff, freshness, alert); close #1107, #1027, #961; e2e, docs and screenshots | Every dbt screen and API complete, documented, no open S2 KI in dbt |
| R1.5 Migrate from Airflow + Cosmos | Parity with what Airflow 3 + Cosmos give a data engineer, plus a migration path. P0: a manual migration guide (the automatic Cosmos converter is in Later), non-dbt step types in pipelines (SQL, script, HTTP, wait-until, notify, sub-pipeline) run as a parallel graph with fan-out, assets from outside dbt with AND/OR conditions, wait-until steps, automatic retries, deadline alerts, pools, StarRocks adapter and dbt version choice, `run-operation`. Then P1 (partitions beyond daily, Runs grid, design approval, Slack notify, OpenLineage/artifact export, Iceberg maintenance). Gaps: `docs/en/reviews/2026-12-13-dbt-data-engineer-gap-analysis.md`; plan: `docs/en/plans/2026-12-13-r1.5-airflow-migration-plan.md` | A migration conformance suite runs nightly with Airflow off: Cosmos's own example projects, a partitioned asset-driven project (`viethqb/demo-dwh`) and one project per Egret engine (Trino, StarRocks), with the same results as on Airflow |
| R2 Polish pass, area by area | For each area: Explore (SQL Lab, datasets, charts, dashboards), alerts/reports, Data API, Data Apps, Workflows, Governance (incl. real Data Lineage, KI-015), Control plane, Workspace settings. Per area: UX audit per role (DE, DA, DG, biz, dev), fix all its open KI (S2 and S3), consistent UI, docs and screenshots refreshed | Area audit report signed off by PO; zero open KI in that area |
| R3 Production-ready | Production Helm topology, HA/replicas, backup/restore, upgrade guide, hardening, observability; CI free of flakes | Documented production install verified end to end |
| R4 Community | 10-minute first run (KI-137/138), contributor guide, good-first-issues, public roadmap, docs per role | A new user reaches a first dashboard and a first dbt run from the README alone |
| R5 Egret Sheets (connected spreadsheet) | New feature for biz users and DA, inspired by Row Zero (see §3a). Spreadsheet on governed lakehouse data, no copy to laptops | A biz user opens a governed table as a sheet in Explore, calculates, pivots/charts it, shares it and schedules a refresh, all under the same permissions as SQL (write-back comes after v1) |
| Later | dbt: Egret-managed repos, autofix; workflows: realtime plugin triggers | |

Decided 2026-12-13 (owner): one end-to-end product for data engineers, design → approve → develop → deploy → run → monitor, in a single section. The Workflows UI is removed. Workflows becomes the backend engine only. Everything a DE builds (ingest, dbt transform per domain, deliver) is a pipeline in the dbt section, which is renamed to fit (working name **Pipelines**, dbt Studio stays as the IDE inside it). Pipeline steps grow beyond dbt: SQL query, Python/shell script, HTTP, wait-until, notify, sub-pipeline, all run by the Workflows engine. This replaces R1.5 G1 ("dbt inside Workflows flows") with "non-dbt step types in pipelines", and R2's Workflows polish becomes engine hardening plus moving existing flows.

Decided 2026-12-13 (owner): Egret's goal for dbt is that a team can move an Airflow + Cosmos project onto Egret. The bar is the Airflow and Cosmos feature set, not one sample project. R1.5 is added and runs right after R1, before R2. It pulls the StarRocks adapter (#1127) and dbt pools (#1132) back from Later.

Decided 2026-12-12 (PO): R1 scope excludes dbt pools (moved to Later; until then the Pools screen shows a plain "not enabled yet" state, never mock data) and the StarRocks dbt adapter (#1127, stays Later). Vietnamese docs move to R4; English docs for every R1 feature remain part of the R1 exit bar.

Decided 2026-12-11: R2 area order is Explore → Workflows → Governance/Lineage → Data API → Data Apps → Control plane (then Alerts/Reports and Workspace settings fold into the nearest area). R3 runs in parallel with R2. The per-area polish checklist is drafted by the Lead and approved by the PO.

### 3a. R5 Egret Sheets: reference and scope (added 2026-12-12)

Reference product: Row Zero (rowzero.com, docs read 2026-12-12; its pricing page says it "has been acquired by Databricks"). A cloud spreadsheet on the data warehouse: 400+ Excel-compatible functions, 10M+ rows per workbook (1B+ on Enterprise), native connectors (Snowflake, Databricks, BigQuery, Postgres, S3, ...), Python code window (pandas, polars, duckdb), pivots and charts, automated refresh, write-back to the warehouse, shared data sources that run as the end user so warehouse RLS applies, real-time collaboration, version history. SaaS with an Enterprise private-hosting option; $12 to $20 per user per month, Enterprise custom.

Why it fits Egret: biz users and DA live in spreadsheets; today they export from Egret to Excel and governance stops at the export. Egret already has the pieces: Trino/StarRocks with per-user engine JWT (Ranger/Cedar row and column rules apply to every cell), Iceberg tables, pivot and chart components, Workflows for schedules, WAP for safe writes, audit log. Egret's edge over Row Zero: open source, self-hosted, one permission model across SQL, dbt, API, Apps and Sheets.

MVP scope (to be detailed into user stories before R5 starts):
- Open a table, a saved query or a dataset as a sheet; the server pages and computes, the browser shows a window.
- Formulas: a documented subset of Excel functions, computed server-side; derived columns and filters.
- Pivot and chart from a sheet, reusing Explore's pivot and chart components.
- Every read goes through the user's engine identity; masking and row filters apply; every open, refresh and export is audited.
- Share with users or groups (Cedar); export needs a new `sheet:export` permission and an admin row cap. Full product design: `docs/en/specs/2026-12-12-egret-sheets-product-design.md`.
- Scheduled refresh through Workflows.

Out of MVP: write-back to Iceberg tables through WAP (first phase after v1, owner 2026-12-12), Python cells (later, via the Data Apps runtime), real-time co-editing, AI assistant, Excel macros, XLSX round-trip beyond import/export.

Risks: formula engine size and Excel parity; latency on large tables (needs server-side paging and caching); write-back conflicts. A design spike by the Lead (formula engine choice, paging model) can run during R3/R4 when a bot is idle; build starts after R4.

Out of scope: AI agent, Semantic Layer, dbt Fusion, SaaS.
