# R5 Egret Sheets — S2: formulas, sheet tabs, copy/paste

Date: 2026-12-22. Status: **draft for the owner** (Egret Lead). Open decisions in §12.
Inputs: product design `2026-12-12-egret-sheets-product-design.md` (§3, §4, §6.2 copy/paste, §6.3, §7, §8 row S2),
technical research `2026-12-21-r5-sheets-technical-research.md` (§3 decision 1, §5), frontend research
`2026-12-21-r5-sheets-frontend-research.md` (§2.2–§2.6), S0 design and report
(`2026-12-21-r5-sheets-s0-design.md`, `docs/en/reviews/2026-12-22-r5-sheets-s0-report.md`, raw results
`spikes/r5-sheets/results/formula.md` on `spike/r5-sheets-s0`), S1 spec `2026-12-22-r5-sheets-s1-design.md`.
S1 code this builds on (not merged yet): backend `feat/r5-sheets-s1-be` @ `8c13faf67` (crate `egret-sheets`),
frontend `feat/r5-sheets-s1-fe` @ `023f013da` (`frontend/src/components/sheets/**`, vendored Glide fork).
S2 starts on `main` **after both S1 branches merge**; until then S2 branches are cut from `feat/r5-sheets-s1-fe`
(which contains the backend tip) and rebased when S1 lands.

## 1. Goal and exit

A user writes Excel formulas in Egret:

- on a **data tab**, as **calculated columns** (`=[@Revenue]-[@Cost]`) that run on the engine over all rows, as the
  viewer, and can be sorted, filtered and summed like source columns;
- on a **sheet tab** (A1 grid for inputs, assumptions and summaries), as **cell formulas** that can aggregate or look
  up data-tab columns (`=SUMIFS(Sales[Revenue], Sales[Region], B2)`), each viewer seeing results over their own rows;
- and copies and pastes between Egret, Excel, Google Sheets and LibreOffice with values, formats and (inside Egret)
  formulas kept.

**Exit (product §8 S2): "Function list published and tested".** Concretely:

1. The function list in §8 is published in `egret-data/docs` (page generated from the Rust registry, §8.3).
2. Every listed function passes its golden parity cases on every path it is listed for (data tab = Trino SQL,
   sheet tab = IronCalc), with a CI test that fails if a registered function lacks cases.
3. E2E: two users with different row filters open one shared workbook; the same sheet-tab `SUMIFS` cell shows each
   their own total; a calculated column over a masked column shows masked/NULL, never the clear value.
4. E2E: a range copied from a real Excel and a real Google Sheets clipboard fixture pastes into a sheet tab with
   numbers, dates and text intact; a copy inside Egret keeps formulas with shifted references.

## 2. In and out of scope

| In S2 | Not in S2 (phase) |
|---|---|
| Formula parser, function registry, 64 functions (§8) on both paths where listed | Functions beyond §8 (≈120 target; later batches) |
| Calculated columns on data tabs: add, edit, rename, delete, reorder, format; sort/filter/summary/edge over them | Pivots, charts (S3) |
| Lookups from a data tab to another data tab on the same database (XLOOKUP, VLOOKUP, INDEX+MATCH) | Cross-database lookups (refused with a plain message) |
| Sheet tabs: create, rename, duplicate, delete, reorder; A1 grid up to 100,000 × 702 (A–ZZ); 200,000 non-empty cells per workbook | Import XLSX/CSV, export (S4) |
| Cell editing: Enter/Edit/Point modes, type-to-replace, F2, F4, Ctrl+Enter, Alt+Enter, Delete/Backspace | Find/Replace (S3 batch), comments, edit lease (S5) |
| Formula bar editable, function autocomplete + argument tooltip, coloured references | Value autocomplete, Ctrl+`, Ctrl+' (P1) |
| Fill handle (series rules, double-click), Ctrl+D / Ctrl+R | Auto Fill Options, Flash Fill (P1/P2) |
| Insert/delete rows and columns on sheet tabs with reference adjustment | Merge, borders, fills, colours, conditional formatting, validation (decision O4) |
| Sheet-tab formats: Excel number format codes (Ctrl+Shift+1…6, Format menu), bold/italic/underline, horizontal alignment, column width, row height, freeze | XLSX style round-trip (S4) |
| Clipboard: copy/cut/paste in sheet tabs, Ctrl+Shift+V values only, one cell → fills selection, marquee; paste from Excel/Sheets/LibreOffice HTML and TSV | Paste Special dialog (P1); paste into data tabs (read-only) |
| Cross-tab references between sheet tabs (`Inputs!B2`) | Defined names, `INDIRECT`, `OFFSET`, dynamic arrays/spill |
| Undo/redo over every S2 edit (cell ops, calculated columns, tab ops) | Real-time co-editing |

## 3. Decisions (Lead, with reasons)

| # | Decision | Reason |
|---|---|---|
| S2-1 | Two evaluators, one grammar: data tabs compile to Trino SQL (crate `egret-sheets-formula`), sheet tabs evaluate in `ironcalc_base` 0.9.1 on the server. Both parse with IronCalc's English parser | D1/D2 approved 2026-12-21; S0 proved the parser and 286/286 parity |
| S2-2 | The **function registry** (`egret_sheets_formula::registry`) is the single source of truth: name, category, syntax, argument docs, paths (`data`, `sheet`), Excel notes. The functions endpoint, the published docs page, autocomplete and the "#NAME?" whitelist all read it | Exit criterion is "list published and tested"; one list cannot drift |
| S2-3 | Sheet tabs evaluate **only registered functions**. A formula with any other function (even one IronCalc knows) shows `#NAME?` "Egret does not support FUNCNAME yet" | Product §6.3; the published list is the truth; also the security whitelist (§10) |
| S2-4 | Data-tab errors travel in a **separate error column** per calculated column (`v`, `e`), not in-band sentinels | S0 limitation 1: NaN/sentinel text collided with data and broke propagation |
| S2-5 | Sheet values are **computed per viewer at open/edit and never stored** (no DB, no audit, no cross-viewer cache). Only inputs (literals and formula text), styles and sizes are stored | D2 and owner Q3 |
| S2-6 | Sheet-tab references to data tabs are **lifted** to SQL as the viewer: each data-tab aggregate/lookup sub-expression is rewritten to a hidden cell whose value the server fills from one batched scan per data tab per round (§6.4) | Keeps IronCalc unaware of the engine; one scan per tab, not per cell |
| S2-7 | Sheet content lives outside the workbook doc, in `sheets.tab_contents`, **content-addressed** (sha256 of canonical JSON). The doc's sheet tab holds `content: "sha256:…"`; unchanged tabs share one row across versions | 200k cells would blow the 1 MB doc cap and 200 versions × MBs per workbook |
| S2-8 | Cell edits go through an **ops endpoint** (`POST …/cells`), not whole-doc PUT. The server applies ops to IronCalc, returns changed values and the **inverse ops** (undo = apply inverse). Same `If-Match: <rev>` and 60 s coalescing as S1 PUT | Small payloads at typing speed; undo that is correct by construction; one place for ref shifting |
| S2-9 | Reference shifting (copy/paste, fill, Ctrl+D/R, Ctrl+Enter, cut, insert/delete rows/cols, tab rename) is done **on the server** with IronCalc (`extend_to`, `extend_copied_value`, `move_cell_value_to_area`, `insert_rows`, `delete_columns`, …). Fill series rules (numbers, dates, Mon…Sun, Jan…Dec, `Item1`, `Q1…Q4`) live in Rust next to it | One implementation with Excel semantics; the browser never rewrites formulas |
| S2-10 | Sheet-tab **display text is formatted on the server** (IronCalc number formatter); cells carry raw `v` and formatted `f`. Data tabs keep S1 client formatting | No Excel format-code engine in TypeScript; display matches Excel codes |
| S2-11 | Recalculation runs on the server only in S2 (decision O1). The browser shows the typed text immediately and the value when the response lands (target p95 < 300 ms end to end) | One source of truth; per-viewer data refs need the server anyway |
| S2-12 | Data-tab calculated columns that mix result types (`IF(x, 1, "a")`) are a compile error with a plain message; v1 data tabs keep one type per column | SQL needs a static type; predictable sort/filter |
| S2-13 | All literals in compiled SQL are **bound parameters**; identifiers come only from the resolved schema and are quoted with `q_ident`. Never splice formula text into SQL | S1-9; formula injection (§10) |
| S2-14 | Golden parity oracle: **LibreOffice headless in Docker** recalculates golden XLSX files; the TSV results are committed so CI needs no LibreOffice. `#hand` cases from Microsoft's function pages stay. Decision O3 adds an owner check in real Excel | S0 used IronCalc as oracle; S2 needs an independent one |
| S2-15 | Handler modules split by area so parallel tasks do not touch one file: `routes.rs` (mount only), `routes_workbook.rs` (S1 handlers moved), `routes_formula.rs`, `routes_cells.rs` | Backend tasks B5, B6, B7 run in parallel (plan) |

## 4. Formula language

### 4.1 Grammar and references

- Excel English syntax, `,` argument separator, `.` decimal point, operators `+ - * / ^ & = <> < <= > >= %`, unary
  minus, parentheses. Max formula length 8,192 chars, nesting depth 64, AST nodes 2,000.
- Data tab, this row: `[@Revenue]`. The short form `[Revenue]` inside a row formula means `[@Revenue]`
  (product §6.3 example).
- Whole column of a data tab: `Sales[Revenue]` — only inside an aggregate or lookup argument.
- Sheet tab: `A1`, `$A$1`, `A1:C9`, `A:A`, `1:1`, `Inputs!B2`, `'Q1 plan'!B2`.
- Names: a tab name is used as written; names with spaces or symbols are quoted `'Sales 2026'[Revenue]`. Column
  names inside `[ ]` escape `[`, `]`, `#`, `'` with a leading `'` (Excel rule). Tab names are unique
  case-insensitively, 1–31 chars, no `[ ] : * ? / \`, and may not start with `__` (reserved, §6.4).
- Renaming a tab or a calculated column rewrites every formula that refers to it (server, on save).

### 4.2 Values and Excel semantics kept on both paths

- Blank (source `NULL`, empty cell): `0` in arithmetic, `""` in `&`, FALSE in logic, equal to both `0` and `""` in
  comparisons.
- Text→number coercion in arithmetic follows Excel (`"3"+1 = 4`, `"a"+1 = #VALUE!`).
- Rounding half away from zero; `ROUND` negative digits; `DECIMAL(38,12)` with a DOUBLE path above 1e25 (S0).
- Dates are Excel serial days on sheet tabs; on data tabs `DATE` values are SQL `DATE`/`TIMESTAMP` and date
  arithmetic is in days. `TODAY()`/`NOW()` on data tabs = the session's read time in the workspace time zone, stable
  across windows of one session.
- Text positions are 1-based; `FIND` is case-sensitive, `SEARCH` is not and supports `*`, `?`, `~`.
- Criteria strings (`">10"`, `"<>x"`, `"=a*"`, `"east"`) follow Excel, case-insensitive, on both paths, including
  **row-dependent criteria** on data tabs (S0 compiled those as equality only; S2 parses the operator from the
  referenced value at run time with a `CASE` over the six operators and `LIKE` for wildcards).
- Errors: `#DIV/0!`, `#N/A`, `#VALUE!`, `#REF!`, `#NAME?`, `#NUM!`, plus IronCalc's `#CIRC!` for circular references
  on sheet tabs. Errors propagate as in Excel; `IFERROR`/`IFNA` catch them; `IF` only propagates the taken branch.

### 4.3 Data-tab compile model (`egret_sheets_formula::compile_tab`)

```rust
pub struct TabInput<'a> {
    pub source_sql: &'a str,                 // pinned source from egret-sheets (S1 source.rs)
    pub schema: &'a ColumnSchema,            // source columns
    pub calculated: &'a [CalcColumnDef],     // doc order
    pub lookups: &'a [LookupTabInput<'a>],   // other data tabs on the same database, same viewer
    pub now: NowContext,                     // session read time + workspace tz
}
pub struct CalcColumnDef { pub id: String, pub name: String, pub formula: String }
pub struct CompiledTab {
    pub sql: String,                          // SELECT source cols, calc v/e pairs FROM … LEFT JOIN …
    pub params: Vec<SqlParam>,                // bound literals, in order
    pub columns: Vec<CompiledColumn>,         // per calc column: id, ty, v_alias, e_alias, deps, masked_deps
    pub broken: Vec<BrokenColumn>,            // id, FormulaError (column still exists, every cell #REF!/#NAME?)
}
pub fn compile_tab(input: &TabInput, dialect: Dialect) -> CompiledTab;
```

- Calculated columns form a DAG by name; a cycle marks every column in it `broken` with "This formula refers to
  itself through …".
- Row functions → scalar SQL; whole-column aggregates (`SUM(Sales[Revenue])` in a row formula) → window aggregate
  `sum(x) OVER ()`; conditional aggregates → `GROUP BY` sub-select `LEFT JOIN`ed back (S0 Task 4b shape);
  lookups → `LEFT JOIN` with `row_number() = 1` over an explicit order column (S0).
- Each calculated column yields `"<id>__v"` (typed) and `"<id>__e"` (`varchar`, `NULL` = no error). The `e` value is
  `CODE` or `CODE|reason|arg` (for example `#DIV/0!|div_zero|Cost`); `egret-sheets` turns it into the cell's `m`
  sentence (§7.2). Engine text never reaches the user.
- A broken column does not fail the tab: its cells are `{"t":"e","v":"#REF!"}` and `ColumnMeta.error` explains it
  (product §6.7 spirit).
- Sort on a calculated column orders by `(e IS NOT NULL, v)` so errors sort after values and before blanks (Excel).
  Filters on a calculated column apply to `v`; a filter `is_error` is added for `e IS NOT NULL`.

### 4.4 Sheet-tab evaluation model (`egret-sheets::sheet`)

- One IronCalc `Model` per workbook holds every sheet tab plus a hidden sheet `__x` (state `veryHidden`).
- Built from `tab_contents` (inputs, styles, sizes) for a viewer session; cached in memory per
  `(workbook id, rev, viewer, session)` with an LRU cap (`sheets.model_cache_mb`, default 512) — never shared across
  viewers.
- Before a formula reaches IronCalc it is parsed and checked against the registry (S2-3) and data-tab references are
  lifted (§6.4). User formulas cannot reference `__x` (parse-time `#REF!`).
- Evaluation time cap 5 s per request → `503 sheet_eval_timeout` "This workbook took too long to calculate".

## 5. Workbook document changes (schema stays 1; additive)

```jsonc
{
  "schema": 1,
  "tabs": [
    {
      "key": "t1", "name": "Sales", "kind": "data",
      "source": { "type": "table", "database_id": "uuid", "catalog": "iceberg", "schema": "sales", "table": "orders" },
      "calculated": [                                   // NEW, data tabs only, ≤ 50 per tab
        { "id": "c_net", "name": "Net", "formula": "=[@Revenue]-[@Cost]" }
      ],
      "columns": [ { "id": "c_net", "label": null, "hidden": false, "width": 110,
                     "format": { "kind": "currency", "code": "USD", "decimals": 2 } } ],
      "order": ["region", "revenue", "cost", "c_net"],   // calc ids sit in order like source columns
      "frozen": { "columns": 1 }, "sort": [ { "column": "c_net", "dir": "desc" } ],
      "filters": [ { "column": "c_net", "op": "gt", "values": ["0"] } ]
    },
    {
      "key": "t2", "name": "Summary", "kind": "sheet", // NEW kind
      "content": "sha256:9f2c…"                         // set by the server; ignored if a client sends another value
    }
  ],
  "active_tab": "t2"
}
```

Rules (validated in `egret_sheets::doc::validate`): `source` required iff `kind = data`; `calculated` only on data
tabs; calc `id` matches `c_[a-z0-9_]{1,30}` and is unique in the tab; calc `name` unique case-insensitively among the
tab's source and calc column names; `content` only on sheet tabs. A new sheet tab created by PUT without `content`
gets the empty-content hash. Doc limit stays 1 MB (sheet cells are not in it).

### 5.1 Sheet content (stored, `sheets.tab_contents.content`, canonical JSON)

```jsonc
{
  "rows": 1000, "cols": 26,                                // grid size; grows on edit, ≤ 100,000 × 702
  "cells": [ [0, 0, "Region", 0], [0, 1, "=SUMIFS(Sales[Revenue],Sales[Region],A2)", 3] ],  // [row, col, input, style]
  "styles": [ { "id": 0 }, { "id": 3, "num_fmt": "#,##0.00", "b": true, "i": false, "u": false, "h": "right" } ],
  "col_widths": { "0": 140 }, "row_heights": { "4": 32 },
  "frozen": { "rows": 1, "columns": 0 }
}
```

`input` is exactly what the user typed (`"=…"` for formulas, `"12"`, `"abc"`, `"'=not a formula"`). Values are never
stored. Cells sorted by (row, col); styles deduplicated; canonical serialisation (sorted keys, no spaces) before
hashing.

## 6. Storage and server behaviour

### 6.1 Migration `0304_sheets_s2.sql` (renumber to the next free number at rebase)

```sql
CREATE TABLE sheets.tab_contents (
  workbook_id uuid  NOT NULL REFERENCES sheets.workbooks(id) ON DELETE CASCADE,
  hash        bytea NOT NULL,                      -- sha256 of canonical content
  content     jsonb NOT NULL,
  cells       integer NOT NULL,                    -- non-empty cell count, for the 200k cap
  created_at  timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workbook_id, hash)
);
```

Retention: when version pruning (S1, 200 versions) removes versions, rows of `tab_contents` no longer referenced by
any remaining version of that workbook are deleted in the same transaction.

### 6.2 Ops apply

`POST …/tabs/{tab}/cells` with `If-Match: <rev>`: load content for the current version, apply ops to IronCalc in
order, re-derive canonical content, insert `tab_contents` if new, write the doc with the new hash (coalescing rule of
S1-3), bump `rev`, recalc, return changed cells (all cells whose value or format changed, across sheet tabs). If more
than 20,000 cells changed the response carries `reload: true` and no list; the client re-opens. Limits: 100,000
cells touched per request, 200,000 non-empty cells per workbook (`413 sheet_too_large` "This workbook can hold
200,000 filled cells; this change would make 213,400").

### 6.3 Ops (shared format; backend and frontend implement exactly this)

Ranges are zero-based inclusive `{ "r0", "c0", "r1", "c1" }`. Every op may carry `"tab"`; default is the path's tab.

| `op` | Fields | Meaning |
|---|---|---|
| `set` | `r, c, input` | Type into one cell (`input: ""` clears contents, keeps style) |
| `set_range` | `r, c, inputs: string[][]` | Paste literal inputs as given (external paste; values-only paste) |
| `set_all` | `range, input` | Ctrl+Enter: same input into every cell, relative refs adjusted from the top-left |
| `copy` | `src: {tab, range}, dst: range, mode: "all" \| "values" \| "formulas"` | Internal paste; refs shifted; `dst` larger than `src` repeats it (Excel) |
| `move` | `src: {tab, range}, dst: {r, c}` | Cut + paste; dependents rewritten to the new place |
| `fill` | `src: range, dst: range, series: bool` | Fill handle / Ctrl+D / Ctrl+R; `series` from Ctrl+drag or the series rules (§S2-9) |
| `clear` | `range, what: "contents" \| "formats" \| "all"` | Delete / Clear formats / Clear all |
| `format` | `range, style: { num_fmt?, b?, i?, u?, h? }` | Patch style; `null` resets a field |
| `insert_rows` / `delete_rows` | `at, count` | Refs adjusted; deleted refs → `#REF!` |
| `insert_cols` / `delete_cols` | `at, count` | idem |
| `resize` | `cols?: {idx: px}, rows?: {idx: px}` | Width/height, 0 hides |
| `freeze` | `rows, columns` | Freeze panes |

The response's `inverse` is a list of ops that restores the previous state exactly (for `move`/`delete_*` that is a
`set_range` of the old inputs plus `format` and size ops, not a reverse move). Undo applies `inverse` through the
same endpoint, so undo/redo is also a version and audited like any edit.

### 6.4 Lifting data-tab references in sheet formulas

1. Parse each formula; find sub-expressions whose function is a registry aggregate (`SUM`, `AVERAGE`, `MIN`, `MAX`,
   `COUNT`, `COUNTA`, `SUMIF(S)`, `COUNTIF(S)`, `AVERAGEIF(S)`, `MINIFS`, `MAXIFS`) or lookup (`XLOOKUP`, `VLOOKUP`,
   `INDEX`+`MATCH` exact form) with at least one `Tab[Col]` argument. A bare `Tab[Col]` elsewhere → `#VALUE!` "Use a
   data tab column inside SUM, SUMIFS, … or XLOOKUP".
2. Rewrite each such call to `__x!A{n}`; put each non-column argument (criteria, lookup value) into `__x!B{n}`,
   `__x!C{n}`, … so IronCalc evaluates them.
3. Round k: evaluate; read the argument cells; group calls by data tab; run **one query per data tab** as the viewer
   over that tab's compiled SQL (with its calculated columns and filters ignored — formulas see all rows the viewer
   may read, like Excel tables, not the tab's current filter), e.g.
   `SELECT sum(CASE WHEN region = ? THEN revenue END) AS a17, count(CASE WHEN … END) AS a18, … FROM (<tab sql>)`,
   lookups as `max_by(val, __ord) FILTER (WHERE key = ?)` (first match); chunks of ≤ 200 expressions per query.
   Write results into `__x!A{n}`; re-evaluate.
4. Repeat while any argument value changed; at most 4 rounds, then the remaining cells show `#N/A` "Too many
   nested data-tab lookups (more than 4 levels)".
5. Results stay in memory for the session (refresh drops them, S1 `refresh`). Pins: the session pins every data tab
   the sheet refers to (S1-8 snapshot ids), so totals do not move while the viewer works.

### 6.5 Rights

- Every engine read (calculated columns, lookups, lifted aggregates) runs through `execute_as` as the **viewer**.
- `ColumnMeta.masked` of a calculated column = `true` if any column it depends on (transitively, including lookup
  columns) is masked for the viewer, `null` if any dependency is `null`, else `false`. The value itself is safe
  because the engine computes on masked input; the flag only explains it.
- Sheet values, lifted results and models are per viewer session; `GET /{id}` never returns values; the version
  history preview shows inputs only (values computed for the viewer on preview).

## 7. API (OpenAPI; frozen by Backend Task B1 before parallel work)

All under `/api/v1/ws/{ws}/sheets`. Problem shape with `code` as S1.

### 7.1 New and changed endpoints

| Method + path | Permission / object check | Body → response |
|---|---|---|
| `GET /functions` | `sheet:read` | → `{ items: [FunctionDoc] }` (registry, §8) |
| `POST /{id}/formula/check` | read on object | `FormulaCheckRequest { tab, formula, at?: {r,c} }` → `FormulaCheckResponse` (no engine call) |
| `POST /{id}/tabs/{tab}/open` | read on object | changed: sheet tabs return `OpenTabResponse` with `kind: "sheet"`, `columns: []`, `sheet: SheetSnapshot` |
| `POST /{id}/tabs/{tab}/cells` | write on object; `If-Match: <rev>` required | `ApplyOpsRequest { session, ops: [CellOp] }` → `ApplyOpsResponse`; `409 version_conflict`, `428`, `413 sheet_too_large`, `400 invalid_op { index, reason }` |
| `POST /{id}/tabs/{tab}/cells/read` | read on object | `{ session, range }` → `{ cells: [SheetCell] }` (large sheets: the snapshot returns the first 50,000 cells by row; the client reads the rest by range) |
| `POST /{id}/tabs/{tab}/window`, `summary`, `edge`, `count` | unchanged checks | calc column ids accepted wherever a column id is; filter op `is_error` added |
| `PUT /{id}` | unchanged | doc may add/rename/remove calc columns and sheet tabs; renames rewrite formulas server-side; `content` from clients is ignored |

### 7.2 Schemas (names fixed for the contract test)

```jsonc
FunctionDoc        { name, category: "math"|"logic"|"text"|"date"|"lookup"|"aggregate"|"info",
                     syntax: "SUMIFS(sum_range, criteria_range1, criteria1, …)", summary,
                     args: [ { name, summary, optional: bool, repeat: bool } ],
                     paths: ["data","sheet"], notes: string|null, docs_anchor }
FormulaCheckRequest  { tab, formula, at: {r,c}|null }
FormulaCheckResponse { ok: bool, kind: "row"|"aggregate"|"lookup"|"cell"|null, type: "n"|"s"|"b"|"d"|"ts"|null,
                       refs: [ { text, start, end, target: "column"|"cell"|"range"|"tab_column", tab|null } ],
                       error: { code, message, start, end }|null }
CalcColumn         { id, name, formula }                       // in WorkbookDoc tabs[].calculated
ColumnMeta         + { calc: bool, formula: string|null, error: { code, message }|null }
Cell (e tag)       { "t": "e", "v": "#DIV/0!", "m": "Division by zero: Cost is 0" }   // m optional
SheetSnapshot      { rows, cols, cells: [SheetCell], styles: [CellStyle], col_widths, row_heights, frozen,
                     truncated: bool }
SheetCell          { r, c, i: string|null, v: Cell, f: string|null, s: integer }   // i input, f formatted text, s style id
CellStyle          { id, num_fmt|null, b, i, u, h: "left"|"center"|"right"|null }
CellRange          { r0, c0, r1, c1 }
CellOp             oneOf by "op" exactly as §6.3
ApplyOpsRequest    { session, ops: [CellOp] }                  // ≤ 500 ops
ApplyOpsResponse   { rev, version, changed: [SheetCell], styles: [CellStyle], inverse: [CellOp], rows, cols,
                     reload: bool }
```

`m` sentences come from a fixed table keyed by `reason` (`div_zero`, `not_found`, `bad_number`, `bad_date`,
`unknown_function`, `unknown_column`, `circular`, `ref_deleted`, `too_many_rounds`, `unsupported_format`, …) with
the column or function name filled in; the UI adds "in row 1,204". No engine message is ever passed through.

### 7.3 Audit (added)

`sheet.update` now also for ops (version, op count, `cells_touched`); `sheet.paste` when a paste carries
`from_data_tab` (cells count; decision O2). Values are never in audit rows.

### 7.4 Settings (added, workspace)

`sheets.max_cells` (200,000), `sheets.max_calc_columns` (50), `sheets.max_sheet_rows` (100,000),
`sheets.model_cache_mb` (512, server-wide config key `EGRET_SHEETS__MODEL_CACHE_MB`), `sheets.paste_from_data`
(`allow` | `block`, per O2).

## 8. Initial published function list (64)

Paths: **D** = data tab (compiled to Trino SQL), **S** = sheet tab (IronCalc). Every function listed on a path has
≥ 8 golden cases on that path (≥ 4 edge cases: blank, text coercion, error propagation, boundary), oracle
LibreOffice; `#hand` cases where LibreOffice and Excel differ are taken from Microsoft's page and marked.

| Category | Functions | Paths and notes |
|---|---|---|
| Math (12) | SUM, AVERAGE, MIN, MAX, COUNT, COUNTA, ROUND, ROUNDUP, ROUNDDOWN, INT, ABS, MOD | D+S. On D, SUM…COUNTA take a whole column (`Sales[Revenue]`) → window aggregate, or several row values (`SUM([@a],[@b])`) |
| Logic (8) | IF, IFS, IFERROR, IFNA, AND, OR, NOT, SWITCH | D+S |
| Text (16) | LEFT, RIGHT, MID, LEN, TRIM, UPPER, LOWER, PROPER, CONCAT, CONCATENATE, TEXTJOIN, SUBSTITUTE, FIND, SEARCH, TEXT, VALUE | D+S. `TEXT` on D supports format codes `0`, `0.0…`, `#,##0…`, `0%`, `yyyy`, `mm`, `dd`, `mmm`, `mmmm`, `ddd`, `dddd`, `hh`, `mm`(min), `ss`, `AM/PM` and literals; other codes → `#VALUE!` "This format code works on sheet tabs only". `TEXTJOIN` on D joins row values only |
| Date (11) | DATE, YEAR, MONTH, DAY, TODAY, NOW, EOMONTH, EDATE, DATEDIF, WEEKDAY, DAYS | D+S. `DATEDIF` units Y, M, D, MD, YM, YD; `WEEKDAY` types 1, 2, 3, 11–17 |
| Lookup (4) | XLOOKUP, VLOOKUP, INDEX, MATCH | S full (exact and approximate, `match_mode` 0/−1/1/2, `search_mode` 1/−1). D: exact match to another data tab only; `INDEX` only as `INDEX(T[c], MATCH(x, T[k], 0))` |
| Conditional aggregates (8) | SUMIF, SUMIFS, COUNTIF, COUNTIFS, AVERAGEIF, AVERAGEIFS, MINIFS, MAXIFS | D+S. Sheet tabs may point them at data-tab columns (lifted, §6.4) |
| Information (5) | ISBLANK, ISNUMBER, ISTEXT, ISERROR, ISNA | D+S |

Not in the list and refused on both paths (`#NAME?`): anything that reaches outside the workbook or is dynamic —
`WEBSERVICE`, `FILTERXML`, `HYPERLINK`, `INFO`, `CELL`, `INDIRECT`, `OFFSET`, `RTD`, `CALL`, `REGISTER.ID`,
`IMAGE`, dynamic array functions (`FILTER`, `SORT`, `UNIQUE`, `SEQUENCE`, `LET`, `LAMBDA`).

### 8.3 Publishing

`cargo run -p egret-sheets-formula --bin gen-function-docs -- --out <docs>/platform/explore/sheets/functions.md`
writes the page (table per category: syntax, summary, D/S, notes) from the registry; a test in the formula crate
compares the committed docs copy (`crates/egret-sheets-formula/docs/functions.md`) with the generator output so the
list cannot drift.

## 9. Frontend

- **Formula editor** (`frontend/src/components/sheets/formula/`): tokenizer (pure TS, mirrors IronCalc lexing for
  colours only — never for evaluation), Enter/Edit/Point modes from the S0 `pointMode.ts`, F2 toggle, F4 cycles
  `A1 → $A$1 → A$1 → $A1`, coloured references (8-colour palette, each ref a matching border on the grid),
  autocomplete from `GET /functions` (`=VL` → `VLOOKUP(` on Tab), argument tooltip with the current argument bold,
  live check through `POST /formula/check` (debounced 250 ms) underlining the error span with its message.
- **Data tabs**: "Add calculated column" in the column menu and Insert menu; editing the formula of a calculated
  column in the formula bar when its header is selected; clicking a header in point mode inserts `[@Col]`, a header
  of another tab inserts `Tab[Col]`; error cell tooltip shows `m` + "in row N"; broken columns listed with "Fix".
- **Sheet tabs**: `SheetCellSource` implementing S1 `CellSource` over the snapshot and responses; edit keys from
  frontend research §2.2; formats Ctrl+Shift+1 (number `#,##0.00`), 2 (time), 3 (date), 4 (currency), 5 (%),
  6 (scientific), Ctrl+B/I/U; Format menu with Excel format codes; row/column header menus (insert, delete, resize,
  hide); freeze.
- **Tab strip**: + menu (New sheet tab / New data tab), double-click rename, drag reorder, right-click duplicate,
  delete (confirm), Ctrl+PgDn/PgUp and Alt+Down/Up.
- **Clipboard** (`grid/clipboard/`): copy writes TSV + Excel HTML (S1) and adds Egret `data-egret-*` attributes
  (workbook, tab, range, inputs); paste reads Egret attrs (same workspace → `copy` op with ref shifting), then
  Excel `x:num`/`mso-number-format`, Google `data-sheets-value`/`data-sheets-numberformat`, then TSV → `set_range`.
  Text cells that start with `= + - @` are written to the HTML with `x:str` and `mso-number-format:"\@"` so Excel
  keeps them as text (§10). Ctrl+X marquee + `move`; Ctrl+Shift+V → `copy` mode `values` or `set_range`; fill handle
  and double-click fill → `fill`.
- **Undo/redo**: one stack per workbook session mixing doc changes (S1 `docHistory.ts`) and cell ops (inverse ops);
  a paste or fill is one step; 100 steps.
- **Looks**: Google-Sheets-like bar from S1 (21 px rows, `#dadce0` gridlines); new surfaces (formula bar editing,
  autocomplete list, tooltips, coloured refs, fill handle, marquee, tab strip +) get light/dark × 100/125 screenshots
  and one side-by-side with Google Sheets by the Lead.

## 10. Security

- **SQL injection through formulas**: the compiler emits SQL only from the AST; identifiers resolved against the
  schema and quoted; literals bound (S2-13); tests feed formulas with `'`, `"`, `;`, `--`, `/*`, backslashes,
  Unicode quotes and column names that are SQL keywords, and assert the emitted SQL contains no user text outside
  quoted identifiers and the params list. A property test (proptest) fuzzes random ASTs → SQL parses with
  `sqlparser` and no statement separator appears.
- **Function whitelist**: S2-3 + §8 refused list; tests assert each refused function gives `#NAME?` on both paths
  even though IronCalc implements some.
- **Resource limits**: formula size/depth/nodes (§4.1), 50 calc columns, compiled SQL ≤ 256 KB, 200 expressions per
  lifted query, 4 lifting rounds, 5 s evaluation cap, 100,000 cells per op request, model cache cap; all return plain
  `4xx`/`503` codes.
- **Per-viewer results**: §6.5; e2e and integration tests with two viewers prove that values are never shared and
  never persisted (grep the DB after the e2e: no evaluated value appears in `sheets.*`).
- **Masking**: calculated columns over masked columns return what the engine returns for masked input (masked
  string or NULL), never the clear value; lifted aggregates over a masked column likewise; test with Ranger mask
  types `MASK`, `MASK_NULL`, `MASK_HASH` on the demo stack.
- **Clipboard / CSV injection**: copied text cells starting with `= + - @` (and tab/CR) are marked text in the HTML
  flavour (`x:str`), so Excel does not run them as formulas (OWASP CSV injection); TSV stays as displayed (Google
  Sheets behaviour) because Excel prefers HTML when present. Pasted external formulas can only use whitelisted,
  side-effect-free functions.
- **Paste from a data tab into a sheet tab** stores values the copier may see into a workbook others may open
  (decision O2).
- **Hidden cells**: `__x` is not addressable by user formulas, not returned by any endpoint, and not saved.

## 11. Quality targets (S2 acceptance)

| Target | Pass |
|---|---|
| Parity | 100% of golden cases on both paths; ≥ 8 cases per function per path; registry ↔ goldens coverage test green |
| First screen of a 100M-row tab with 10 calculated columns (no sort) | < 2 s cold |
| Calculated column on 10M rows: summary `all` / sort index build | < 10 s (product §6.3 AC) |
| `formula/check` | p95 < 100 ms server |
| Single cell edit on a workbook with 10,000 formulas | server p95 < 150 ms warm; end to end p95 < 300 ms |
| Open a 200,000-cell workbook (no data refs) | < 2 s server; snapshot first 50k cells |
| Sheet tab with 100 lifted `SUMIFS` over a 10M-row data tab | < 5 s, one engine query per round |
| Paste 10,000 cells from Excel | < 1 s to values shown |
| Rights | two-viewer e2e (exit 3); masked calc column; no value persisted |
| Looks | QA visual review light/dark × 100/125 + Google Sheets side-by-side |

## 12. Open decisions for the owner (recommendation first)

| # | Question | Recommendation | Alternative |
|---|---|---|---|
| O1 | Where sheet-tab formulas recalculate | **Server only in S2** (S2-11): one source of truth, per-viewer data refs need the server anyway; ~100–300 ms after Enter | Also IronCalc WASM in the browser for instant recalcs of pure sheet cells (+1–2 weeks, two engines to keep in sync, 2 MB wasm) |
| O2 | Pasting data-tab values into a sheet tab (values are then saved in the workbook and visible to everyone it is shared with) | **Allow, with a one-time notice and a `sheet.paste` audit entry**; admin switch `sheets.paste_from_data = block` for strict workspaces | Block by default; users use `SUMIFS`/`XLOOKUP` formulas instead (governed, per viewer) |
| O3 | Excel parity oracle | **LibreOffice goldens + one 10-minute check by the owner**: open the golden XLSX in Excel 365 and send it back saved; differing cells become `#hand` cases | LibreOffice only (cheaper; small risk of LibreOffice/Excel differences going unnoticed) |
| O4 | Sheet-tab formatting in S2 | **Number formats, B/I/U, alignment, sizes, freeze only**; colours, borders, merges, conditional formatting come in S4 with XLSX style round-trip (one style model, done once) | Add fill colour, font colour and borders in S2 (+~1 week; restyle again in S4) |

## 13. Risks

- IronCalc 0.9.1 is pre-1.0: hidden sheet state, `extend_copied_value` and formatting APIs are used as found on
  crates.io (`src/model.rs`, `src/user_model/common.rs`); B6 starts with a 1-hour API check and stops to report if
  one is missing. Fallback for `veryHidden`: keep `__x` out of every response by name.
- Row-dependent criteria on data tabs (operators and wildcards from a cell value) make `CASE` expressions per row;
  measure on 10M rows in B4; fallback is to refuse non-literal operator criteria with a plain message.
- S1 is not merged: S2 contract changes touch S1 DTOs; B1 rebases onto main as soon as S1 merges.
- RAM: the model cache is per viewer; cap and eviction tests in B6.
