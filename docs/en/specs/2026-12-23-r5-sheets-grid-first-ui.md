# R5 Egret Sheets — grid-first UI redesign (proposal)

- **Status:** approved by the owner on 2026-12-23 23:16 (G0 mock signed off, §12 formatting added, defaults D1–D10).
  Plans: `docs/en/plans/2026-12-24-r5-sheets-g1-shell-plan.md`, `…-g2-doc-v3-plan.md`, `…-g7a-format-plan.md`.
- **Author:** Egret Lead. **Date:** 2026-12-23.
- **Why:** the owner reviewed the shipped UI (S1–S3; the pivot tab is in the screenshot) and said it does not match
  what they had in mind. They want **Google Sheets / Excel / IronCalc, plus a direct connection to the data
  platform**, and they named **Row Zero's UI** as a good model. The product spec
  (`2026-12-12-egret-sheets-product-design.md`) read Row Zero's docs and pricing but never studied its UI. The
  result was a BI-style design: separate *data*, *sheet*, *pivot* and *chart* tab kinds, and a pivot pane with drop
  zones and a result table that sits outside any cell grid.
- **Labels used below:** **[Fact]** means read from a cited source or from the code on `origin/main` (`a12b9654b`).
  **[Proposal]** means my recommendation. **[Inference]** means my reading of facts that no source states.

---

## 1. Summary

1. **[Proposal]** Every tab becomes a **sheet**: one A1 cell grid with a formula bar, an editable name box, menus,
   a toolbar, sheet tabs at the bottom and a status bar.
2. **[Proposal]** Data from the platform comes in as a **connected table**: a live, read-only object anchored at a
   cell. It covers a fixed block of the grid and scrolls inside that block over 100M rows, as Row Zero's "data
   table" does. A small result can instead be **extracted** into ordinary cells.
3. **[Proposal]** A **pivot table** writes its output into grid cells at an anchor cell. It is edited in a **right
   side panel** (Google Sheets / Excel field list). A **chart** floats over the grid and is edited in the same side
   panel.
4. **[Fact]** Most of the backend can be kept: windowed sessions over Iceberg snapshots, governance and masks,
   calculated-column compilation to Trino, server-side IronCalc for cells, *lift* (`=SUM(Orders[Revenue])`), the
   pivot and chart compute, version history, and the S4 refresh, import and export work.
5. **[Proposal]** What changes: the workbook document (tabs hold **objects** with anchors) and most of the
   frontend shell. The Glide grid fork and the formula editor stay.
6. **[Proposal] Build, don't embed.** Keep our own UI on the Glide fork, and keep IronCalc as the **server-side**
   engine it already is. The IronCalc React UI, Univer and Fortune-sheet hold the whole sheet in memory, so they
   cannot host a 100M-row live table. Univer's pivots, charts and xlsx support are also paid.
7. **[Proposal]** Seven slices, G0–G6, about 5–6 weeks of team time. G1 (the spreadsheet shell) is frontend-only
   and can ship first.
8. **[Proposal]** S4 backend work (B1–B11) carries on, with one rule: refresh, schedule and stale state are keyed by
   the **source id** that a data tab has today, so they survive the migration. S4 frontend tasks F1–F4, F7, E1 and
   D1 pause until G1 lands.

---

## 2. Research — what the reference products do

All pages below were read on **2026-12-23**.

### 2.1 Row Zero — the closest model to what the owner wants

| Topic | What Row Zero does **[Fact]** | Source |
|---|---|---|
| Shell | Menus named in the docs: Insert, Edit, Data, View. A toolbar with zoom, formatting, and pivot, chart, filter and conditional-format buttons. Share at top right. Alt-key sequences copy Excel's ribbon (Alt,H / Alt,N / Alt,A / Alt,W). There is a name box (Ctrl+J focuses it) and tabbed sheets | https://rowzero.com/docs/datasource-spreadsheet-tutorial.md · https://rowzero.com/docs/keyboard-shortcuts |
| Bringing data in | **Insert > Connected table**, then "From a connection" (pick a connection, then database and schema, then a query builder or SQL editor, then Run query) or "Data sources" (published queries) | https://rowzero.com/docs/query-writer-tutorial.md |
| Two ways data lands | **Standard mode** spills results into cells from the anchor cell. **Data table mode** shows a table that "takes up the same space no matter how many rows" | https://rowzero.com/docs/data-import.md |
| Data table | It "sits on top of the spreadsheet grid, is rooted in its upper-left cell" and "does not expand and push your other content around". It shows 15 rows by default, its bottom border can be dragged to resize it, and it can be moved. It is read-only. **Explode table** turns it into plain cells and breaks the link | https://rowzero.com/docs/data-tables.md |
| Formulas over a table | A data-table column can be used in any function that takes a range, picked with the mouse or arrow keys. A `~` prefix uses only the filtered rows. Typing in the column right beside the table adds a **calculated column** | https://rowzero.com/docs/data-tables.md |
| Table header | Per-column filter and sort, from a header toggle or the right-click menu. Manage columns hides or reorders them | https://rowzero.com/docs/data-tables.md |
| Refresh | Click **Run** in the right-side "Configure connected table" pane (reopened with "Table details" under the table). **Schedule** tab with a toggle (Business tier). When you click in a table, its last update time and row count show at the **bottom right of the workbook**. "Everything downstream (pivot tables, charts, formulas, etc.) updates automatically". SQL variables use `{{date}}` | https://rowzero.com/docs/query-writer-tutorial.md · https://rowzero.com/docs/data-import.md |
| Pivot | Insert > Pivot table, or right-click a table > Pivot. The output goes to a new sheet or to a chosen cell on an existing sheet. A "Configure pivot table" window with Rows/Columns/Values/Filters | https://rowzero.com/docs/pivot-tables.md |
| Charts | Insert > Chart, configured "in the window on the right", moved by dragging (so they float) | https://rowzero.com/docs/charts.md |
| Python | A right-side code window. Its functions are callable from cells; a returned DataFrame becomes a data table | https://rowzero.com/docs/code-window.md |
| Write-back, sharing | Export a table to the warehouse (`rz_` prefix), cell-level write-back, Owner/Editor/Viewer roles, version history | https://rowzero.com/docs/data-export.md · https://rowzero.com/docs/sharing.md |
| Scale | Free and Pro: 5 GB per workbook, "typically 10s of millions of rows". Enterprise: "billion row datasets" | https://rowzero.com/docs/faqs.md · https://rowzero.com/pricing |
| Engine | A Rust engine holds the workbook in memory on a server (one EC2 instance per workbook). The browser is a thin client and receives only the visible viewport as small JSON | https://buttondown.com/browsertech/archive/browsertech-digest-row-zero-and-viewport-data/ |

**Not confirmed:** whether a table column is written `Table1[col]` in a formula, and whether Row Zero has a File menu
or a status bar as named parts.

**[Inference]** The key design idea is that a big table is an **object with a fixed footprint** in a normal grid,
not a tab kind. It scrolls internally, its configuration lives in a right panel, and cells around it are ordinary.
Egret already has the server half of this design: windows, sessions and lift.

### 2.2 Google Sheets

- **[Fact] Connected Sheets.** Data > Data connectors > Connect to BigQuery, then pick a table and click *Start
  analyzing*. A connected sheet shows a **500-row preview**, but pivots, formulas and charts use the full data,
  computed in BigQuery. Refresh is under More > Refresh options: per item or *Refresh all*, with a running and pending
  status. Scheduled refresh runs as the user who set it up.
  https://support.google.com/docs/answer/9702507 · https://docs.cloud.google.com/bigquery/docs/connected-sheets ·
  https://support.google.com/docs/answer/9703214
- **[Fact] Extract.** You choose where to put it, then edit columns, filters and sort, then click *Apply*. Limits:
  up to 500k rows or 10 MB; between 50k and 500k rows, 5M cells at most.
  https://support.google.com/docs/answer/9703214
- **[Fact] Pivot editor.** Insert > Pivot table, then a new sheet or an existing sheet at a chosen cell. A **side
  panel** has Rows/Columns/Values/Filters, each with an *Add* button. The output is written into cells and updates
  when its source changes. https://support.google.com/docs/answer/1272900 · https://support.google.com/docs/answer/9330962
- **[Fact] Tables.** Format > Convert to table. Column types are Number, Text, Date, Dropdown, Checkbox and Smart
  chip. Structured references look like `=SUM(DeptSales[Sales Amount])`. https://support.google.com/docs/answer/14239833
- **[Fact] Menus.** File, Edit, View, Insert, Format, Data, Tools (plus Extensions and Help).
  https://support.google.com/docs/answer/181110

### 2.3 Excel

- **[Fact] Get Data / Power Query.** Data > Get Data, then *Load To…*: Table, PivotTable, PivotChart or Only Create
  Connection, on an existing worksheet at a cell or on a new sheet. There is an "Add this data to the Data Model"
  option. The **Queries & Connections** side pane shows each query's row count, last refresh and load status.
  https://support.microsoft.com/en-us/office/create-load-or-edit-a-query-in-excel-power-query-ca69e0f0-3db1-4493-900c-6279bef08df4 ·
  https://support.microsoft.com/en-us/excel/manage-queries-power-query
- **[Fact] Refresh.** Refresh (Alt+F5) and Refresh All (Ctrl+Alt+F5). Connection properties: "Refresh every N
  minutes" and "Refresh data when opening the file". When a refresh changes the row count of an external data range,
  you choose between *insert cells*, *insert entire rows* and *overwrite*.
  https://support.microsoft.com/en-us/office/refresh-an-external-data-connection-in-excel-1524175f-777a-48fc-8fc7-c8514b984440 ·
  https://support.microsoft.com/en-us/office/manage-external-data-ranges-and-their-properties-0091ae04-dfcb-44fc-ad47-3b16844e8173
- **[Fact] Tables.** Structured references: `Table1[Col]`, `[#All]`, `[#Totals]`, `@`. Calculated columns fill down
  automatically. Headers have filter and sort buttons. A total row uses SUBTOTAL.
  https://support.microsoft.com/en-us/office/using-structured-references-with-excel-tables-f5ed2452-2337-4f71-bed3-c8ae6d2b276e
- **[Fact] PivotTable.** Output goes into cells on a new sheet or at a chosen cell. The **Field List** side pane has
  a field list plus Filters/Columns/Rows/Values areas. For data too large for the grid (more than 1,048,576 rows),
  Microsoft recommends the Data Model (up to about 2 billion rows per table) analysed through PivotTables.
  https://support.microsoft.com/en-us/office/use-the-field-list-to-arrange-fields-in-a-pivottable-43980e05-a585-4fcd-bd91-80160adfebec ·
  https://support.microsoft.com/en-us/office/data-model-specification-and-limits-19aa79f8-e6e8-45a8-9be2-b58778fd68ef
- **[Fact] Charts** float over the grid, can be dragged, and "move and size with cells" by default.
  https://support.microsoft.com/en-us/office/move-or-resize-a-chart-f9d6087b-1d7b-4a72-8d81-1d0788ea783f

**[Inference] Common pattern across all three products:**

- data, pivots and charts are always things **placed on a sheet at a cell**;
- their editors are **side panels**;
- huge data stays on the server, and the grid shows a window, a preview or an aggregate.

### 2.4 IronCalc and other open-source grids

| Project | License | Latest release | Formulas | Can it back a 100M-row live table? |
|---|---|---|---|---|
| IronCalc (engine `ironcalc_base`, React UI `@ironcalc/workbook`) | MIT OR Apache-2.0 | v0.9.1, 2026-10-21; pre-1.0, "in its infancy" but "perfectly usable" | about 500 functions, Excel-compatible; xlsx read/write | **No.** In-memory model, capped at 1,048,576 × 16,384. No custom functions or host callbacks (issue #342 open), no charts, Tables "coming soon", no pivots, collaboration planned (#349) |
| Univer | Apache-2.0 core; **pivots, charts, Pro xlsx import/export and collaboration are paid** (from $1,000/year) | v1.7.0, 2026-12-23 | Yes | Nothing documented; uses an in-memory snapshot. Heavy packages (npm unpacked: engine-formula 43.7 MB, sheets-ui 8.1 MB) |
| Fortune-sheet | MIT | v1.0.4, 2025-11-06; slowing; "APIs may change" | Yes | No |
| Glide Data Grid (**our vendored fork**) | MIT | 6.0.3 stable (2024-02); 6.0.4-alpha24 (2025-10) | None | **Yes.** Cells come from a `getCellContent` callback; scales to millions of rows |
| AG Grid | Community MIT; formulas, pivot and the advanced server-side model are Enterprise | 37.0.0, 2026-12-09 | Enterprise only | Yes, but the good parts are paid |
| Handsontable | Proprietary since v19 | 19.0.0 | HyperFormula (proprietary) | Ruled out by license |
| Luckysheet / x-spreadsheet | MIT | archived / dormant | — | No |

Sources: https://github.com/ironcalc/IronCalc · https://docs.ironcalc.com/ · https://www.ironcalc.com/ ·
https://crates.io/crates/ironcalc_base · https://github.com/ironcalc/IronCalc/blob/main/base/src/constants.rs ·
https://github.com/ironcalc/IronCalc/blob/main/webapp/IronCalc/src/IronCalc.tsx · https://github.com/dream-num/univer ·
https://univer.ai/pricing · https://github.com/ruilisi/fortune-sheet · https://github.com/glideapps/glide-data-grid ·
https://github.com/ag-grid/ag-grid · https://github.com/handsontable/handsontable. Stars and release dates come from
the GitHub API on 2026-12-23.

**Not verified:** minified bundle sizes (bundlephobia refused automated access), so only npm unpacked sizes are
given. No exact IronCalc function list was found.

**[Fact] What Egret already does with IronCalc and its own engine** (code on `origin/main`):

- **Server-side IronCalc.** `ironcalc_base = "0.9.1"` is a runtime dependency (`crates/egret-sheets/Cargo.toml`,
  `crates/egret-sheets-formula/Cargo.toml`). Sheet-tab cells are evaluated **on the server** in one IronCalc model
  per workbook and viewer (`crates/egret-sheets/src/sheet/model.rs`). A whitelist turns refused functions into
  `#NAME?` (`sheet/whitelist.rs`).
- **Published functions.** Egret publishes **64 functions** (`egret-sheets-formula/src/registry.rs`), in seven
  categories: math, logic, text, date, lookup, the *IF/*IFS family, and info. Each one works on both paths.
- **Data-tab path.** Formulas compile to Trino SQL: `compile_row` for one column, `compile_tab` for a layered DAG
  with window aggregates and lookup joins. Governance therefore stays automatic.
- **Parity.** The golden reference is LibreOffice. `tests/golden/ironcalc_diffs.tsv` lists 14 cases where IronCalc
  differs; this is a backlog of differences to fix, and IronCalc is not the reference.
- **Lift** (`sheet/lift.rs`, `lift_engine.rs`). A sheet-cell call such as `=SUM(Orders[Revenue])` or
  `XLOOKUP(A1, Orders[Key], …)` is compiled to SQL, run as the viewer, and fed back into IronCalc. **Structured
  references to big tables already work.**
- **Sheet-tab limits:** 100,000 × 702 cells, 200k filled cells, a 5 s evaluation cap (`sheet/content.rs`,
  `sheet/mod.rs`).

**[Inference]** We already embed the IronCalc **engine** in the most useful place, the server, next to governance.
IronCalc itself could take a lot more than 64 functions. Raising our whitelist toward IronCalc's ~500 for cell-only
formulas, outside the SQL path, is cheap and closes much of the "feels like Excel" gap.

---

## 3. What exists today **[Fact]**

- **Workbook document** (`dto.rs:216`): `WorkbookDoc{schema, tabs, active_tab}`. A tab is
  `SheetTab{kind: Data|Sheet|Pivot|Chart, …}`.
  - **Data tab:** a source (catalog table, dataset, saved query or SQL), display settings (columns, order, frozen,
    sort, filters) and calculated columns.
  - **Sheet tab:** a `content: sha256:…` pointer to sparse cells in `sheets.tab_contents`.
  - **Pivot and chart tabs:** a `viz{source, viz_type, params, filters}`, where the source is a data tab, a pivot or
    a sheet range.
- **Data-tab window machinery:**
  - session tokens pinned to Iceberg snapshots (8 h);
  - keyset seeks and a boundary index for deep jumps;
  - windows of up to 500 rows;
  - `count`, `summary` and `edge` endpoints;
  - personal refresh.
- **Pivot compute:** Trino SQL through Explore's `chartquery::build`. It returns flat rows, and the cross-tab
  layout is built in the browser. Drill-through creates a new data tab.
- **Frontend** (`routes/explore/SheetView.tsx`, `components/sheets/**`):
  - **Grid:** a vendored Glide fork (`frontend/vendor/glide-data-grid`).
  - **Header row:** title, Undo/Redo, Refresh, Columns, Insert (Pivot/Chart), History, Trash.
  - **TabStrip:** sits **above** the grid.
  - **Data tabs:** a formula bar that edits the selected calculated column, filter chips, and a status bar.
  - **Sheet tabs** (`grid/sheet/SheetTabGrid.tsx`): already an A1 grid with A…ZZ headers, row numbers, a format
    strip, a formula bar with a read-only address label, point mode, F4 and a fill handle. They have no status bar.
  - **Pivot tabs:** a FIELDS aside and drop zones, with Explore's `PivotTable` underneath (as in the screenshot).
  - **Chart tabs:** an editor aside and a preview.

**[Inference]** Roughly 60% of a real spreadsheet is already built, but split across four layouts. The owner sees
the pivot and data-tab layouts first, and those are the least spreadsheet-like.

---

## 4. Target UX **[Proposal]**

### 4.1 Layout (top to bottom)

```
┌───────────────────────────────────────────────────────────────────────────────┐
│ ▦ Revenue 2026 ☆   Saved · v14                                 [Share] [AD]   │
│ File  Edit  View  Insert  Format  Data  Help                                  │
│ ↶ ↷ 🖨 │ 100% │ $ % .0 .00 123▾ │ Inter▾ 10▾ │ B I S A▾ │ ⊞▾ ≡▾ │ ⧉ ∑ ⚲ 📊  │ ↻ │
├──────────┬────────────────────────────────────────────────────────────────────┤
│ B5     ▾ │ fx  =SUMIFS(Orders[Amount], Orders[Region], B$4)                    │
├──────────┴────────────────────────────────────────────┬───────────────────────┤
│    A          B         C        D        E        F  │ Connected table   ✕   │
│ 1 ┌ Orders · Iceberg sales.orders · 98,412,331 rows ┐ │ Source  Orders ▾      │
│ 2 │ Order ID ▾│ Region ▾│ Date ▾ │ Amount ▾│ Margin │ │ Columns · Filters     │
│ 3 │ 10001     │ AMER    │ …      │ 1,200   │ =D3*.2 │ │ Refresh: Live ▾       │
│ … │  (scrolls inside; 15 rows tall; drag edge)      │ │ Schedule · Run now    │
│18 └─────────────────────────────────────────────────┘ │                       │
│20  Region   Total        ← ordinary cells             │ (pivot / chart editors│
│21  AMER     =SUM(…)         [floating chart ▭]        │  open here too)       │
├───────────────────────────────────────────────────────┴───────────────────────┤
│ + ≡ │ Sheet1 │ Orders │ Pivot 1 │                 Sum 4.2M · Avg 1.2K · Count 3│
│                                   Data as of 13:05 · Orders 98,412,331 rows   │
└───────────────────────────────────────────────────────────────────────────────┘
```

- **Menus:** File (New, Open, Make a copy, Import, Export, Version history, Move to trash), Edit, View (freeze,
  gridlines, formula bar, zoom), Insert (Connected table, Pivot table, Chart, rows/columns, Function, Sheet), Format,
  **Data** (Refresh, Refresh all, Refresh settings, Data connections panel, Filter, Sort, Explode table), Help.
  Every menu item has its keyboard shortcut. Alt-key sequences follow Google/Excel.
- **Toolbar:** one row of icons, as in Google Sheets. Columns, History and Trash leave the header (they move to Data
  and File).
- **Name box:** editable. Typing `B5`, `A1:D20`, a sheet-qualified ref, or a table name (`Orders`) jumps there.
  A dropdown lists the tables, pivots and named ranges.
- **Formula bar:** always visible, one per workbook. On a table header it edits that calculated column's formula,
  as today's data-tab bar does.
- **Sheet tabs at the bottom**, with a `+` button and an all-sheets list (Google/Excel).
- **Status bar:** selection stats (Sum/Avg/Count, served by `summary` for table ranges); the selected table's
  **"Data as of …" and row count** (Row Zero puts this bottom right); and the S4 refresh state.
- **Right side panel** with one slot, which holds the Connected table / Pivot / Chart / Data connections / Version
  history panes. This replaces today's tab-filling panes.

### 4.2 Connected table (replaces the data tab)

- **Insert.** Insert > Connected table opens the current `OpenSourceDialog` (catalog table, dataset, saved query,
  SQL; same permissions). The table is placed at the selected cell.
- **Placement.** A **fixed footprint**: default 15 data rows plus a header row, a caption row with name, source and
  row count, and as many columns as the source has, up to the 500-column cap. Drag the bottom or right edge to
  resize. It **scrolls inside**, using today's `ServerWindowSource`, seek, deep-jump and edge endpoints.
- **Other content.** Cells may sit anywhere outside the footprint. Inserting rows or columns above or left of a table
  moves it, like any anchored object. An edit that would overlap a table is refused with a plain message, as Excel
  does for spills.
- **Header.** Per-column ▾ menus reuse `ColumnMenu`: sort, filter, format, hide, rename. Filters show as chips in the
  caption row.
- **Calculated column.** Type a formula in the column immediately right of the table (Row Zero), or use the header
  menu. It compiles to SQL exactly as today (`compile_tab`), so it works on all 98M rows.
- **Formulas around it.** `=SUM(Orders[Amount])` and `XLOOKUP(…, Orders[Key], …)` keep using **lift**. Point mode
  writes `Orders[Amount]` when you click a header. A `~Orders[Amount]` (filtered rows only) form is a later
  option, not in scope here.
- **"Fill sheet" display.** A table may also fill the whole sheet. This is today's data-tab look, but inside the
  same shell, for people who want one big table per sheet. Migrated data tabs open this way (§5.3).
- **Extract.** "Extract to cells" (Data menu, or right-click) copies a result of at most 100k cells into ordinary
  cells, once or on refresh. **Explode** breaks the link (Row Zero). This uses the S4 import's write path.
- **Configuration and refresh** live in the side panel: source, columns, filters, refresh mode, schedule, Run now,
  last run. This is the S4 F1 content, re-homed.

### 4.3 Pivot table (output in cells)

- **Insert.** Insert > Pivot table, or right-click a table > Pivot. Choose a new sheet or the selected cell
  (Google/Excel).
- **Editor.** A right side panel: a fields list plus Rows, Columns, Values and Filters, with Add buttons and drag.
  This reuses today's `FieldList` and zone components, re-laid out vertically for a ~320 px panel.
- **Output.** Written into **grid cells** at the anchor cell, with the cross-tab layout already built:
  - **Server side.** The server runs today's viz SQL, lays out the cross-tab and writes the values into the IronCalc
    model as a **read-only pivot range**, so `=C7` and `=GETPIVOTDATA`-style references work and charts can use the
    range.
  - **Cap.** 50k output cells (Google caps a connected pivot at 100–200k rows). Above the cap, the panel says
    "Too many cells; add a filter".
  - **Updates.** The output refreshes when its source refreshes.
- **Cells.** Pivot cells show as styled values; the formula bar shows "Pivot table (read-only)". Double-click a
  value drills through into a new sheet with a filtered table (today's `viz/drill`).

### 4.4 Charts (floating)

- **Insert and placement.** Insert > Chart creates an object anchored to a cell with a pixel size, that moves and
  sizes with cells (Excel default). Drag and resize it like any object.
- **Editor.** The side panel reuses the `ChartPane` editor.
- **Sources:** a table, a pivot range, or a cell range (all already supported).
- **Other places.** "Move to own sheet" gives a chart sheet. Save to dashboard stays.

---

## 5. Mapping current model and API to the target

### 5.1 Keep **[Proposal]**

| Area | Keep as is | Notes |
|---|---|---|
| Window sessions, seek, deep index, count, summary, edge, personal refresh | yes | Keyed by **source id** instead of tab id (§5.2) |
| Calculated columns, `compile_row` / `compile_tab`, function registry | yes | Only the place where a calculated column is typed moves |
| Server IronCalc, cell ops, inverse ops, shift, series, whitelist | yes | Extend the shift rules to move object anchors |
| Lift (`Orders[Col]` from cells) | yes | Table names become workbook-unique (they already are, as tab names) |
| Masks, permissions, audit, ETag/If-Match, versions | yes | |
| Viz run (pivot and chart SQL), drill, dashboard cards | yes | Add a server-side pivot layout step (§4.3) |
| S4 refresh points, schedules, import, export, writers | yes | Re-keyed (§6) |
| Glide fork, `SheetTabGrid`, `FormulaEditor`, clipboard, `ColumnMenu`, `FieldList`, chart editor | yes | Re-composed into one shell |

### 5.2 Change **[Proposal]**

**Document schema v3.** Every tab becomes `kind: "sheet"`, with cells as today plus an **objects** list.
(On the wire today's documents are `schema: 1`, so "v3" is written `schema: 2`; a migrated tab's key becomes the
object id and its host sheet gets a fresh key — see the G2 plan.)

```jsonc
// tab
{ "id": "t_…", "name": "Sheet1", "kind": "sheet", "content": "sha256:…",
  "objects": [
    { "id": "s_orders", "type": "table",  "name": "Orders",
      "anchor": { "r": 0, "c": 0 }, "size": { "rows": 15, "cols": null }, "fill_sheet": false,
      "source": { /* today's TabSource */ }, "columns": [], "order": [], "sort": [], "filters": [],
      "calculated": [], "frozen": { "columns": 1 } },
    { "id": "p_1", "type": "pivot", "name": "Pivot 1", "anchor": { "r": 19, "c": 0 },
      "viz": { /* today's SheetViz with viz_type=pivot */ } },
    { "id": "v_1", "type": "chart", "anchor": { "r": 19, "c": 6 }, "px": { "w": 480, "h": 300 },
      "viz": { /* today's SheetViz */ } } ] }
```

- **Object ids.** A table object's `id` is the old data tab's id, which becomes the source id. Pivot and chart
  objects keep their old tab ids too.
- **Overlaps.** Footprints may not overlap each other or filled cells. The server checks this on every op.

**API changes:**

- **Session routes.** `…/tabs/{tab}/open|window|count|summary|edge|refresh|viz/*` stay. In v3 the `{tab}`
  segment accepts an **object id**, since migrated objects keep their tab ids, so the paths need no new names now.
  Renaming the segment to `{src}` later is optional.
- **New cell ops:**
  - `object_insert`, `object_move`, `object_resize`, `object_delete`, `object_update` (for table settings and
    viz);
  - `extract` and `explode`.
  - All of them go through the existing `POST …/cells` with inverse ops, so undo works across cells and objects
    alike.
- **Open response.** `open` on a sheet returns the snapshot plus each object's header (columns, `data_as_of`,
  `pinned`). The windows load lazily.
- **Retired after migration.** `TabKind::Data|Pivot|Chart` is accepted on read for one release and written as v3.

### 5.3 Migration (v2 → v3, on read and on first save)

| Old tab | New sheet |
|---|---|
| Data tab "Orders" | Sheet "Orders" with one table object at A1, `fill_sheet: true` (looks like today) |
| Sheet tab | Same sheet, no objects |
| Pivot tab "Pivot 1" | Sheet "Pivot 1" with a pivot object at A1 |
| Chart tab | Sheet with one chart object at B2 (default 640 × 360 px) |

There is no data loss and the tab ids are kept. The version history keeps v2 documents, which are upgraded on
restore.

### 5.4 Frontend

**Replaced:**

- the header row (it becomes the menu bar and toolbar);
- the `TabStrip` position (it moves to the bottom);
- the separate data, pivot and chart panes (they become one `WorkbookGrid` and a `SidePanel`).

**New:**

- `MenuBar`;
- `Toolbar`;
- an editable `NameBox`;
- an `ObjectLayer`: absolutely positioned overlays on Glide's scroll space, using `getBounds` for anchors;
- `TableObject`: a nested Glide `DataEditor` bound to `ServerWindowSource`, row heights matched to the host grid;
- `ChartObject`;
- the `SidePanel` host.

**Render path for cells and objects.** Cells and pivot values come from IronCalc snapshots through the existing
`SheetCellSource`. A table footprint renders as empty host cells under its overlay, so keyboard navigation enters
the overlay at its edge.

---

## 6. Build vs embed **[Proposal]**

| Option | License | Size (npm unpacked) | 100M-row live table | Data-platform integration | Verdict |
|---|---|---|---|---|---|
| **Own UI on our Glide fork + server IronCalc (today's stack)** | MIT + MIT/Apache | 0 new dependencies | **Yes**: windowed `getCellContent`, already running on 10M-row perf data (S3 perf report) | Native (governance, lift, Trino) | **Recommended** |
| IronCalc React UI (`@ironcalc/workbook`) in the browser | MIT/Apache | ~960 KB UI + 2.3 MB WASM | No: in-memory, 1,048,576-row cap, no host callbacks, no tables/charts/pivots | Would need a second engine path and lose server governance | Use as a **UX reference** only |
| Univer | Apache core; pivots, charts, xlsx and collaboration are paid | Very large (engine-formula 43.7 MB) | Not documented; in-memory | Plugin work plus paid features | No (license cost, weight, and we'd still build the table object) |
| Fortune-sheet | MIT | — | No | — | No (slowing, unstable API) |
| AG Grid / Handsontable | Enterprise / proprietary | — | AG Enterprise yes | — | No (license) |

**Reasons:**

1. No open-source spreadsheet UI can host a live 100M-row table. All of them hold the whole sheet in memory (§2.4).
   Row Zero itself solves this with a server engine and viewport streaming, which is the design we already have.
2. Embedding a spreadsheet UI would mean two grids (theirs for cells, ours for tables) with inconsistent selection,
   keyboard and clipboard behaviour. That is worse than one Glide grid with overlays.
3. The cost of "feels like Excel" sits in the shell (menus, toolbar, name box, bottom tabs, side panel) and in
   function coverage. Both are cheap on our stack:
   - for the shell, `SheetTabGrid` already has the formula bar, point mode, fill handle and clipboard;
   - for coverage, widen the IronCalc whitelist for cell-only formulas.
4. **Re-check IronCalc** when 1.0 ships with Tables and host functions. The engine is already a dependency, so only
   the web UI question would reopen.

---

## 7. Impact on S4 **[Proposal]**

**One rule for S4 backend work:** store refresh points, schedules, stale state and export scope against the
**source id** (today's data-tab id). Never assume the id is a tab with `kind = data`.

| Task | Decision | Note |
|---|---|---|
| B1 contract | **Continue**; add a note that `{tab}` means "source id" | DTO names unchanged |
| B2 stale refs | Continue | Doc-level logic; works on objects after G2 by iterating objects |
| B3 refresh point, policy, migration | Continue | Key = source id (same value today) |
| B4 schedules | Continue | |
| B5 import parser | Continue | UI-independent |
| B6 import commit | Continue | Target = sheet cells at an anchor (default A1 of a new sheet); add an optional `anchor` field in B1 |
| B7 streaming, B8 writers, B9 export jobs | Continue | `scope: tab|selection` → add `object` later; no break |
| B10 dashboard/PDF charts, B11 settings/audit | Continue | |
| F5 print page, F6 admin settings | Continue | Not in the workbook shell |
| **F1** refresh status / settings / banner | **Pause** | Re-home into the status bar and side panel in G1/G3 |
| **F2** stale panel | **Pause the UI**; keep `docOps` logic | Becomes a side-panel pane |
| **F3** export menu | **Pause** | Becomes the File menu in G1 |
| **F4** import drop zone | **Pause the drop zone**; the preview dialog may continue | File > Import in G1 |
| **F7** polish, **E1** e2e, **D1** docs | **Pause** | Selectors and screenshots would be redone |
| L1 report | After the new plan | |

---

## 8. Phased plan **[Proposal]**

Sizes: **S** ≈ 1–2 bot-days, **M** ≈ 3–5, **L** ≈ 6–10. Each slice gets its own spec and plan (superpowers), an
OpenAPI contract first, then QA.

| Slice | Content | Who | Size | Depends on |
|---|---|---|---|---|
| **G0** | **Approved 2026-12-23 23:16 (owner, with §12 formatting added).** This proposal approved; schema v3 and object ops in OpenAPI; migration rules; design mock (static HTML) for owner sign-off | Lead | S | owner |
| **G1** | **Spreadsheet shell** on today's model: MenuBar, Toolbar, editable NameBox, one formula bar, bottom sheet tabs, status bar with "Data as of" and row count, right SidePanel host; pivot and chart editors moved into the side panel; S4 F1/F3/F4 UI re-homed (File > Import/Export, Data > Refresh) | Frontend (Sonnet) | L | G0 |
| **G2** | **Doc v3 backend**: objects, anchors, overlap checks, `object_*` ops with inverse ops, anchor shifting on row/column insert, v2→v3 migration, lift over table objects, open-response object headers | Backend (Sonnet; migration) | L | G0, S4-B1 |
| **G3** | **Connected table object**: ObjectLayer, TableObject (nested windowed grid), Insert > Connected table, resize/move, header menus, calc column by typing beside, Table side pane with refresh/schedule (S4 F1), `fill_sheet` mode | Frontend (Sonnet) + Backend DS | L | G1, G2 |
| **G4** | **Pivot into cells**: server pivot layout → read-only IronCalc range, cap, pivot side panel, drill on double-click | Backend DS + Frontend DS | M | G2, G3 |
| **G5** | **Floating charts**: ChartObject, drag/resize, side-panel editor, move to own sheet, dashboard save | Frontend DS | M | G1, G2 |
| **G6** | **Extract / Explode**, wider function whitelist (cell-only IronCalc functions with golden tests), keyboard map and menu shortcuts, polish, e2e, docs and screenshots (absorbs S4 F7/E1/D1) | DS bots + QA | M | G3–G5 |

**Order.**

- G1 and G2 run in parallel once G0 is approved.
- G3 is the long pole.
- Rough total: about 5–6 weeks at today's team size, one Rust build at a time.
- After G1 alone, the owner already sees a spreadsheet-looking product.

---

## 9. Open decisions for the owner (recommended default first)

| # | Decision | Recommended default |
|---|---|---|
| D1 | How a connected table appears | **Fixed-footprint live table at a cell** (Row Zero data table), plus "Extract to cells" for results ≤100k cells. Not spill-by-default |
| D2 | Keep a "one big table per sheet" look? | **Yes, as `fill_sheet` mode.** Migrated data tabs use it; new inserts default to the 15-row footprint |
| D3 | Pivot output | **Values written into cells (read-only range), editor in the right side panel.** 50k-cell cap |
| D4 | Embed IronCalc's web UI or Univer? | **No.** Own shell on the Glide fork; IronCalc stays the server engine; revisit at IronCalc 1.0 |
| D5 | S4 | **Continue S4 backend (B1–B11, F5, F6). Pause F1–F4 UI, F7, E1, D1** and fold them into G1/G3/G6 |
| D6 | Function coverage | **Open cell-only formulas to IronCalc's full set behind golden tests** (G6); the SQL path stays at 64 and grows on demand |
| D7 | Menu set | **Google-style menu bar + one-row toolbar** (File, Edit, View, Insert, Format, Data, Help), not an Excel ribbon |
| D8 | Formula syntax for tables | **Excel/Google structured refs `Orders[Amount]`** (already used by lift); no `~` filtered form in this phase |
| D9 | Sign-off before code | **Owner approves a clickable HTML mock (G0)** before G1 starts |

---

## 10. Risks

- **Overlay grid inside a grid** (G3): keyboard focus, selection across the edge, and copy/paste spanning cells and
  a table. Mitigation: a spike at the start of G3 with the nested `DataEditor`. The fallback is to render table
  cells directly in the host grid's `getCellContent`, with the table scrolling handled by the host.
- **Pivot range in IronCalc:** large pivots inflate the per-viewer model. Mitigation: the 50k-cell cap, and values
  only (no formulas).
- **Migration of saved docs and dashboards** that reference tab ids. Mitigation: ids are kept (§5.3).
- **Scope creep toward a full Excel clone.** Mitigation: G6 is the last slice in this redesign; collaboration,
  Python and write-back stay out of scope.

## 11. G3 spike result (2026-12-23) **[Fact]**

Spike `spike/sheets-g3-table` @ `18e01eeab` (not merged; report in `frontend/src/features/sheets-spike/SPIKE-REPORT.md`,
screenshots in `/tmp/spike-g3/`). 12M mock rows, 500-row windows, 80 ms latency, Playwright in headless Chromium.

- **Decision: A (overlay grid instance).** B (custom renderers) ties selection to screen position: after an inner
  scroll the selected cell is a different data row, ranges taller than the footprint can't be selected, a 3011-row
  copy came out as 6 wrong rows. **The §10 fallback to B is dropped.**
- A reuses the data-tab stack (ServerWindowSource, deep jump, async copy, ColumnMenu). Inner scroll costs about 2× B's
  main-thread time, no long frames; a 5,000,000 px fling reaches row ~1.79M with 4 window fetches.
- Changes to §5.4 / G3:
  - position overlays from the host scroller's offsets, not `getBounds` (which lags one wheel step);
  - the inner header height equals one host row; host selection clamps at the table footprint;
  - keyboard contract: arrows leave at data edges, ↓ at the bottom scrolls, Ctrl+↓ jumps to the last row, Esc
    leaves below, Tab leaves right;
  - acceptance adds frozen panes, zoom, wheel chaining at the table's ends, unmounting off-screen tables, point mode
    across the two grid instances, and a mixed cells+table copy rule.
- **G3 splits:** **G3a** object layer, table object, keyboard and clipboard bridge (~10 bot-days); **G3b** Insert,
  side pane, calculated column, `fill_sheet` (~3–5 days). G3 overall ~12–15 days, above the L estimate.

## 12. Excel-style cell formatting (owner request 2026-12-23) **[Proposal]**

The owner approved the G0 mock ("trông cũng okie") and asked for Excel-style formatting such as merged cells.

### 12.1 What exists today **[Fact]**

- `CellStyle` (`crates/egret-sheets/src/dto.rs:871`) holds only `num_fmt`, bold, italic, underline and a horizontal
  align. A sheet also keeps column widths, row heights and frozen panes.
- The S4 import (B5) keeps only the top-left value of a merged range and warns `merged_cells`. The S4 export (B8)
  writes values and number formats only.
- IronCalc, the server engine, already models fonts, fills, borders, alignment, wrap and merged cells. No engine
  work is needed, only our doc model, ops and UI.

### 12.2 Scope

**G7a — Format menu parity with Google Sheets (must).**

| Group | Items |
|---|---|
| Merge | Merge all, merge horizontally, merge vertically, unmerge |
| Borders | All, outer, inner, horizontal, vertical, top, bottom, left, right, none; colour; thin, medium, thick, dashed, dotted, double |
| Colours | Fill colour, text colour; a 10×6 palette plus custom hex; "Reset" |
| Font | Family (a short list of web-safe fonts), size, strikethrough (bold/italic/underline exist) |
| Alignment | Vertical top/middle/bottom; wrap, overflow, clip; text rotation is out of scope |
| Tools | Paint format (format painter), Clear formatting (Ctrl+\\), number format dialog with custom formats |
| Rows/cols | Resize, hide/unhide, fit to data (widths and heights already exist in the doc) |

**G7b — conditional formatting and round-trip (should).**

- Conditional formatting: single-colour rules (greater than, between, text contains, empty, custom formula) and
  2- or 3-point colour scales, managed in a side panel.
- XLSX import keeps styles and merges instead of warning; XLSX export writes them. Unsupported features (rotation,
  themes, rich text inside a cell) are flattened and listed in the import warnings, as today.
- Alternating colours on a plain range.

### 12.3 Rules

- **Merge keeps the top-left value.** Merging cells that hold other values asks first ("Merging keeps only the
  upper-left value"), like Excel and Google Sheets. A formula pointing at a hidden cell of a merge reads empty.
- **No merge across or inside a connected table or a pivot range.** The ops answer 409 naming the object; the menu
  item is disabled with a tooltip. Fill, font and border styles on a table or pivot range are allowed and saved on
  the object (G3/G4), not on the cells under it.
- **Selection and navigation** treat a merge as one cell: clicking any part selects the whole area, arrows step over
  it, and the name box shows the top-left address.
- **Row/column insert or delete** grows, shrinks or removes merges the way Excel does; undo restores them.
- **Styles stay deduplicated.** `CellStyle` gains `font`, `size`, `color`, `fill`, `strike`, `v`, `wrap` and
  `borders {top,right,bottom,left: {style,color}|null}`; the sheet gains `merges: Vec<CellRange>`. New ops:
  `set_style {range, patch}` (only the given fields change; implemented by extending today's `format` op and
  `StylePatch`), `borders {range, preset, side}`, `merge {range, mode}`, `unmerge {range}`, each with its
  inverse op for undo. Visual styles are not sent to IronCalc (values do not depend on them); see the G7a plan. A style patch over 100k cells is refused like other large ops.
- Viewers without `sheet:write` see the formatting but every Format item is disabled.

### 12.4 Slices

| Slice | Content | Who | Size | Depends on |
|---|---|---|---|---|
| **G7a-BE** | `CellStyle` fields, `merges`, `set_style`/`merge`/`unmerge` ops with inverses, overlap rules with objects (stubbed until G2), IronCalc mapping, OpenAPI | Backend DS | M | G0; can start now on today's sheet tabs |
| **G7a-FE** | Format menu and toolbar groups (merge, borders, fill/text colour, font, align, wrap, paint format, clear), merged-cell rendering and selection in the Glide fork | Frontend DS | M | G1 shell, G7a-BE contract |
| **G7b** | Conditional formatting, alternating colours, XLSX style/merge round-trip in import and export | Backend DS 2 + Frontend DS | M | G7a, S4 B5/B8 merged |

**Order.** G7a-BE runs now, beside G2. G7a-FE starts when the G1 toolbar exists. G7b comes after G6 unless the owner
pulls it forward. This adds about 2 weeks of bot time to §8; with parallel slices the end date moves about 1 week.

### 12.5 Decision

| # | Decision | Recommended default |
|---|---|---|
| D10 | Formatting scope | **G7a now (Google-Sheets Format menu parity incl. merge and borders), G7b (conditional formatting, XLSX round-trip) after G6** |
