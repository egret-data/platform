# R5 Egret Sheets: the rows of connected tables in a sheet's file (design)

- **Status:** draft for the owner. Decisions to confirm: section 9.
- **Code read at:** `batch/sheets-9` @ `ab5d00f41` (`export/{run,styled,rules,xlsx}.rs`, `routes_export.rs`,
  `lift_engine.rs`, `sheet/objects.rs`) and `rust_xlsxwriter` 0.107.0.
- **Today:** an export of a sheet tab leaves the cells of a connected table blank and says so
  (`table_not_exported`, "extract them to cells first"). A table that fills its sheet exports with all its rows.

## 1. Recommendation

**The file shows each table where it stands, as on the screen. An Excel file adds one worksheet with all rows for each
table that is longer or wider than its place.**

| | Excel, whole tab | CSV, whole tab | A selection (both) |
|---|---|---|---|
| Table fits its place | In place, complete | In place, complete | The selected cells |
| Table is larger | First rows in place, all rows on a worksheet named after the table | First rows in place and a notice; all rows in place in the case of section 4 | The selected cells of the first rows |
| You may not read it | Its name in place, a notice | The same | The same |

Every sheet cell keeps its address: C3 stays C3. That is a promise of the current export, and notes, totals and rules
below or beside a table depend on it.

**Not chosen**

- *Push the cells below a table down.* Breaks addresses, and tears apart what stands beside the table.
- *Write over the cells below.* Loses the user's data.
- *Only the rows on screen.* A table of 48,210 rows with 8 in the file is what people complain about.
- *A ZIP of CSV files.* Changes what "CSV" downloads. It can come later without undoing this.

## 2. What is in place

A table's place is its footprint: a caption line, a header line, then `size.rows` rows of `size.cols` columns (at most
500 by 500).

- **Caption:** the name. In Excel, when rows are elsewhere: `Orders: first 8 of 48,210 rows. All rows are on the sheet
  "Orders".` If the row limit cut the table there is no total, and it says `the first 951,790 rows`.
- **Header:** labels of the visible columns in their order, bold.
- **Rows:** from the first one in the table's sort, not from where somebody scrolled to. The scroll position is not stored.
- Fewer rows than the place holds: the rest stays blank.
- Numbers, dates and long numbers go through the writer of data tabs, with each column's number format. The table's own
  looks (`TableStyles`) are step 4. Its own colour rules stay out and are counted, as today.

**Rules and alternating colours of the sheet** colour nothing under a table on screen. Once those cells hold values:

- every rule is cut around the tables (today only "is empty" and custom formulas are);
- a custom formula that *reads* a cell under a table is left out and counted, because on screen that cell is blank;
- fills of alternating colours skip the footprint.

## 3. Whose rows

- **Rights:** the person who exports. Each table runs through `execute_stream_as` with their user id, so row filters and
  masks apply in the engine. Nothing is taken from a cache of another person. `sheet:export` is checked first, as today.
- **View:** the table's filters, sort, visible columns and calculated columns, compiled by the code of data tabs
  (`tab_context`, `rows_sql`).
- **The same data as the formulas:** the table reads at the pins the sheet is evaluated with (`read_pins`), so
  `=SUM(Orders[total])` equals the sum of the rows in the file. `tab_context` takes a session or nothing today; it needs a
  form that takes pins. A source without snapshots is read live, and the two can differ as they can on screen.
- **Refused, or an engine that Sheets cannot page (StarRocks today):** the job goes on, the caption holds the name, and
  `table_not_exported` says why. The name is no news: it is in the document they can open.
- **An engine error or timeout while reading fails the job.** A file that silently lacks rows is worse than a retry.
- **Audit:** one `sheet.export` row as today, plus `tables` (how many) and `table_rows`. No names, no values.

## 4. CSV

A CSV has one grid. All rows of a table go in place when **all** of these hold:

1. the export is the whole tab;
2. exactly one table on it is longer than its place;
3. no filled cell, table or pivot stands below that table in its columns.

This is the common sheet with one table and notes above or beside it. The rows then run on below the footprint, and cells
beside them stay on their rows. Only visible columns that fit `size.cols` are written, unless nothing stands to the right
either; then all are.

Otherwise the file has the first rows and a new notice, `table_rows_not_exported` (`count` = rows in the file): *The file
has the first 8 rows of "Orders". For all rows, export as Excel or download the table.*

"Download the table" needs two items in the table's ⋮ menu: **Download as CSV** and **Download as Excel (.xlsx)**. The
server already does this: `POST …/tabs/{objectId}/export`.

## 5. Formulas

Cells hold results, as today, never formulas, so nothing in the file recalculates and nothing depends on which rows are in
it. A formula over a table counts all rows the person may read, also when the row limit cut the file. The caption and the
notice say the table is cut, so the difference can be explained.

An import reads one worksheet and gets plain cells. The link to the source does not come back.

## 6. Limits

| Limit | Value | Past it |
|---|---|---|
| Rows of a file | `export_max_rows` (default 1,000,000) over all: the sheet's own rows first, then the tables by position. A row in place and on its worksheet counts once | Stop, `truncated: true`, the notice of today |
| Rows of one worksheet | 1,048,575 and a header | The same |
| Table cells in place, all tables | 200,000, the limit of filled cells | The table has only caption and header in place; its rows are on its worksheet, or in the CSV notice |
| Columns of a worksheet | 16,384 | `export_too_wide`, as for data tabs |
| Tables of a sheet | 50 (exists) | |
| Time | 10 minutes for the whole job (exists) | `export_timeout` |

Tables are read one after another, one query each: an export must not take 50 engine slots.

Worksheet names: the table's name made safe (31 characters), unique without regard to case, ` (2)` when taken. The sheet's
own worksheet is first and is the one that opens.

## 7. Memory and order of writing

1. Plan in the request, as today: rights, the sheet model, and for each table its SQL or its refusal.
2. In the job, for each table: open its stream and keep up to `size.rows + 1` rows. If the stream ends there, the table is
   complete in place. If not, add a worksheet, write the kept rows and then stream the rest to it.
3. Write the sheet's own worksheet last, now that the rows in place are known. It was added first, so it is the first tab.

The Excel library allows this. In constant-memory mode every worksheet has its own temp file and its own current row, and
the order of tabs is the order they were added in. **Read in the source, not run:** step 1 starts with that test.

Memory is then the sheet model, at most 200,000 cells in place and one batch of rows, whatever the size of the tables.
Disk holds each worksheet's temp file beside the output, as for data tabs today. For a CSV that runs on, the rows of the
table are joined with the filled cells of the sheet row by row.

`ExportPlan::Styled` and `ExportPlan::Sheet` get a list of table plans; `ExportPlan::Data` and its writer are reused. A
cancel stops the open query and deletes all files, as today.

## 8. Steps, size and tests

| Step | What | Size |
|---|---|---|
| 1 | Excel: tables in place and their worksheets, pins, limits, notices, rules around tables | L |
| 2 | CSV: in place, running on, the new notice | M |
| 3 | Frontend: the two download items, the new notice; docs in both languages | S |
| 4 | Looks of the table in place | S |

Steps 1 and 2 ship together: until then the notice of today stays right. Step 3 can start at once.

**Tests, red first**

- Two people, a mask and a row filter, two tables: each file has only that person's rows, in place and on the worksheet;
  the masked value is nowhere in the file (all parts read as text). Once with the fake engine, once on a live Trino.
- `=SUM(Orders[total])` equals the sum of the worksheet's rows while the source gets new rows between open and export.
- Filters, sort, hidden, reordered and calculated columns match a data tab export of the same table, cell by cell.
- `size.rows` rows, one fewer, one more, and none: worksheet or not, and the caption.
- Every filled cell of the sheet is at its address with tables above, below, beside and touching.
- A selection through a table, and one that misses it: no worksheet, no query for a table it does not touch.
- CSV: each of the three conditions of section 4 broken on its own.
- Row limit inside the first table, between two tables and inside the sheet; the audit row equals the file.
- A refused table beside a good one; an engine error halfway; cancel during the second table: no file, no query left.
- Rules: the LibreOffice comparison of `g7b_rules_in_libreoffice` with values under the tables; a formula that reads a
  table's cell is left out.
- Names: 31 characters, two that differ in case, the sheet's own name, `History`.
- Memory: 1,000,000 rows in two tables stay under the peak of a data tab export plus 50 MB.

## 9. Decisions to confirm

| # | Question | Default |
|---|---|---|
| D-E1 | A large table in Excel: its own worksheet, with the first rows also in place? | Yes |
| D-E2 | A CSV runs on below the table when nothing is in the way? | Yes |
| D-E3 | One table cannot be read by the engine: fail the job, not a notice? | Fail |
| D-E4 | The row limit counts all tables of a file together? | Yes, it is the admin's limit on what leaves |

**Risks:** a sheet with many large tables can meet the 10 minutes; the message then names downloading one table. Files get
larger than people are used to, because a table of 8 visible rows can bring a million.
