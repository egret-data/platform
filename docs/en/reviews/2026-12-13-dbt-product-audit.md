# dbt product audit — 2026-12-13

Manual audit of the dbt part of Egret on a real running app, at `main` = `ba654c46` (#1140). **No code was changed.** Screenshots are in [`2026-12-13-dbt-product-audit/`](2026-12-13-dbt-product-audit/).

## 1. Summary

**Verdict against the product standard (complete, polished, easy to use, good UI/UX): FAIL for closing R1.** The Studio, Changes, Deploy and Health/Catalog screens are good-looking, accessible (axe: 0 violations in light and dark, focus ring on every tested page) and most errors are actionable. But three S1 defects mean a new project cannot pass the merge gate from the UI, and **no pipeline or backfill can be started, paused, resumed, cancelled or edited from the UI by anyone, including `ws_admin`**.

| Severity | Count | Meaning |
|---|---|---|
| S1 | 3 | Blocks a core flow (issues #1145, #1146) |
| S2 | 5 | Flow works with a detour or a confusing result |
| S3 | 16 | Visible rough edge |
| S4 | 0 | (low items are folded into the S3 rows; none counted separately) |

Not verified / not buildable (see §5–§9): a **green CI and merge** (Slim build fails on the demo stack with no log, F-21), therefore **Data diff**; a real freshness policy (the demo project has no source with `loaded_at_field`; rows were seeded by SQL); a real failed run (failure was simulated by SQL); 200 models in the catalog (the catalog follows the release manifest, which has 3 models); real run of a pipeline from the UI (F-03); mTLS (**chưa audit, chờ #961**, not blocking).

## 2. Environment (how it was built)

- Host Docker; stack `just demo-dbt-up-ghcr edge` from the **unmerged** branch `chore/demo-dbt-stack` (adds `docker-compose.demo-dbt.yml`, a GitHub-API + git-over-HTTP stub with repo `demo/jaffle-shop`, a Trino TLS proxy, subprocess dbt launcher, process job executor). Base image `ghcr.io/egret-data/egret-backend-demo:edge`, first at `d7fa7b45`, **re-pulled at `ba654c46`** (label checked) before Flow 4–6. Frontend `edge` = `ba654c46`. Findings seen only on the mixed-version stack (Runs 501) were dropped.
- App: `http://egret.localtest.me:8080/explore/default/dbt/...`. Pools: `/explore/default/settings/pools`.
- Users (all local, demo only): `admin` (platform admin + `ws_admin`), `wsadmin` (`ws_admin`), `reviewer` (`ws_editor`), `viewer` (`ws_viewer`, no `dbt:read`). `ws_viewer`/`wsadmin` were added by SQL.
- Extra setup done after the seed: environments `staging` (UI) and `prod` (API); CI settings set by **API** (no UI, see F-01); release r1 (UI) and r2 (API) with two pipeline files pushed into the stub repo (`daily_sales` schedule + daily partition; `on_raw_orders` asset trigger); deploy to staging and prod through the UI; change request #1 created through the UI flow; backfills created through the API (UI Backfill button is disabled, see F-03).
- **Unblocking CI on the demo stack (F-04):** the CI guard needs the engine to use the Ranger mechanism and the env catalog attached to it. The engine `dbt-demo-trino` already had a Ranger authz service but only the catalog `demo_warehouse`. By SQL I inserted catalog `memory` (`registry.catalogs`, kind `generic`) and attached it (`registry.engine_catalog_attachments`, `apply_status = declared`). That removed the "not attached" error. The next error was `grant_not_effective … <no plugin has polled>`: no Ranger plugin runs in the demo, so I ran a loop that upserts a row into `policy.ranger_plugin_downloads` (service 1, `plugin_id = audit-sim-plugin`, version 999999) every second, which simulates a plugin that holds every policy version. With that, Parse, Lint and Impact pass and Slim build starts but **fails with "dbt exited with status 1"** (F-21). Merge was therefore not reached.
- A second demo-only fix: the stub git repo had root-owned object files after I copied commits in, which made the CR show "The branch conflicts with the base"; `chown -R` on the bare repo fixed it. **Not a product finding.**
- Seeded data (all by SQL, labelled where used): 3 source freshness rows (`dbt.freshness_state`, none has a policy), 2 backfill days of `7ec0e9c6…` set to `error` (a real failure needs a failing model), 500 extra successful/failed runs of `daily_sales` over about 7 days and 200 `seed_model_N` rows in `run_models` / `node_state`.
- Tools: Playwright 1.62 (1440×900), axe-core wcag2a/aa, 14 Tab presses per page for the focus ring. Network error = route abort, loading = 6 s route delay. 503 `dbt_not_configured` = the same image started without any `EGRET_DBT__*` setting.

## 3. Flow 1 — Newcomer (nothing → project → edit → run → results)

Roles: `admin` (create), `reviewer` (use), `viewer` (under-privileged).

- **New project form** ([form](2026-12-13-dbt-product-audit/f1-new-project-form.png), [empty](2026-12-13-dbt-product-audit/f1-new-project-empty-submit.png)): 7 fields, secret and engine pickers work. *Create project* stays disabled with no hint which field is missing; Name has no placeholder.
- **Steps to first result** (project already bound): open project → Studio → pick model → edit → save → Preview fails (F-06) → leave Studio → CI settings (impossible, F-01) → create environment (F-10) → create release with a pasted SHA (F-11) → deploy → open Runs. About **25 steps and 3 dead ends**; not doable without the API.
- **Run:** Studio has no "run/build" button, only Preview/Compile. Results appear only after release → deploy → pipeline/job. Jobs tab is empty ("No jobs yet"), see [jobs](2026-12-13-dbt-product-audit/f1-project-jobs.png).
- **Errors:** the Preview error hint is good ("run `dbt build` on them first, or defer").
- **Docs:** `dbt-studio/index.md` describes the flow but not the CI-settings step the UI needs.

## 4. Flow 2 — Studio (edit, preview, compile, lineage, Git)

Role: `reviewer` (`ws_editor`). Screens: [projects](2026-12-13-dbt-product-audit/f2-projects-list-editor.png), [loading](2026-12-13-dbt-product-audit/f2-studio-open-t300.png), [ready](2026-12-13-dbt-product-audit/f2-studio-ready.png), [tree](2026-12-13-dbt-product-audit/f2-studio-tree.png), [model](2026-12-13-dbt-product-audit/f2-studio-model-open.png), [saved](2026-12-13-dbt-product-audit/f2-studio-edited-saved.png), [preview error](2026-12-13-dbt-product-audit/f2-studio-preview.png), [compile](2026-12-13-dbt-product-audit/f2-studio-compile.png), [compiled code](2026-12-13-dbt-product-audit/f2-studio-compiled-code.png), [lineage](2026-12-13-dbt-product-audit/f2-studio-lineage.png), [git actions](2026-12-13-dbt-product-audit/f2-studio-git-actions.png), [create branch](2026-12-13-dbt-product-audit/f2-studio-create-branch-dialog.png), [on branch](2026-12-13-dbt-product-audit/f2-studio-on-branch.png), [commit](2026-12-13-dbt-product-audit/f2-studio-commit-dialog.png), [committed](2026-12-13-dbt-product-audit/f2-studio-committed.png), [CR dialog](2026-12-13-dbt-product-audit/f2-studio-cr-dialog.png), [CR before push (error)](2026-12-13-dbt-product-audit/f2-studio-cr-before-commit-error.png), [CR created](2026-12-13-dbt-product-audit/f2-studio-cr-created.png).

- Steps: edit+save 3, branch 4, commit+sync 4, open CR 3 = **14**.
- Good: protected-branch dialog and `branch_not_on_remote` → "Push branch and create" tell the user what to do; compile and lineage work.
- Rough: first Preview fails on unbuilt upstream (F-06); after *Create branch* the open editor tab closes (S3 inside F-09 row); skeleton while loading is a 4-column block that does not match the layout; `GET …/session` 404 and `/api/auth/me` 401 are logged on first load.
- Keyboard: Tab/Enter/Esc work in dialogs; axe clean, focus ring present.

## 5. Flow 3 — Review & deploy

Roles: `reviewer` (author), `wsadmin` (approve/deploy), `viewer`.

Screens: [CR overview](2026-12-13-dbt-product-audit/f3-cr-overview-wsadmin.png), [viewer 403](2026-12-13-dbt-product-audit/f3-cr-overview-viewer.png), [reviews](2026-12-13-dbt-product-audit/f3-cr-reviews-tab.png), [files](2026-12-13-dbt-product-audit/f3-cr-tab-files.png), [impact](2026-12-13-dbt-product-audit/f3-cr-tab-impact.png), [plan](2026-12-13-dbt-product-audit/f3-cr-tab-plan.png), [CI start toast](2026-12-13-dbt-product-audit/f3-cr-ci-starting.png), [CI error](2026-12-13-dbt-product-audit/f3-cr-check-slimbuild-error.png), [approved](2026-12-13-dbt-product-audit/f3-cr-approved.png), [merge blocked](2026-12-13-dbt-product-audit/f3-cr-merge-blocked.png), [environments empty](2026-12-13-dbt-product-audit/f3-environments-empty.png), [env form](2026-12-13-dbt-product-audit/f3-environment-form.png), [policy](2026-12-13-dbt-product-audit/f3-policy-tab.png), [deploy empty](2026-12-13-dbt-product-audit/f3-deploy-page.png), [create release](2026-12-13-dbt-product-audit/f3-create-release-dialog.png), [deploy dialog](2026-12-13-dbt-product-audit/f3-deploy-dialog.png), [deploy run](2026-12-13-dbt-product-audit/f3-deploy-run-t8000.png), [two envs](2026-12-13-dbt-product-audit/f3-deploy-two-envs.png), [prod waiting for approval](2026-12-13-dbt-product-audit/f3-deploy-prod-result.png), [approve as admin](2026-12-13-dbt-product-audit/f3-deploy-approve-as-admin.png).

- Review gate works: approval counted (1/2), merge blocked with a reason.
- CI cannot start from the UI (F-01); on the demo stack it first fails with "the CI schema could not be fenced: catalog memory is not attached to the engine" (F-04). After the setup in §2: [Checks tab](2026-12-13-dbt-product-audit/f3-cr-checks-tab.png) shows Parse, Lint and Impact passed; with a comment-only commit Slim build, Tests and Data diff say "Skipped, nothing to rebuild" (clear); with a real change ([failed build](2026-12-13-dbt-product-audit/f3-cr-ci7-t20000.png)) Slim build shows only "dbt exited with status 1", Tests and Data diff are skipped and there is no log to open (F-21). **Merge and Data diff were not reached on this stack.**
- The "Rerun CI" button comes from the merge gate (`GateBar`): one per unmet requirement, so several can show at once (F-05). The Checks tab itself has one "Re-run checks" button.
- Deploy: staging OK; prod shows "Waiting for approval", the requester cannot self-approve (clear explanation), `admin` approved, deployment active. Deploy detail page is clean. Permissions: `ws_editor` gets 403 "dbt:release:read" on Deploy.
- Docs: `ci-checks.md` says the default CI environment is `dev`; the API returns `environment_id: null` (F-07).

## 6. Flow 4 — Pipelines

Role: `wsadmin`; `reviewer` and `viewer` for denied states. Screens: [list error](2026-12-13-dbt-product-audit/f4-pipelines-initial-error.png), [env dropdown](2026-12-13-dbt-product-audit/f4-pipelines-env-dropdown.png), [staging](2026-12-13-dbt-product-audit/f4-pipelines-staging.png), [detail](2026-12-13-dbt-product-audit/f4-pipeline-detail-runs.png), [Runs](2026-12-13-dbt-product-audit/f4-runs-wsadmin.png), [run detail](2026-12-13-dbt-product-audit/f4-run-detail.png), [results](2026-12-13-dbt-product-audit/f4-run-results.png), [docs tab](2026-12-13-dbt-product-audit/f4-run-docs.png), [pools](2026-12-13-dbt-product-audit/f4-pools.png).

- **List never loads** for anyone: the page sends `env=production` (an environment kind) and the API requires an environment UUID → 400 `invalid env`, shown as red text "Could not load pipelines of jaffle-shop." (F-02). Same call breaks the partition grid ("invalid input: invalid env", raw text) and the Home tiles ("Not available").
- **Run now / Backfill / Edit / Pause are all disabled** with "You need the pipeline:manage permission" even for `ws_admin` and platform admin: `pipeline:manage` and `pipeline:backfill` are missing from `PAGE_PERMISSIONS` (`crates/egret-workspace/src/routes.rs`), so `/api/me/workspaces` never returns them (F-03). Schedule/asset triggers could not be exercised from the UI (the schedule shows "next run" in the API only).
- Runs list, run detail, results and docs-missing state work. Run results show Rows `-1` (F-15).
- Pools show "Pools are not turned on in this version" and no mock data (**pass**; API answers 501 by design).
- Pause/resume of a pipeline schedule: not testable from the UI (F-03).

## 7. Flow 5 — Backfill

Backfills were created via API (UI button disabled). The pages were checked with `wsadmin` and `reviewer`. Screens: [awaiting approval](2026-12-13-dbt-product-audit/f5-backfill-awaiting-wsadmin.png), [reviewer view](2026-12-13-dbt-product-audit/f5-backfill-awaiting-reviewer.png), [after approve](2026-12-13-dbt-product-audit/f5-backfill-after-approve.png), [done](2026-12-13-dbt-product-audit/f5-backfill-run-t3.png), [running](2026-12-13-dbt-product-audit/f5-bf2-running.png), [paused](2026-12-13-dbt-product-audit/f5-bf2-paused.png), [cancelled](2026-12-13-dbt-product-audit/f5-bf2-cancelled.png).

- Plan → approve → run → done works end to end: prod needs 1 approval, message "Waiting for 1 approval (0 so far). … from the inbox" is clear. Approve is one click (no confirm dialog).
- Pause/Resume/Cancel remaining were exercised **through the API**; the page reflects Paused and Cancelled correctly but the buttons are disabled in the UI (F-03).
- Cancelled page shows `7/12 partitions, 0 running, 0 queued, 0 failed` and does not say 5 were cancelled (F-16).
- API range check answers in raw words ("the partition key is malformed, before the pipeline start or in the future") for a range before the pipeline start; the UI form was not reachable.
- **Reject:** the dialog needs a reason (the button stays disabled until one is typed, good) → [dialog](2026-12-13-dbt-product-audit/f6-reject-dialog.png) → [result](2026-12-13-dbt-product-audit/f6-reject-after.png): status Rejected, all days Cancelled. The page says "Rejected by Audit WsAdmin." but does **not show the reason** that was typed (F-22).
- **Failed partitions:** [two days Failed](2026-12-13-dbt-product-audit/f6-failed-backfill.png) (failure simulated by SQL; the page shows the error text per day, good) with one "Rerun all failed" button. The button is disabled for everyone (F-03). Via API `rerun-failed` queued 2 → [days rerun and Done](2026-12-13-dbt-product-audit/f6-rerun-api-result.png). Labelled: **chặn bởi F-03, re-audit sau #1145**. The per-day Rerun was not reachable.

## 8. Flow 6 — Monitoring

Screens: [health](2026-12-13-dbt-product-audit/f6-health-wsadmin.png), [home](2026-12-13-dbt-product-audit/f6-home-wsadmin.png), [catalog](2026-12-13-dbt-product-audit/f6-catalog-wsadmin.png), [catalog node](2026-12-13-dbt-product-audit/f6-catalog-node.png).

- Health, Catalog and catalog node (Overview/Runs/Tests/Freshness/Lineage/Cost) render real data after the runs; empty freshness text explains how to add a policy (good).
- Health says "0 of 0 pipelines" and "No pipeline has partitions in this environment" while two pipelines exist (F-18).
- Catalog node shows `memory.ci_…_0.customers` (a CI schema name) for the prod environment; not verified whether that is the real build location (listed in F-18).
- **Freshness** (rows seeded by SQL, no real policy, so "Policy: No policy"): [table with Late (error), Late (warn), Fresh](2026-12-13-dbt-product-audit/f5-health-freshness.png). **Check now** answers 409 `freshness_not_configured`; the UI shows a plain toast "This source has no freshness rule, so there is nothing to check." ([screen](2026-12-13-dbt-product-audit/f5-check-now-result.png), good). Check now 503 was seen earlier on the no-dbt image.
- **Alerts:** the "Alert me" buttons on Health and Catalog node **never appear**, because `alert:manage` is also missing from `PAGE_PERMISSIONS` (same root cause as F-03, now added to F-03). Alert created via API → [Alerts & Reports list](2026-12-13-dbt-product-audit/f5-alerts-list.png) and [detail](2026-12-13-dbt-product-audit/f5-alert-detail.png) show "dbt alert", condition, schedule, next run. Labelled: **chặn bởi F-03, re-audit sau #1145**. The "New dbt alert" dialog was not seen.
- **Data diff:** not built, needs a passing Slim build (F-21).

## 9. Flow 7 — Errors and edge states

| State | Result | Screens |
|---|---|---|
| Studio not enabled (503) | Only Studio is affected; message is clear but names no setting | [studio](2026-12-13-dbt-product-audit/f7-notconfigured-studio.png), [health](2026-12-13-dbt-product-audit/f7-notconfigured-health.png), [projects](2026-12-13-dbt-product-audit/f7-notconfigured-projects.png) |
| No permission (`ws_viewer`) | 403 page on 7 screens; Health and Catalog show raw "forbidden" (F-19); API never returned data | [projects](2026-12-13-dbt-product-audit/f7-viewer-projects.png), [studio](2026-12-13-dbt-product-audit/f7-viewer-studio.png), [changes](2026-12-13-dbt-product-audit/f7-viewer-changes.png), [deploy](2026-12-13-dbt-product-audit/f7-viewer-deploy.png), [runs](2026-12-13-dbt-product-audit/f7-viewer-runs.png), [health](2026-12-13-dbt-product-audit/f7-viewer-health.png), [catalog](2026-12-13-dbt-product-audit/f7-viewer-catalog.png), [pipelines](2026-12-13-dbt-product-audit/f7-viewer-pipelines.png), [pools](2026-12-13-dbt-product-audit/f7-viewer-pools.png) |
| `ws_editor` denied | Deploy 403, project settings 403 with the missing permission named | [deploy](2026-12-13-dbt-product-audit/f7b-reviewer-deploy.png), [settings](2026-12-13-dbt-product-audit/f7b-reviewer-settings.png) |
| Empty | Merged changes empty state OK; Environments, Deploy, Jobs, Health empty states OK | [merged](2026-12-13-dbt-product-audit/f7-changes-merged-empty.png), [env](2026-12-13-dbt-product-audit/f3-environments-empty.png) |
| Loading (6 s delay) | Skeletons on every page; project page is a bare skeleton with no title | [projects](2026-12-13-dbt-product-audit/f7-loading-projects.png), [project](2026-12-13-dbt-product-audit/f7-loading-project.png), [changes](2026-12-13-dbt-product-audit/f7-loading-changes.png), [catalog](2026-12-13-dbt-product-audit/f7-loading-catalog.png), [health](2026-12-13-dbt-product-audit/f7-loading-health.png), [deploy](2026-12-13-dbt-product-audit/f7-loading-deploy.png) |
| Network error (abort) | Raw browser text "Failed to fetch", no Retry (F-14) | [projects](2026-12-13-dbt-product-audit/f7-neterr-projects.png), [project](2026-12-13-dbt-product-audit/f7-neterr-project.png), [changes](2026-12-13-dbt-product-audit/f7-neterr-changes.png), [catalog](2026-12-13-dbt-product-audit/f7-neterr-catalog.png), [health](2026-12-13-dbt-product-audit/f7-neterr-health.png), [deploy](2026-12-13-dbt-product-audit/f7-neterr-deploy.png) |
| Pools | "Not turned on in this version", no mock data (pass) | [pools](2026-12-13-dbt-product-audit/f4-pools.png) |
| Large data | 500 runs + 200 `run_models`/`node_state` rows seeded. Runs: 25 rows + "Load more", loads in about 2.4 s; Health 2.4 s; Home 2.1 s; Catalog 3.0 s. **Not built:** 200 models in the catalog (it follows the release manifest, 3 models) | [runs](2026-12-13-dbt-product-audit/f7-large-runs.png), [health](2026-12-13-dbt-product-audit/f7-large-health.png), [catalog](2026-12-13-dbt-product-audit/f7-large-catalog.png), [home](2026-12-13-dbt-product-audit/f7-large-home.png), [pipelines](2026-12-13-dbt-product-audit/f7-large-pipelines.png) |
| mTLS (`session_tls_failed`) | **chưa audit, chờ #961** (not blocking) | — |

Permission matrix check: `ws_viewer` has no `dbt:read`; every dbt API call returned 403 (`runs`, `health/summary`, `pipelines`, `environments`). Viewer reaching the Health/Catalog/Pipelines *pages* is only page chrome, no data, so it is **not** a leak.

Accessibility (all pages in §3–§9 with a real screen): axe wcag2a/aa in light and dark → 0 violations, except the Changes list: `aria-valid-attr-value` (critical, 1 node, `#radix-_r_g_-trigger-open`) in both schemes (F-20). Tab focus ring present on every page (0 of 14 missing).

## 10. Master findings table

| ID | Issue | Screen | Flow | Sev | Type | Description | Image |
|---|---|---|---|---|---|---|---|
| F-01 | #1146 | Project settings / CI | 3 | S1 | missing feature | No UI for the project's CI settings (`ci-settings` exists in the API, no component uses it). The toast says "choose one in the CI settings" but no screen has it. A new project cannot run CI, so it can never satisfy the merge gate from the UI. | [img](2026-12-13-dbt-product-audit/f3-cr-check-slimbuild-error.png) |
| F-02 | #1145 | Pipelines list, detail grid, Home tiles | 4 | S1 | bug | Page sends `env=production` (kind) but the API needs an environment UUID: 400 `invalid env`. List shows red "Could not load pipelines", the partition grid shows "invalid input: invalid env", Home tiles say "Not available". Selecting Staging does the same. | [img](2026-12-13-dbt-product-audit/f4-pipelines-initial-error.png) |
| F-03 | #1145 | Pipeline detail, Backfill page | 4, 5 | S1 | bug | `pipeline:manage`, `pipeline:backfill` and `alert:manage` are not in `PAGE_PERMISSIONS` (`egret-workspace/src/routes.rs`), so `/api/me/workspaces` never returns them and Run now, Backfill, Edit, Pause, Resume, Cancel remaining are disabled ("You need the pipeline:manage permission") for `ws_admin` and platform admin. | [img](2026-12-13-dbt-product-audit/f5-bf2-paused.png) |
| F-04 | #1147 | CR → CI checks | 3 | S2 | hard to use | CI failure text "the CI schema could not be fenced: catalog memory is not attached to the engine" names no fix and no owner. Green CI/merge could not be reached on the demo stack. | [img](2026-12-13-dbt-product-audit/f3-cr-check-slimbuild-error.png) |
| F-05 | #1147 | CR overview | 3 | S2 | not polished | The merge gate (`GateBar`) shows one "Rerun CI" button per unmet requirement instead of one main action; the Merge button floats mid-row when nothing is on the right. | [img](2026-12-13-dbt-product-audit/f3-cr-merge-blocked.png) |
| F-06 | #1147 | Studio → Preview | 1, 2 | S2 | hard to use | The first Preview on a model with unbuilt upstream fails `SCHEMA_NOT_FOUND`. The hint is good but there is no one-click "build upstream"; the first-use path hits an error. | [img](2026-12-13-dbt-product-audit/f2-studio-preview.png) |
| F-07 | #1147 | Docs (egret-data/docs) | all | S2 | docs mismatch | `pipelines.md` still says every pipeline endpoint answers 501 and "there is no screen yet". `ci-checks.md` says the default CI environment is `dev`, the API returns `null`. The stub README uses `/w/` URLs. | — |
| F-08 | — | Docs | 4, 5, 6 | S3 | missing feature | No page for backfill, health, catalog, freshness checks, alerts or data diff; no screenshots of these screens. | — |
| F-09 | — | Sidebar / Studio | 2 | S3 | inconsistent UI | Develop and Pipelines are both highlighted on the projects list and in Studio. After *Create branch* the open editor tab closes. `/dbt/new` highlights Project settings. | [img](2026-12-13-dbt-product-audit/f7-neterr-projects.png) |
| F-10 | — | Environment form | 3 | S3 | not polished | Target catalog/schema have no placeholder or hint; the Create button is clipped at the bottom of the dialog at 1440×900. | [img](2026-12-13-dbt-product-audit/f3-environment-form.png) |
| F-11 | — | Create release | 3 | S3 | hard to use | Needs a full commit SHA pasted by hand ("Copy it from Develop → Git"); no picker of recent commits. | [img](2026-12-13-dbt-product-audit/f3-create-release-dialog.png) |
| F-12 | — | Sidebar | all | S3 | missing feature | "Sources" and "Destinations" are greyed-out placeholders with no explanation. | [img](2026-12-13-dbt-product-audit/f3-deploy-page.png) |
| F-13 | — | Viewer 403 | 7 | S3 | inconsistent UI | CR page says "You need the `dbt:cr:read` permission" while the API says "You need dbt:read" for the same user. | [img](2026-12-13-dbt-product-audit/f3-cr-overview-viewer.png) |
| F-14 | — | All dbt lists | 7 | S3 | not polished | Network error shows the raw browser string "Failed to fetch", with no Retry and no hint (Health says "Could not load the health summary." plus the raw text). | [img](2026-12-13-dbt-product-audit/f7-neterr-projects.png) |
| F-15 | — | Run results | 4 | S3 | bug | Rows column shows `-1` for models and tests. | [img](2026-12-13-dbt-product-audit/f4-run-results.png) |
| F-16 | — | Backfill page | 5 | S3 | not polished | A cancelled backfill shows "7/12 partitions, 0 queued, 0 failed" without saying 5 were cancelled; day cells are single glyphs and the date shows only in the hover/text; the release is shown as a raw UUID (also on pipeline detail). | [img](2026-12-13-dbt-product-audit/f5-bf2-cancelled.png) |
| F-17 | — | Deploy detail, new-project form | 1, 3 | S3 | not polished | Deploy shows "Running HEAD" with a warning icon when nothing is deployed (ambiguous); *Create project* is disabled with no hint about the missing field; the `ci_not_configured` toast auto-dismisses and has no link. | [img](2026-12-13-dbt-product-audit/f1-new-project-empty-submit.png) |
| F-18 | — | Health, Catalog node | 6 | S3 | bug | Health says "0 of 0 pipelines" and "No pipeline has partitions" while two pipelines exist (probably the same cause as F-02); Catalog node shows a CI schema name for a prod model (not verified). | [img](2026-12-13-dbt-product-audit/f6-health-wsadmin.png) |
| F-19 | — | Health, Catalog (viewer) | 7 | S3 | inconsistent UI | A user without `dbt:read` gets the page frame plus raw "forbidden" instead of the 403 page used on other screens. No data is exposed. | [img](2026-12-13-dbt-product-audit/f7-viewer-catalog.png) |
| F-20 | — | Changes list | 2, 3 | S3 | not polished | axe `aria-valid-attr-value` (critical, 1 node) in light and dark; also 404/401 noise from `…/session` and `/api/auth/me` on first load. | — |
| F-21 | to open | CR → Checks → Slim build | 3 | S2 | hard to use | A failed Slim build shows only "dbt exited with status 1"; no log, no failing model, nothing stored in `dbt.ci_artifacts`; the user cannot fix it. Blocked green CI and merge on the demo stack (cause unknown; may be the demo setup). | [img](2026-12-13-dbt-product-audit/f3-cr-ci7-t20000.png) |
| F-22 | to open | Backfill page | 5 | S3 | not polished | After Reject with a typed reason the page says only "Rejected by <name>."; the reason is not shown. | [img](2026-12-13-dbt-product-audit/f6-reject-after.png) |
| F-23 | to open | Health | 6 | S3 | bug (unverified) | With 2 failed runs the card says "27 runs · 2 failed" and the body "Nothing failed (27 runs, 28 tests passed)". Failure here was seeded by SQL (run failed, no failed node), so it may not occur on real data. | [img](2026-12-13-dbt-product-audit/f7-large-health.png) |
| F-24 | to open | Runs list | 5 | S3 | bug | A rejected backfill (0 of 0 partitions) shows as **Failed** in the Runs list, while its own page says Rejected. | [img](2026-12-13-dbt-product-audit/f6-reject-after.png) |

## 11. S1/S2 to fix before closing R1

1. **F-03 (S1, #1145)** add `pipeline:manage` and `pipeline:backfill` to `PAGE_PERMISSIONS` (`alert:manage` is also missing and hides every "Alert me" button; check `secret:use` too) so Run now, Backfill, Pause, Resume, Cancel and Edit work.
2. **F-02 (S1, #1145)** send the environment id, not the kind, to the pipelines list and partitions calls (or make the API accept a kind).
3. **F-01 (S1, #1146)** add a CI settings section (environment, defer environment, baseline, vars) to Project settings or Policy, with a sensible default.
4. **F-04 (S2, #1147)** give the CI "could not be fenced" error a fix and an owner; make the demo stack able to pass CI.
5. **F-06 (S2, #1147)** offer "build upstream" or defer from the Preview error.
6. **F-05 (S2, #1147)** one primary Rerun CI action.
7. **F-21 (S2, new issue)** show the build log or failing model for a failed Slim build.
8. **F-07 (S2, #1147)** update `pipelines.md` and `ci-checks.md`.

## 12. Token saving

`rtk gain` at the end of the audit session: **715.4K tokens saved (70.7%)** over 1331 commands (global counter, not only this task).
