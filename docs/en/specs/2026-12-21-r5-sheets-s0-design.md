# R5 Egret Sheets S0: prototype design

Status: **approved direction** (owner, 2026-12-21: "ok cả 2"). Written by Egret Lead on 2026-12-21.
Inputs: `2026-12-21-r5-sheets-technical-research.md` (R1–R9, owner answers Q1–Q4), `2026-12-21-r5-sheets-frontend-research.md` (grid direction, spikes), product design `2026-12-12-egret-sheets-product-design.md`.
Plan: `docs/en/plans/2026-12-21-r5-sheets-s0.md`.

## 1. Goal

S0 is a 1–2 week prototype. It proves or disproves the risky parts before the S1 plan, and produces numbers.

- Nothing from S0 merges to `main` except this spec, the plan and the measurement report.
- All prototype code lives on branch `spike/r5-sheets-s0` (worktree `wt/r5-sheets-s0`).
- S0 ends with a report against the targets in §6 and a go / fallback decision by the owner.

## 2. Decisions fixed before S0 (owner, 2026-12-21)

| # | Decision |
|---|---|
| D1 | Data tabs: engine-first. Formulas compile to SQL and run as the viewer. Trino first, StarRocks later |
| D2 | Sheet tabs: IronCalc; values computed per viewer, never stored |
| D3 | Live data; the Iceberg snapshot is held only for the viewer's session (`FOR VERSION AS OF`) |
| D4 | Paging: first screen without sort; keyset seeks on a sparse boundary index (every 10,000th key) |
| D5 | Grid: vendored fork of Glide Data Grid (MIT) + Egret Excel interaction layer over one `CellSource` interface. Fallback: IronCalc UI for sheet tabs, Glide for data tabs |
| D6 | Formula functions: about 60 first, each with a parity test; about 120 later. S0 covers 15 (§4.3) |

## 3. Technical choices made by the Lead for S0

- **Test table.** The demo Trino has only `memory` and `tpch` catalogs. S0 adds an Iceberg catalog the way Egret does (embedded lakekeeper REST catalog, warehouse on rustfs; see `docs/en/specs/2026-07-02-egret-embedded-catalog-design.md`). If that takes more than half a day, the fallback is a spike-only Trino catalog `iceberg` with `iceberg.catalog.type=jdbc` on the demo Postgres and rustfs as S3, added through a compose override kept in the scratchpad.
  - Table `iceberg.spike_r5.lineitem_100m`: exactly 100,000,000 rows from `tpch.sf100.lineitem` (Trino 483 has no `sf20`; source columns have no `l_` prefix and are aliased), columns `l_orderkey, l_linenumber, l_partkey, l_suppkey, l_quantity, l_extendedprice, l_discount, l_shipdate, l_returnflag, l_linestatus, l_shipmode, l_comment`, `sorted_by = ARRAY['l_orderkey','l_linenumber']`. Unique key: `(l_orderkey, l_linenumber)`.
  - Table `iceberg.spike_r5.events_nokey`: 20,000,000 rows with no unique column, to test tie-breakers.
- **Bench harness** is a Rust binary that talks to Trino's HTTP protocol directly (`POST /v1/statement`, follow `nextUri`). S0 does not go through `QueryExecPort` because it measures SQL shapes, not Egret plumbing. S1 wires the same SQL through `execute_as`.
- **Formula parser.** `ironcalc_base` 0.9.1 from crates.io (`expressions::parser::new_parser_english`, `Parser::parse` → `Node`). Reason: sheet tabs use IronCalc anyway (D2), so both tab types share one grammar. If the published 0.9.1 API cannot give an AST for a formula with column references, the bot stops and reports; the Lead then decides on a small hand-written Pratt parser.
- **Parity oracle.** LibreOffice is not installed and Excel is not available. The expected value of every golden case is computed by IronCalc itself (`ironcalc_base` model evaluation), plus cases checked by hand against Microsoft's function pages (`#hand`). LibreOffice is the oracle only from S2 on. The parity test compares the compiled SQL result on Trino against that value.
- **Grid prototype** is a standalone Vite + React 19 app at `spikes/r5-sheets/grid/`, not inside `frontend/`, so the app's lint, bundle tests and dependencies stay untouched. React runs in `StrictMode`. Glide `6.0.4-alpha24` source is vendored into `spikes/r5-sheets/grid/vendor/glide-data-grid/` with its `LICENSE` and a `NOTICE` line giving the version.
- **Spikes left to S1** (not decision-critical): large copy caps (FE spike 7), reserved-shortcut matrix (8), screen readers (9). They become S1 test tasks.

## 4. Contracts

### 4.1 Window format shared by backend and frontend (frozen for S1's OpenAPI)

S0 does not build an HTTP endpoint. The frontend prototype uses a fake source in this exact shape, and the S1 endpoint `POST /api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/window` must return it.

```jsonc
// request
{ "offset": 49999900, "limit": 200, "session": "opaque-string-or-null" }
// response
{
  "offset": 49999900,
  "rows": [[{"t":"n","v":"17.5"}, {"t":"s","v":"MAIL"}, {"t":"d","v":"1995-03-14"}, {"t":"null"}]],
  "total": 100000000,          // null while counting
  "total_exact": true,
  "session": "opaque",         // carries the pinned snapshot ids; null for live views
  "data_as_of": "2026-12-21T10:15:00Z"
}
```

Cell tags: `n` number (decimal string, never a JS float), `s` text, `b` boolean (`"v": true`), `d` date (`YYYY-MM-DD`), `ts` timestamp (RFC 3339), `null` empty, `e` error (`"v": "#DIV/0!"`).

### 4.2 `CellSource` (frontend, `spikes/r5-sheets/grid/src/source/CellSource.ts`)

```ts
export type Cell =
  | { t: "n"; v: string } | { t: "s"; v: string } | { t: "b"; v: boolean }
  | { t: "d"; v: string } | { t: "ts"; v: string } | { t: "null" } | { t: "e"; v: string };

export interface CellSource {
  readonly columns: readonly { id: string; title: string; width: number }[];
  /** null while the total is still being counted. */
  rowCount(): number | null;
  /** Cached cell or undefined; never blocks. */
  peek(row: number, col: number): Cell | undefined;
  /** Load rows [offset, offset+limit). Resolves when cached. Aborts on signal. */
  ensure(offset: number, limit: number, signal?: AbortSignal): Promise<void>;
  subscribe(onChange: (rows: { from: number; to: number }) => void): () => void;
}
```

### 4.3 Formula compiler (Rust, `crates/egret-sheets-formula` on the spike branch)

```rust
pub enum Dialect { Trino }
pub struct ColumnSchema { pub columns: Vec<(String, SqlType)> } // name as shown in the tab
pub enum SqlType { Bigint, Double, Decimal { p: u8, s: u8 }, Varchar, Date, Timestamp, Boolean }
pub struct CompiledExpr { pub sql: String, pub ty: SqlType, pub kind: FnKind }
pub enum FnKind { Row, Aggregate, Lookup }
pub enum FormulaError { Parse(String), UnknownColumn(String), Unsupported(String), Type(String) }

pub fn compile_column(formula: &str, schema: &ColumnSchema, dialect: Dialect)
    -> Result<CompiledExpr, FormulaError>;
```

Column references use structured-reference syntax `[@Revenue]` (this row) and `Sales[Revenue]` (whole column, only inside aggregates).

The 15 S0 functions and the Excel rules the SQL must keep:

| Function | Rule to keep |
|---|---|
| `IF` | blank condition = FALSE; missing third argument → `FALSE` |
| `IFERROR` | catches `#DIV/0!`, `#VALUE!` from the inner expression (`TRY`) |
| `AND`, `OR`, `NOT` | text argument → `#VALUE!`; blank = FALSE |
| `ROUND` | half away from zero (`ROUND(-2.5,0) = -3`), negative digits allowed |
| `ABS` | — |
| `LEFT`, `MID`, `LEN`, `TRIM` | 1-based; `LEFT` default 1 char; `TRIM` also collapses inner runs of spaces; numbers are converted to text first |
| `DATE`, `YEAR` | `DATE` rolls month/day overflow (`DATE(2024,14,1)` = 2025-02-01) |
| `SUMIFS` | criteria strings `">10"`, `"<>x"`, `"=a*"` wildcards; case-insensitive text match; compiles to a `GROUP BY` join (Trino refuses correlated subqueries with `LIMIT`; see plan Task 4b) |
| `XLOOKUP` | first match; missing → `#N/A` or the 4th argument; compiles to `LEFT JOIN` with `row_number() = 1` |

Operators: `+ - * / ^ & = <> < <= > >=`, unary minus, percent. Division by zero → `#DIV/0!` (not an engine error). Blank in arithmetic = 0; blank in `&` = empty text.

## 5. Excel interaction scope in S0

Only what decides the grid direction:
- Scroll and go-to-row over 100,000,000 rows (FE spike 1).
- Always-focused input sink: typing straight onto a selected cell with IME and the Unikey "Backspace + character" pattern (FE spike 2), under React 19 StrictMode (FE spike 5).
- Excel clipboard formats: TSV + Excel HTML serialize/parse as pure functions (FE spike 3, automated half).
- Point mode basics on IronCalc WASM in a Worker (FE spike 4).
- Server side of Ctrl+Down edges and selection totals (FE spike 6) runs in the bench.

## 6. Exit targets (report must show each)

| Target | Pass |
|---|---|
| First screen, no sort, 100M rows | < 2 s cold, median of 3 |
| Boundary index build, natural key | measured; size < 2 MB |
| Jump to row 1 / 50,000,000 / 99,999,801 from the index | < 2 s warm; landing row verified exact |
| Sort by a non-unique column + tie-breaker, index build | measured; progress acceptable < 60 s (report only) |
| Snapshot pin | pinned window identical after 1,000 inserted rows; live count changed |
| Tie-breaker on a table without a key | which hidden column works (`$path` + `$file_modified_time` + ?), or "Parquet fallback needed" |
| Ctrl+Down edge, whole-column Sum | p95 < 500 ms / < 3 s (or "≈" with cancel) |
| Compiler | 15 functions, ≥ 150 golden cases, 100% parity on Trino |
| Grid scroll | p95 frame < 16.7 ms in Chromium; Firefox and WebKit measured |
| Go to row 99,999,999; 10 random jumps | exact landing; zero drift |
| Typing into a selected cell, StrictMode, 30 ms/key | 20/20 strings exact incl. "Tiếng Việt có dấu", "người", "日本語"; simulated Unikey sequence does not clear the cell |
| Clipboard | 40 fixture cases parse/serialize round-trip |
| Point mode | 30-case script matches the expected Excel result |

Decision gate (FE research §7.10): if scroll, typing or StrictMode fail on the Glide fork, the owner chooses between one week on Univer's renderer or the fallback in D5.

## 7. Out of scope for S0

Egret routes, OpenAPI, migrations, permissions, saved workbooks, StarRocks, exports, collaboration. All belong to the S1+ plans written after the report.
