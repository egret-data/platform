# R5 Egret Sheets on StarRocks — design

Date: 2026-12-26, revised 2026-12-27 after QA measured StarRocks 4.2.0. Status: **approved
by the owner, 2026-12-27**. The decisions are in §13.

Decision behind it (owner, 2026-12-26): StarRocks is added to Sheets after all other Sheets work. Order: remaining
Sheets features, real-time co-editing, **StarRocks**, then Airflow. This spec is written early so it can be approved
early. No code starts from it before its turn.

Code read: `origin/main` @ `ceb6f03be`. Paths without a crate are in `crates/egret-sheets/src/`. Functions on
branches were read at `batch/sheets-g4-be` @ `e497c6473`, `batch/sheets-be-2` @ `98a9ec1b1`,
`feat/r5-sheets-g6-extract` @ `62f624024`, `feat/r5-sheets-g5-t1` @ `e534e1b91`, `batch/sheets-g7b-xlsx` @ `77f40fa38`.

StarRocks facts come from its documentation and source at the **4.2.0** tag, the version Egret provisions by default
(`docs/en/guides/engine-versions.md`). Sources are listed in §14. QA then measured part of them on Egret's all-in-one
image 4.2.0: one node, native grants. **Not measured:** Ranger policies, Iceberg time travel, several FEs, JWT login.
Every claim that still needs a running StarRocks is a numbered spike (§11), and each says which choice it can change.

Marks: **[Today]** read in the code, **[Doc]** StarRocks documentation or source,
**[Measured]** by QA on 4.2.0, **[Spike n]** must be measured.

## 1. Goal and exit

A table on StarRocks works in a workbook like a table on Trino: count, summary, sort, filter, jump to any row, pivots,
charts, calculated columns, formulas in cells, export and extract, with the viewer's own row filters and masks. Where
StarRocks cannot give the same promise, the screen says so in one sentence.

**Exit:**

1. The parity suite (§10) runs the same data-path goldens on Trino and StarRocks. Every difference is fixed or listed
   with its reason; a listed case that starts to agree fails as stale.
2. A live test with two viewers (one with a row filter, one with a masked column) reads the same StarRocks table through
   every function in §3. Neither sees a row or a value the other's policy hides.
3. On a 10M-row StarRocks table: first screen p95 < 2 s, warm jump p95 < 2 s, and a cold jump answers `202` with
   progress or rows within 3 s (today's `BUILD_BUDGET`, `index.rs:39`). The numbers are targets, not measurements.
4. No statement reaches StarRocks with a value Egret did not escape through `quote_string` (injection suite, §10).

**Non-goals:** joining a StarRocks table with a Trino table (lookups stay inside one connection,
`compile_tab.rs:416`); copying rows into Egret; writing to StarRocks; moving Explore or SQL Lab to the new session
rules; StarRocks older than 4.1; making a StarRocks internal table readable at a past time.

## 2. Findings that shape the design

| # | Finding | Consequence |
|---|---|---|
| F1 | **Bound parameters skip masks and row filters on the official StarRocks images.** They travel as `COM_STMT_PREPARE` (`egret-query/src/execution/connector/starrocks.rs:318-349`), and `docs/en/guides/engine-versions.md:30` records that such statements get no mask and no row filter. Only Egret's patched FE closes it, and an external engine may run any image | Sheets never binds on StarRocks. Values are written as escaped literals and sent as text (§7.2) |
| F2 | **A refusal by StarRocks is not recognised. [Measured]** The connector returns every server error as untyped text (`starrocks.rs:277-280, 386-388`), the port maps that to `InvalidInput` (`port_impl.rs:72, 143`), and Sheets answers 500 (`routes_workbook.rs:2642-2650`). A reader without a grant sees an internal error, and `probe_source` treats the refusal as "could not check" and **stores the source** with 201 (`routes_workbook.rs:2742-2749`); Trino answers 403. No row and no engine text leaked | A defect on `main`, fixed separately in issue #1365. R0 builds on that fix |
| F3 | **Column types arrive incomplete.** The connector reports the wire type name only: `decimal` without precision and scale, no boolean, unknown types as `string` (`starrocks.rs:664-684`). `calc.rs:118-126` then reads `decimal` as `DECIMAL(38,0)` and `lift_engine.rs:323-324` drops the column; `datetime` is not a formula type at all (`calc.rs:128-133`) | Real types are read once per open (§5.2, slice R0) |
| F4 | **Pages past the first do not fit together. [Measured]** They use `LIMIT n OFFSET m` without `ORDER BY` (`window.rs:39`). StarRocks applies the offset, against its own documentation, but in no fixed order: 50 pages of 100 rows over a 5,000-row table held only 2,350 to 2,598 different rows. With `ORDER BY` all 5,000 came back. The first 500 rows, all that `main` opens today, were complete in 30 of 30 runs, but nothing guarantees it | Also in issue #1365. Rows past 500 must **never** be opened with this SQL: half the table would be missing without a word |
| F5 | **Iceberg time travel exists.** `VERSION AS OF` for Iceberg catalogs is documented from **v3.4.0** (labelled beta), and metadata tables such as `$history` from **v3.4.1** | Iceberg tables on StarRocks can be pinned like on Trino (§6). Internal tables cannot |
| F6 | **`\|\|` is logical OR** in StarRocks' default SQL mode, `"x"` is a string, and there is no `TRY_CAST`, `IS_FINITE`, `LIKE … ESCAPE`, `IS NOT DISTINCT FROM` or `TIMESTAMP '…'` in its grammar or function list | The compiler needs semantic building blocks per engine, not renamed functions (§4) |
| F7 | **Explore charts already run on StarRocks**: `chartquery::build(database.engine, …)` (`egret-bi/src/routes.rs:2670`) with StarRocks forms for dates, quartiles and null-safe equality (`chartquery.rs:259-296, 690-701`). Sheets passes a hard-coded `Engine::Trino` (`viz/plan.rs:278-279`) | Pivots and charts are mostly plumbing plus the relation under them |
| F8 | **A hint in a source can change the session.** The read-only gate refuses only nested comments (`egret-apps/src/readonly.rs:148-155`) and never looks at hints, so `/*+ SET_VAR(sql_mode=…) */` passes. `egret-dbt/src/engine_sql_starrocks.rs:57-58` records that such hints override server-pinned settings | Sheets refuses `/*+` in StarRocks sources (§7.3) |

## 3. Capability table

"Same" means the same request, response and limits as on Trino.

| Function | Today on StarRocks | Target | What changes |
|---|---|---|---|
| Open a table, first 500 rows | Works, unpinned (`source.rs:113`) | Same; pinned for Iceberg | F3, F4, §6 |
| Read-only SQL, saved query, virtual dataset | Works (`source.rs:200-220`) | Same, always live | Hint refusal (F8) |
| Sort and filter, even on the first page | Refused: 400 `invalid_input` on `source` (`routes_workbook.rs:2007-2010, 2094-2099`) | Same | Dialect in `seek.rs` and `filters.rs` |
| Rows past 500 | Refused, same place | Same | §5 |
| Count | Refused: `unsupported_engine` (`routes_workbook.rs:2496-2499`) | Same | Gate removed; `count.rs:9-15` is portable |
| Selection summary | Refused, same gate | Same | Quoting (`summary.rs:79-84`), windows |
| Ctrl+Arrow (edge) | Refused, same gate | Same | Quoting, windows |
| Export of a table | Refused: `data_plan` goes through the same gate (`routes_export.rs:505`) | Same, to the workspace's row limit | Real row stream; today's fallback reads at most 100,000 rows in one batch (`port_impl.rs:432-443`, `port.rs:108`) |
| Extract to cells (branch, G6) | Refused (`extract/plan.rs:301-303` on the branch) | Same | Gate removed after windows and export |
| Tables on the grid (G3) | First rows as a data tab | Same | Nothing of its own; it reads through the routes above |
| Refresh point, schedule, "Update for everyone" | The run only describes the table (`refresh/point.rs:509-512`); readers get `live_source` (`refresh/point.rs:140, 152-156`) | Iceberg: same. Internal tables: live, said on screen | §6 |
| Calculated columns | Header says "Calculated columns need a Trino connection" (`calc.rs:198, 226-228`); **the whole table stops showing rows**, because any calculated column sends the read to the refused path (`routes_workbook.rs:2010`) | Same functions as on Trino, minus §4.4 | §4 |
| Formula in a cell that reads a table | One sentence in the cell (`lift_engine.rs:158-165`) | Same | §4, inlining §7.2 |
| Formula check while typing | Answers with the Trino-only sentence; lookups are not read (`routes_formula.rs:156-160`) | Same | Follows the compiler |
| Pivots and charts | Refused: `unsupported_engine` (`viz/run.rs:490-493`), also in the dashboard port (`viz/port.rs:76-79`) | Same | §4.5 |
| Drill-through | Refused (`routes_viz.rs:144-146`) | Same | Bucket bounds need a parity test (weeks start on Monday on both: `chartquery.rs:287-296`) |
| Pivots in cells (branch, G4) | Refused through the same run (`pivot_engine.rs:688` on `batch/sheets-be-2`) | Same | Nothing of its own |
| Floating charts (branch, G5) | Same run | Same | Nothing of its own |
| Range charts | Work: cells only, no engine | — | None |
| Conditional formats (G7b) | Rules run on values Egret already has: "No engine and no I/O" (`sheet/cond.rs:3`) | — | None, but a decimal or date read with the wrong type (F3) would colour wrongly until R0 |
| Masked flag on a column | Answered when the connection is delegated and the catalog is registered (`mask.rs:62-88`), else unknown | Same | §7.1 |
| Cancel a slow index build | No query id, so cancel only drops the client (`connector/mod.rs:133-165`) | Same as Trino | §7.4 |

## 4. Formulas

### 4.1 Approaches

| | Approach | For | Against |
|---|---|---|---|
| **A** (recommended) | One parser, one tree, one compiler. The compiler asks a `SqlDialect` for each **meaning** ("text to number or nothing", "is a finite number", "join texts") | One set of Excel rules. A new function is written once. Trino text can stay byte-identical, so its tests guard the change | The seam must be cut through about 4,000 lines of compiler |
| B | A second compiler for StarRocks | Trino code untouched | Every rule and every fix twice; the two drift apart |
| C | Send today's Trino SQL with `sql_dialect = 'trino'` | Little code | It translates syntax, not meaning: overflow, text to number and casing still differ. The documentation warns that identifiers stop being case-sensitive. It would also re-read the user's own source SQL in another dialect |

**A.** It is also what the technical research expected ("a function table per dialect",
`2026-12-21-r5-sheets-technical-research.md:60`). The note in `seek.rs:3-5` asks for a dialect module instead of
branches; the same trait serves both.

### 4.2 Shape

```rust
// egret-sheets-formula/src/dialect/{mod,trino,starrocks}.rs
pub trait SqlDialect {
    fn ident(&self, name: &str) -> String;
    fn type_name(&self, ty: SqlType) -> String;
    fn double(&self, v: f64) -> Frag;                  // typed literal, never a bare 0.0
    fn text_to_double(&self, trimmed: &Frag) -> Frag;  // NULL when not a finite number
    fn is_finite(&self, x: &Frag) -> Frag;
    fn concat(&self, parts: &[Frag]) -> Frag;
    fn same_or_both_null(&self, a: &Frag, b: &Frag) -> Frag;
    // floor, ceil, sign, round, pow, char_length, substr, trim_spaces, like, starts_with, upper, lower,
    // min_of, max_of, mean_of, first_by, serial_day, serial_second, timestamp, format_number, format_date …
}
```

- `Dialect` (`compile_tab.rs:68-70`) gains `StarRocks`. The `_dialect` argument, ignored today
  (`compile_tab.rs:1295-1299`), is used.
- `Frag::ident` and `trino.rs` move behind the trait. No other file of the crate may contain an engine function name; a
  test greps for it.
- First commit: Trino behind the trait with **no change in generated SQL**, proved by snapshots of every golden.
- The number of functions does not grow. The compiler handles only part of the 64 published for tables: `PROPER`,
  `TEXTJOIN`, `SUBSTITUTE`, `FIND`, `SEARCH`, `VALUE`, `DATE`, `EOMONTH`, `EDATE`, `DATEDIF`, `WEEKDAY` and `DAYS` have
  no case in it and answer "unknown function" on Trino too (`compile_row.rs:1123-1128`). StarRocks gets what Trino has.

### 4.3 Same result as on Trino

Trino's compiled result is the reference, because workbooks already show it.

| Rule | On Trino today | On StarRocks |
|---|---|---|
| Blank | SQL `NULL`; 0 in arithmetic, `''` in text (`compile_row.rs:148-245`) | Same; `COALESCE` and `CASE` behave alike |
| Text to number | `TRY_CAST` + `IS_FINITE` (`compile_row.rs:69-77`) | `CAST` gives NULL on failure unless the session has `ALLOW_THROW_EXCEPTION` **[Doc]**, so the session mode is pinned (§7.3). A pattern check comes first so both engines accept the same spellings. **[Spike 3]** |
| Decimal values | Converted to `DOUBLE` for arithmetic (`compile_row.rs:152-154`) | Same, so scale and overflow of StarRocks decimals do not reach formulas. Needs F3 |
| Decimal literals such as `0.0` | A decimal that Trino widens | Written as `CAST(0 AS DOUBLE)`. A bare `0.0` is DECIMAL on StarRocks **[Doc]** and would drag arithmetic into decimal rules |
| Overflow | Becomes infinity, caught by `IS_FINITE` → `#NUM!` (`compile_row.rs:541-544`) | Test `COALESCE(ABS(x) <= 1.7976931348623157E308, FALSE)`: NULL, NaN and infinity all give `#NUM!`. **[Spike 3]** |
| Division by zero | Guarded before dividing; `#DIV/0!` (`compile_row.rs:494-515`) | Same guard. StarRocks' own answer is never used |
| `INT`, `MOD`, `ROUNDUP`, `ROUNDDOWN` | `FLOOR`/`CEIL` on `DOUBLE` | StarRocks' `FLOOR` and `CEIL` return **BIGINT** and `SIGN` returns FLOAT **[Doc]**. Built from `TRUNCATE(x, 0)`, which returns DOUBLE, plus a correction of 1 |
| `ROUND` | Through `DECIMAL(38,12)` (`compile_row.rs:617-639`) | Same path, digits as an integer column. **[Spike 3]** checks halves, negatives and digits read from a cell |
| Text length and position | `LENGTH`, `SUBSTR`: characters, from 1 | `CHAR_LENGTH`, because `LENGTH` counts bytes **[Doc]**. `SUBSTR` also starts at 1 |
| Joining text | `\|\|` | `CONCAT(…)`. The SQL mode is not used to change `\|\|`: the user's own SQL would change meaning |
| Upper and lower case | Unicode | ASCII only unless `lower_upper_support_utf8` is on, which 4.2.0 has **[Doc]**. The session sets it (§7.3). Without it `=[@City]="hà nội"` would stop matching `HÀ NỘI` |
| Text order | By bytes, case-sensitive | By bytes, expected the same. **[Spike 3]** |
| Wildcards | `LIKE … ESCAPE '\'` | No `ESCAPE` clause in the grammar **[Doc]**. The pattern keeps `\` as the escape and is written through `quote_string`. **[Spike 3]** |
| Patterns | `REGEXP_LIKE`, `REGEXP_REPLACE` (`criteria.rs:275`, `compile_row.rs:931-933`) | `REGEXP(x, p)` and `REGEXP_REPLACE`. Only simple classes are used |
| Dates | `DATE_DIFF('day'\|'second', …)`, anchor 1899-12-30 (`compile_row.rs:38-107`) | `DAYS_DIFF`, `SECONDS_DIFF`, `SECONDS_ADD`; literals `DATE '…'`, `DATETIME '…'`. Checked on both sides of 1900-03-01 |
| `TODAY`, `NOW` | A text value with the workspace's local time (`compile_row.rs:1105-1122`) | Same. The engine clock is never read |
| Date and time columns | `timestamp` | `DATETIME`, which has no zone. The session zone is UTC. How an Iceberg `timestamptz` arrives is **[Spike 4]** |
| `TEXT` | `FORMAT`, `FORMAT_DATETIME` (`compile_fn.rs:284-350`) | Dates: `JODATIME_FORMAT` takes the same patterns **[Doc]**. Numbers: no `FORMAT`; rounded decimal text, thousands separators by reversing the integer part. **[Spike 3]** |
| First error in a column | `MIN_BY` (also as a window) | `MIN_BY` exists and is marked usable as a window **[Doc]**. **[Spike 3]** |
| `MIN`, `MAX`, `AVERAGE` of several values | Array functions with lambdas (`compile_row.rs:863-884`) | `ARRAY_FILTER`, `ARRAY_MIN`, `ARRAY_MAX`, `ARRAY_AVG` **[Doc]** |
| Matching blanks in a join | `IS NOT DISTINCT FROM` (`compile_tab.rs:1123`) | `<=>` |
| Error values | A text column `CODE\|reason\|arg` | Same |
| Join of a one-row total | `LEFT JOIN … ON TRUE` (`compile_tab.rs:258`) | **[Spike 5]**. Fallback: `CROSS JOIN`, equal because the right side always has one row |
| Size | At most 2 MB per tab, 64 layers (`compile_tab.rs:33-37`) | Limits for StarRocks set from **[Spike 5]** |

### 4.4 What cannot match

| Case | What the user sees |
|---|---|
| Joining a number of 1e25 or more to text | The engine's own text of that number, which can differ. Listed in the function docs |
| `LARGEINT` or `DECIMAL` with more than 38 digits in a formula | Computed as an ordinary number, about 15 digits, like a big decimal on Trino |
| A column of type `DECIMAL` over 38 digits in a sort | StarRocks has no window functions for it **[Doc]**: "“{column}” can't be sorted: its type has no order." (existing sentence, `sheetErrors.ts:72`) |
| Array, map, struct, JSON, HLL, bitmap in a formula | Unknown column, as on Trino (`calc.rs:112-133`). Shown as text, not sortable |
| Accented letters on an FE without `lower_upper_support_utf8` | `UPPER`, `LOWER` and case-insensitive matching change A–Z only. The table's open answer carries a warning |
| A function that fails parity in R4 and cannot be fixed | Refused, never approximated: "{FUNCTION} is not available for tables on StarRocks." through the existing `Unsupported` error (`errors.rs:162`). The docs list these |

### 4.5 Pivots and charts

The SQL comes from Explore's builder, so three things are left:

1. Pass `src.engine` instead of `Engine::Trino` (`viz/plan.rs:279`), and quote names by engine in `viz/fields.rs`.
   `count_if` (`viz/fields.rs:123`) exists on StarRocks **[Doc]**.
2. **Blanks in order.** `push_orderby` writes no `NULLS` clause (`chartquery.rs:835-855`), so blanks are placed by
   each engine's default. With a row limit that changes *which* rows appear. Sheets asks for `NULLS LAST` on both.
   Explore keeps its SQL; the option belongs to the caller.
3. **Too heavy.** Only Trino error names become "too heavy" (`port_impl.rs:188-215`). StarRocks memory and timeout
   errors must map to the same kind (R0).

Box plot quartiles are approximate on both engines and will differ slightly (`chartquery.rs:687-695`).

## 5. Deep reads

### 5.1 Approaches

| | Approach | Verdict |
|---|---|---|
| **A** (recommended) | Same boundary index and keyset windows, rendered per engine | One algorithm, already tested for ties, blanks and descending keys |
| B | `ORDER BY … LIMIT n OFFSET m` for every page | Sorts everything up to the page each time. S0 showed deep OFFSET is unusable |
| C | A sorted temporary copy per viewer | Copies governed rows and needs write rights |

### 5.2 What changes in SQL

- **Index statement** (`seek.rs:283-306`): same windows and same rows. It needs no outer `ORDER BY`: the build sorts
  the answer by its row number itself (`deep.rs:784-791`).
- **Window statement** (`seek.rs:526-`): same expanded `OR` form; `LIMIT n OFFSET m` instead of `OFFSET m LIMIT n`.
- **Literals** (`seek.rs:192-206`): `DATETIME '…'` for timestamps with microseconds, `CAST('…' AS DOUBLE)` for floating
  keys, text through `quote_string`, binary keys refused as not orderable (the connector returns text or hex depending
  on the bytes, `starrocks.rs:635-639`), `LARGEINT` as decimal text because it does not fit `i64` (`deep.rs:335-338`).
- **Real types.** For a table: `information_schema.columns` (`COLUMN_TYPE`, precision, scale), read as the viewer.
  For SQL sources: the wire metadata extended with scale and length. **[Spike 2]** decides whether wire metadata is
  enough for both. `is_orderable` (`window.rs`) gets the StarRocks names `struct`, `variant`, `hll`, `bitmap`,
  `percentile`.
- **Cost.** `row_number()` without a partition runs in one place and sorts the whole filtered set. The build sets
  `query_mem_limit` and `enable_spill`; a memory error becomes `window_build_too_large`, as today. **[Spike 6]**
  measures 10M and 100M rows.

### 5.3 Stable order without a unique key

Today: the sort, then a proven unique column, else every orderable column (`index.rs:517-606`); equal rows are counted
by `dup`. That stays correct on StarRocks, with one gain: Primary Key tables **declare** their key
(`COLUMN_KEY = 'PRI'` **[Doc]**). Sheets uses the declared key, composite or not, and skips the `count(DISTINCT …)`
probe (`deep.rs:374-377`). A row filter only removes rows, so the key stays unique. Views, SQL and Duplicate Key tables
keep the probe.

Pages of the unsorted first screen have no `ORDER BY` on either engine, and on StarRocks such pages overlap (F4). Target
for StarRocks: the first page stays unordered and fast; any page with an offset goes through the ordered path. The
client asks for the first page again in that order when the user scrolls past it.

## 6. Consistency

### 6.1 What can be pinned

| Source on StarRocks | Pin | How |
|---|---|---|
| Iceberg table in an external catalog | **Yes** | `FOR VERSION AS OF <snapshot id>`; id from `` `t$history` `` with the same three columns Trino uses (`port.rs:113-121`), all present on StarRocks **[Doc]** |
| Internal table | No | No time travel for internal tables was found in the documentation |
| View, SQL, saved query, virtual dataset | No | As on Trino (`source.rs:158-164`) |
| Hive, JDBC, other catalogs | No | Live |

Documentation: *Time Travel with Iceberg Catalog*, "supported from v3.4.0 onwards", marked beta (§14). At 4.2.0 the
analyzer wraps the **same** table reference when it applies a mask or row filter
(`SecurityPolicyRewriteRule.buildView`), so the version clause should survive. Because a mistake here would show data
that is hidden from the reader, it is **[Spike 7]** and a permanent live test, not an assumption.

Rules for the pin:

- **The reader's own `describe` of the current table comes first**, as today (`routes_workbook.rs:2814-2816`). Only when
  it succeeds is the id read, by the connection's service identity, then by the viewer if that fails
  (`routes_workbook.rs:2817-2840`). A refused person never triggers the service read.
- `current_snapshot_as_service` answers nothing for StarRocks today (`port_impl.rs:468-470`). Egret's patched FE checks
  grants on metadata tables, so the viewer's read may be refused; then the table opens live, as on Trino.
- **The policy of now applies to the data of then.** A mask or filter added after the pin was taken must hold at the old
  snapshot. The harder case is a masked column that was renamed: the policy names the new column, the old snapshot has
  the old one. Until spike 7 shows that StarRocks covers this, a pin is used only when the table's columns (names and
  types) are the same at the snapshot and now. Otherwise the latest data is read, with a warning like the one for
  an expired point. Two columns that swapped names pass that comparison, so spike 7 includes them.
- **Key.** Pins are keyed `catalog.schema.table` (`source.rs:86-91`) and stored in sessions and refresh points. Two
  connections can use one catalog name for different catalogs. StarRocks keys are written
  `starrocks:<database id>:<catalog>.<schema>.<table>`. Trino keys do not change, so old sessions and points stay valid.
- **Expired snapshots.** `snapshot_gone` recognises Trino's words only (`refresh/point.rs:238-243`). StarRocks' words
  come from **[Spike 7]**. An unknown error stays an error; it never becomes other data under the old time.

### 6.2 What each function promises

| | Iceberg, pinned | Live source (internal table, view, SQL) |
|---|---|---|
| Table while scrolling | One snapshot for the whole session | Each page reads the latest. If data is loaded while someone scrolls, a row can repeat or be missed |
| Count next to the table | Same snapshot | Exact at the moment it ran. A count taken from the index can be up to 10 minutes old (`index.rs:42, 82-89`) |
| Cell formula, calculated column | Same snapshot as the table | Latest at calculation. Two formulas in one sheet can read different moments |
| Pivot, chart | Same snapshot | Latest, reused for at most 60 s (`viz/cache.rs:23`) |
| Refresh point | Everyone sees the snapshot taken | The run checks that the table can be read. It does not freeze it |
| Dashboard tile | The point, or the latest | Latest |

To shorten the 10 minutes for internal tables, the index key can carry a **change mark**: the newest
`VISIBLE_VERSION_TIME` from `information_schema.partitions_meta` **[Doc]**. It is not a pin. It only makes an old index
unusable after a **load**; it does not move when a policy changes. After a new row filter, a cached index or count can
stay up to 10 minutes old, as on Trino today. Rows do not: every window still runs as the reader, under the policy of
that moment. Whether a viewer or the service user may read it is **[Spike 8]**; without it the 10 minutes stay.

### 6.3 What the screen says

Today `live_source` appears only when a refresh policy exists (`refresh/point.rs:152-156`), and the frontend does not
use `pinned`. So someone reading an internal table is not told that it moves. Target, for every live table on both
engines:

- A small **Live** mark in the table header. Tooltip: "Shows the latest data. Rows can change while you scroll."
- With a schedule or "Update for everyone": the existing sentence "Live data: this source cannot be held at a point in
  time." (`refresh/point.rs:140`).
- The refresh dialog lists live tables: "These tables always show the latest data: {names}."

A frozen copy of an internal table was considered and rejected: rows differ per viewer, so one shared copy would break
row filters, and a copy per viewer would store governed data outside the engine.

## 7. Security

### 7.1 Who runs the query

- **Impersonation** works today: a service login, then `EXECUTE AS <user> WITH NO REVERT` on a fresh connection
  (`starrocks.rs:189-195, 235-240, 271-273`). With JWT the user logs in as themself, only over TLS (`:216-220`).
  Connections are never pooled, for a measured reason (`:3-37`). Nothing here changes that.
- **Ranger** row filters and masks are applied by the FE to text queries of that user.
- **`masked`** comes from Egret's own evaluation, not from the engine (`mask.rs:3-6`). It asks **every** engine profile
  and answers only when all agree (`viewer_masks.rs:45-50`). A table reachable from both engines with a mask on one
  only is therefore "unknown". Safe, but vague. Target: ask the profile of the engine behind this connection. If that
  engine has no profile, keep the all-agree rule. Internal tables have no registered catalog, so the answer stays
  unknown.
- **Refusals** become `Forbidden`, but only when they answer **the reader's own statement**: code 5203 **[Measured]**
  and 5204 (views, `engine-versions.md:64`; not measured). `EXECUTE AS` without the IMPERSONATE right answers 5203 too
  **[Measured]**. That is a setup fault: login, `EXECUTE AS` and `SET` keep an error of their own, so a broken service
  login never tells every reader that they have no access. A missing table is 5502 **[Measured]** and becomes "not
  found". The engine's words go to the log only, as for Trino (`port_impl.rs:32-35`).

### 7.2 Values in SQL

F1 rules out binding. Every value goes through `egret_query_api::quote_string`, the one escaper in the workspace, which
doubles `\` before `'` for StarRocks (`dialect.rs:22-29`).

- One function, `render_text(engine, sql, params)`, placed next to `quote_string`, replaces `?` with literals. It
  extends `lift_engine::inline` (`lift_engine.rs:64-118`), which already refuses a count mismatch and SQL that ends
  inside a string. The StarRocks scanner also knows backtick names, `\` inside strings, and `"…"` as a string.
- `lift_engine.rs:97` escapes by doubling `'` only. That is right for Trino and an injection on StarRocks; the refusal
  at `:158-165` guards it. The refusal is removed in the **same commit** that switches this line to `quote_string`.
- Source SQL has already passed the read-only gate, which refuses the comment and quoting forms two lexers could read
  differently (`readonly.rs:18-28`).
- **What an escaping mistake would cost.** `execute` has no guard against a second statement
  (`starrocks.rs:104-110`), and StarRocks runs every statement it is sent. So one mistake is a second statement, not
  only a wrong filter. A test renders every kind of Sheets statement with `;`, `\'` and a trailing `\` in its values and
  proves that the result parses as **exactly one read-only statement**.
- **`describe` refuses any `;`**, also inside text (`starrocks.rs:129-138, 370`). A statement with values written in must
  not go through it, or a filter on `a;b` fails. Sheets describes the bare source only; the types of calculated columns
  come from the compiler. A source whose own SQL holds a `;` inside text stays refused, as today.
- On StarRocks, Sheets calls only verbs without parameters. A test fails if a Sheets path passes parameters to a
  StarRocks connection.
- A side effect: StarRocks TIME columns, refused with bound parameters (`starrocks.rs:513-527`), and midnight
  timestamps, which lose their time part there (`:615-618`), do not arise in text mode.

### 7.3 Session

StarRocks sessions run on server defaults today; the connector sets nothing after login (`starrocks.rs:267-280`).
Sheets sets, after `EXECUTE AS` and before its one statement, in this order. A user without rights could set
`query_timeout` and `lower_upper_support_utf8`; `SET GLOBAL` was refused **[Measured]**. Except for
`lower_upper_support_utf8`, a setting that fails stops the read.

| Setting | Value | Why |
|---|---|---|
| `sql_dialect` | `starrocks` | Under `trino` a `\` in text is no longer an escape **[Measured]**: `'a\\b'` has 4 characters instead of 3. Doubled quotes keep the text closed, but every value with a `\` changes and filters match the wrong rows |
| `sql_select_limit` | `9223372036854775807` (StarRocks' own default) | With a limit of 3, a read returned 3 rows and no error while the count said 5,000 **[Measured]**. A server-wide limit would cut tables and exports silently |
| `sql_mode` | `ONLY_FULL_GROUP_BY` (StarRocks' own default) | An operator's global `ALLOW_THROW_EXCEPTION` would turn `#VALUE!` into a failed query. `PIPES_AS_CONCAT` and `MODE_DOUBLE_LITERAL` stay off so a saved query means the same as in SQL Lab |
| `query_timeout` | The request's own limit, at least 1 s | A dropped client is noticed, but the server should stop by itself |
| `time_zone` | `UTC` | `window.rs` reads zone-less times as UTC. `now()` in a source is then UTC |
| `lower_upper_support_utf8` | `true` | Unicode case, as on Trino. The one setting that changes a user function (`upper`, `lower`) in a source. An ordinary user may set it **[Measured]**. If the FE does not know it, go on and warn (§4.4) |
| `query_mem_limit`, `enable_spill` | For index builds only | §5.2 |

`quote_string` holds under every mode tried: `NO_BACKSLASH_ESCAPES` and `ANSI_QUOTES` did not change how `\` and `''` are
read **[Measured]**.

**Hints.** A `SET_VAR` hint inside a subquery did change `query_timeout` and `sql_dialect` **[Measured]**, so it can undo
the table above. `/*+` in a StarRocks source is refused with "optimizer hints are not allowed in sheet sources" (F8).
The check runs on the source text **as written**, before any value is put in, both when a source is saved and at
**every read**: old workbooks, saved queries and datasets can hold one or gain one later.

### 7.4 Limits and cancel

- Every read keeps its outer timeout (`port_impl.rs:577-594`). Dropping the connection stops the query on StarRocks;
  that was measured on 4.1.6 and is pinned by tests (`starrocks.rs:313-317`).
- "Cancel" for index builds needs an id. Sheets keeps the connection id and sends `KILL QUERY <id>` from a second
  connection **with the same login**. That works with and without `EXECUTE AS` **[Measured]**. Another login gets 5203
  and needs the OPERATE right **[Measured]**, although the documentation says `KILL` needs none.
- **Who may use an id.** All readers of an impersonated connection share the service login, so StarRocks would let any of
  them stop any other's query. In Sheets, Egret alone prevents it: the id is never taken from a request or sent to a client. It
  stays in the server's own table (as Trino's ids do, `tracked.rs:18-39`), tied to workspace, user and connection, and
  a cancel looks it up by those. A test proves that another person cannot cancel it.
  SQL Lab uses the same login; whether a user can send `KILL` there is outside this spec and was not checked.
- No progress figure; the client already shows a plain "building" state without one.

### 7.5 Places that assume Trino

A reviewer can check this list against the diff.

| Place | Assumption |
|---|---|
| `seek.rs:97-103, 192-216, 283-306, 526-` | `"name"`, literals, `OFFSET` before `LIMIT`, `varchar` cast |
| `filters.rs:128-129, 190` | Trino quoting (on StarRocks `"name"` would be a **constant string**: the filter would compare text with text and quietly return all rows or none), `ESCAPE '\'` |
| `window.rs` `cast_type`, `is_orderable`, `column_type` | Trino type names; `boolean` never arrives from StarRocks |
| `deep.rs:313-349, 374-377, 390-393` | Literals, probe quoting, memory error words |
| `calc.rs:160-188, 276-347, 372-421` | Quoting, `CAST(? AS varchar)`, even in the plan for other engines |
| `lift_engine.rs:97, 193, 203-217, 317-335, 452` | Escaping, quoting, type names |
| `source.rs:105-138, 173`; `refresh/point.rs:238-243, 510`; `port_impl.rs:468`; `port.rs:113-121` | Pins are Trino only |
| `viz/plan.rs:279`; `viz/fields.rs:79-196` | Engine constant, quoting |
| `viz/drill.rs:336` | Text form of a timestamp with zone |
| `routes_export.rs:559-576` | Quoting, `OFFSET` before `LIMIT` |
| `port_impl.rs:25, 188-215` | Policy and resource errors by Trino name |
| `routes_workbook.rs:2918`; `routes_formula.rs:156` | Lookups resolved for Trino only |
| `egret-sheets-formula/src/*` | §4 |

## 8. API and documentation

**API.** No new route. `openapi.json` changes only as follows; the contract is fixed before backend and frontend split.

- `ColumnMeta` and `Cell`: unchanged. StarRocks booleans become `b` instead of `n`; decimals keep their digits.
- `TabWarningCode` gains `ascii_case_only` (§4.4). `live_source` is also sent when a workbook refreshes on open.
- `ObjectHeader` already says whether the read is pinned; the **Live** mark uses it and `OpenTabResponse.pinned`.
- `unsupported_engine` stays in the contract until the last slice, then is removed from the descriptions of routes that
  can no longer return it. Its sentences stop naming Trino (`useSheetViz.ts:24`, `viz/port.rs:78`,
  `routes_workbook.rs:446-453, 668-675`).
- `OpenTabResponse.session` is `null` for live tables, as today.

**Port.** `QueryExecPort` gains a verb that runs one text statement under a session profile. Its default refuses, like
`execute_with_params` does (`connector/mod.rs:107-128`). On Trino it is `execute_as`.

**Configuration.** No new key and no workspace switch: each slice opens for everybody when it merges (§13, Q2).

**Docs** (`egret-data/docs`, English and Vietnamese, same PR group as each slice): Sheets overview and tables (what
Live means), functions (StarRocks column, §4.4), pivots and charts, import and export, REST errors, known limitations
(remove what a slice delivers), engine versions (4.1 or newer; patched FE recommended). Screenshots of the Live mark
and the refresh dialog.

## 9. Slices

The first idea was: count, summary and deep reads; then pivots and charts; then formulas. **The code confirms that
order**, with two additions: a foundation slice, because errors and types are wrong for everything above them, and pins
before pivots, because otherwise pivots would ship with a promise that changes later.

| Slice | Content | Size | Needs |
|---|---|---|---|
| **R0 Foundation** | Spikes 2 and 4. Typed errors beyond #1365 (missing, timeout, memory, setup). Real column types. Session settings. `render_text`. Hint refusal at every read | M | #1365 merged |
| **R1 Read** | Dialect in seek, filters, windows. Sort, filter, deep rows, count, summary, Ctrl+Arrow. Declared key. `KILL QUERY`. Live mark | L | R0 |
| **R2 Take out** | Row stream from StarRocks with cancel, export to the workspace limit, extract to cells | M | R1, G6 on main |
| **R3 Hold still** | Iceberg pins, refresh points, expired snapshots, change mark | M | R1, spikes 7 and 8 |
| **R4 Pivots and charts** | Engine passed through, blanks last, drill-through, dashboard tiles, pivots in cells, floating charts. Without calculated columns | M | R1; after R3 if possible; G4 and G5 on main |
| **R5 Formulas** | R5a: dialect trait, Trino text unchanged (M). R5b: StarRocks row functions (M). R5c: whole-column, conditional, lookup (L). R5d: formulas in cells, formula check (S). R5e: pivots over calculated columns (S) | L | R1; spikes 3 and 5 |
| **R6 Close** | Performance run, docs sweep, removal of `unsupported_engine` | S | All |

- The refusal and the page order are fixed before this phase, in issue #1365. If page order is not in it, R0 takes it.
- R2, R3 and R5a can run in parallel after R1.
- Until R5c, a StarRocks table with a calculated column shows its rows and one sentence in that column, instead of
  failing as a whole. That is part of R1.
- Security parts (typed errors, `render_text`, session, pins under a policy) get a security review before merge.

## 10. Tests

**Goldens.** The corpus holds 753 cases marked for tables: 497 row cases, 251 table cases and 5 by hand
(`egret-sheets-formula/tests/golden/{cases,tab_cases,hand}.tsv`). They run on Trino today (`golden_trino.rs`). The
runner becomes engine-neutral:

- `support/engine.rs` with `Trino` and `StarRocks`, one `query(sql)` each.
- `golden_starrocks.rs`: same inputs; compared with the golden **and** with a stored Trino result file, so Trino need
  not run at the same time. The file is written by the Trino run and checked for staleness by a hash of the generated
  SQL.
- `KNOWN_DIFFS` per engine, with a reason and the pinned wrong value, as today (`golden_trino.rs:28-`).
- Edge file `starrocks_edge_values.rs`: NaN, infinities, 1e25, `LARGEINT`, decimals of 38 and 39 digits, 1900-02-28 and
  1900-03-01, accented and four-byte characters, `\`, `'`, `` ` ``, `"`, `%`, `_`, trailing spaces.

**Without an engine** (every CI run): SQL snapshots for both dialects, the injection suite with StarRocks payloads
(`\'`, trailing `\`, `;`), "a rendered statement is exactly one read-only statement", "hints are refused at every
read", "no parameters on StarRocks", "no engine function outside `dialect/`".

**Live, StarRocks only** (`EGRET_TEST_STARROCKS_URL`, as `connector_starrocks*.rs` and `serving_starrocks_live.rs`):
windows against a full `ORDER BY` with ties, blanks, descending keys and a composite key; two viewers with Ranger, a row
filter and a mask across every function; the same two viewers at a **pinned** snapshot, also after a policy change and
a rename; expired snapshot; cancel, also by another person; a refused reader against a service login without
IMPERSONATE; a filter on `a;b`; server defaults set to a row limit of 3 and the `trino` dialect.

**In CI.** There is one local runner, and the note at `justfile:420` says CI has no engine. The `rust` job stays
without one. A separate `sheets-starrocks` job:

- runs nightly, on demand, and on PRs labelled `run-starrocks`, like `conformance.yml`;
- starts **one** container, the pinned all-in-one image the conformance stack uses (`tests/conformance/lib/stack:38`),
  with memory limits for the container, FE heap and BE, and no Trino beside it;
- shares a concurrency group with `conformance`, so two heavy stacks never run together;
- fails when the engine does not start; a skip is never a pass.

The limit is chosen after **[Spike 9]**. Ranger is too heavy for this job; the two-viewer test runs before each merge
of R1, R3, R4 and R5 on the development machine, with its log in the PR.

## 11. Spikes

Run on StarRocks 4.2.0 (Egret's all-in-one image), in a container of its own. Each ends as a line in this document.

| # | Question | Statement | Decides |
|---|---|---|---|
| 1 | Is OFFSET without ORDER BY ignored? | **Closed 2026-12-27.** `LIMIT 5 OFFSET 200` gives other rows than `LIMIT 5`; offset 4998 of 5,000 gives 2 rows; `EXPLAIN` shows the offset. Pages without `ORDER BY` overlap (F4). `ORDER BY` over 100,000 rows without LIMIT returns all 100,000, not the documented 65,535 | Every page with an offset is ordered. Export needs no LIMIT of its own, but `sql_select_limit` must be pinned |
| 2 | What does the wire say about types? | `SELECT CAST(1.5 AS DECIMAL(20,4)), TRUE, CAST(1 AS LARGEINT), [1], map{1:2}, PARSE_JSON('{}'), CAST('a' AS CHAR(3)), CAST('2026-01-01 00:00:00.123456' AS DATETIME)`; compare column type, length, decimals with `SELECT COLUMN_NAME, COLUMN_TYPE, COLUMN_KEY FROM information_schema.columns WHERE TABLE_SCHEMA='s'`, for an internal and an Iceberg table | §5.2 |
| 3 | Do values match Trino? | `SELECT CAST('abc' AS DOUBLE), CAST('NaN' AS DOUBLE), CAST('1d' AS DOUBLE), CAST(' 12 ' AS DOUBLE), CAST('1e999' AS DOUBLE), 1e308*10, POW(10,400), POW(0,-1), ROUND(2.5,0), ROUND(-2.5,0), ROUND(CAST(1234.5 AS DECIMAL(38,12)),-2), CHAR_LENGTH('hà'), 'a%b' LIKE 'a\\%b', 'a\\b' LIKE 'a\\\\b', JODATIME_FORMAT('2026-03-05 15:04:05','EEEE d MMM yyyy hh:mm a'), 'a' < 'B', 'é' > 'z'; SET lower_upper_support_utf8=true; SELECT UPPER('hà nội');` then `MIN_BY(e, o) OVER ()` | §4.3 |
| 4 | Times with zone | On an Iceberg table with a `timestamptz`: `SET time_zone='UTC'; SELECT ts FROM ice.s.t; SET time_zone='Asia/Ho_Chi_Minh'; SELECT ts FROM ice.s.t;` | `time_zone`, filters on such columns |
| 5 | Does compiled SQL plan? | `SELECT * FROM (SELECT 1 AS a) t LEFT JOIN (SELECT COUNT(*) AS n FROM s.t) j ON TRUE`; then generated SQL with 10, 32 and 64 layers and 0.5, 1 and 2 MB: time of `EXPLAIN` | Joins, limits |
| 6 | Cost of an index | The boundary statement of §5.2 on 10M and 100M rows, with and without `enable_spill`: time and peak memory | Timeouts, memory limit |
| 7 | Pins under a policy | As a user with a row filter and a mask: `` SELECT snapshot_id FROM ice.s.`t$history` WHERE is_current_ancestor ORDER BY made_current_at DESC LIMIT 1 ``; `SELECT * FROM ice.s.t FOR VERSION AS OF <old id>`; the same after a column was renamed; **after a row filter or mask was added once the pin was taken; a masked column renamed, then read at the old snapshot under its old name; two columns that swapped names, one masked;** `… AS OF 42`; a snapshot written by Trino one second earlier | §6.1. If a filter or mask is lost in any case, R3 stops and StarRocks stays live |
| 8 | Change mark | As an ordinary user and as the service user: `SELECT MAX(VISIBLE_VERSION_TIME) FROM information_schema.partitions_meta WHERE DB_NAME='s' AND TABLE_NAME='t'` before and after an insert | §6.2 |
| 9 | Memory in CI | Peak memory of the all-in-one image while the golden suite runs with FE heap 2 GB and BE limits of 2, 4 and 6 GB | §10 |

## 12. Risks

| Risk | Answer |
|---|---|
| A value reaches StarRocks badly escaped | One escaper, one renderer, pinned dialect, the "exactly one statement" test, injection suite, live test with hostile text |
| An external engine runs an official FE image, which has other holes (`engine-versions.md:22-40`) | Sheets avoids the prepared-statement and `PIVOT` holes (the gate allows neither table functions nor `PIVOT`, `readonly.rs`). The rest applies to every Egret feature; the engine page already warns |
| Quiet wrong results from `"name"` read as text | Quoting only through the dialect. Live tests compare filtered counts with known answers |
| Time travel is marked beta | Pins only after spike 7. If a pin fails, the table is live and says so |
| StarRocks caches Iceberg metadata, so "latest" can lag behind Trino | The snapshot id is read from StarRocks, so a session agrees with itself. Documented |
| Trino regressions from the dialect work | R5a changes no generated text; snapshots prove it |
| Heavy index builds on a small cluster | Memory limit, spill, timeout, existing "too large" sentence |
| The compiler changes while other Sheets branches land | StarRocks starts after them, by the owner's order |

## 13. Decisions of the owner

All four are answered. Nothing is open.

| # | Question | Answer |
|---|---|---|
| Q1 | Fix the two defects found here now, or wait for the StarRocks phase? | **Answered: now**, separately, in issue #1365 |
| Q2 | When a slice merges, does it work for everyone at once, or behind a workspace switch until the end? | **Answered 2026-12-27: at once.** Each slice is complete by itself, and nothing that works today is taken away |
| Q3 | Internal StarRocks tables cannot be frozen. Is "always live, clearly marked" enough for scheduled workbooks, or should scheduling be refused when a workbook has such a table? | **Answered 2026-12-27: live and marked.** Scheduling stays allowed. Refusing would also block the workbook's Iceberg tables |
| Q4 | If a function gives a different result on StarRocks and cannot be fixed, refuse it or show the different result with a note? | **Answered 2026-12-27: refuse**, with one sentence. A wrong number that looks right is worse than a missing one |

## 14. Sources

StarRocks documentation and source, tag `4.2.0` unless noted, repository `github.com/StarRocks/starrocks`. Published
pages are under `docs.starrocks.io/docs/`.

- Time travel: `docs/en/data_source/catalog/iceberg/iceberg_timetravel.md`. Metadata tables:
  `docs/en/data_source/catalog/iceberg/iceberg_meta_table.md` (read on `branch-4.2`).
- SQL modes, `query_timeout`, `query_mem_limit`, `sql_dialect`, `time_zone`: `docs/en/sql-reference/System_variable.md`.
- OFFSET and ORDER BY: `docs/en/sql-reference/sql-statements/table_bucket_part_index/SELECT/SELECT_OFFSET.md`,
  `SELECT_ORDER_BY.md`. The planner that carries the offset: `SplitLimitRule.java`, `PlanFragmentBuilder.java`
  (`branch-4.2`).
- Decimal, cast, `jodatime_format`, `min_by`, `array_filter`, `KILL`: `docs/en/sql-reference/…` (`branch-4.2`).
- `information_schema.columns`, `partitions_meta`: `docs/en/sql-reference/information_schema/`.
- Function list and return types: `gensrc/script/functions.py`. Grammar: `fe/fe-grammar/…/StarRocks.g4`,
  `StarRocksLex.g4`. Policy rewrite: `SecurityPolicyRewriteRule.java`, `QueryAnalyzer.java`. Upper and lower case:
  `be/src/exprs/string_functions.cpp`, `SessionVariable.java`.

A statement that something is missing (`TRY_CAST`, `IS_FINITE`, `ESCAPE` in `LIKE`, `IS NOT DISTINCT FROM`) means it was
not found in the 4.2.0 grammar or function list.
