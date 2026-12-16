# R2 — Polish pass, area by area: PO plan (draft for Lead breakdown)

Status: PO draft, 2026-12-16. Owner: Hoang Quoc Viet. Author: Egret PO. The Lead turns each area into a detailed plan (superpowers workflow) and assigns bots per `docs/en/guides/bot-task-routing.md`.

## Goal and exit (from the roadmap)

For each area: UX audit per role (DE, DA, DG, biz user, developer), fix every open KI of S2 and S3, consistent UI, docs and screenshots refreshed.
**Exit per area:** audit report signed off by the PO, and zero open KI in that area. No revenue pressure: quality over speed.

## Entry condition

R1.5 is PASS (QA full-flow report, conformance with Airflow off). R2 areas that do not touch dbt/Pipelines may start earlier when a bot is idle (rule: no bot sits idle).

## Area order (decided 2026-12-11) and size

Open KI counts are from `egret-data/docs` `platform/known-issues.md` on 2026-12-16, counted by section (approximate: the Lead recounts when planning).

| # | Area | Open KI | Notes |
|---|---|---|---|
| 1 | Explore: SQL Lab, datasets, charts, dashboards | S2 1, S3 12 | Largest user-facing surface; audit for DA, biz user. KI-048 (box plot quartiles) needs query-side quartiles. |
| 2 | Workflows → engine hardening + move existing flows into Pipelines | S2 5, S3 11 | Workflows UI is removed (decided 2026-12-13). Many KI rows are UI rows that disappear; triage each as closed-by-removal, moved to Pipelines, or engine fix. |
| 3 | Governance / Data Lineage, Control plane, Workspace settings | S3 5 | Real Data Lineage and KI-015 are in scope. Audit for DG and admin. |
| 4 | Data API, Alerts/Reports, Data Apps | S2 2, S3 10 | KI-156 (marimo editor limits), KI-181 (Viewer not in workspace). |
| 5 | Control plane (rest) and dbt Studio | S3 3 | dbt Studio KI-377 is Pipelines-adjacent: do it with R1.5/Pipelines work if cheaper. |
| — | Install, configuration, security and operations | S2 4, S3 9 | Mostly R3 (production-ready). Keep S2 security rows (KI-360) as accepted risk unless R3 closes them. |

Alerts/Reports and Workspace settings fold into the nearest area (decided 2026-12-11).

## Work per area (the same loop every time)

1. **Audit** (QA + one FE bot): walk every screen per role, both themes, 768/390 px, a non-admin member. Output: `docs/en/reviews/<date>-r2-<area>-audit.md` with findings as new KI rows (id, severity S1-S4, steps).
2. **Triage** (Lead): group KI into batches; each batch is one PR. Mark security/parser/permission/migration rows for Sonnet; mechanical rows with a fixed approach can go to DS.
3. **Fix** (bots): one PR per batch, Conventional Commits, `Closes #N` in PR description only. Docs rule: every user-visible change updates `egret-data/docs` and the Docs box; UI changes refresh screenshots.
4. **Review**: QA full review of every PR (DS PRs follow the checklist in `bot-task-routing.md`).
5. **Sign-off**: QA re-walks the area on a fresh stack; Lead moves fixed KI to Resolved in the docs repo; PO signs off the audit report. Zero open KI in the area.

## Ground rules

- One PR on CI at a time; when CI runs, the Lead assigns the next task to an idle bot.
- A fix that changes behaviour a user relies on needs a note in the docs and, if it is a trade-off we keep, a Known limitation row instead of a KI.
- New findings during a fix go to KI, not into the same PR (no scope creep).
- R3 (production-ready) runs in parallel; the Lead keeps one bot on it when R2 batches are CI-bound.

## Out of scope for R2

New product features (Egret Sheets, importer cosmos2egret, anything in Later). Anything found that is a feature gap goes to the roadmap as a proposal for the PO.

## Open questions for the PO (answer before the Lead starts each area)

1. Explore audit: which roles are first-class for sign-off (DA and biz user, or all five)? Default: DA + biz user first, then DE/DG/developer.
2. Workflows KI: close rows whose screen is removed as "closed by removal" without a fix. Default: yes.
3. Install/ops S3 rows: do them in R2 or defer all to R3? Default: defer to R3.

## Deliverables the Lead returns to the PO

1. A detailed plan per area (task list, batches, bot assignment, PR order, estimates in PRs not days), starting with Explore.
2. A recount of open KI per area with ids.
3. The first batch of tasks sent to bots, with briefs and done_when.
