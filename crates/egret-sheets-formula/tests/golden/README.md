# Formula goldens (format v1)

Expected results for every published Sheets function (spec §8, S2-14), recalculated by a pinned
LibreOffice (decision O3) and committed. Tests and CI read these files only; they never run LibreOffice.
Regenerate with `just sheets-golden` (see `tools/sheets-golden/README.md`).

| File | Oracle | What it holds |
|---|---|---|
| `cases.src.tsv` | source | Row cases you edit: `id fn paths formula inputs` |
| `tab_cases.src.tsv` | source | Tab cases you edit: `id fn paths fixture formula` |
| `fixtures.json` | source | Base tables (`bases`) and lookup tabs (`lookups`) for the tab cases |
| `cases.tsv` | LibreOffice | Row cases with results |
| `tab_cases.tsv` | LibreOffice | Tab cases with one result per base row |
| `hand.tsv` | hand (`#hand`) | Cases where LibreOffice differs from Excel, expected value from Microsoft's function page |
| `g6_<batch>.src.tsv` | source | G6 T3 batch row cases (`g6_common`, …), same columns as `cases.src.tsv`, sheet path (`S`) only |
| `g6_<batch>.tsv`, `.xlsx` | LibreOffice | One generated pair per batch; `ONLY=g6_common tools/sheets-golden/recalc.sh` regenerates one |
| `cases.xlsx` | generated | The workbook LibreOffice recalculated; open it in Excel to spot-check |
| `ironcalc_diffs.tsv` | IronCalc 0.9.1 | Row cases where IronCalc disagrees with the golden (B6 burns this down) |

A formula has one oracle: a formula in `hand.tsv` is never also in `cases.tsv` or a batch. Ids are unique across all files.

## Header

Every generated TSV starts with three lines, checked by `tests/golden_runner.rs`:

```
# egret-sheets formula goldens, format v1; see tests/golden/README.md
# oracle: libreoffice=26.8.3.1 package=4:26.8.3.1-0+deb13u1 image=egret-sheets-golden (tools/sheets-golden/Dockerfile)
# columns: id	fn	paths	formula	a1	inputs	expected
```

`package` must equal `ARG LO_VERSION` in the Dockerfile. `hand.tsv` says `# oracle: hand #hand (…)`.

## Columns

Fields are tab-separated; JSON fields are compact with sorted keys.

| Column | Meaning |
|---|---|
| `id` | Unique: `sum_02` (row), `t_sumif_11` (tab), `h_min_01` (hand) |
| `fn` | Function(s) the case covers; `INDEX,MATCH` counts for both |
| `paths` | `D` data tab (Trino), `S` sheet tab (IronCalc), `DS` both |
| `formula` | The formula as a user types it, with structured references (`[@Qty]`, `Sales[Qty]`, `T[Key]`) |
| `a1` | The same formula in A1 form as evaluated in `cases.xlsx` (row cases: always row 2) |
| `inputs` (row) | `{"Qty":5,"Day":"2024-02-29",…}`: base columns of the current row; a missing column is a blank cell. Batch cases may add `"cells":{"K1":"Name","K2":5}` (K1:Z99) for a block with a header row, such as a `D*` database and criteria; such a case gets its own sheet named after its id |
| `tables` (tab) | `{"base":{"name":"Sales","cols":[[name,type]…],"rows":[[…]…]},"lookups":[{"name","cols","rows"}…]}` |
| `expected` | One cell (row, hand) or an array with one cell per base row, in base row order (tab) |
| `source`, `note` | `hand.tsv` only: Microsoft URL, the quoted rule and what LibreOffice returns |

Base columns (A..H in the workbook), with their data-tab SQL types:
`Region varchar, Note varchar, Qty bigint, Price double, Revenue double, Day date, Crit varchar, Flag boolean`.
Input values are JSON: strings, numbers, booleans, dates as `"YYYY-MM-DD"`, `null` = blank.
Lookup tabs: `T(Key varchar, Val double, Amt double, Note varchar)`, `N(Key bigint, Val double, Label varchar)`,
`A(Lo bigint, Grade varchar)`; `T` has a duplicate key (`east`, first wins), a null key and `Hà Nội`.

## Cells

| Cell | Meaning |
|---|---|
| `{"t":"n","v":"15.5"}` | Number as text, `%.15g` (15 significant digits, what Excel shows); `-0` is `0`; `0.1+0.2` is `"0.3"` |
| `{"t":"s","v":"east"}` | Text, kept byte for byte (Vietnamese and combining marks included) |
| `{"t":"b","v":true}` | Boolean |
| `{"t":"e","v":"#N/A"}` | Error, one of `#DIV/0! #N/A #VALUE! #REF! #NAME? #NUM! #NULL!` |
| `{"t":"e","v":"#VALUE!","lo":"Err:502"}` | LibreOffice-only error mapped to the code LibreOffice itself writes to XLSX; compare `v` only |
| `{"t":"d","v":"2024-02-29","serial":"45351"}` | Date (or `YYYY-MM-DDTHH:MM:SS`) the cell is formatted as, plus the 1900-system serial |
| `{"t":"null"}` | Empty result |

Dates: serials count days from 1899-12-30, valid from 1900-03-01 (earlier inputs are refused by the
generator). `EOMONTH`/`EDATE` return a plain serial (`t:"n"`), as in Excel, until the cell is formatted.

## How B4 (data tab, Trino) should load these

Use `tests/support/golden.rs` (`row_cases()`, `tab_cases()`, `hand_cases()`, `Cell`). For a D-path case:

* row case: build a one-row base from `inputs` (missing columns are SQL `NULL`), compile `formula`, run it;
* tab case: build the base and each lookup from `tables` (`VALUES` relations with the listed types), compile
  `formula` as a calc column on `base.name`, and compare row `i` of the result (in base row order) with
  `expected[i]`;
* compare by cell type: numbers by `%.15g` text (`support::golden::fmt15g`), dates by `serial` (or by `v`
  for a SQL `DATE`), errors by `v`, ignoring `lo`; `hand.tsv` rows win over LibreOffice on conflict.

`tests/support/trino.rs` runs SQL (`EGRET_TRINO_CONTAINER` or `EGRET_TRINO_URL`) and returns
`Err(reason)` when neither is set; print it with `trino::skip` so a missing Trino never passes silently.

## Left out on purpose

LibreOffice differs from Excel (or Excel is undocumented) for these, so they are neither LibreOffice goldens
nor hand cases yet:

* text numbers typed as `SUM`/`AVERAGE` arguments (`SUM("3",1)`), and `"TRUE"` as an `AND`/`OR` argument;
* booleans converted to text or counted (`LEN(TRUE)`, `CONCAT("x",TRUE)`, `ISNUMBER(<TRUE cell>)`):
  LibreOffice has no boolean type and stores `TRUE` as the number 1;
* `SWITCH` against a blank or a numeric text, `FIND("",…)`/`SEARCH("",…)`, `DATEDIF` with an unknown unit,
  `DAYS` with fractional serials, `ROUNDUP(0.1+0.2,15)`, `COUNTA` of an empty-string cell;
* lookups of a blank value against a null key, `XLOOKUP` with an error lookup value, `INDEX(column, 0)`.

## Coverage

`tests/coverage.rs` requires 8 cases per registry function per path, plus a blank-input case and an error
case per function. `VLOOKUP` on data tabs is a listed gap: the data-tab compiler refuses it.
