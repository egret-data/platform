# R5 Egret Sheets — S3: pivots and charts

Date: 2026-12-23. Status: **draft for the owner** (Egret Lead). Open decisions in §13.
Inputs: product design `2026-12-12-egret-sheets-product-design.md` (§3, §4, §5.3, §6.4, §6.5, §7, §8 row S3), S2 spec
`2026-12-22-r5-sheets-s2-design.md` (workbook doc, sessions and pins, calculated columns, ops, rights), S2 code on
`feat/r5-sheets-s2-be` @ `addd80e0e` and `feat/r5-sheets-s2-fe` @ `f55ed7b5a` (not merged; S1 not merged either).
Explore code read for reuse (main @ `ba654c46b`): `crates/egret-bi/src/{chartquery.rs,chartparams.rs,dashboard.rs,
routes.rs}`, `frontend/src/components/chart/{ChartRenderer.tsx,StudioPanel.tsx,PreviewPane.tsx,ChartTypeGallery.tsx,
useChartRun.ts,viz/*,pivot/*,dashboard/DashboardCardView.tsx}`.
S3 starts on `main` **after S2 merges**; until then backend tasks are cut from `feat/r5-sheets-s2-be` and frontend
tasks from `feat/r5-sheets-s2-fe` merged with the S3 B1 tip, and rebased when S2 lands.

## 1. Goal and exit

A DA or biz user summarises a data tab without leaving the workbook:

- **Insert → Pivot** on a data tab: drag fields to Rows, Columns, Values, Filters; totals and subtotals; value as % of
  row, column or grand total; date grouping (day, week, month, quarter, year); double-click a cell to open its rows in
  a new data tab (drill-through). Computed on the engine over all rows the viewer may read; a field change shows the
  new pivot in under 5 s on 10M rows.
- **Insert → Chart** from a data tab, a pivot or a sheet-tab range, with Explore's chart types and chart editor. The
  chart stays linked to its source and redraws on refresh.
- **Save to dashboard**: a sheet chart becomes a dashboard tile that still runs as the person looking at the dashboard.

**Exit (product §8 S3): "Pivot totals proven against SQL".** Concretely:

1. Live integration test on the demo Trino: for every pivot in the exit matrix (§11), the grand total and every row
   and column subtotal equal `SELECT sum(col) … WHERE <same filters> [GROUP BY …]` run directly as the same user,
   compared as exact decimal text. The matrix includes a calculated column, a date-grouped column, a filter and a
   masked column.
2. E2E: two users with different row filters open one shared workbook with a pivot; each grand total equals a direct
   SQL sum as that user; a chart on that pivot shows the same totals; after **Refresh** of the source tab (new data
   seeded between) both pivot and chart show the new totals without a page reload.
3. E2E: a chart saved to a dashboard shows each dashboard viewer their own totals.

## 2. In and out of scope

| In S3 | Not in S3 (phase) |
|---|---|
| Pivot tabs from a data tab: Rows (≤ 4), Columns (≤ 3), Values (≤ 10), Filters (≤ 10) | Pivot from a sheet-tab range or from another pivot (P1) |
| Aggregates: sum, average, count, count distinct, min, max; count of rows | Median, percentiles, custom aggregate formulas (P1) |
| Show values as: value, % of grand total, % of row total, % of column total | Running totals, difference from, rank (P1) |
| Date grouping on date/timestamp fields: day, week, month, quarter, year | Fiscal years, custom buckets, numeric bins (P1) |
| Totals: grand, row, column, per-dimension subtotals; sort by label or value; collapse groups | Calculated fields inside a pivot (use a calculated column on the data tab) |
| Drill-through: double-click a value or total → new data tab with matching rows | Drill on a range chart |
| Chart tabs: every Explore viz type except `table`, `pivot_table`, `object`, `map` (§6.1) | Floating charts over a sheet tab (decision O1) |
| Chart sources: data tab, pivot tab (linked fields), sheet-tab range | Charts from several data tabs at once |
| Refresh: pivots and charts follow their source tab's session; Refresh redraws them | Scheduled refresh (S4) |
| Save a chart tab to a dashboard (decision O4); tile runs as the dashboard viewer | Dashboard filters applied to sheet tiles (decision O6); save a pivot to a dashboard (P1) |
| "Show values as" added to Explore's own pivot table (same component) | Copy/export of pivot cells (S4) |
| Undo/redo of every pivot and chart edit (doc history, S1) | Real-time co-editing |

## 3. Decisions (Lead, with reasons)

| # | Decision | Reason |
|---|---|---|
| S3-1 | Pivots and charts are **tabs**: two new tab kinds `pivot` and `chart` in the workbook doc (§5). Floating objects on sheet tabs are Later (O1) | The grid is a vendored Glide fork with no object layer; tabs reuse the S1 tab strip, autosave, versions and undo for free. Excel offers both "New worksheet" pivots and chart sheets |
| S3-2 | The pivot **is** Explore's `pivot_table` viz, and charts are Explore viz types: the doc stores Explore `ChartParamsV2` (`version: 2`, `spec`, `settings`) per pivot/chart tab | One chart model, editor, renderer and settings namespace; Explore improvements reach Sheets |
| S3-3 | SQL comes from **`egret_bi::chartquery::build`** over a virtual source = the source tab's compiled SQL (S2 `CalcPlan`, pinned), with **synthetic dataset columns and metrics** built by `egret-sheets` from the tab's schema (§6.2) | Reuses Explore's GROUP BY / GROUPING SETS / temporal-unit SQL, already tested; pivot totals come from `GROUPING SETS` exactly as in Explore |
| S3-4 | Metrics are **names, never SQL**: `agg:column_id` (`sum:revenue`, `count_distinct:region`, `count:*`). The server maps each name to an expression it builds with `quote_ident` from the resolved schema. A name it cannot resolve is `400 viz_field_missing` | Clients never send SQL; no injection surface; renames of calculated columns are safe because ids (`c_*`) are stable |
| S3-5 | `spec.filters` must be **empty**; pivot and chart filters use the sheets `FilterSpec` format (S1) in `viz.filters` and are applied as a bound-parameter `WHERE` inside the virtual source | `chartquery` inlines filter literals (`sql_literal`); S2-13 requires bound params for every user value |
| S3-6 | A pivot or chart reads **all rows the viewer may read** from its source tab plus its own filters; the source tab's UI filters and sort are **not** applied (O2) | Same rule as S2 formulas lifted from sheet tabs (S2 §6.4) and Excel tables/pivots; a pivot does not change when someone filters the grid |
| S3-7 | Every viz read runs through `QueryExecPort::execute_as` as the **viewer**, with the **source data tab's session pins**. `open` on a pivot/chart tab returns a session for its source tab; the client reuses one session per data tab across the data tab, its pivots and charts | Product §6.5 rights; one snapshot per data tab means the grid, pivot and chart agree; Refresh (new session) redraws all three |
| S3-8 | Errors of a calculated column are **left out of aggregates**, and the response carries a warning with the error row count per field (O5) | SQL aggregates cannot carry an Excel error per cell cheaply; a banner keeps it visible |
| S3-9 | Totals and "% of" are computed from the `GROUPING SETS` rows the server already returns; percentages are computed in the browser in `pivot/engine.ts` | Totals are always in the result (rollup groups); no second query |
| S3-10 | Drill-through is built **on the server** (`POST …/viz/drill`): it returns the new data tab (same source, same calculated columns, filters for the cell incl. date-bucket bounds) and the client adds it with the normal doc PUT | One owner of bucket boundaries (Trino week = ISO Monday); no date math in TS |
| S3-11 | Range charts read values from the viewer's **IronCalc model** (S2 sheet session) and aggregate in Rust (`viz/range.rs`); no engine call | Range values are per viewer and never stored (S2-5); ≤ 10,000 cells needs no engine |
| S3-12 | Dashboard tiles: new `card_type = "sheet_chart"` with `options { workbook_id, tab_key }` and `chart_id = NULL`. `egret-bi` reaches `egret-sheets` through a port trait `SheetChartPort` (in `egret-analytics-api`), wired in `egret-server` | No hidden datasets or charts; no crate cycle (`egret-sheets` → `egret-bi` for `chartquery`, `egret-bi` → port only) |
| S3-13 | A sheet tile always runs the workbook's **current** version with fresh pins, as the dashboard viewer | "Stays linked"; same freshness as Explore chart cards |
| S3-14 | Viz results are cached in memory per `(viewer, session pins, viz hash)` (LRU, `EGRET_SHEETS__VIZ_CACHE_MB`, default 64), never shared across viewers and never persisted | Toggling a field back is instant; per-viewer like S2 models |
| S3-15 | Handler module `routes_viz.rs` and code in `crates/egret-sheets/src/viz/**`; dashboard code only in `egret-bi` | Parallel tasks do not touch one file (S2-15 rule) |

## 4. Pivot model and SQL generation

### 4.1 Fields

The field list is the source data tab's columns as the viewer sees them (`ColumnMeta`, S1/S2): source columns and
calculated columns (by id; label from `TabColumn.label`, else name). Hidden columns are listed (hiding is a display
choice), marked "hidden in Sales".

| Field type (`ColumnType`) | Rows/Columns | Values: allowed aggregates (default first) | Date grouping |
|---|---|---|---|
| `n` | yes | sum, avg, min, max, count, count_distinct | — |
| `s`, `b` | yes | count, count_distinct | — |
| `d`, `ts` | yes | count, count_distinct, min, max | day, week, month (default), quarter, year |

`count:*` ("Count of rows") is always offered. Values display name: "Sum of Revenue", "Count of rows" (Excel).

### 4.2 From pivot to `QuerySpec` (frontend, `pivot.tsx` `buildSpec`, unchanged)

`dimensions = rows ++ cols`, `metrics = values` (metric names §3 S3-4), `rollup_groups = [rows, cols]`,
`temporal_units = { field: unit }`, `orderby` from sort, `row_limit = sheets.viz_max_rows` (default 10,000),
`filters = []`.

### 4.3 Server plan (`egret_sheets::viz::plan`)

```rust
pub struct VizInput<'a> {
    pub calc: &'a CalcPlan,               // S2 plan of the source tab (pinned FROM, calc v/e aliases)
    pub columns: &'a [ColumnMeta],        // viewer's columns of the source tab
    pub viz: &'a SheetViz,                // §5
    pub max_rows: i64,
}
pub struct VizPlan {
    pub sql: String,                      // chartquery output over the virtual source
    pub params: Vec<Param>,               // bound filter values, in order
    pub error_probes: Vec<(String, String)>, // (field id, alias of count_if(e IS NOT NULL))
    pub fingerprint: String,              // sha256 of (sql, params) for the cache key
}
pub fn plan(input: &VizInput) -> Result<VizPlan, VizError>;
```

1. Validate `viz` (§5 rules, §6.1 viz types, `spec.filters` empty, field counts, metric names resolve, aggregate
   allowed for the field type, temporal unit allowed).
2. Synthetic columns: one `DatasetColumn` per field: `column_name = id`, `expression = Some(quote_ident(id))` for a
   source column or `Some(quote_ident(value_alias(id)))` for a calculated column, `type_generic` from `ColumnType`,
   `is_temporal` for `d`/`ts`, `groupby = filterable = true`.
3. Synthetic metrics: `sum:x` → `sum(<x>)`, `avg:x` → `avg(<x>)`, `min`/`max` likewise, `count:x` → `count(<x>)`,
   `count_distinct:x` → `count(DISTINCT <x>)`, `count:*` → `count(*)`. For a calculated column `<x>` is
   `CASE WHEN "<id>__e" IS NULL THEN "<id>__v" END`, and a probe `count_if("<id>__e" IS NOT NULL)` named
   `__err:<id>` is appended to `spec.metrics` (S3-8). `sum` over a DECIMAL keeps DECIMAL (no cast), so totals are
   exact.
4. Virtual source SQL = `SELECT * FROM (<calc plan SQL>) AS s WHERE <viz.filters as bound params>` (S1 filter
   compiler, `filters.rs`).
5. `chartquery::build(Engine::Trino, &SourceSpec::Virtual { sql }, &cols, &metrics, &spec)`. Params of step 4 are
   the only params; `build` inlines nothing user-supplied because `spec.filters` is empty and every name is resolved.
6. Result rows > `max_rows` → `truncated: true` and warning `too_many_rows` "This pivot has more than 10,000 rows.
   Add a filter or remove a field". The `__grp_*` and `__err:*` columns are returned; the client hides them.

Engine: Trino only (same rule as S2 calculated columns): other engines → `400 unsupported_engine` "Pivots and
charts need a Trino connection".

### 4.4 Show values as (browser)

`pivot.showValuesAs: Record<metric, "value" | "pct_total" | "pct_row" | "pct_col">` in settings. `pivot/engine.ts`
`buildPivot` divides each cell by the grand total, its row total (rollup row with all column dims at `__grp`=1) or
its column total. A zero or NULL denominator shows `—`. Percent format with 1 decimal by default. Applies to Explore's
own pivot table too (same descriptor).

### 4.5 Drill-through

`POST …/tabs/{tab}/viz/drill { session, cell: { "<field id>": <value> | null, … } }` where the keys are the row and
column dimensions of the double-clicked cell (a total omits the rolled-up dims). The server returns a `SheetTab`
(`kind: data`, not saved): source and calculated columns copied from the source tab, `filters` = the pivot's
`viz.filters` + one filter per key: `eq` value, `is_null` for NULL, and for a date-grouped key `ge` bucket start and
`lt` next bucket start (ISO week starts Monday; quarters Jan/Apr/Jul/Oct). Name: "Sales – Region North, Mar 2026"
(trimmed to 31 chars, de-duplicated with " (2)"). The client appends it with the S1 doc PUT and switches to it. Its
`count` equals the pivot cell's `count:*` (test).

## 5. Workbook document changes (schema stays 1; additive)

```jsonc
{
  "key": "t3", "name": "Revenue by region", "kind": "pivot",          // NEW kind
  "viz": {                                                              // NEW, pivot and chart tabs only
    "source": { "tab": "t1" },                                          // data tab key
    "viz_type": "pivot_table",
    "params": { "version": 2,
                "spec": { "metrics": ["sum:revenue"], "dimensions": ["region", "order_date"], "columns": [],
                          "filters": [], "orderby": [], "row_limit": 10000,
                          "rollup_groups": [["region"], ["order_date"]], "temporal_units": { "order_date": "month" } },
                "settings": { "pivot.rows": ["region"], "pivot.cols": ["order_date"], "pivot.metrics": ["sum:revenue"],
                              "pivot.showValuesAs": { "sum:revenue": "pct_total" } } },
    "filters": [ { "column": "status", "op": "eq", "values": ["paid"] } ]   // S1 FilterSpec, bound params
  }
}
{
  "key": "t4", "name": "Revenue chart", "kind": "chart",
  "viz": { "source": { "pivot": "t3" }, "viz_type": "bar", "params": { "version": 2, "spec": {…}, "settings": {…} },
           "filters": [] }
}
{ "kind": "chart", "viz": { "source": { "range": { "tab": "t2", "range": { "r0": 0, "c0": 0, "r1": 12, "c1": 3 },
                                                  "headers": true } }, … } }
```

Rules (`egret_sheets::doc::validate`):

- `viz` required iff `kind` ∈ {`pivot`, `chart`}; no `source`, `calculated`, `content`, `columns`, `order`, `sort`,
  `filters` (top level) on those kinds.
- `pivot`: `source.tab` names a `data` tab; `viz_type = "pivot_table"`.
- `chart`: `viz_type` ∈ §6.1 list; `source` is exactly one of `tab` (a data tab), `pivot` (a pivot tab), `range`
  (a sheet tab; range ≤ 10,000 cells; `headers` default `true`).
- A chart on a pivot: `spec.dimensions` ⊆ the pivot's rows ∪ cols, `spec.metrics` ⊆ the pivot's metrics; the pivot's
  `viz.filters` and temporal units apply; the chart's own `viz.filters` must be empty.
- `params.version = 2`; `spec.filters = []`; params ≤ 64 KB per tab; `chartparams::validate` passes.
- Deleting a tab that a pivot or chart uses is refused (`invalid_input`, `tabs[i]`, "Revenue chart uses this tab");
  the client offers to delete the dependents with it (§9). Tab count limit (`max_tabs`, 20) counts every kind.
- Field references do **not** have to exist at save time (a source column can disappear later); they are checked at
  run time (§6.3 `viz_field_missing`).

No migration for the doc (jsonb in workbook versions).

## 6. Server behaviour

### 6.1 Chart types

Allowed `viz_type` for chart tabs: `bar, row, line, area, scatter, combo, pie, scalar, smartscalar, progress, gauge,
funnel, waterfall, boxplot, sankey` (from `chartparams::VIZ_TYPES` minus `table`, `pivot_table` (use a pivot tab),
`object`, `map`). Constant `egret_sheets::viz::CHART_TYPES`, mirrored in the frontend gallery filter.

### 6.2 Open and run

- `POST /{id}/tabs/{tab}/open` on a pivot/chart tab returns `OpenTabResponse { kind, session, columns, data_as_of,
  pinned, viz_source }`, where `session` and `columns` are those of the source data tab (for a range chart: the S2
  sheet session and no columns). Audited as `sheet.open` of the pivot/chart tab.
- `POST /{id}/tabs/{tab}/viz/run { session, draft?: SheetViz }`: runs the saved `viz`, or `draft` (unsaved edit in
  the editor; same validation) as the viewer with the session's pins. `draft` is allowed for any reader of the
  workbook (it reads nothing the viewer cannot already read in the source tab). Response `VizRunResponse` (§7.2).
- Chart on a pivot: the server builds the effective viz = chart spec + pivot filters + pivot temporal units, over the
  pivot's source tab.
- Limits: 60 s engine timeout (S1 `TAB_QUERY_TIMEOUT`); 10,000 result rows; 4 concurrent viz runs per viewer
  (`429 too_many_runs`).
- Cancel: the client aborts the request; the handler future is dropped. Engine-side cancel of the Trino query reuses
  S1 `cancel.rs` when the exec port exposes the query id (B3 checks; if not, a KI with the 60 s bound).

### 6.3 Errors (plain words; no engine text)

| Code | HTTP | Message |
|---|---|---|
| `viz_field_missing` | 400 | "This pivot uses Region, which is no longer in Sales. Remove it or pick another field." (`fields: [..]`) |
| `viz_aggregate_not_allowed` | 400 | "Sum works on numbers; Region is text. Use Count or Count distinct." |
| `viz_source_missing` | 400 | "The data tab this chart uses was deleted." |
| `unsupported_engine` | 400 | "Pivots and charts need a Trino connection." |
| `source_forbidden` | 403 | S1 text: "You do not have access to sales.orders. Ask for access" |
| `too_many_runs` | 429 | "Too many pivots are calculating at once. Try again in a moment." |
| engine timeout | 503 `viz_timeout` | "This pivot took more than 60 seconds. Add a filter or remove a field." |

Warnings (200): `too_many_rows`, `calc_errors` ("12 rows of Net have errors and are left out"), `masked`
("Some values are masked for you").

### 6.4 Range charts

Range source: values from the viewer's sheet model (S2 `SheetService`, same session rules). First row = headers when
`headers` (blank header → "Column B"). Column types inferred: all numbers (blanks allowed) → `n`, else `s`. Spec
dimensions/metrics use header names: metric names `sum:<header>` etc. as §4.1; grouping and aggregation in Rust over
≤ 10,000 cells; `temporal_units` refused (`400 invalid_input` "Date grouping works on data tabs"). Error cells are
left out with a `calc_errors` warning.

### 6.5 Rights

- Every engine read: `execute_as` as the viewer (S3-7). The viewer needs read on the workbook object (S1 Cedar check)
  and the source must resolve for them (`source::resolve`, S1); otherwise `403 source_forbidden` and the pivot shows
  the S1 "Ask for access" panel.
- Masks: aggregates run on what the engine returns for the viewer (masked string or NULL); a masked dimension shows
  masked labels; `masked_fields` lists fields with `ColumnMeta.masked = true` (S2 §6.5 transitive rule for calc
  columns). Drill-through filters on masked values match what the viewer sees (engine semantics); tested.
- Results and caches are per viewer; nothing evaluated is stored (S2 rule). `GET /{id}` and versions return viz
  definitions only.

### 6.6 Save to dashboard

- `POST /api/ws/{ws}/dashboards/{id}/cards/sheet-chart { workbook_id, tab_key, dashboard_tab_id? }` (egret-bi):
  needs `dashboard:manage` + manage on the dashboard object, **and** `sheet:read` + read on the workbook object, and
  `tab_key` must be a `chart` tab (port check). Appends a card below the last card (`size_x 6`, `size_y 4`), returns
  `DashboardCardDto`. Audited `sheet.dashboard_add` (workbook, tab, dashboard).
- `PUT /dashboards/{id}` with `sheet_chart` cards validates each card through the port (same workspace, chart tab
  exists) → `400 invalid_input cards[i]` otherwise. Options cannot point at another workspace.
- `POST /dashboards/{id}/cards/{card_id}/data` for a `sheet_chart` card calls `SheetChartPort::run(ctx, workbook_id,
  tab_key)` as the dashboard viewer; response = Explore `ChartRunResponse` + `sheet_chart { workbook_id,
  workbook_name, tab_name, viz_type, params }` (additive optional field). Access to the card follows O3
  (recommended: `dashboard:read` on the dashboard is enough, as for Explore chart cards; the data is still read as the
  viewer). A trashed workbook or deleted tab → `410 sheet_chart_gone` "This chart was removed from the workbook
  Sales plan"; source not readable → `403 source_forbidden`.
- Dashboard filters and temporal-unit overrides (`CardRunBody`) are ignored for sheet tiles (O6); the tile says "Not
  linked to dashboard filters" in its menu.
- `GET /api/v1/ws/{ws}/sheets/{id}/dashboards` → `{ items: [{ dashboard_id, name, tab_keys }] }` for the trash and
  tab-delete warnings (only dashboards the caller may read).

### 6.7 Migration `0305_sheets_s3.sql` (renumber to the next free number at rebase)

```sql
CREATE INDEX dashboard_cards_sheet_workbook_idx
  ON dashboard_cards ((options->>'workbook_id'))
  WHERE card_type = 'sheet_chart';
```

No other schema change (doc is jsonb; `card_type` is free text).

## 7. API (OpenAPI; frozen by Backend Task B1 before parallel work)

Sheets routes under `/api/v1/ws/{ws}/sheets`; dashboard routes under `/api/ws/{ws}` (egret-bi). Problem shape with
`code` as S1.

### 7.1 New and changed endpoints

| Method + path | Permission / object check | Body → response |
|---|---|---|
| `POST /{id}/tabs/{tab}/open` | read on object | changed: pivot/chart tabs → `OpenTabResponse` with `kind`, source-tab `session`/`columns`, `viz_source` |
| `POST /{id}/tabs/{tab}/viz/run` | read on object | `VizRunRequest` → `VizRunResponse`; 400/403/429/503 per §6.3 |
| `POST /{id}/tabs/{tab}/viz/drill` | read on object (the client then needs write to save the tab) | `VizDrillRequest` → `VizDrillResponse` |
| `GET /{id}/dashboards` | read on object | → `WorkbookDashboards` |
| `PUT /{id}` | unchanged | doc may add/edit/remove pivot and chart tabs (§5 rules) |
| `POST /api/ws/{ws}/dashboards/{id}/cards/sheet-chart` | §6.6 | `SheetChartCardCreate` → `DashboardCardDto` |
| `POST /api/ws/{ws}/dashboards/{id}/cards/{card_id}/data` | unchanged | `ChartRunResponse` + optional `sheet_chart: SheetChartInfo`; `410 sheet_chart_gone` |

### 7.2 Schemas (names fixed for the contract test)

```jsonc
TabKind            "data" | "sheet" | "pivot" | "chart"
SheetViz           { source: VizSource, viz_type: string, params: object /* ChartParamsV2 */, filters: [FilterSpec] }
VizSource          oneOf { tab: string } | { pivot: string } | { range: { tab: string, range: CellRange, headers: bool } }
SheetTab           + { viz: SheetViz | null }                       // skip when null
OpenTabResponse    + { viz_source: VizSource | null }
VizRunRequest      { session: string, draft: SheetViz | null }
VizColumn          { name: string, type: string }                   // = Explore ResultColumn
VizWarning         { code: "too_many_rows"|"calc_errors"|"masked", message: string, field: string|null, count: integer|null }
VizRunResponse     { columns: [VizColumn], rows: [[any]], truncated: bool, warnings: [VizWarning],
                     masked_fields: [string], data_as_of: date-time }
VizDrillRequest    { session: string, cell: { [field: string]: any } }
VizDrillResponse   { tab: SheetTab }
WorkbookDashboards { items: [ { dashboard_id: uuid, name: string, tab_keys: [string] } ] }
SheetChartCardCreate { workbook_id: uuid, tab_key: string, dashboard_tab_id: uuid | null }
SheetChartInfo     { workbook_id: uuid, workbook_name: string, tab_name: string, viz_type: string, params: object }
```

`rows` cells are JSON as Explore returns them; DECIMAL values arrive as strings (exact), so the exit test and the
pivot compare text.

### 7.3 Audit (added)

`sheet.open` for pivot/chart tabs and for dashboard tile runs (`via: "dashboard"`, dashboard id); `sheet.dashboard_add`;
`sheet.drill` (workbook, tab, field count; no values). Values never in audit rows.

### 7.4 Settings (added)

Workspace `sheets.viz_max_rows` (10,000; 100 … 10,000). Server config `EGRET_SHEETS__VIZ_CACHE_MB` (64).

## 8. Frontend

- **Shared with Explore (no fork):** `ChartRenderer`, `StudioPanel`, `ChartTypeGallery`, `PreviewPane`,
  `viz/registry.ts` descriptors, `pivot/PivotTable.tsx`, `pivot/engine.ts`, `config/FieldZone`. `useChartRun` takes
  a generic `runKey: string` instead of `datasetId` (Explore passes the dataset id; behaviour unchanged).
- **Field adapter** `components/sheets/viz/fields.ts`: `ColumnMeta[]` → `DatasetColumn[]` + `DatasetMetric[]`
  (metric names `agg:id`, verbose "Sum of Revenue", `expression: ""`); the editor never sees SQL.
- **Pivot tab** `components/sheets/viz/PivotPane.tsx`: field list (search, type icons, "hidden in Sales" mark) and
  zones Rows/Columns/Values/Filters with drag and drop **and** a keyboard path ("Add to Rows/Columns/Values/Filters"
  menu on each field, Delete removes from a zone); value menu (aggregate, show values as); date grouping menu on
  date fields in Rows/Columns; totals toggles; renders `PivotTable`; double-click → drill (§4.5). Progress after 1 s
  with Cancel; dims (not blanks) the old result while running; warnings as a bar above the pivot.
- **Chart tab** `components/sheets/viz/ChartPane.tsx`: source picker (data tab / pivot / range), gallery filtered to
  §6.1, `StudioPanel` with adapted fields (for a pivot source only its fields; for a range its headers), `PreviewPane`;
  **Save to dashboard** dialog (dashboard picker filtered to ones the user may manage; link to the tile after save).
- **Insert menu / tab strip:** Insert → Pivot (from the active data tab), Insert → Chart (from the active data tab,
  pivot, or the selected range on a sheet tab); tab kind icons; deleting a data tab with dependents asks "Also delete
  Revenue by region and Revenue chart?" and warns "Revenue chart is on 2 dashboards" (`GET /{id}/dashboards`).
- **Refresh:** refreshing a data tab replaces its session; pivot/chart panes subscribed to that tab re-run.
- **Dashboard tile** `components/chart/dashboard/DashboardCardView.tsx`: `card_type === "sheet_chart"` renders
  `ChartRenderer` from the card data response's `sheet_chart` (no `Chart` object); title = tab name, subtitle =
  workbook name with "Open in Sheets"; `410`/`403` show plain panels.
- **Looks:** light/dark × 100/125 screenshots of pivot (with totals, % of total, date grouping), field zones, chart
  tab, range chart, Save to dashboard dialog, dashboard tile; 768 px works; 390 px view-only.

## 9. Undo, rename, delete

Pivot/chart edits are doc edits: S1 `docHistory` gives undo/redo and autosave. Renaming a tab changes nothing in viz
(references are tab keys). Renaming a calculated column changes nothing (ids). Deleting a data tab with dependents
deletes them in the same doc change (one undo step). Version restore restores viz definitions with the doc.

## 10. Security

- **SQL injection:** metric names and dimensions resolve only against the schema (S3-4); filter values are bound
  (S3-5); `spec.filters` non-empty → `400`; `temporal_units` values from a fixed list; `orderby.field` must be a
  dimension or metric in the spec. Tests feed column names and filter values with `'`, `"`, `;`, `--`, `/*`, `\`,
  Unicode quotes, SQL keywords, and a metric name like `sum:x) FROM t; --`, and assert the SQL contains user text
  only inside `quote_ident` output and params. Proptest over random `SheetViz` → SQL parses as one statement.
- **Rights:** §6.5; two-viewer tests (unit with fake engine, live, e2e); the dashboard path runs as the dashboard
  viewer, never the card author or workbook owner (mutation test).
- **Cross-workspace:** dashboard cards cannot reference a workbook in another workspace (checked on save and on run);
  `viz/run` on another workspace's id → 404.
- **Resource limits:** field counts (§2), 10,000 rows, 60 s, 4 concurrent runs per viewer, params 64 KB, cache cap.
- **Draft runs** read only what the viewer can read in the source tab; no write path.

## 11. Quality targets (S3 acceptance)

| Target | Pass |
|---|---|
| Exit matrix (live, as two users) | Grand total and every subtotal = direct SQL, exact text, for: sum of DECIMAL; sum of a calc column (errors excluded, probe count = direct `count_if`); count distinct; date grouping month and ISO week; a filter; a masked column (both = engine result) |
| Pivot field change on 10M rows (Trino demo, 2 rows × 1 col dims, 2 values) | < 5 s warm p95; measured on 1M in B3, 10M in L1 |
| Pivot re-run of an unchanged spec | < 100 ms (cache) |
| Chart redraw after source Refresh | new data shown without page reload; < 5 s on 10M |
| Drill-through | new tab count = pivot cell's `count:*` |
| Dashboard tile | each viewer sees own totals (e2e) |
| Looks | QA visual review light/dark × 100/125; side-by-side with Google Sheets pivot by the Lead |

## 12. Docs

`egret-data/docs`: `platform/explore/sheets/pivots.md`, `platform/explore/sheets/charts.md` (incl. Save to dashboard
and what viewers see), Explore pivot page ("Show values as"), `platform/explore/dashboards.md` (sheet tiles),
settings, REST reference, known limitations (pivot rows cap, errors left out, no dashboard filters on sheet tiles,
range charts without date grouping), Vietnamese pages, screenshots.

## 13. Open decisions for the owner (recommendation first)

| # | Question | Recommendation | Alternative |
|---|---|---|---|
| O1 | Where pivots and charts live | **Their own tabs in S3** (S3-1): complete and testable now; floating charts on sheet tabs later | Floating charts/pivots on sheet tabs now (+2–3 weeks: object layer in the Glide fork, z-order, resize, copy) |
| O2 | Does a pivot follow the data tab's filters? | **No: it reads all rows the viewer may read, with its own Filters zone** (S3-6), like Excel and like S2 formulas | Follow the data tab's current filters (a pivot changes when someone filters the grid; surprising for shared workbooks) |
| O3 | Who may see a sheet chart tile on a dashboard | **Anyone who may read the dashboard**, as with Explore chart tiles; data still read as that viewer, so rows and masks still apply | Also require read on the workbook (safer layout sharing, but every dashboard share needs every workbook shared too) |
| O4 | Save to dashboard in S3 | **Keep in S3 as the last wave** (B7/F6); if it threatens the S3 date, ship S3 without it, since the exit does not depend on it | Move to Later now |
| O5 | Errors from calculated columns inside pivot values | **Leave them out, with a warning naming the count** (S3-8) | Show `#VALUE!` in every affected cell, as Excel does (needs an error probe per cell; slower) |
| O6 | Dashboard filters on sheet tiles | **Not in S3**; the tile says it is not linked to filters | Map dashboard filters to sheet columns (+1 week; mapping UI) |

## 14. Risks

- S1 and S2 are not merged; S3 adds to S2 DTOs. B1 rebases onto main as soon as S2 merges.
- `chartquery::build` was written for datasets: expression columns and DECIMAL handling over a virtual source with
  `?` params are new uses. B2 starts with a 1-hour check: `build` over `SourceSpec::Virtual` with `?` in the SQL,
  `GROUPING SETS` + temporal units on an expression column; stop and report if it needs more than a small `pub`
  change in `egret-bi`.
- Pivot on 10M rows with several calc columns and `count(DISTINCT)` may exceed 5 s; B3 measures on 1M; fallback is a
  warning and the cache, plus a KI.
- Engine-side cancel depends on the exec port exposing query ids (§6.2).
- `egret-sheets` gains a dependency on `egret-bi` (compile time). If that is a problem, `chartquery` moves to a small
  crate in a follow-up; no behaviour change.
