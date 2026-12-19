# R2 area 4 triage — Data API, Alerts/Reports, Data Apps KI rows

- Date: 2026-12-19 · Author: Egret Backend DS 2 · Mode: read-only analysis (no build, no stack)
- KI source: egret-data/docs `platform/known-issues.md` @ origin/main `dd34c19` (fetched 2026-12-19), section **Data API, Alerts and Apps** (KI-028 … KI-186), plus `KI-266` (Area **Reports**) which is filed in the Install/ops table.
- Code: platform `origin/main` @ `a85078dd2` (worktree `wt/r2-area4-triage`).
- Prior input: none for area 4 (the plan names only KI-156 and KI-181).
- PO rules applied: install/ops S3 rows go to R3 (no row here is an install/ops row); the full lineage feature is out of scope (not in this area).

## Counts

13 open rows match these areas: S2 2 (156, 179), S3 11. The plan's Area 4 count (S2 2, S3 10) is the 12 rows of the **Data API, Alerts and Apps** section; KI-266 sits one table higher but its Area is Reports.

| Class | Rows | n |
|---|---|---|
| Already fixed / already documented on main (docs row is stale) | 172, 179 | 2 |
| Still real | 028, 029, 035, 037, 041, 156, 170, 178, 181, 186 | 10 |
| Known limitation by design | 266 | 1 |
| Closed by removal | none | 0 |

Why 0 closed-by-removal: all three screens still exist (Data API endpoints, Alerts & Reports, Data Apps); no open row here is about a removed screen.

## Already fixed on main (propose moving to Resolved, docs PR only)

| KI | Sev | Evidence |
|---|---|---|
| KI-179 | S2 | Fixed in platform #1074 (`3f3dbe0e6`, 2026-12-11): over plain http a duplicated `egret_session`/`egret_csrf` is refused as a cookie toss (`crates/egret-auth/src/cookie.rs:94-108` `has_duplicate_egret_cookie`; checked at `principal.rs:23-24` and `csrf.rs:18-27`); with Secure cookies only `__Host-` names are read (`cookie.rs:209-213`). Regression tests: `crates/egret-auth/tests/duplicate_cookie_toss.rs`. The docs row itself already carries the #1074 status note but is still listed in the open table. |
| KI-172 | S3 | Docs row is stale: the API reference already says `targets` are what a report delivers and empty falls back to `chart_id`/`dashboard_id` — field docs on all three DTOs (`crates/egret-automation-api/src/lib.rs:450-453`, `:532-535`, `:613-616`), generated `openapi.json:82102`, and docs `platform/reference/rest-api/alerts.md:139,180,241,294,335`. That wording landed in platform #484 (`2e2b5113a`, 2026-08-13), before the row was filed (docs `f4c0d34`, 2026-10-20). The behavior is unchanged: `runner.rs:667-688` uses stored targets when non-empty. |

Action: one docs PR in egret-data/docs moves both to **Resolved** with the refs above. For KI-172, see the judgment-call note under "Not verified here" about rejecting a conflicting primary target as a possible new contract change.

## Known limitation by design

| KI | Sev | Evidence | Reason |
|---|---|---|---|
| KI-266 | S3 | CSV/Text reports format numbers with the chart table's default style (`runner.rs:869-898` calls `format_rows(..., NumberStyle::Csv/Text)`), not a column's stored format settings. | Decided in platform #726 (KI-169's resolved row says *"A column's own format settings are not applied (KI-266)"*); workaround is to format/round in the chart's SQL. Type is already **Limitation**. A docs PR should move it to `platform/known-limitations.md` (it currently sits under Install/ops in `known-issues.md`). |

## Still real

Severity = suspected real severity (docs value in brackets if different). Owner: **Sonnet** = security / permission / migration / revision semantics; **DS** = mechanical with a fixed approach.

| KI | Sev | Evidence on main | Fix idea | Owner |
|---|---|---|---|---|
| KI-028 | S3 | `meta_contract` clones the frozen columns raw for both `Single` and `Several` (`crates/egret-dataapi/src/serving/router.rs:2138-2161`; `ColumnSpec` at `crates/egret-dataapi-api/src/lib.rs:469-480`), while row keys go through `apply_naming` (`serving/router.rs:3046-3076`) and the generated OpenAPI properties and `required` list do too (`openapi_gen.rs:312-348`). Docs record the current gap at `platform/data-api/endpoints/response.md:167`. | In `meta_contract`, build the returned column list with `apply_naming(&c.name, &snap.output.naming)` for both arms, keeping `ty`/`required`; add camel/snake serving tests; update `response.md:167`. Response values change, schema does not — notify FE/QA. | DS |
| KI-029 | S3 | The summary SQL uses `GROUPING SETS ((), (al.endpoint_id))` and selects `max(e.name) AS endpoint_name` for both (`crates/egret-dataapi/src/activity.rs:208-227`), so the grand-total row carries the alphabetically greatest endpoint name (`activity.rs:234-262`). The UI does not read `total.endpoint_name` (`frontend/src/routes/explore/dataapi/Activity.tsx:71-483`). | Change the select to `CASE WHEN grouping(al.endpoint_id) = 1 THEN NULL ELSE max(e.name) END AS endpoint_name`; add a test that `total.endpoint_name` is null while per-endpoint rows keep their names. Field is already nullable (`reference/rest-api/data-api.md:70`). | DS |
| KI-035 | S3 | Private/loopback/link-local hosts are refused by the egress guard (`crates/egret-egress/src/guard.rs:47`; `crates/egret-automation/src/deliver/webhook.rs:60-78`); the allowlist is operator config only (`crates/egret-config/src/lib.rs:2865-2870`); the webhook URL field has no hint (`frontend/src/components/alerts/DestinationRows.tsx:132-143`). Docs already explain the rule and the operator escape hatch (`platform/explore/alerts-and-reports/notifications.md:69,123`). | Keep the allowlist operator-only (SSRF boundary). Add a hint under the URL field saying private/loopback hosts are refused and naming `automation.webhook_allow_hosts` for an operator; add a UI test; link the docs page. | DS |
| KI-037 | S3 | Editor `OPERATORS` lists only the six comparisons (`frontend/src/components/alerts/ScheduleEditor.tsx:87-88`, used at `:825` and `:1042`); the API accepts `between` and `not between` with numeric `low`/`high` (`crates/egret-automation/src/model.rs:506-533`) and evaluates them inclusively (`validator.rs:45-50`). Docs note the mismatch (`platform/explore/alerts-and-reports/create-an-alert.md:95`). | Add `between` and `not between` to the Condition picker with Low/High inputs and submit `{op, low, high}` (alert and Data API alert condition share the config); FE tests; update `create-an-alert.md:95`. | DS |
| KI-041 | S3 | `NewAppDialog` holds only `name` and submits `{ name }` (`frontend/src/routes/explore/Apps.tsx:51-78`); `useCreateApp` types only `{name, description?}` (`frontend/src/api/apps.ts:110-116`); the API accepts `description` and `database` (`crates/egret-apps/src/routes.rs:253-260`), validates the database by name (`:691-714`), and the template pre-fills a connection cell (`template.rs:4-18`). The generated `AppCreate` model already has both fields (`frontend/src/api/generated/model/appCreate.ts`). | Add optional Description and Connection fields to `NewAppDialog` (connections from `GET /api/ws/{ws}/databases`, sent as `database` name); widen `useCreateApp` input; FE tests. | DS |
| KI-156 | S2 | The 403 partition is by design: the route inventory marks `/api/lsp/health`, `/api/packages/sandbox`, `/api/datasources/discover`, `/api/usage` as `deny` with reasons (`crates/egret-apps/src/proxy/route_inventory.json:64,442,478,550`; `proxy/policy.rs:44-54,95-119,201-236`), documented at `platform/explore/apps/authoring.md:41,148` and `run-the-demo-stack.md:164-165`. Still real: (a) `AppEditPage` shows no notice (`frontend/src/routes/explore/AppEditPage.tsx:93-158`); (b) its overlay clears on iframe `onLoad`, before the kernel is ready, so first open shows *Not connected to a runtime* for ~30 s (`run-the-demo-stack.md:225`); (c) `draft_put` always calls `save_draft` (`podapi.rs:170-205`), which writes the next revision and runs `UPDATE … revision = revision + 1` unconditionally (`store.rs:641-722`, bump at `:669,691-693`), while marimo still saves on first open (`template.rs:7-10,91-100`) → revision 1→2 with identical bytes. | Keep the 403 allowlist. FE: persistent notice in the editor explaining no autocomplete/hover, package manager or data-source panel (link authoring docs), and keep/clarify the starting overlay until the runtime is ready (or state the ~30 s first connect is normal). BE: in `save_draft`/`draft_put`, compare current source+layout under the row lock and return `Saved { revision: expected }` without writing or bumping when nothing changed; test that the starter's first-open save stays at revision 1. If PO wants zero console errors, short-circuiting those five routes in the proxy is a separate security-reviewed change; otherwise 403s are documented as expected. | Sonnet (revision semantics; FE notice can be DS follow-up) |
| KI-170 | S3 | Alert plain text is built by `alert_email_body` / `m.body` (`runner.rs:1336-1339,1565-1574`) and sent as `body`, while HTML receives the notes (`runner.rs:1394-1404`). Reports similarly build plain bodies at `runner.rs:775-782,869-898` and put the notes only in HTML (`:999-1009`). `email.rs:130-160` sends `body` as the `text/plain` part. | Compose the plain text part as trimmed Opening note + machine summary + Closing note (same order, skip empty) in both alert and report sends; add tests in `email.rs`/`runner.rs`; docs `notifications.md`/`reports.md` can state the notes are in both parts. | DS |
| KI-178 | S3 | `apps-image/requirements.txt:6-17` pins plotly 7.1.0 and altair 6.3.0 but no numpy/pandas; `apps-image/constraints.txt:1-65` (clean pip closure) has neither; the image installs only those (`apps-image/Dockerfile:12-13`). Docs repeat the limitation (`platform/explore/apps/authoring.md:149`). | Add exact `numpy` and `pandas` pins to `requirements.txt`, regenerate `constraints.txt` per its header, add `import numpy, pandas, plotly.express` to `apps-image/smoke.sh`, rebuild the image; update `authoring.md:149`. | DS |
| KI-181 | S3 | The list handler gates on workspace-level `authz::require(APP_READ)` (`crates/egret-apps/src/routes.rs:644-660`; `WorkspaceContext` maps to `Resource::Workspace` at `crates/egret-core/src/authz.rs:115-122,145-155`), while detail and run ticket use per-object `require_object` (`routes.rs:735-744,1146-1147`; `authz.rs:126-142`). `store.list` returns every workspace app unfiltered (`store.rs:428-444`). `/me/workspaces` lists workspace membership grants only (`crates/egret-workspace/src/routes.rs:691-741`; `workspaces.rs:178-215`), so `WorkspaceSwitcher` has no entry (`frontend/src/components/layout/WorkspaceSwitcher.tsx:24-66`). | List: replace the workspace-level gate with a per-row object check (`allowed(APP_READ)`, same helper as `routes.rs:512-526`), returning only apps the caller may read (empty list allowed). Switcher: include workspaces where the principal holds a live object grant (or at least a shared app they can read) in `/me/workspaces` with the permissions they hold; tests for a share-only viewer and for non-leak of unshared apps. | Sonnet (permission/listing) |
| KI-186 | S2 [docs S3] | The 0112 CHECK was dropped by 0115 (`migrations/0112_render_tokens.sql:20-24`; `migrations/0115_schedule_targets.sql:40-53` only restores `report_format IS NOT NULL`, while the comment at `:47-49` claims the target rule survives — no constraint for it exists). Rust `to_new` accepts csv/text with a dashboard (`model.rs:210-221,369-449`); `runner.rs:801-803` still cites the dropped CHECK; csv/text dispatch to `build_chart_report`, which requires `s.chart_id` and errors `report is missing its chart` (`:635-643,804-812`). The editor offers CSV/Text for a dashboard target (`ScheduleEditor.tsx:1150-1170`; only >1 target forces PDF at `:551`), and docs even list CSV/Text for a dashboard (`platform/explore/dashboards/export-and-reports.md:42`). | Enforce at save: reject csv/text when `dashboard_id` is set or any target is a dashboard (and require a chart target); restore the DB guard by migration (constraint/trigger spanning `schedule_targets`) and fix stale comments; editor: restrict Format to PNG/PDF for a dashboard target and show the rule; update `export-and-reports.md:42` and alerts/reports docs. | Sonnet (validation + migration) |

## Proposed batches (1 PR each)

| # | PR | Rows | Owner | Notes |
|---|---|---|---|---|
| B0 | docs (egret-data/docs): move KI-179 and KI-172 to Resolved; move KI-266 to Known limitations | 179, 172, 266 | DS | Docs-only; do first so counts are honest. |
| B1 | `fix(dataapi): meta.columns follows Naming; clear total.endpoint_name` | 028, 029 | DS | `egret-dataapi` only; tests; `response.md` update. No OpenAPI schema change; notify FE/QA. |
| B2 | `fix(alerts): between operators, notes in the text part, webhook private-host hint` | 035, 037, 170 | DS | Frontend + `egret-automation`; docs `create-an-alert`, `notifications`, `reports`. |
| B3 | `fix(reports): refuse dashboard CSV/Text at save and in the editor` | 186 | Sonnet | Restore target-format guard (migration), `to_new`, editor format picker, docs `export-and-reports`. |
| B4 | `fix(apps): editor notice, first-connect overlay, unchanged starter keeps revision` | 156 | Sonnet | Keep the 403 allowlist; FE notice may split to a DS PR; no-op save test. |
| B5 | `fix(apps): share-only viewer lists apps and sees the workspace` | 181 | Sonnet | Per-object list filter + `/me/workspaces` / switcher; permission tests. |
| B6 | `feat(apps): create dialog description and connection` | 041 | DS | Frontend only; widen `useCreateApp`; tests. |
| B7 | `fix(apps-image): add numpy and pandas for plotly.express` | 178 | DS | Regenerate `constraints.txt`, rebuild image, smoke check, docs `authoring`. |

Suggested order: B0 → B1 → B2 → B3 → B4 → B5 → B6 → B7. B3 and B4 carry the remaining S2-level impact; B6/B7 are small DS batches that can take any CI slot.

## Not verified here

- No stack, no cargo, no docker: every "still real" row is code reading on platform `origin/main` `a85078dd2`; none was reproduced live.
- KI-172 (judgment call): I put it in the stale-docs bucket because on main the API reference already says targets are what a report delivers and empty falls back to `chart_id`/`dashboard_id`. The server still accepts a conflicting primary + targets without refusing it; if the Lead/PO wants that rejected, it is a new API contract change rather than the docs gap the row names.
- KI-186: inferred from migrations 0112/0115 and the Rust paths; no database was inspected, so existing rows with dashboard + csv/text were not counted, and the editor was not exercised.
- KI-156: marimo still doing a first-open save is inferred from `template.rs:7-10,91-100` (#746), not observed live; proxy 403s, the 30 s runtime notice, and the draft bump were not re-run. The optional "quiet response for the five refused routes" is not designed.
- KI-178: the failing `plotly.express` import was not re-run (no image build/docker); the image-size and CI impact of numpy/pandas was not measured.
- KI-181: adding share-only workspaces to `/me/workspaces` could affect page/permission gating; not audited. Whether to include only app shares or every object share is a design choice.
- KI-266: decision taken from KI-169's resolved row (#726); not re-tested.
- KI-028, KI-029, KI-035, KI-037, KI-041, KI-170, KI-179: code-read only; live behaviour not re-measured.
