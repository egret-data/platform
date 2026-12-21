# R2 area 1 triage — Explore (SQL Lab, datasets, charts, dashboards) KI rows

- Date: 2026-12-19 · Author: Egret Backend DS 2 · Mode: read-only analysis (no code changes, no cargo, no stack)
- KI source: egret-data/docs `platform/known-issues.md` @ origin/main `31baf04` (fetched 2026-12-19), read with `git show origin/main:platform/known-issues.md`.
- Code: platform `origin/main` @ `5571c788b` (detached worktree `wt/r2-area1-triage`, codegraph-indexed there).
- Prior inputs: `docs/en/plans/2026-12-16-r2-explore-plan.md`, `docs/en/plans/2026-12-16-r2-polish-plan.md`, `docs/en/reviews/2026-12-16-r2-baseline-explore.md`.

## Counts

The 2026-12-16 Explore recount named 13 rows: KI-048 (S2), KI-052, KI-070, KI-073, KI-076, KI-077, KI-090, KI-097, KI-104, KI-106, KI-107, KI-108, KI-174 (all S3). Three Explore-related rows sat in the **Install/ops (R3)** table and are included per the brief ("anything Explore-related"): KI-232 (SQL Lab responsive), KI-258 (Charts/Funnel export), KI-266 (Reports chart number format). Total 16 rows.

**Current docs origin/main** (updated during 2026-12-17/19 in docs PRs #266, #273, #274, #281, #286) already moved 12 of the 16 to Resolved or dropped them; 4 are still listed open: **KI-052, KI-232, KI-258, KI-266** (all S3; no open S2 in Explore).

**Code verdict on `origin/main` (`5571c788b`)**: only **2** rows are still reproducible in code (KI-052, KI-258); KI-232 is fixed on main but its docs row is stale; KI-266 is a decided limitation.

| Class | Rows | n |
|---|---|---|
| Still reproducible in code | KI-052, KI-258 | 2 |
| Should become a Known limitation (docs only) | KI-266 | 1 |
| Already fixed on main — docs row stale (still open on docs origin/main) | KI-232 | 1 |
| Already fixed on main — docs already Resolved/dropped | KI-048, KI-070, KI-073, KI-076, KI-077, KI-090, KI-097, KI-104, KI-106, KI-107, KI-108, KI-174 | 12 |

Note on KI-048: the brief lists it as open, but docs origin/main commit `da4dbf3` (#274) moved it to Resolved and platform #1247 (`d36d9c83a`) fixes it; verified in code below. Note on KI-076 and KI-174: docs dropped their rows entirely in #266 (`c9b723e`) and #273 (`9822494`); verified fixed in code below.

## Classification

Size = remaining work estimate (shipped fix size in parentheses for already-fixed rows). Risk = implementation/regression risk of the remaining work: L low, M medium, H high.

| KI | Sev | Docs @ origin/main | Verdict | Layer | Size | Risk | Batch |
|---|---|---|---|---|---|---|---|
| KI-052 | S3 | open (Charts / Editor) | Still reproducible | Frontend (+ Lead spec/contract; backend filter SQL already exists) | L | M | B2 |
| KI-258 | S3 | open (Charts / Funnel) | Still reproducible | Frontend | M | M | B1 |
| KI-232 | S3 | open (Install/ops → Responsive) | Already fixed on main (docs stale) | Frontend | S, docs move (fix S) | L | B0 |
| KI-266 | S3 | open (Install/ops / Reports) | Should become Known limitation | Backend reports / docs only | S, docs move | L | B0 (same move as Area 4 B0) |
| KI-048 | S2 | Resolved (#274) | Already fixed (#1247) | Both | S, docs done (fix M) | L | — |
| KI-070 | S3 | Resolved (#274) | Already fixed (#1247) | Frontend | S, docs done (fix S) | L | — |
| KI-073 | S3 | Resolved (#274) | Already fixed (#1247) | Frontend | S, docs done (fix M) | L | — |
| KI-076 | S3 | dropped from known-issues (#266) | Already fixed (#1237) | Backend + migration | S, docs done (fix S) | L | — |
| KI-077 | S3 | Resolved (#274) | Already fixed (#1247) | Frontend | S, docs done (fix S) | L | — |
| KI-090 | S3 | Resolved (#274) | Already fixed (#1247) | Frontend | S, docs done (fix M) | L | — |
| KI-097 | S3 | Resolved (#281) | Already fixed (#1247) | Frontend | S, docs done (fix S) | L | — |
| KI-104 | S3 | Resolved (#274) | Already fixed (#1247, #1249) | Both | S, docs done (fix M) | L | — |
| KI-106 | S3 | Resolved (#274) | Already fixed (#1247) | Both | S, docs done (fix S) | L | — |
| KI-107 | S3 | Resolved (#281) | Already fixed (#1247) | Frontend | S, docs done (fix S) | L | — |
| KI-108 | S3 | Resolved (#281) | Already fixed (#1247) | Both | S, docs done (fix S) | L | — |
| KI-174 | S3 | dropped from known-issues (#273) | Already fixed (#1246) | Backend | S, docs done (fix S) | L | — |

## Still reproducible — evidence

### KI-052 — Charts / Editor — no chart-level filter builder (S3, frontend, L, risk M)

- **Backend already supports chart filters.** `crates/egret-bi/src/chartquery.rs:56` has `QuerySpec.filters: Vec<Filter>`; `:80-97` defines `Filter`; `:99-...` defines `FilterOp` (`eq, ne, gt, ge, lt, le, like, not_like, in, not_in, is_null, is_not_null`); `render_filter` (`:372-415`) renders them, `push_where` (`:818-832`) adds the `WHERE`, called by the chart build at `:607` and `:680`. Values pass through the module's `sql_literal` (`:1-19`). No backend change is needed for a basic fixed-filter builder; operator/type validation lives in the existing path.
- **Frontend has the state/chips but no way to add a filter except a drill.** `frontend/src/components/chart/FilterChips.tsx:3-17` renders chips with only a remove `×`; `frontend/src/routes/explore/ChartExplore.tsx:96` holds `filters`, `:156` loads `p.spec?.filters` from a saved chart, `:397-400` `addFilter` (replaces same-column filters), `:1027` renders `<FilterChips>`, `:1057-1061` passes `onFilterBy={addFilter}` only to `DrillMenu`; `frontend/src/components/chart/drill.ts:72` `drillFilters` builds filters from a drill context. No add-filter control/component exists in the chart editor (the only "Add a filter" in Explore is the dashboard-parameter toolbar at `frontend/src/components/chart/dashboard/DashboardEditToolbar.tsx:107`).
- **Fix idea**: chart-level filter builder in the Data tab (column from dataset columns, operator by column type, value/range input, add/edit/remove rows) writing `QuerySpec.filters`, saved with chart params; tests for add/remove/load/save and type/operator validation; docs page + screenshot. The plan's B8 already says a Lead spec comes first (no chart filter-builder spec exists on origin/main: `docs/en/specs` has none).
- **Owner mark**: needs Sonnet (design — new editor surface and contract; plan B8 says Lead spec first, then Frontend DS).

### KI-258 — Charts / Funnel — default trapezoid funnel offers no `.png` (S3, frontend, M, risk M)

- **PNG is offered only when the card contains one `data-chart-image` SVG.** `frontend/src/components/chart/export-chart.ts:107-121` documents it and explicitly names "a trapezoid funnel drawn as one `<svg>` per band" as having no single image; `chartImageSvg` looks for `[data-chart-image] svg`. `frontend/src/components/chart/ChartExportMenu.tsx:39-47` adds `"png"` to the format list only when `hasSvg` is true. Only `EChartsRenderer` carries the marker (`frontend/src/components/chart/echarts/EChartsRenderer.tsx:300-302`).
- **The default funnel is HTML + per-band SVGs.** `frontend/src/components/chart/FunnelChart.tsx:186-188` sends `type === "bar"` to `StepBars` → `EChartsRenderer` (so Bar mode exports PNG); the default trapezoid (`:226-295`) is HTML `div`/button columns with a separate `<svg data-funnel-band>` per band (`Band`, `:401-405`), text labels are HTML. Hence no single SVG and the menu hides `.png`.
- **Fix idea**: add an export-only single-SVG rendering of the trapezoid from `funnelSteps` (same geometry/typography, `data-chart-image`), or restructure the trapezoid into one SVG while keeping accessible HTML step buttons; test that PNG is offered for `type: "funnel"` and not for table/object; docs + screenshot. Keep Bar mode unchanged.
- **Owner mark**: DS-suitable (Frontend DS) if the Lead fixes the export-only approach; needs Sonnet if the on-screen funnel renderer is redesigned for visual parity.

## Should become a Known limitation — evidence

### KI-266 — Reports — CSV/Text report numbers ignore a column's own format (S3, docs-only)

- `crates/egret-automation/src/format.rs:7-17` states the design: the report mirrors the chart table's default number style and "A column's own format settings (decimals, currency, prefix…) are not applied"; `format_rows` (`:47-67`) takes only `NumberStyle::{Csv,Text}`, and `crates/egret-automation/src/runner.rs:869-898` calls it with the defaults for CSV and Text reports. Decided in platform #726 (KI-169's resolved row says so); workaround is SQL formatting.
- **Action**: docs-only move to `platform/known-limitations.md`. Area 4 triage already proposes the same move in its B0 — merge so it runs once.

## Already fixed — evidence

### KI-232 — Responsive — SQL Lab at 390 px (docs row stale; fixed in #1136 `708381e00`)

- `frontend/src/components/sqllab/SqlTab.tsx:90` `const narrow = useIsNarrowViewport(768)`; `:240-248` toolbar is `flex-wrap` and on narrow renders a **Data** button instead of the side explorer; `:464-477` narrow branch puts `DataPanel` in a left `Sheet` (`max-w-[22rem]`); `:495-507` the horizontal `Group` with the 22%/78% explorer/editor split is only for width ≥ 768. The hook is `frontend/src/lib/useIsNarrowViewport.ts:20-35`.
- Tests: `frontend/src/components/sqllab/__tests__/SqlTab.narrow.test.tsx` (390 px: explorer behind Data button, sheet closes on insert/Esc, no "Hide explorer"; 1280 px keeps the panel). Commit `708381e00` (#1136, 2026-12-13) added the narrow layout and test.
- **Action**: move KI-232 to Resolved in docs citing #1136. Residual: no live browser walk at 390 px was done in this triage; QA re-walks at sign-off.

### KI-048 — Box plot quartiles computed by the query (S2; fixed in #1247 `d36d9c83a`)

- Backend: `crates/egret-bi/src/chartquery.rs:687-815` — `boxplot_percentile` uses `approx_percentile` on Trino and `percentile_approx` on StarRocks; `build_boxplot` (`:719-816`) aggregates `min, q1, median, q3, max, mean`, outlier cap and dropped count per category over the whole filtered table. Tests `:2147-2430` (`boxplot_sql_shape_trino`, `boxplot_sql_shape_starrocks`, `boxplot_rejects_metrics_dimensions_and_rollup_groups`, `boxplot_output_aliases_do_not_collide_with_the_category_name`, `boxplot_uses_calculated_columns_and_keeps_the_null_filter`, `boxplot_expands_calculated_category_and_chained_value`, `boxplot_rejects_a_non_numeric_value_column`, …).
- Frontend: `frontend/src/components/chart/viz/simple.tsx:508-515` emits `boxplot: { category, value }` in the spec next to `columns` for old servers; `frontend/src/components/chart/echarts/options/boxplot.ts:201-210` `BOXPLOT_AGGREGATE_COLUMNS` / `isAggregatedBoxplotResult`; keep the raw path for old cached results. Docs row Resolved (`da4dbf3`, #274).

### KI-070 — "See these records" passes card and dashboard filters (S3; fixed in #1247 `d36d9c83a`)

- `frontend/src/routes/explore/DashboardView.tsx:388-395` builds `recordFilters = dedupeFilters([...(chart?.params.spec.filters ?? []), ...paramFiltersForCard(parameters, filterDrafts.appliedValues, mappings)])` (card saved filters + active dashboard parameters/cross-filter), passes it into `DrillMenu`; `:1129` merges the drill menu's filters through `dedupeFilters` (`:82-95`).

### KI-073 — Print page draws all tabs and all card types (S3; fixed in #1247 `d36d9c83a`)

- `frontend/src/routes/print/PrintObject.tsx:262-263` sorts tabs by position and cards by ordinal; `:307-314` renders every tab in order with all its cards (or all cards when no tabs); `:121-150` renders text, heading, link and iframe cards (iframe as a title/address link, not embedded); `:51-54` card **Title** override wins over chart name; `:84-96` card visualization override applied before dataset defaults; `:267-292` dispatches chart vs non-chart cards.

### KI-076 — Folder names trimmed and case-insensitive unique (S3; fixed in #1237 `1aef2c4cf`)

- `crates/egret-bi/src/folder.rs:26-37` `normalize_name` trims and refuses blank with 422 `folder_name_blank`; called by `create` (`:80`) and `rename` (`:96`); unique conflicts map in `map_conflict_err` (`:39-...`). `migrations/0299_folders_name_case_insensitive_unique.sql:1-48` renames existing case-duplicates to `name (2)`, … and creates the unique index on `(workspace_id, entity_type, lower(name))` (`:47-48`). Route docs at `crates/egret-bi/src/routes.rs:3886,3930`. Docs row dropped in #266.

### KI-077 — Dashboard page ⋯ menu has Subscribe (S3; fixed in #1247 `d36d9c83a`)

- `frontend/src/components/chart/dashboard/DashboardActionsMenu.view.tsx:145` `canSubscribe = features.includes("alerts") && can("alert:manage")`; `:197-205` renders **Subscribe…** and navigates to `/explore/${ws}/alerts/new?type=report&kind=dashboard&object=${dashboardId}`. Same permission rule as the list row menu (`:142-144`).

### KI-090 — SQL Lab autocomplete resolves table aliases (S3; fixed in #1247 `d36d9c83a`)

- `frontend/src/components/sqllab/sqlAliases.ts:1-12` documents the tokenizer scan for aliases (`FROM t alias`, `AS`, subquery alias in scope with no columns); parser at `:224-268`. `frontend/src/components/sqllab/SqlEditor.tsx:115-130` uses `aliasesAt(fullSql, offset)` to resolve `alias.` to the table's columns (including tables not expanded, via `fetchColumnsFor`). Tests in `frontend/src/components/sqllab/__tests__/sqlAliases.test.ts`.

### KI-097 — Category/Country semantic roles removed from the Role picker (S3; fixed in #1247 `d36d9c83a`)

- `frontend/src/components/dataset/ColumnsTab.tsx:31` `LEGACY_ROLES`; `:143-148` only a column that already carries `category`/`country` shows its disabled legacy option; `:149-152,174-175` the offered list is currency, email, url, image, latitude, longitude; comment `:171-173` keeps the words in the server vocabulary. Test `frontend/src/components/dataset/__tests__/DatasetTabs.test.tsx:165-174`.

### KI-104 / KI-106 — Calculated columns reference calculated columns; Preview includes them (S3; fixed in #1247 `d36d9c83a`, wording #1249 `626e90eb5`)

- `crates/egret-bi/src/calc.rs:211-216` 422 `calculated_column_invalid` (named column, no raw engine 502); `:223-231` 422 `calculated_column_cycle`; `:233-241` depth limit `MAX_CALC_DEPTH`; `:244-262` `expand_calc_column`; `:265-277` `expand_metric_expr` (metrics may reference calculated columns); `:279-...` `validate_calc_formula` (strict, unknown names refused before the engine). Tests `:784-877` cover 2/3 levels, cycle `a → b → a`, self-reference, depth cap, parentheses precedence, unknown column, physical column shadowing.
- Query callers: `crates/egret-bi/src/chartquery.rs:237-249` `column_sql` wraps the expanded expression in parentheses; `:252-255` `metric_sql` uses `expand_metric_expr`.
- Preview: `crates/egret-bi/src/routes.rs:1386-1391` `build_preview` receives every dataset column (physical + calculated) in order, with calculated columns expanded (`chartquery::build_preview`).

### KI-107 — Metric certification details editable (S3; fixed in #1247 `d36d9c83a`)

- `frontend/src/components/dataset/MetricsTab.tsx:51-53` certification dialog state (`metric, certified, details`); `:81-91` `saveCertification` sends `details` through the certification endpoint (cleared when uncertifying); `:166-170` button opens the dialog prefilled from stored details; `:247-263` dialog has the Certified switch and details `Textarea`; `:156-158` shows the stored details.

### KI-108 — Dataset Usage lists dashboards too (S3; fixed in #1247 `d36d9c83a`)

- `frontend/src/components/dataset/UsageTab.tsx:15-18,32` reads `useDatasetUsage`, `data.dashboards`; `:74-85` renders the dashboards that contain the charts (link to each dashboard). Backend: `crates/egret-bi/src/routes.rs:1962` documents and `:2015` returns `DatasetUsageResponse { charts, dashboards }`.

### KI-174 — Dashboard PUT no-op records no revision (S3; fixed in #1246 `ba00c312b`)

- `crates/egret-bi/src/routes.rs:3318-3347` `apply_dashboard_update`: for `kind == "edit"` compares the incoming snapshot with `snapshot_current` via `crate::model::dashboards_equal` (`:3343`) and returns the live dashboard without updating `updated_at` or capturing a revision; revert keeps its own revision. `crates/egret-bi/src/model.rs:277` `dashboards_equal` normalises key order, number spelling, server-managed fields and card/tab ids; tests `:470-547`. Route description `routes.rs:3393,3403-3406`. Docs row dropped in #273.

## Proposed batches (1 PR each, one CI slot at a time)

Only two rows need code, so the code batches are single-row; rows are grouped by the files they touch so they do not conflict.

| # | PR | Rows | Owner mark | Files touched | Notes |
|---|---|---|---|---|---|
| B0 | docs (egret-data/docs): move KI-232 to Resolved citing #1136; move KI-266 to `platform/known-limitations.md` (same move as Area 4 B0) | KI-232, KI-266 | DS-suitable (docs-only) | `platform/known-issues.md`, `platform/known-limitations.md` | Do first so counts are honest. No code. After B0 the Explore open list is KI-052 and KI-258. |
| B1 | `feat(charts): export the default trapezoid funnel as PNG` | KI-258 | DS-suitable (Frontend DS) with a Lead-fixed export-only approach; needs Sonnet if the on-screen funnel renderer is re-drawn | `frontend/src/components/chart/FunnelChart.tsx`, `frontend/src/components/chart/export-chart.ts`, export tests, docs + screenshot | Size M, risk M. Disjoint from B2 files. |
| B2 | `feat(charts): chart-level filter builder` | KI-052 | needs Sonnet (design: new editor surface + contract; plan B8: Lead spec first, then Frontend DS) | `frontend/src/routes/explore/ChartExplore.tsx`, chart settings/viz descriptors, `frontend/src/components/chart/FilterChips.tsx`, chart params spec, tests, docs; backend `QuerySpec.filters` already exists | Size L, risk M. No spec on origin/main; Lead must write it first. |

Suggested order: **B0 → B1 → B2**. There is no open S2 in Explore: KI-048 (the only S2) is fixed in #1247. If the Lead keeps the 2026-12-16 plan's R3 deferral for the three Install/ops S3 rows, B0 still applies to KI-232 and KI-266 (both are already fixed/decided); KI-258 would then be deferred to R3 instead of B1. I kept KI-258 in B1 because the brief asks for anything Explore-related and it is a Charts export row; the Lead/PO decide.

## Tools

- **codegraph** on the detached `origin/main` worktree `wt/r2-area1-triage`: `codegraph init` indexed 5,360 files, 127,719 nodes, 472,526 edges (41.7 s, ~4.3 GB peak RSS). `codegraph query` (`boxplot`, `Boxplot`, `FilterChips`, `buildQuery`) and `codegraph callers expand_calc_column` were used for symbol/caller evidence.
- **rtk 1.3.0**: `rtk grep` for all source searches (38 runs) and `rtk read` (2 runs) on `crates/` and `frontend/src`. `rtk gain --project` in the worktree:
  ```
  Total commands: 40 · Input tokens: 27.8K · Output tokens: 20.5K
  Tokens saved: 7.3K (26.2%) · Total exec time: 13.9s
  ```
- `rtk gain` (global at the end of this task):
  ```
  Total commands: 4325 · Input tokens: 3.7M · Output tokens: 854.0K
  Tokens saved: 2.8M (76.8%) · Total exec time: 1323m13s (avg 23.6s)
  Efficacy meter: 76.8% · Excluded: 381 oversized outputs
  ```

## Not verified here

- Read-only static analysis on platform `origin/main` `5571c788b`; no cargo test, no build, no stack, no browser. Every "still real"/"already fixed" verdict is from code reading and existing tests in the repo.
- KI-052: not walked in the UI; no chart filter-builder spec exists on origin/main (the plan's B8 spec is not landed).
- KI-258: the missing `.png` option is inferred from the DOM-marker/export code; no browser export was run.
- KI-232: fixed code and unit tests exist, but no live 390 px browser re-walk was done (QA sign-off item).
- KI-048 box plot SQL, KI-104/106 calc expansion, KI-070/073/077/090/097/107/108 UI, KI-174 no-op PUT and KI-076 folder migration were not re-run live; cited tests were read, not executed.
- Docs `origin/main` is a moving target (other bots pushed docs changes today); the KI statuses were read at `31baf04`.
