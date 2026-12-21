# R5 Egret Sheets: technical research (S0, before the plan)

Status: **approved by the owner on 2026-12-21** (Hoang Quoc Viet). Written by Egret Lead on 2026-12-21.
Product design this answers: `docs/en/specs/2026-12-12-egret-sheets-product-design.md` (PO, provisionally approved 2026-12-12). Roadmap: `docs/en/plans/2026-12-11-product-roadmap.md` §3a.

Sources: the platform code on `origin/main` 116c222b6 (file:line refs below), library and vendor pages read on 2026-12-21 (links inline), and small measurements on the local demo stack (§7). Anything marked *unverified* was not confirmed.

## 1. The questions S0 must answer

The product design leaves four technical choices to this spike:

1. **Where formulas run**: translated to SQL on the engine, or computed by an embedded engine on a cached copy.
2. **Paging model**: how a 100M-row table opens in under 2 s and scrolls, sorts and jumps without `LIMIT`.
3. **Rights and caching**: how per-viewer row filters and masks meet any cache, so that sharing never leaks data.
4. **Building blocks**: grid, formula engine, XLSX, storage, scheduling, realtime, all compatible with Apache-2.0.

## 2. What Egret already has (and what it lacks)

| Area | Today | Fit for Sheets |
|---|---|---|
| Run SQL as the user | `QueryExecPort::execute_as(ws, db, principal, sql, limits)` (`crates/egret-query-api/src/port.rs:158-208`); identity by impersonation (`X-Trino-User`, StarRocks `EXECUTE AS`) or per-user engine JWT (`crates/egret-query/src/execution/mod.rs:51-96`) | **Reuse as is.** Every Sheets read goes through it, so Ranger/Cedar row filters and masks apply |
| SQL Lab results | Whole result written as one JSONL file to object storage; every page request downloads and slices the whole file (`crates/egret-query/src/execution/store.rs:209-238`); `engine.max_rows` 100,000 | **Do not reuse** for Sheets windows; does not scale past ~100k rows |
| Chart/pivot SQL | Server-side builder `chartquery::build` with `GROUPING SETS` totals (`crates/egret-bi/src/chartquery.rs:472,524-580`); 10,000-row cap; filter values interpolated, not bound | Reuse for pivots; Sheets filters should use bound parameters (Data API pattern, `crates/egret-dataapi/src/render.rs`) |
| SQL parsing | `sqlparser` 0.63 (limit placement, DDL detection, read-only check) | Useful to wrap a source query; not a formula parser |
| Frontend grid | SQL Lab grid is a plain `<table>`, no virtualization, 1,000-row cap (`frontend/src/components/sqllab/ResultsGrid.tsx:252`); `@tanstack/react-table` in charts | **New work**: no virtual or editable grid exists |
| Pivot and chart UI | `PivotTable` (`frontend/src/components/chart/pivot/PivotTable.tsx:17`), `ChartRenderer` (`ChartRenderer.tsx:574`), ECharts 6.1 | Reuse: both take rows plus column metadata |
| Sharing | Object grants `PUT/GET/DELETE /ws/{ws}/objects/{kind}/{id}/grants` (`crates/egret-bi/src/shares.rs:228-247`), roles `ws_viewer`/`ws_editor`, users and groups, Cedar policies generated from `role_permissions` | Reuse; add kind `sheet` to the kind lists (§8.4) |
| Versions, trash | `deleted_at` + trash/restore on datasets, apps, alerts; revision tables for dashboards (`migrations/0107`), apps (`0163`) | Reuse the pattern |
| Audit | `AuditSink::emit` + `mutation_for(...)` (`crates/egret-audit/src/lib.rs:62-100`); Data Apps emit per query (`crates/egret-apps/src/gateway.rs:369-394`) | Reuse. Note: SQL Lab CSV export is **not** audited today |
| Scheduling | dbt jobs use a hidden managed flow on the Workflows engine (`JobFlowPort::sync`, `crates/egret-workflow/src/managed.rs:77-140`); alerts have their own scheduler | Follow the dbt pattern (roadmap says Workflows) |
| Realtime | SSE one way (dbt logs, workflow follow), `pg_notify` across replicas (`crates/egret-engine-mgmt/src/starrocks_users.rs:892`) | Enough for "one editor at a time" + live view |
| Libraries | arrow/parquet 58.4, iceberg 0.9 (REST types only), redis (Data API only). **No** DuckDB, DataFusion, Polars, calamine, rust_xlsxwriter; frontend only writes XLSX (`write-excel-file`) | Every compute/XLSX library is a new dependency |

## 3. Decision 1: where formulas run

### Options

| | A. Engine-first (compile to SQL) | B. Server copy (Row Zero style) | C. Browser compute (WASM) |
|---|---|---|---|
| How | Each data tab is one SQL statement: source + calculated columns + filters + sort, compiled from formulas and run on Trino/StarRocks as the viewer | Pull the table into a per-workbook in-memory engine (DuckDB/Polars) on the Egret server, compute there | Ship rows to the browser, compute in DuckDB-WASM or a JS engine |
| Per-viewer rights | **Automatic**: the engine applies the viewer's filters and masks on every query | Needs **one copy per viewer** (or per policy fingerprint), else a shared sheet leaks rows | Rows land on the laptop: breaks principle 3 and export control |
| 100M rows | Engine scales; Egret server stays small | Row Zero needs a dedicated EC2 per workbook; Egret servers would need tens of GB per open workbook | Not feasible |
| Excel parity | Limited to functions we can translate; Excel/SQL semantic gaps (blanks, coercion, dates) | Full engine parity possible | Full parity possible |
| Freshness | Always the engine's data (or a pinned snapshot, §6) | Stale until re-pulled | Stale |
| Effort | Largest single piece: a formula→SQL compiler | Copy pipeline + cache eviction + memory limits | Small but disqualified |

Prior art for A: Sigma Computing compiles spreadsheet formulas to warehouse SQL (formula DAG → "worksheet algebra" → relational plan → dialect SQL), tested end to end per warehouse (paper: https://ar5iv.arxiv.org/html/2012.00697; https://sigmacomputing.com/blog/how-sigma-supercharges-sql-testing-at-scale). Row Zero (B) runs a per-workbook server engine and inherits the connection's credentials (https://rowzero.com/security); Databricks bought it on 2026-09-24.

### Recommendation: **A for data tabs, plus a small embedded engine for sheet tabs**

- **Data tabs (any size): engine-first.** Calculated columns, filters, sort, pivots and selection summaries compile to SQL and run as the viewer. This is the only option where governance is automatic, and Egret's edge over Row Zero is exactly "one permission model".
- **Sheet tabs (≤200k cells, A1 grid): an embedded Rust formula engine** on the server. Cell formulas that read a data tab (`=SUMIFS(Sales[Revenue], Sales[Region], B2)`) are lifted into SQL aggregates (GROUP BY on the engine, as the viewer), and only the small aggregated result enters the cell engine.
- Rule that follows: **sheet values are computed per viewer at open**, never stored. The workbook stores formulas and typed inputs only. Two viewers with different row filters see different totals in the same summary cell, which is the correct governed behaviour (question Q3, §10).

### Formula → SQL compiler (Rust, new crate `egret-sheets-formula`)

- Parse Excel syntax with an existing Rust parser (IronCalc or Formualizer both expose one, both Apache-2.0/MIT) or a small hand-written Pratt parser; output an AST.
- Classify each function as **row** (`IF`, `LEFT`, `ROUND`), **aggregate** (`SUMIFS`, `COUNTIFS`) or **lookup** (`XLOOKUP`, `VLOOKUP`, `INDEX/MATCH` → `LEFT JOIN` with "first match" via `row_number()`).
- Column formulas become a dependency DAG; cycles are refused with `#REF!`-style errors in plain words.
- A **function table** per dialect (Trino first, StarRocks second) with explicit Excel semantics: blank vs NULL, text-to-number coercion, 1-based text positions, `TEXT()` formats, date serials, banker's vs half-up rounding, `#DIV/0!` instead of an engine error (`TRY` / `NULLIF` wrappers).
- Unsupported function → `#NAME?` and "Egret does not support FUNCNAME yet" (product §6.3).
- **Parity tests**: golden XLSX files whose values were computed by LibreOffice headless (and Excel where available); a harness reads them with calamine, compiles each formula, runs it on Trino and StarRocks through the existing conformance test setup, and compares (S0 uses IronCalc as the oracle plus hand-checked cases, because LibreOffice is not installed; LibreOffice golden files start in S2). Every function in the published list has a golden case.

## 4. Decision 2: paging model

### Measurements (local demo stack, §7)

| Query on `tpch.sf10.lineitem` (60M rows) | Time |
|---|---|
| `count(*)` | 6.9 s |
| First page, `ORDER BY` key, `LIMIT 100` | 7.3 s |
| `OFFSET 1,000,000 LIMIT 100` | 10.0 s |
| `OFFSET 30,000,000 LIMIT 100` | **failed**: per-node memory limit (TopN keeps offset+limit rows) |
| Keyset seek `WHERE (k1,k2) > (…) ORDER BY … LIMIT 100` | 7.5 s |
| Pivot with `GROUPING SETS` (3 levels) | 9.8 s |
| Calculated column + filter + aggregate | 7.9 s |

Caveats: the `tpch` connector generates rows on the fly (no pruning, CPU-bound), and the demo Trino is one node with a 1 GB heap. Iceberg tables with sorted files and min/max stats would prune far better. The two firm conclusions: **deep `OFFSET` is unusable**, and **a cold query on a big table is seconds, not milliseconds**, so the first screen needs a different path than "run the full sorted query".

### Recommendation: three-step window model

1. **First screen fast**: `SELECT … LIMIT 200` without `ORDER BY` (or with the table's natural order) returns in well under 2 s on Iceberg; the grid paints while the exact row count runs in the background ("counting…", product §5.1).
2. **Scroll and jump = keyset on a boundary index**. When a sort is applied (or for the natural order), one background query builds a sparse index of every N-th sort key:
   `SELECT k… FROM (SELECT k…, row_number() OVER (ORDER BY k…, tiebreak) rn FROM view) WHERE rn % 10000 = 1`
   For 100M rows that is 10,000 boundary keys (~1 MB). Jumping to row r = seek from boundary ⌊r/10000⌋ with `WHERE (k…) > (b…) ORDER BY … LIMIT 10000 + window`. No query ever keeps more than ~10k rows in memory.
3. **Window cache** on the Egret server: recent windows and the boundary index, keyed by `(viewer principal, policy fingerprint, source snapshot id, compiled SQL hash)`. Never shared across viewers unless the key matches exactly. Stored in Redis when configured (already used by the Data API) or in-process LRU; windows are small (≤ a few hundred rows).

Open technical points for the spike:
- **Tie-breaker**: Iceberg tables have no guaranteed unique key. Candidates: a declared row key (the workbook already needs one for later input columns), Trino's hidden `$path` + file position, or Iceberg v3 row lineage (`_row_id`) if Trino exposes it (*unverified*). Fallback when nothing is unique: materialize the sorted view once per viewer into Parquet on object storage (row-numbered, capped, e.g. 20M rows) and serve windows from it.
- **Transfer format**: JSON rows are fine for ≤500-row windows; Arrow IPC (apache-arrow JS, Apache-2.0) only if measurements show JSON cost.
- **Trino spooling protocol** (client fetches result segments from object storage; reliable from Trino 476 per Stackable docs) helps exports and the Parquet fallback, not interactive windows.

## 5. Decision 3: rights and caching

- All reads use `execute_as` as the **viewer**, including pivots, selection summaries, sheet-tab aggregates and exports.
- Cache key always includes the viewer principal and a **policy fingerprint** (hash of the effective Ranger/Cedar row filters and masks for the tables touched, from the existing policy evaluator). A policy change invalidates that viewer's entries.
- Scheduled refresh runs as the **owner** but only to advance the data snapshot (§6) and warm the owner's cache; it never stores values that other viewers read.
- Calculated columns over a masked column return the masked value or NULL: guaranteed because the engine computes on already-masked input. A parity test asserts it.
- Exports go through a new server endpoint (rust_xlsxwriter / CSV), run as the viewer, capped by the admin row limit, audited with row count (fixes a gap: SQL Lab CSV is not audited today).

## 6. Freshness: "Data as of"

**Owner decision (2026-12-21): live data.** Every open and every refresh reads the latest data; there is no long-lived pin.

How live stays consistent:
- **Pinned only for the session.** When a viewer opens a data tab (or presses Refresh), the server notes the Iceberg snapshot id of each source table and reads it with `FOR VERSION AS OF` until the next refresh. Rows then do not shift while the viewer scrolls, sorts or jumps, and the boundary index and window cache stay valid. The viewer never sees this pin; "Data as of" shows the time of that read. Views and SQL sources run plain live (no pin) and show "Live data, read at …".
- Two viewers of a shared workbook may see slightly different points in time (each their own open time). Accepted with Q2.
- Refresh = drop that viewer's session pin and cache, read again. Scheduled refresh only warms the owner's cache and records "last refreshed"; it does not freeze data for others.
- Cost: every open of a big table pays a cold query (§4) unless the cache key (viewer, policy fingerprint, snapshot, SQL) still matches, which it does when the table has not changed.
- A later option (not v1): "Freeze data at this point" per workbook, using the same snapshot mechanism.

Scheduling: a managed hidden flow per workbook through the Workflows engine, modelled on `JobFlowPort` (`crates/egret-dbt-api/src/ports.rs:60-82`), task type `RefreshSheet`, runs as the owner, failure → banner + workspace notification (product §5.5).

## 7. Building blocks (Apache-2.0 compatible)

### Grid (browser)

| Library | License | Notes | Verdict |
|---|---|---|---|
| **Glide Data Grid** | MIT | Canvas, editing, clipboard; last commits 2026-01 (6.0.4 alphas), slow releases | **Recommended**, be ready to fork |
| AG Grid Community | MIT | Server-side row model, range selection, clipboard, pivot are **Enterprise** (commercial) | No |
| Handsontable | Proprietary, non-commercial only (since 2026-01) | | No |
| Univer | Core Apache-2.0, Pro commercial; free tier limits collaboration and exports | Full spreadsheet UI + formula engine | No for v1 (licence and weight); revisit for co-editing later |
| RevoGrid | Core MIT, Pro commercial (formulas, server loading) | | No |
| TanStack Virtual | MIT | Build-your-own DOM grid | Fallback |

Browsers cap a scrollable element at ~32M px (~320k rows at 100 px), so 100M rows need a scaled scrollbar layer (AG Grid calls it "stretching"). Whatever grid we use, Egret writes this layer plus "jump to row". Spike target: 60 fps scroll on a 100M-row virtual source with windows fetched from the server.

### Formula engine for sheet tabs (server)

| Engine | License | Notes | Verdict |
|---|---|---|---|
| **IronCalc** | Apache-2.0 / MIT | Rust native + WASM + XLSX reader/writer; 0.9.1 (2026-10); pre-1.0; function count *unverified* | **Recommended** (larger community) |
| Formualizer | MIT / Apache-2.0 | Rust, "400+ functions", Arrow storage, 0.18 (2026-12); mostly one maintainer | Second choice |
| HyperFormula | **Proprietary since v4.0.0 (2026-12-02)**; 3.x GPLv3 | | Ruled out |
| formulajs | MIT | Function library only | Parity reference |

IronCalc in the browser through WASM gives instant recalculation while typing later; v1 recalculates on the server only (simpler, one source of truth).

### XLSX and other libraries

- Import: **calamine** (MIT, 0.40, 2026-12). Export: **rust_xlsxwriter** (0.106, 2026-12; licence MIT OR Apache-2.0). No JS XLSX library (SheetJS npm is frozen at 0.18.5 since 2022; exceljs is dormant with open 2026 CVEs).
- Keeping formatting (owner decision 2026-12-21): calamine reads values only, so styled import of sheet tabs uses IronCalc's own XLSX reader/writer (styles, merges, widths, number formats). Conditional formatting and anything IronCalc does not keep must be checked in the spike for S4; fallback is reading the styles part ourselves. Data tabs keep per-column number formats and conditional formats; rust_xlsxwriter writes them on export.
- No DuckDB/DataFusion in v1 (engine-first needs none). DuckDB (MIT) stays the candidate for the Parquet fallback reader if the spike needs it.

## 8. Shape of the implementation (for the plan, after approval)

1. **Storage** (migration): `sheets.workbooks` (id, ws, name, owner = `created_by`, folder, `deleted_at`), `sheets.workbook_versions` (JSON document: tabs, sources, pinned snapshots, calculated columns, formats, sheet cells and formulas, pivots, charts; capped like dashboard revisions), `sheets.edit_leases` (workbook, holder, expires_at). Autosave = debounced save of the document with optimistic `If-Match` version; one editor at a time makes this safe.
2. **Backend crates**: `egret-sheets-formula` (parser, DAG, dialect function tables, compiler), `egret-sheets` (routes, window service, boundary index, cache, export/import, audit, refresh port).
3. **API** (OpenAPI first, frozen before Backend and Frontend split): workbook CRUD/versions/trash; `POST …/tabs/{tab}/window` (offset + size → rows, using the boundary index), `…/count`, `…/summary` (selection stats), `…/pivot`, `…/export`, `POST …/import`, `…/lease` (take, renew, release, ask), SSE `…/events`.
4. **Permissions**: `sheet:read`, `sheet:write`, `sheet:export` in `crates/egret-core/src/rbac.rs:576-598`; role defaults via migration (pattern `migrations/0162_data_apps_permissions.sql`); kind `sheet` added to `crates/egret-bi/src/shares.rs:23,47,62`, `crates/egret-auth/src/effective.rs:288`, `crates/egret-workspace/src/rbac.rs:63-70`, `access_views.rs:204`, folder kinds. Owner = `created_by`; Editor/Viewer = `ws_editor`/`ws_viewer` grants.
5. **Frontend**: `routes/explore/sheets/…`, grid wrapper over Glide with scaled scrolling and a window fetcher, formula bar with autocomplete, reuse `PivotTable` and `ChartRenderer`, "Open in Sheets" entry points (SQL Lab result, dataset, catalog table, dashboard "View data").

Rough size (Lead's estimate, to be refined in the plan): S1 workbook + data tabs + sharing ≈ 3–4 weeks of bot work; S2 formulas + sheet tabs ≈ 4–6 weeks (the compiler and parity suite are the bulk); S3 pivot/chart ≈ 1–2 weeks; S4 refresh/import/export ≈ 2 weeks; S5 collaboration ≈ 1–2 weeks.

## 9. Recommendations for approval

| # | Decision | Recommendation |
|---|---|---|
| R1 | Where data-tab formulas run | Engine-first: compile to SQL, run as the viewer (Trino first, StarRocks second) |
| R2 | Sheet tabs | IronCalc on the server; data-tab references lifted to SQL aggregates; values computed per viewer, never stored |
| R3 | Paging | First screen without sort; keyset seeks on a sparse boundary index; per-viewer window cache keyed by policy fingerprint and snapshot; Parquet fallback when no tie-breaker |
| R4 | Freshness | **Live** (owner, Q2); snapshot held only for the viewer's session so paging stays consistent |
| R5 | Grid | Vendored fork of Glide Data Grid + Egret Excel interaction layer over two sources (server windows, IronCalc WASM); see `2026-12-21-r5-sheets-frontend-research.md` |
| R6 | XLSX | Server side only. Sheet tabs: IronCalc XLSX reader/writer (keeps formatting). Data tabs: calamine import + rust_xlsxwriter export with formats. No JS XLSX library |
| R7 | Schedules | Managed hidden flow on the Workflows engine, dbt pattern |
| R8 | Collaboration | Postgres edit lease + SSE + `pg_notify` |
| R9 | Next step | A 1–2 week **S0 prototype** before the S1 plan: (a) boundary index + keyset windows on a 100M-row Iceberg table on the reference install, timing first screen, jump, sort; (b) Glide grid scrolling 100M virtual rows at 60 fps; (c) compiler prototype for 15 functions with golden-file parity on Trino; (d) snapshot pinning on Trino (StarRocks in a later phase, owner Q1). Exit: measurements table against product §7, PO and owner approve |

## 10. Owner answers (2026-12-21)

- **Q1 Engines:** Trino first; StarRocks in a later phase.
- **Q2 Freshness:** live (see §6).
- **Q3 Per-viewer values:** approved; each viewer sees totals over the rows they may see.
- **Q4 Scale:** approved; scaled scrollbar + "go to row", first screen without sort < 2 s, sorted cold views show progress + Cancel.
- **Q5 Function list:** approved: ~60 functions first, each with a parity test; ~120 later.
- **Grid direction (R5):** approved: vendored Glide fork + Egret Excel layer; fallback IronCalc UI for sheet tabs.
- **XLSX formatting:** approved: import and export keep formatting (number formats, fonts, fills, borders, alignment, merges, sizes, frozen panes, conditional formatting); charts, pivots and images are not kept. Planned with import/export in S4; an XLSX style round-trip spike runs before S4.
- Next: S0 prototype, spec `2026-12-21-r5-sheets-s0-design.md`, plan `docs/en/plans/2026-12-21-r5-sheets-s0.md`.
- New ask: deep frontend research on an Excel-like interaction set → `2026-12-21-r5-sheets-frontend-research.md`.

## 11. Cleanup plan (Kế hoạch dọn dẹp, S0 prototype)

- Prototype code lives in worktree `wt/r5-sheets-s0` (platform) on branch `spike/r5-sheets-s0`; nothing merges to main except the measurement report.
- The 100M-row Iceberg test table and any Parquet fallback files go in a dedicated bucket `spike-r5` on the demo storage and are deleted at the end; the full list and order are in the plan's Cleanup plan.
- Demo or reference stack: one at a time, started only with the Lead's go-ahead; ended with `just demo-reset`; `free -g` and `df -h /` checked after.
- Browser prototype: `node_modules` in the prototype worktree are deleted at the end; Playwright traces kept only in the scratchpad.
- The Lead removes the worktree and branch (`git worktree remove`, `git worktree prune`) after the report PR merges. Under 200 GB free on `/`, clean before starting.
