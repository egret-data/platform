# Egret Sheets: product design

Status: Provisionally approved by Hoang Quoc Viet on 2026-12-12 (to be revisited before R5 starts and after the S0 spike). Written by Egret PO. Owner decisions 2026-12-12: the feature lives in Explore; the name is **Sheets** (product name "Egret Sheets"); write-back (input columns and Publish) is moved out of v1 to a later phase. Roadmap phase R5 (see `docs/en/plans/2026-12-11-product-roadmap.md` §3a).
Reference product: Row Zero (rowzero.com, docs and pricing read 2026-12-12). Facts about Row Zero are from those pages; everything else here is a proposal.

## 1. Problem

Business users and analysts think in spreadsheets. Today in Egret they run a query or open a dashboard, press **Export**, and finish the work in Excel. From that moment:

- the data is a stale copy on a laptop, with no refresh;
- row filters and column masks no longer apply, and nobody knows who has the file;
- the numbers they type (targets, mappings, corrections, forecasts) never come back to the lakehouse, so DE rebuilds them by hand from emailed files.

Egret Sheets is a spreadsheet that lives inside Egret, reads governed lakehouse data at any size, refreshes itself, and can write approved results back. The user gets the spreadsheet they know. The company keeps one permission model and one audit trail.

## 2. Who it is for

| Role | Main job in Sheets |
|---|---|
| Biz user | Open a table someone shared, filter, pivot, chart, type in targets or comments, share with the team. Never writes SQL. |
| DA | Start from a SQL Lab result or a dataset, add calculated columns and pivots, hand a live sheet to biz users instead of a CSV. |
| DE | Receive mapping and input tables written back through a reviewed, typed path instead of emailed Excel files. |
| DG | Know that every sheet obeys masks and row filters, that exports are controlled, and that every open, refresh, export and write is audited. |
| Developer / admin | Turn the feature on, set limits, see usage. |

## 3. Product principles

1. **It feels like a spreadsheet.** Excel shortcuts, Excel function names, copy and paste to and from Excel and Google Sheets, undo everywhere. A biz user needs no training for the basics.
2. **Size is invisible.** A 10-row table and a 100-million-row table open the same way and scroll the same way. The user is never asked to "add a LIMIT".
3. **Governance is automatic, not a setting.** Every person sees only the rows and columns they may see, even in a sheet someone else built. Sharing a sheet never shares data beyond the viewer's own rights.
4. **Always say how fresh the data is.** Every data tab shows "Data as of …" and the source it came from.
5. **Nothing is lost.** Autosave, version history, restore, trash.
6. **Plain words.** Errors say what happened and what to do, in the user's terms, never an engine message or an internal code.
7. **Polished before wide.** A smaller feature set that is complete, documented and tested beats a long list of half-done features (owner rule, 2026-12-11).

## 4. Concepts

- **Workbook**: a saved file in a workspace. Has a name, an owner, tabs, sharing, versions. Lives in Explore next to SQL Lab, Charts and Dashboards, and appears in **Shared objects**.
- **Data tab**: a tab linked to a source: a catalog table, a dataset, a saved query or a SQL statement. Source columns are read-only and come from the engine. The user can add:
  - **calculated columns**: one formula per column, applied to every row (`=[Revenue] - [Cost]`);
  - **input columns**: typed cells the user fills in by hand, kept against the row's key so they survive refreshes (see §6.6);
  - sort, filters, column hide and reorder, number formats.
- **Sheet tab**: a normal grid of cells (A1, B2, …) for inputs, assumptions, small lookup tables and summary formulas. Size limit (proposal): 200,000 non-empty cells per workbook.
- **Pivot**: a pivot table built from a data tab, computed by the engine.
- **Chart**: a chart built from a data tab, a pivot or a cell range, using Explore's chart components.
- **Refresh**: re-reading a data tab's source. Manual, on open, or scheduled.
- **Publish (write-back)**: writing a tab or its input columns to a lakehouse table through a reviewed path.

## 5. Main user flows

### 5.1 Open data as a sheet (biz user, DA)

Entry points, all with one click:

- **Explore → Sheets → New workbook → pick a table, dataset or saved query** (searchable picker that shows only what the user may read);
- **Open in Sheets** on a SQL Lab result, a dataset page, a catalog table page and a dashboard chart's "View data";
- drag an XLSX or CSV file onto the Sheets page (import, §6.8).

The data tab opens to the first screen in under 2 seconds whatever the table size (target to validate in the spike). The status line shows: source name, total row count (or "counting…"), "Data as of 07:30, 12 Dec", and whether masks or row filters are applied to the user ("Some columns are masked for you. Why?" links to **Explain access**).

### 5.2 Shape and calculate (DA)

Sort, filter (by value list, condition, or text search), hide, reorder, freeze, format, add a calculated column. Every operation runs on the engine over all rows, not only the loaded window, and the row count updates. Formula autocomplete shows function names, column names in `[ ]`, and a one-line help for each function.

### 5.3 Summarise (DA, biz user)

Select a data tab, **Insert → Pivot**: drag fields to Rows, Columns, Values, Filters. Totals and subtotals, value as % of row/column/total, date grouping (day, week, month, quarter, year). Double-click a pivot cell to open the matching rows in a new data tab ("drill-through"). **Insert → Chart** from a pivot or range.

### 5.4 Share (DA → biz users)

**Share**: add users or groups as Viewer, Editor or Owner. Each viewer sees the same sheet layout over **their own** data rights; a row a viewer may not see is simply not there, and a masked column shows masked values. The share dialog says this in one line. A copy-link button gives a link that only works for people in the workspace who were shared.

### 5.5 Keep it fresh (biz user)

**Refresh** button on every data tab; option "Refresh when opened"; **Schedule refresh** (hourly, daily at a time, weekly; in the workspace time zone) runs as a Workflow under the owner's identity and the result is shown to each viewer under their own rights. A failed scheduled refresh shows a banner on the workbook and notifies the owner through the workspace notification channels.

### 5.6 Type data in and send it back (biz user → DE): LATER, not in v1

A DE or DA prepares a data tab with **input columns** (for example *Target 2027*, *Mapped category*, *Comment*), sets their type and allowed values, and links the tab to a **target table**. Biz users fill in the cells. **Publish** shows a preview: rows added, changed, removed, and any validation errors in plain words. On confirm the write goes through WAP: staged, validated, then committed. A protected target table requires an approval (reuses dbt Studio's change-request and review flow). The target table records who published, when, and from which workbook version.

## 6. Features with acceptance criteria

Each feature below must also pass the polish checklist (8 groups: role UX, loading/empty/error states, plain-word errors, light and dark themes and 768/390 px and keyboard, permissions enforced on the server, no mock or 501 with e2e, docs and screenshots, KI with a PO sign-off report).

### 6.1 Workbook basics

- As a user I can create, rename, duplicate, move to trash, restore and permanently delete a workbook.
- Autosave within 2 seconds of a change; the title bar shows "Saved" / "Saving…" / "Not saved: reconnecting".
- Version history lists saved versions with author and time; I can preview and restore one; restore creates a new version (nothing is overwritten).
- Undo/redo covers every edit in the session, including formula, format, sort, filter, pivot and chart changes.
- AC: closing the browser mid-edit and reopening shows every change made more than 2 seconds before closing.

### 6.2 Grid and data tabs

- Virtual scrolling at 60 fps on a 100M-row source; jump to first/last row; row numbers; frozen header.
- Sort, filter and search apply to all rows on the engine; the row count reflects them.
- Column menu: sort, filter, hide, freeze, format (number, %, currency, date, text), width, rename the display label (not the source).
- Copy a selection to the clipboard as TSV and HTML (pastes cleanly into Excel and Google Sheets); paste from them into sheet tabs and input columns.
- Selection summary in the status bar: count, sum, average, min, max (computed on the engine for whole-column selections).
- AC: on a 100M-row table, sorting by a column and jumping to the last row shows the right rows; the count matches a `SELECT count(*)` with the same filter.

### 6.3 Formulas

- Excel function names and argument order. v1 set: about 120 functions covering math (SUM, ROUND, ABS, …), logic (IF, IFS, AND, OR, IFERROR, …), text (LEFT, CONCAT, TEXT, TRIM, SUBSTITUTE, …), date (DATE, EOMONTH, DATEDIF, WEEKDAY, …), lookup (XLOOKUP, VLOOKUP, INDEX, MATCH), aggregates (SUMIFS, COUNTIFS, AVERAGEIFS, …). The exact list is published in the docs and every listed function has a test against Excel's result.
- Column formulas on data tabs use column names (`=[Revenue] * 1.1`) and run on the engine over all rows. Cell formulas on sheet tabs use A1 references and can reference data tabs with aggregates (`=SUMIFS(Sales[Revenue], Sales[Region], B2)`).
- Errors use Excel's codes (`#DIV/0!`, `#N/A`, `#VALUE!`, `#REF!`, `#NAME?`) and hovering shows one plain sentence ("Division by zero in row 1,204: Cost is 0").
- An unsupported Excel function shows `#NAME?` with "Egret does not support FUNCNAME yet" and a link to the list.
- AC: the published function list passes its parity tests; a calculated column on 10M rows completes in under 10 seconds on the reference install (target, validated in the spike).

### 6.4 Pivots and charts

- Pivot as in §5.3, computed on the engine; changing a field updates in under 5 seconds on 10M rows (target).
- Charts reuse Explore's chart types and editor; a chart stays linked and updates on refresh.
- **Save to dashboard**: a sheet chart can be added to a dashboard (it keeps the viewer's rights there too). Proposed for the same phase as charts; drop to Later if it threatens quality.
- AC: a pivot's grand total equals the sum of the source column with the same filters.

### 6.5 Sharing and permissions

New workspace permissions (names follow the existing `area:verb` style):

| Permission | Allows | `ws_viewer` | `ws_editor` | `ws_admin` |
|---|---|---|---|---|
| `sheet:read` | Open workbooks shared with me | yes | yes | yes |
| `sheet:write` | Create and edit workbooks | no | yes | yes |
| `sheet:export` | Download CSV/XLSX | no | yes | yes |
| `sheet:publish` | LATER, with write-back: publish to a lakehouse table (also needs write on the table) | no | no | yes |

- Sharing per workbook: Owner, Editor, Viewer; users and groups; enforced by Cedar on the server.
- Every read of source data runs under the **viewer's** engine identity, so masks and row filters always apply. Calculated columns over a masked column return masked or null values, never the clear value.
- Opening a workbook whose source the viewer cannot read shows "You do not have access to *sales.orders*. Ask for access" with the existing **Access requests** flow, not an empty grid.
- AC: two users with different row filters open the same shared workbook and each sees only their rows; the e2e test proves it.

### 6.6 Input columns (LATER, not in v1)

- Defined by a workbook Editor: name, type (text, number, date, boolean, choice list), required or not, default value.
- Need a **row key** (one or more source columns that are unique). The sheet checks uniqueness when the column is added and says which key values repeat if it is not.
- Values are kept per key, so they stay on the right row after refresh, sort and filter. A key that disappears from the source moves its input to a "No longer in source" list instead of losing it.
- Validation shows in the cell (red corner and a plain sentence) as the user types.
- AC: refresh after the source gained and lost rows keeps every input on its key and lists the orphaned ones.

### 6.7 Refresh

- As §5.5. "Data as of" is always visible. Refreshing never loses calculated columns, input columns, formats or pivots.
- If a source column was renamed or removed, the sheet keeps working where it can and lists the broken formulas with a "Fix" action, instead of failing the whole tab.
- AC: a schedule set to 08:00 workspace time runs at 08:00, and its result and any failure are visible on the workbook.

### 6.8 Import and export

- Import XLSX or CSV (up to a size limit set by the admin, default 100 MB) into a sheet tab. Importing straight to a lakehouse table comes later with write-back. Types are detected and shown for confirmation before import.
- Formatting is kept on import and export (owner decision 2026-12-21): number formats, fonts (bold, italic, colour), fills, borders, alignment, wrap, merged cells, column widths, row heights, hidden rows and columns, frozen panes and conditional formatting. Charts, pivots, macros and images are not kept; the import report lists what was dropped.
- Export the current tab or a selection as CSV or XLSX, with `sheet:export`. Masked values stay masked. Each export is audited with row count. Admin can cap exported rows (default 1,000,000).
- AC: an XLSX with dates, decimals and Vietnamese text imports with the right types and characters.
- AC: an XLSX with number formats, bold, fills, borders, merged cells and a conditional format imports looking the same, and exporting it again and opening it in Excel shows the same formatting.

### 6.9 Publish (write-back) (LATER, not in v1)

- As §5.6. Modes: create a new table, append, or upsert by key; overwrite is not offered in v1.
- Goes through WAP; the preview shows counts and the first changed rows; nothing is written if validation fails.
- Protected targets need an approver; the approval request links back to the workbook version.
- Every publish is audited (who, when, workbook and version, rows written, target snapshot id).
- AC: a failed validation writes zero rows; an approved publish creates exactly one Iceberg snapshot that the audit entry names.

### 6.10 Collaboration (v1)

- One editor at a time per workbook. Others see "Lan is editing" and a live view; **Ask to edit** notifies the editor; the owner can **Take over**.
- Comments on cells and rows, with @mention notifications.
- Real-time co-editing is Later (§9).

### 6.11 Admin

- Feature switch per workspace, limits (rows per data tab shown, cells per workbook, import size, export rows), usage list (workbooks, owners, last opened, schedules).
- Engine choice per data tab follows the source's connection; no new engine.

### 6.12 Audit

Audited events: open, refresh (manual and scheduled), export, import, share change, publish, delete and restore. Each in the existing audit log with workbook id and version.

## 7. Quality targets (to confirm in the spike)

| Measure | Target |
|---|---|
| First screen of a data tab, any size | < 2 s |
| Scroll | 60 fps, no blank rows held longer than 300 ms |
| Sort or filter on 100M rows | < 10 s, with progress and Cancel |
| Calculated column on 10M rows | < 10 s |
| Pivot change on 10M rows | < 5 s |
| Autosave | < 2 s after an edit |

Every operation longer than 1 second shows progress and can be cancelled.

## 8. Phased delivery

Each phase ships complete (feature, e2e, docs per role, screenshots) before the next starts.

| Phase | Content | Exit |
|---|---|---|
| S0 Spike (Lead, during R3/R4 when a bot is idle) | Formula engine choice (translate to SQL vs. embedded engine on cached results), paging and cache model, how per-viewer rights meet caching, prototype on 100M rows | Short design doc with measurements; PO approves |
| S1 Workbook and data tabs | §6.1, §6.2, §6.5 (read and share), §6.12, Open in Sheets entry points | Biz user opens a shared live table with correct rights |
| S2 Formulas and sheet tabs | §6.3, sheet tabs, copy/paste | Function list published and tested |
| S3 Pivot and chart | §6.4 | Pivot totals proven against SQL |
| S4 Refresh, import, export | §6.7, §6.8 | Schedules and exports audited |
| S5 Collaboration | §6.10 (one editor at a time, comments and mentions) | Two users work on one workbook without losing an edit |
| Later: write-back | §6.6 input columns, §6.9 publish, import to a table | Reviewed write-back e2e |

## 9. Out of scope for v1 (Later)

Write-back (input columns, publish, import to a table; decided 2026-12-12), Python cells (later through the Data Apps runtime), real-time co-editing, AI assistant (roadmap-wide out of scope), macros and VBA, XLSX charts, pivots and images (formatting is kept, §6.8), external sharing outside the workspace, alerts on a cell value, mobile editing (390 px is view-only).

## 10. Decisions

- 2026-12-12, owner: Sheets lives in Explore, next to SQL Lab, Charts and Dashboards. Menu label **Sheets**; docs and README call it "Egret Sheets".
- 2026-12-12, owner: write-back is not in v1; it is the first phase after v1.
