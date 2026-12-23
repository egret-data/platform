# R5 Egret Sheets S3 — implementation plan (pivots and charts)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or
> superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.
> TDD (superpowers `test-driven-development`): write the test, run it and **paste the red output**, write the code,
> run it green, commit. Then `verification-before-completion`: claim done only with the command output in the report.

**Goal:** Pivot tabs and chart tabs in Egret Sheets, computed on the engine as the viewer, reusing Explore's chart
model, SQL builder, editor and renderer; Save to dashboard. Exit: "Pivot totals proven against SQL".
**Architecture:** `egret-sheets::viz` turns a doc `SheetViz` into Explore `chartquery::build` SQL over the source
tab's pinned, compiled SQL with synthetic columns/metrics and bound filters; `routes_viz.rs` runs it via
`execute_as`; `egret-bi` gains a `sheet_chart` card type through a `SheetChartPort`. Frontend reuses
`StudioPanel`/`ChartRenderer`/`PivotTable` with a field adapter.
**Tech Stack:** Rust (axum, sqlx, utoipa), Trino 483, Postgres, React 19, ECharts 6.1, vitest, Playwright.
**Spec:** `docs/en/specs/2026-12-23-r5-sheets-s3-design.md` (§ numbers below refer to it).

**Base:** S3 branches are cut from `main` once S2 has merged. Until then: backend tasks from `feat/r5-sheets-s2-be`,
frontend tasks from `feat/r5-sheets-s2-fe` merged with the B1 tip; rebase when S2 lands. Worktree per task
`wt/r5s3-<task>`, branch `feat/r5-sheets-s3-<task>`. Never touch `wt/r5s2-*` or `wt/r5s1-*`.

## Global Constraints

- Viz types for chart tabs: `bar, row, line, area, scatter, combo, pie, scalar, smartscalar, progress, gauge, funnel,
  waterfall, boxplot, sankey` (spec §6.1).
- Pivot limits: Rows ≤ 4, Columns ≤ 3, Values ≤ 10, Filters ≤ 10; result ≤ `sheets.viz_max_rows` (default 10,000);
  engine timeout 60 s; 4 concurrent viz runs per viewer; `params` ≤ 64 KB per tab; range source ≤ 10,000 cells.
- Metric names `agg:column_id`, `agg` ∈ `sum, avg, min, max, count, count_distinct`; `count:*` = count of rows.
- `spec.filters` is always `[]`; user filter values only in `viz.filters` (`FilterSpec`) as bound params.
- Every engine read via `execute_as` as the viewer with the source tab's session pins. Nothing evaluated is stored.
- Trino only: other engines → `400 unsupported_engine` "Pivots and charts need a Trino connection".
- Error codes and sentences exactly as spec §6.3; no engine text reaches the user.
- Migration file `migrations/0305_sheets_s3.sql` (renumber to the next free number at rebase).
- Frontend: rules in `docs/en/frontend-rules.md`; gate FE-TEST-4; client only via `npm run gen:api`.

## Review Focus

1. **A source column disappears after a pivot was saved** (schema change upstream): expect the pivot to show the
   `viz_field_missing` sentence naming the field with a Remove action, not a blank or 500 → test in B3
   (`a_saved_pivot_with_a_dropped_column_returns_viz_field_missing`) and F3 (banner + Remove).
2. **Pivot cell value is NULL or the dimension value is NULL** (NULL region): expect a "(blank)" row label, totals
   still equal SQL, and drill-through using `is_null` → tests in B6 (`drill_on_null_key_uses_is_null`) and the B3 exit
   matrix (seed has NULL regions).
3. **Viewer B opens a workbook right after viewer A** with a warm cache: expect B's own numbers → B3
   (`cache_never_serves_another_viewer`).
4. **Refresh while a pivot run is in flight**: expect the late answer of the old session to be dropped and the new
   one shown → F5 (`stale_viz_response_after_refresh_is_ignored`).
5. **A chart on a pivot whose field was removed from the pivot**: expect "This chart uses Region, which is no longer
   in Revenue by region" with Fix → B4 (doc accepts it at save) + B3 (run returns `viz_field_missing`) + F4 banner.

Rules for every task:
- TDD with the red output pasted; negative tests; the listed mutations **plus at least 2 of your own**, each run and
  reported killed/survived; `rtk gain`; report ends with "Đã dọn" and `df -h /`.
- QA (Egret QA) reviews each task in a new thread before the next task on the same files starts. DS bots: at most 2
  rework rounds, then the task moves to Sonnet.
- Edge cases named in a task are tests, not suggestions. Type into inputs with `userEvent.type` (char by char).
- One PR per task; one PR on CI at a time; B1 merges first.

Commands (only these forms):
- Cargo: `flock /tmp/egret-rust-build.lock systemd-run --user --scope -p MemoryMax=10G -p MemoryHigh=8G -- env DATABASE_URL=postgres://egret:egret@localhost:5432/egret_test CARGO_TARGET_DIR=/home/viethq/.cache/egret-target CARGO_BUILD_JOBS=6 cargo …`
- Node/vitest/playwright: `systemd-run --user --scope -p MemoryMax=8G -- …`; mutations `-p MemoryMax=4G` + `timeout 300`.
- Frontend gate (FE-TEST-4): `npm run lint`, `npx tsc -b`, `npm run test`, `npm run build`, plus touched bundle tests.
- Backend gate: `cargo fmt --check`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo test -p <crate>`,
  `committed_openapi_json_is_current` when routes change.
- Wait while available RAM < 12 GB. Ports 4173–4175 and 4190 are off-limits. Only one Rust build at a time.

---

## Wave plan and file ownership

| Wave | Backend | Frontend | Files that must not overlap |
|---|---|---|---|
| 0 | **B1** contract (DS) ‖ **B2** viz plan core (Sonnet) | **F2** Explore pivot "show values as" (Frontend DS) | B1: `egret-sheets/src/{dto.rs,routes.rs,routes_viz.rs}`, `egret-bi` card DTOs + stub route, `egret-analytics-api/src/sheet_chart.rs`, `openapi.json`, generated client. B2: `egret-sheets/src/viz/{mod.rs,fields.rs,plan.rs}`, `egret-bi/src/chartquery.rs` (visibility only). F2: `components/chart/pivot/engine.ts`, `components/chart/viz/pivot.tsx` |
| 1 | **B3** run + rights + cache + exit test (Sonnet, after B1+B2) ‖ **B4** doc kinds + open (DS, after B1) ‖ **B6** drill (DS 2, after B1+B2) | **F1** field adapter + runner hook (Frontend DS, after B1) | B3: `viz/{run.rs,cache.rs}`, `routes_viz.rs` (run). B4: `doc.rs`, `routes_workbook.rs` (open arm). B6: `viz/drill.rs`, `routes_viz.rs` (drill handler only, separate fn). F1: `components/sheets/viz/{fields.ts,useSheetViz.ts}`, `components/chart/useChartRun.ts` |
| 2 | **B5** range source (DS 2, after B3) ‖ **B8** settings, audit, dashboards list (DS, after B3) | **F3** pivot pane (Frontend Sonnet, after F1+F2) ‖ **F4** chart pane + Insert menu (Frontend DS, after F1) | B5: `viz/range.rs`. B8: `settings.rs`, `audit.rs`, `routes_viz.rs` (`/dashboards` fn). F3: `components/sheets/viz/{PivotPane.tsx,FieldList.tsx,ValueMenu.tsx}`. F4: `components/sheets/viz/{ChartPane.tsx,SourcePicker.tsx}`, `TabStrip.tsx`, `chrome/InsertMenu.tsx` |
| 3 | **B7** dashboard `sheet_chart` (Sonnet, after B3) | **F5** drill + refresh linking + delete dependents (Frontend DS, after F3+F4) ‖ **F6** dashboard tile + Save dialog (Frontend DS, after F4; API from B1) | B7: `egret-bi/src/{routes.rs,model.rs,dashboard.rs}`, `egret-sheets/src/viz/port.rs`, `egret-server` wiring, migration. F5: `doc/docOps.ts` (viz ops), `components/sheets/viz/linking.ts`. F6: `components/chart/dashboard/DashboardCardView.tsx`, `components/sheets/viz/SaveToDashboard.tsx` |
| 4 | **E1** e2e (DS 2 seeds + Frontend DS) | **F7** polish + screenshots (Frontend DS) ‖ **D1** docs (Frontend DS) | — |
| 5 | **L1** S3 report (Lead + QA) | | — |

Bot names: DS = Egret Backend DS / Egret Frontend DS, DS 2 = Egret Backend DS 2, Sonnet = Egret Backend / Egret
Frontend. Sonnet tasks carry SQL generation, per-viewer rights, the dashboard permission path or the pivot editing
core (2026-12-15 rule; Sonnet allowed for code until 2026-12-28). Until 2026-12-25 the DS bots run Claude Opus 5.5
(new threads only).

---

## B1 — contract first: DTOs, stub routes, OpenAPI frozen (Egret Backend DS)

**Files:** `crates/egret-sheets/src/dto.rs`, `crates/egret-sheets/src/routes.rs` (mount only),
`crates/egret-sheets/src/routes_viz.rs` (stubs), `crates/egret-analytics-api/src/{lib.rs,sheet_chart.rs}`,
`crates/egret-analytics-api/src/bi.rs` (`SheetChartCardCreate`, `SheetChartInfo`, `ChartRunResponse.sheet_chart`),
`crates/egret-bi/src/routes.rs` (stub route `POST /dashboards/{id}/cards/sheet-chart` → 501),
`crates/egret-sheets/tests/openapi_contract.rs`, `openapi.json`, `frontend/src/api/generated/**`.

**Interfaces:**
- Produces (Rust, `egret-sheets::dto`): `TabKind::{Data, Sheet, Pivot, Chart}`; `SheetViz { source: VizSource,
  viz_type: String, params: serde_json::Value, filters: Vec<FilterSpec> }`; `VizSource` = externally tagged enum
  `Tab(String) | Pivot(String) | Range(RangeSource)` serialised as `{"tab":"t1"}` etc.; `RangeSource { tab: String,
  range: CellRange, headers: bool /* default true */ }`; `SheetTab.viz: Option<SheetViz>` (`skip_serializing_if
  is_none`); `OpenTabResponse.viz_source: Option<VizSource>`; `VizRunRequest`, `VizColumn`, `VizWarning`,
  `VizWarningCode::{TooManyRows, CalcErrors, Masked}`, `VizRunResponse`, `VizDrillRequest`, `VizDrillResponse`,
  `WorkbookDashboards`, `WorkbookDashboard` — fields exactly spec §7.2.
- Produces (port, `egret-analytics-api::sheet_chart`):
  ```rust
  #[async_trait] pub trait SheetChartPort: Send + Sync {
      async fn check(&self, ctx: &WorkspaceContext, workbook_id: Uuid, tab_key: &str) -> Result<(), SheetChartError>;
      async fn run(&self, ctx: &WorkspaceContext, workbook_id: Uuid, tab_key: &str) -> Result<SheetChartRun, SheetChartError>;
  }
  pub struct SheetChartRun { pub columns: Vec<ColumnMeta>, pub rows: Vec<Vec<Value>>, pub info: SheetChartInfo }
  pub enum SheetChartError { Gone, NotAChart, Forbidden, Invalid(String), Engine(String) }
  ```

- [ ] **Red:** extend `tests/openapi_contract.rs`: paths `POST /{id}/tabs/{tab}/viz/run`, `POST /{id}/tabs/{tab}/viz/drill`,
      `GET /{id}/dashboards`, `POST /api/ws/{ws}/dashboards/{id}/cards/sheet-chart` exist; schemas `SheetViz,
      VizSource, VizRunRequest, VizRunResponse, VizColumn, VizWarning, VizDrillRequest, VizDrillResponse,
      WorkbookDashboards, SheetChartCardCreate, SheetChartInfo`; `TabKind` has `pivot`, `chart`; `SheetTab` has
      `viz`; `OpenTabResponse` has `viz_source`; `ChartRunResponse` has optional `sheet_chart`; `viz/run` declares
      400/403/429/503. Run → red (paste).
- [ ] DTOs and port as above; handlers return `501 not_implemented`. Regenerate `openapi.json`
      (`committed_openapi_json_is_current` green) and the client (`npm run gen:api`). S1/S2 suites green.
- Edge cases (tests): serde round-trip of each `VizSource` form from a hand-written JSON literal; `{"tab":"t1",
      "pivot":"t3"}` (two forms) → error naming `viz.source`; an S2 doc without `viz` re-serialises byte-identical;
      `RangeSource` without `headers` → `true`; `VizWarning` with `field: null` serialises `null`, not absent.
- Mutations: make `viz` always serialised (S2 byte-identical test fails); rename `masked_fields` → `masked` (contract
  test fails).
- [ ] Commit: `feat(sheets): S3 contract — pivot/chart tabs, viz run/drill, sheet chart cards (stubs)`.

## B2 — viz plan core: synthetic fields, SQL via chartquery, injection (Egret Backend)

**Files:** `crates/egret-sheets/src/viz/{mod.rs,fields.rs,plan.rs}`, `crates/egret-sheets/Cargo.toml` (+`egret-bi`),
`crates/egret-bi/src/{lib.rs,chartquery.rs,dataset.rs}` (visibility only, no behaviour change),
`crates/egret-sheets/tests/{s3_viz_plan.rs,s3_viz_injection.rs}`.

**Interfaces:**
- Consumes: S2 `calc::CalcPlan` (`value_alias`, `error_alias`, `source_columns`, `calc_types`), `dto::ColumnMeta`,
  S1 `filters.rs` compiler (bound params), `egret_bi::chartquery::{build, QuerySpec}`, `egret_bi::dataset::{DatasetColumn,
  Metric, SourceSpec}`.
- Produces:
  ```rust
  pub const CHART_TYPES: &[&str];                         // spec §6.1
  pub enum Agg { Sum, Avg, Min, Max, Count, CountDistinct }
  pub enum MetricRef { Rows, Field { agg: Agg, field: String } }
  pub fn parse_metric(name: &str) -> Result<MetricRef, VizError>;   // "sum:revenue", "count:*"
  pub fn synth_columns(calc: &CalcPlan, cols: &[ColumnMeta]) -> Vec<DatasetColumn>;
  pub fn synth_metric(m: &MetricRef, calc: &CalcPlan, cols: &[ColumnMeta]) -> Result<Metric, VizError>;
  pub struct VizInput<'a> { pub calc: &'a CalcPlan, pub columns: &'a [ColumnMeta], pub viz: &'a SheetViz, pub max_rows: i64 }
  pub struct VizPlan { pub sql: String, pub params: Vec<Param>, pub error_probes: Vec<(String, String)>, pub fingerprint: String }
  pub fn plan(input: &VizInput) -> Result<VizPlan, VizError>;
  pub enum VizError { FieldMissing(Vec<String>), AggregateNotAllowed { agg: Agg, field: String, ty: ColumnType },
                      FiltersInSpec, TooManyFields { zone: &'static str, max: usize }, BadVizType(String),
                      BadTemporalUnit(String), Unsupported(String) }
  impl VizError { pub fn code(&self) -> &'static str; pub fn message(&self, labels: &Labels) -> String; }
  ```

- [ ] **API check first (≤ 1 h):** `chartquery::build` over `SourceSpec::Virtual { sql }` whose SQL contains `?`;
      `GROUPING SETS` + `temporal_units` on an expression column; DECIMAL `sum` not cast. Needs more than making
      items `pub` in `egret-bi` → stop and report to the Lead.
- [ ] **Red:** `tests/s3_viz_plan.rs` golden SQL + params for: (a) rows `[region]`, cols `[order_date]` month, values
      `[sum:revenue]` → `GROUPING SETS` with `__grp_*`; (b) calc column value `sum:c_net` → `CASE WHEN "c_net__e" IS
      NULL THEN "c_net__v" END` + probe `count_if("c_net__e" IS NOT NULL)` named `__err:c_net`; (c) `count:*`;
      (d) `count_distinct:region`; (e) `viz.filters` `status eq paid` → `WHERE` with `?` and param `"paid"`; (f) ISO
      week unit. Run → red.
- [ ] **Red:** validation: `sum:region` (text) → `AggregateNotAllowed` with sentence "Sum works on numbers; Region is
      text. Use Count or Count distinct."; unknown field → `FieldMissing(["regoin"])`; `spec.filters` non-empty →
      `FiltersInSpec`; 5 row dims → `TooManyFields { zone: "rows", max: 4 }`; `viz_type: "map"` → `BadVizType`;
      unit `"decade"` → `BadTemporalUnit`; `orderby.field` not in spec → `FieldMissing`.
- [ ] **Red:** `tests/s3_viz_injection.rs`: column names `select`, `a"b`, `x'y`, `—`, filter values `'; DROP TABLE x;
      --`, `/*`, `\`, `’`; metric name `sum:x) FROM t; --` → `FieldMissing`; assert user text appears only in params
      or `quote_ident` output; proptest (256 cases) over random `SheetViz` → `sqlparser` (Generic) parses exactly
      one statement.
- [ ] Implement per spec §4.3 steps 1–6. Fingerprint = sha256 of `sql` + JSON params.
- Edge cases: hidden column still usable; calc column broken (S2 `broken`) → `FieldMissing` naming it with S2
      message; label used in sentences (`TabColumn.label` over name); metric on a `ts` field `min:order_ts` allowed.
- Mutations: inline a filter literal into SQL (injection test fails); drop the `__e IS NULL` guard (golden fails);
  allow `sum` on `s` (validation test fails).
- [ ] Gate; commit `feat(sheets): plan pivots and charts through chartquery with synthetic fields`.

## B3 — viz run: sessions, rights, cache, exit test (Egret Backend, after B1 + B2)

**Files:** `crates/egret-sheets/src/viz/{run.rs,cache.rs}`, `crates/egret-sheets/src/routes_viz.rs` (`run_viz`),
`crates/egret-sheets/src/routes_workbook.rs` (state: `viz_cache` field only),
`crates/egret-sheets/tests/{s3_viz_run.rs,s3_pivot_live.rs}`.

**Interfaces:**
- Consumes: B2 `plan`, S2 `tab_context` pieces (`readable_workbook`, `source::resolve`, `describe_as`, `calc_plan`,
  `ViewerExec`), session validation (`SessionSigner::validate` with the **source** tab key).
- Produces: `pub async fn run_viz(st, ctx, id, tab_key, req: VizRunRequest) -> SheetsResult<VizRunResponse>`;
  `pub struct VizCache` (LRU, byte cap from `EGRET_SHEETS__VIZ_CACHE_MB`, key `(viewer, pins hash, fingerprint)`);
  `pub(crate) async fn effective_viz(doc, tab) -> Result<(SheetTab /*source data tab*/, SheetViz), VizError>`
  (chart on pivot = chart spec + pivot filters + pivot temporal units over the pivot's source).

- [ ] **Red (fake engine, `s3_viz_run.rs`):** saved viz runs with the source tab's session pins (recorded SQL has the
      pinned FROM); `draft` runs instead of the saved viz; session for another tab → `410 session_expired`
      (S1 code); viewer without read → 404; source not readable → `403 source_forbidden`; chart on pivot merges
      pivot filters; result > 10,000 rows → `truncated` + `too_many_rows` warning; probe > 0 → `calc_errors`
      warning with `count` and field; masked column → `masked_fields` + `masked` warning; non-Trino → 400
      `unsupported_engine`; 5th concurrent run of one viewer → 429; engine timeout → 503 `viz_timeout`; engine
      error text never in the body.
- [ ] **Red (rights/cache):** viewers A and B get different fake answers; both run the same viz → own numbers;
      `cache_never_serves_another_viewer`; same viewer, same pins, same viz → second run hits cache (engine called
      once); new pins (Refresh) → engine called again; `a_saved_pivot_with_a_dropped_column_returns_viz_field_missing`
      (describe returns fewer columns).
- [ ] **Red (live, `s3_pivot_live.rs`, demo Trino, skipped with printed reason when `EGRET_TRINO_URL` unset):** seed
      `iceberg.s3_orders` (≥ 50k rows, DECIMAL `amount`, NULL regions, dates over 2 years, `status`) and two users
      with different row filters + a masked column. For each exit-matrix row of spec §11, run the pivot through the
      route as each user and compare grand total and every subtotal with direct SQL as that user, exact text.
- [ ] Implement `run_viz`; wire `POST /{id}/tabs/{tab}/viz/run`. Check whether the exec port exposes a query id for
      engine cancel (spec §6.2); record the answer in the PR.
- [ ] Measure on the 1M-row seeded table: pivot (2 row dims × 1 col dim, 2 values) cold/warm; record and extrapolate
      to 10M (target < 5 s); over target → tell the Lead (spec §14).
- Mutations: run as the workbook owner instead of the viewer (two-viewer test fails); cache key without viewer;
  ignore session pins (pinned-FROM test fails).
- [ ] Gate; commit `feat(sheets): run pivots and charts as the viewer on the source tab's pins`.

## B4 — doc rules for pivot/chart tabs and open (Egret Backend DS, after B1)

**Files:** `crates/egret-sheets/src/doc.rs`, `crates/egret-sheets/src/routes_workbook.rs` (`open_tab` arm for
pivot/chart), `crates/egret-sheets/tests/s3_doc_viz.rs`.

**Interfaces:** Produces `pub fn check_viz_tabs(doc: &WorkbookDoc) -> Result<(), ValidationError>` called from
`validate_with`; `open_tab` for pivot/chart returns the source data tab's session/columns (or the sheet session for
a range) and `viz_source`.

- [ ] **Red:** spec §5 rules, each a test with the exact `field` path: `viz` on a data tab → `tabs[0].viz`; pivot
      without `viz`; pivot `source.tab` naming a sheet tab; pivot `viz_type` ≠ `pivot_table`; chart `viz_type` `map`;
      chart on pivot with a dimension not in the pivot → accepted (run-time check, Review Focus 5) — **but** chart on
      pivot with own `filters` → error; range > 10,000 cells; `params.version` 1; `spec.filters` non-empty;
      `params` > 64 KB; deleting a data tab used by a pivot → `invalid_input` `tabs` "Revenue chart uses this tab";
      21 tabs → existing max-tabs error.
- [ ] **Red:** `open` on a pivot tab returns `kind: pivot`, a session whose claims name the source tab key,
      `columns` of the source, `viz_source`; on a range chart returns the S2 sheet session and `columns: []`.
- Edge cases: tab key rename is not a thing (keys stable) — renaming the source tab's `name` keeps the pivot valid;
  pivot whose source tab is another pivot → error; chart on chart → error.
- Mutations: allow `viz` on data tabs; skip the dependents check on delete.
- [ ] Gate; commit `feat(sheets): pivot and chart tab kinds in the workbook doc`.

## B5 — range charts (Egret Backend DS 2, after B3)

**Files:** `crates/egret-sheets/src/viz/range.rs`, `crates/egret-sheets/src/viz/run.rs` (range arm),
`crates/egret-sheets/tests/s3_viz_range.rs`.

**Interfaces:** `pub fn range_table(model: &SheetModelView, src: &RangeSource) -> RangeTable { headers, types, rows }`;
`pub fn aggregate(table: &RangeTable, spec: &QuerySpec) -> Result<(Vec<VizColumn>, Vec<Vec<Value>>, Vec<VizWarning>), VizError>`.

- [ ] **Red:** headers from row 0; blank header → "Column B"; types: all numbers/blank → `n`, else `s`; group by one
      or two dims with sum/avg/min/max/count/count_distinct; error cells left out with `calc_errors` warning and
      count; `temporal_units` non-empty → `400 invalid_input` "Date grouping works on data tabs"; range beyond the
      sheet size → empty cells as blanks; viewer A's model values never answer viewer B (uses the S2 per-viewer
      model cache key).
- Edge cases: `headers: false` → "Column A…"; duplicate header names → "Region (2)"; formatted text vs raw value
  (aggregate the raw `v`); Vietnamese headers kept.
- Mutations: aggregate formatted text; include error cells as 0.
- [ ] Gate; commit `feat(sheets): charts from a sheet-tab range`.

## B6 — drill-through (Egret Backend DS 2, after B1 + B2)

**Files:** `crates/egret-sheets/src/viz/drill.rs`, `crates/egret-sheets/src/routes_viz.rs` (`drill_viz` fn only),
`crates/egret-sheets/tests/s3_viz_drill.rs`.

**Interfaces:** `pub fn drill_tab(doc: &WorkbookDoc, pivot_key: &str, cell: &Map<String, Value>, now_tz: Tz) -> Result<SheetTab, VizError>`.

- [ ] **Red:** returns a `data` tab with the pivot source's `source` and `calculated` copied, `filters` = pivot
      filters + `eq` per key; `drill_on_null_key_uses_is_null`; month bucket `2026-03-01` → `ge 2026-03-01` + `lt
      2026-04-01`; ISO week (Monday start) across a year boundary (2026-12-28 → 2027-01-04); quarter Q4 → Oct 1 to
      Jan 1; a total cell (missing keys) → only the present keys; name "Sales – North, Mar 2026" trimmed to 31 chars
      and de-duplicated " (2)"; unknown key → `FieldMissing`; audited `sheet.drill` with field count, no values.
- [ ] **Red (fake engine + live in `s3_pivot_live.rs` extension):** the drilled tab's `count` equals the pivot cell's
      `count:*`.
- Mutations: week starting Sunday; `le` instead of `lt` on the upper bound.
- [ ] Gate; commit `feat(sheets): drill from a pivot cell to its rows`.

## B7 — dashboard `sheet_chart` tiles (Egret Backend, after B3)

**Files:** `migrations/0305_sheets_s3.sql`, `crates/egret-bi/src/{routes.rs,model.rs,dashboard.rs}`,
`crates/egret-sheets/src/viz/port.rs` (`impl SheetChartPort`), `crates/egret-server/src/**` (wire the port into BI
state), `crates/egret-bi/tests/sheet_chart_cards.rs`, `crates/egret-sheets/tests/s3_port.rs`.

**Interfaces:** Consumes B1 port; B3 `run_viz` internals with **fresh** pins (no session) and the current version.

- [ ] **Red (`sheet_chart_cards.rs`, fake port):** `POST …/cards/sheet-chart` needs `dashboard:manage` + manage on the
      dashboard + port `check` OK → 201 card (`card_type: "sheet_chart"`, `chart_id: null`, options, placed below
      the last card, size 6×4); port `Forbidden` → 403; `NotAChart` → 400; `PUT /dashboards/{id}` with a
      `sheet_chart` card whose `workbook_id` is in another workspace → 400 `cards[0]`; card data for a
      `sheet_chart` card returns `columns`, `rows` and `sheet_chart` info; `Gone` → `410 sheet_chart_gone` with the
      spec sentence; `CardRunBody` filters ignored.
- [ ] **Red (`s3_port.rs`, fake engine):** port `run` executes as the **dashboard viewer** (two viewers, own
      numbers); trashed workbook → `Gone`; tab of kind pivot → `NotAChart`; audit `sheet.open` with `via:
      "dashboard"` and `sheet.dashboard_add`.
- [ ] Migration: the partial index of spec §6.7; `sqlx migrate` up on `egret_test`.
- Negative: dashboard read-only user cannot add (403); access per decision O3 (default: `dashboard:read` suffices —
  test both the allowed viewer and that the data still runs as them).
- Mutations: run as card creator (two-viewer test fails); skip workspace check on PUT.
- [ ] Gate (`-p egret-bi`, `-p egret-sheets`, `-p egret-server` build); commit `feat(bi): sheet chart tiles on dashboards`.

## B8 — settings, audit, workbook dashboards list (Egret Backend DS, after B3)

**Files:** `crates/egret-sheets/src/{settings.rs,audit.rs}`, `crates/egret-sheets/src/routes_viz.rs`
(`list_dashboards` fn), `crates/egret-sheets/tests/s3_settings_audit.rs`.

- [ ] **Red:** `sheets.viz_max_rows` validated (100 … 10,000) and enforced by `run_viz` (`row_limit` capped,
      `truncated` at the setting); `sheet.open` on pivot/chart tabs; no values or filter values in any audit JSON.
- [ ] **Red:** `GET /{id}/dashboards` lists dashboards with `sheet_chart` cards for this workbook that the caller may
      read (uses the B7 index), with `tab_keys`; a dashboard the caller cannot read is absent.
- Mutations: setting off by one at 10,000; list ignores dashboard read rights.
- [ ] Gate; commit `feat(sheets): viz settings, audit and dashboard usage list`.

---

## F1 — field adapter and viz runner (Egret Frontend DS, after B1)

**Files:** `frontend/src/components/sheets/viz/{fields.ts,useSheetViz.ts}` + tests,
`frontend/src/components/chart/useChartRun.ts` (+ its tests), `routes/explore/ChartExplore.tsx` (pass `runKey`).

**Interfaces:**
- `export function vizFields(columns: ColumnMeta[], tab: SheetTab): { columns: DatasetColumn[]; metrics: DatasetMetric[] }`
  — metric names `agg:id`, verbose "Sum of Revenue" / "Count of rows", aggregates per spec §4.1 table.
- `export function useSheetViz(args: { workbookId: string; tabKey: string; session: string | null; draft: SheetViz | null; enabled: boolean }): { data?: VizRunResponse; error?: SheetsProblem; running: boolean; cancel(): void }`
  (TanStack Query on the generated client, key includes session + draft JSON; abort on cancel).
- `useChartRun({ runKey, … })` — `datasetId` renamed to `runKey: string`.

- [ ] **Red:** `fields.test.ts`: number column → 6 metrics, text → 2, date → 4, `count:*` always; calc column uses id;
      label overrides name; hidden column included with `description: "hidden in Sales"`.
- [ ] **Red:** `useSheetViz.test.ts` (MSW): sends session/draft; cancel aborts; error problem mapped to the spec
      sentence; a new session triggers a re-run.
- [ ] **Red:** Explore `useChartRun` tests pass unchanged with `runKey` (rename only).
- Mutations: metric name `sum_revenue`; re-run not keyed on session.
- [ ] FE-TEST-4; commit `feat(sheets): field adapter and viz runner for pivots and charts`.

## F2 — Explore pivot: "Show values as" (Egret Frontend DS)

**Files:** `frontend/src/components/chart/pivot/engine.ts`, `frontend/src/components/chart/viz/pivot.tsx`,
`frontend/src/components/chart/pivot/__tests__/engine.test.ts`.

- [ ] **Red:** `buildPivot` with `showValuesAs` `pct_total` / `pct_row` / `pct_col` on a 2×2 fixture with totals:
      exact percentages; zero denominator → `—`; NULL denominator → `—`; totals rows show 100% where defined;
      setting persisted as `pivot.showValuesAs` via `pivotToSettings`/`pivotFromParams`; v1 params unaffected.
- [ ] Value menu control "Show values as" in the pivot descriptor (Explore and Sheets share it).
- Mutations: divide by grand total for `pct_row`; percent of a subtotal row uses its own value as denominator.
- [ ] FE-TEST-4; commit `feat(explore): show pivot values as percent of total, row or column`.

## F3 — pivot tab pane (Egret Frontend, after F1 + F2)

**Files:** `frontend/src/components/sheets/viz/{PivotPane.tsx,FieldList.tsx,ValueMenu.tsx,DateGroupMenu.tsx}` + tests;
reuses `components/chart/config/FieldZone`, `components/chart/pivot/PivotTable.tsx`.

- [ ] **Red:** field list with search and type icons; drag to Rows/Columns/Values/Filters updates `viz.params`
      (`pivot.rows/cols/metrics` + `spec` via the pivot descriptor's `buildSpec`) and autosaves; keyboard path: field
      menu "Add to Rows" etc., Delete removes from zone; limits 4/3/10/10 enforced with a plain message; text field
      dropped on Values defaults to Count; date field in Rows defaults to month and the menu offers day…year.
- [ ] **Red:** Filters zone edits `viz.filters` (S1 filter editor reused) — never `spec.filters`.
- [ ] **Red:** after 1 s running shows progress with Cancel (fake timers); old result dimmed, not blank; warnings bar
      (`too_many_rows`, `calc_errors`, `masked`); `viz_field_missing` banner with Remove action that removes the
      field (Review Focus 1); `403 source_forbidden` shows the S1 Ask-for-access panel.
- [ ] **Red:** undo/redo covers add/move/remove field, aggregate, show-as, date unit (S1 `docHistory`).
- Edge cases: Vietnamese field labels with IME in the search box (no premature filtering mid-composition); field
  dropped on the same zone twice is ignored; 768 px layout stacks the field list above the pivot.
- Mutations: Filters zone writes `spec.filters`; drop of text field on Values defaults to Sum.
- [ ] FE-TEST-4; commit `feat(sheets): pivot tab with field zones, totals and date grouping`.

## F4 — chart tab, source picker, Insert menu (Egret Frontend DS, after F1)

**Files:** `frontend/src/components/sheets/viz/{ChartPane.tsx,SourcePicker.tsx}` + tests,
`frontend/src/components/sheets/TabStrip.tsx` (kind icons, + menu), `frontend/src/components/sheets/chrome/InsertMenu.tsx`.

- [ ] **Red:** Insert → Pivot on a data tab creates `{kind: "pivot", viz: {source: {tab}, viz_type: "pivot_table",
      params: v2 empty}}` named "Pivot 1" (next free) and switches to it; Insert → Chart from a data tab / pivot /
      selected sheet range creates the matching `source`; tab icons per kind.
- [ ] **Red:** gallery shows exactly the spec §6.1 types; `StudioPanel` receives `vizFields` (for a pivot source only
      the pivot's fields; for a range, headers from a first run); `PreviewPane` renders `ChartRenderer` with the run
      result; `viz_field_missing` from a pivot source → banner "This chart uses Region, which is no longer in Revenue
      by region" with Fix (Review Focus 5).
- Mutations: gallery includes `map`; pivot-source chart offers all source fields.
- [ ] FE-TEST-4; commit `feat(sheets): chart tabs with Explore's chart editor`.

## F5 — drill-through, refresh linking, deleting dependents (Egret Frontend DS, after F3 + F4)

**Files:** `frontend/src/components/sheets/viz/linking.ts` + test, `frontend/src/components/sheets/doc/docOps.ts`
(viz ops), `PivotPane.tsx` (double-click wiring only).

- [ ] **Red:** double-click a pivot value or total → `viz/drill` → PUT adds the returned tab → switches to it; one
      undo removes it.
- [ ] **Red:** `linking.ts` keeps one session per data tab key; Refresh of a data tab replaces it and every open
      pivot/chart on that tab (and charts on those pivots) re-runs; `stale_viz_response_after_refresh_is_ignored`
      (Review Focus 4).
- [ ] **Red:** deleting a data tab with dependents → confirm "Also delete Revenue by region and Revenue chart?" plus
      "Revenue chart is on 2 dashboards" (`GET /{id}/dashboards`); confirm deletes all in one doc change (one undo).
- Mutations: refresh re-runs only the data tab; delete without dependents.
- [ ] FE-TEST-4; commit `feat(sheets): drill-through, linked refresh and dependent tabs`.

## F6 — dashboard tile and Save to dashboard (Egret Frontend DS, after F4; API from B1)

**Files:** `frontend/src/components/chart/dashboard/DashboardCardView.tsx` (+ test),
`frontend/src/components/sheets/viz/SaveToDashboard.tsx` + test.

- [ ] **Red:** `card_type: "sheet_chart"` renders `ChartRenderer` from `sheet_chart.viz_type/params` and run rows;
      title = tab name, subtitle workbook name with "Open in Sheets" link; `410` → "This chart was removed from the
      workbook Sales plan"; `403` → Ask-for-access panel; menu note "Not linked to dashboard filters".
- [ ] **Red:** Save to dashboard dialog lists only dashboards the user may manage (filter by `can_manage`), posts
      `cards/sheet-chart`, shows "Added to Sales overview — Open"; errors in plain words.
- Mutations: tile reads `chart` object for sheet cards; dialog lists read-only dashboards.
- [ ] FE-TEST-4; commit `feat(dashboards): sheet chart tiles and Save to dashboard`.

## F7 — visual polish and screenshots (Egret Frontend DS, after F3–F6)

- [ ] Pivot pane, field zones, value menu, chart tab, source picker, Save dialog, dashboard tile to the S1/S2 visual
      bar; dark tokens from `cssTokens.ts`; 768 px usable; 390 px view-only.
- [ ] Screenshots light/dark × 100/125: pivot with totals + % of total + month grouping, drag in progress, chart on a
      pivot, range chart, Save to dashboard, dashboard tile. Lead adds the Google Sheets pivot side-by-side.

---

## E1 — e2e (Egret Backend DS 2 seeds, Egret Frontend DS writes Playwright; after B7, F5, F6)

**Files:** `frontend/e2e/sheets-s3-*.spec.ts`, seed reused from S1/S2 E1 + `iceberg.s3_orders`.

- [ ] Exit 2: two users, different row filters: shared workbook with a pivot (region × month, sum amount, filter
      status=paid) and a chart on it; each grand total equals direct SQL as that user (seed script prints them);
      seed more rows, press Refresh on the source tab → pivot and chart show the new totals without reload.
- [ ] Exit 3: Save the chart to a dashboard; each user opens the dashboard and sees their own totals.
- [ ] Build a pivot by keyboard only (Add to Rows menu), change aggregate and show-as; undo/redo; drill-through tab
      count equals the cell's count; close and reopen → kept.
- [ ] After the run: query `sheets.*` and `dashboard_cards` — no evaluated value appears.
- Teardown removes seeded users, policies, tables, dashboards.

## D1 — docs in `egret-data/docs` (Egret Frontend DS, with F7)

**Files (docs repo, worktree `wt/r5-sheets-s3`):** `platform/explore/sheets/pivots.md`,
`platform/explore/sheets/charts.md`, Explore pivot page ("Show values as"), `platform/explore/dashboards.md` (sheet
tiles), `platform/explore/sheets/settings.md` (`viz_max_rows`), `platform/reference/rest-api/sheets.md`
(`scripts/gen-api-reference.mjs`), `platform/known-limitations.md` (spec §12 list), Vietnamese pages under
`i18n/vi/...`, screenshots from F7 in `static/img/platform/sheets/`.

- [ ] Page per role: biz user (pivot, chart, dashboard tile), DA (fields, show-as, drill, chart on pivot), DG (viewer
      rights on pivots and tiles, audit), admin (setting).
- [ ] `npm run build` in the docs repo green; links checked.

## L1 — S3 report (Lead, Egret QA)

- [ ] Measure spec §11 on a 10M-row seeded table (pivot change p95, cache re-run, refresh redraw); exit matrix
      results; side-by-side; report `docs/en/reviews/2026-12-xx-r5-sheets-s3-report.md`; PO sign-off (polish
      checklist 8 groups).

---

## Self-review (Lead, 2026-12-23)

- Spec coverage: §4.1–4.3 → B2; §4.4 → F2; §4.5 → B6/F5; §5 → B1/B4; §6.1 → B2/F4; §6.2 → B3/B4; §6.3 → B2/B3; §6.4 →
  B5; §6.5 → B3/B7; §6.6 → B7/B8/F6; §6.7 → B7; §7 → B1; §7.3–7.4 → B7/B8; §8 → F1–F7; §9 → B4/F5; §10 → B2/B3/B7;
  §11 → B3/E1/L1; §12 → D1. No gaps found.
- Names checked across tasks: `SheetViz`, `VizSource`, `run_viz`, `plan`, `VizPlan`, `vizFields`, `useSheetViz`,
  `SheetChartPort::{check, run}`, `drill_tab`.

## Kế hoạch dọn dẹp (cleanup plan)

| Created by | What | Who cleans, when |
|---|---|---|
| Every task | worktree `wt/r5s3-<task>` and branch `feat/r5-sheets-s3-<task>` | Lead after the PR merges: `git worktree remove`, `git worktree prune`, `git branch -D` |
| B-tasks | build output | only `/home/viethq/.cache/egret-target` (never a `target/` in the worktree); Lead prunes `debug/build/*` and `incremental/` hashes older than 2 days at the end of S3 |
| B3, B6 | `iceberg.s3_orders`, the 1M-row measurement table `iceberg.s3_perf_1m`, seeded users/row filters/masks | B3 bot drops `iceberg.s3_perf_1m` after measuring; `iceberg.s3_orders` and the users stay until E1 teardown |
| B7 | test dashboards in `egret_test` | test fixtures roll back; no manual cleanup |
| F-tasks | worktree `frontend/node_modules`, Playwright traces, vitest coverage | bot at the end of each task (traces to the scratchpad); Lead deletes `node_modules` with the worktree. No symlink to another worktree's `node_modules`; reflink from `wt/pools-all-fe` only |
| E1 | seeded users, row filters, masks, `iceberg.s3_orders`, e2e dashboards | E1 teardown; Lead runs `just demo-reset` if the owner is done with the demo |
| D1 | docs worktree `docs/wt/r5-sheets-s3`, its `node_modules`, `build/` | Lead after the docs PR merges |
| L1 | 10M-row table `iceberg.s3_perf_10m`; `/tmp/egret-lead-share/r5-s3/` | Lead after the S3 report merges |
| End of S3 | worktrees already in main, CI runners/volumes stopped, dind1 images | Lead: `docker exec egret-runners-dind1-1 docker image prune -af --filter until=72h` and `builder prune -af` |

Every bot report ends with "Đã dọn" and `df -h /`. The Lead checks `df -h /` before each assignment; under 200 GB free,
clean first.
