# R5 Egret Sheets — S4: refresh, import, export

Date: 2026-12-23. Status: **draft for the owner** (Egret Lead). Open decisions in §13.
Inputs: product design `2026-12-12-egret-sheets-product-design.md` (§3, §5.5, §6.7, §6.8, §6.11, §6.12, §7, §8 row
S4), S1/S2/S3 specs (`2026-12-22-r5-sheets-s2-design.md`, `2026-12-23-r5-sheets-s3-design.md`), S3 code on
`feat/r5-sheets-s3-main` @ `551dccc14` (PR #1317, about to merge).
Code read for reuse: `crates/egret-sheets/src/{routes_workbook.rs (open_or_refresh, open_data, current_snapshot),
filters.rs, calc.rs, settings.rs, audit.rs, store.rs, sheet/content.rs, viz/port.rs}`,
`crates/egret-bi/src/shares.rs` (`export_action`, "TODO(R5 S4)"), `crates/egret-workflow/src/{managed.rs,
worker/handlers/dbt_run_job.rs}`, `crates/egret-dbt-api/src/ports.rs` (`JobFlowPort`), `crates/egret-dbt/src/
job_runner.rs` (`RunNotifier`), `crates/egret-automation/src/{render/payload.rs, evaluator.rs (owner_identity)}`,
`crates/egret-query-api/src/port.rs` (`QueryExecPort`), `crates/egret-query/src/execution/routes.rs` (`rows_to_csv`),
`frontend/src/routes/print/PrintObject.tsx` (`SHEET_CHART_PRINT_PLACEHOLDER`),
`frontend/src/components/chart/export-xlsx.ts`.
S4 starts on `main` **after S3 (#1317) merges**.

## 1. Goal and exit

A biz user trusts how fresh a workbook is, brings a spreadsheet file in, and takes governed data out:

- **Refresh** (§6.7, §5.5): each workbook says how its data tabs refresh: every time it opens (today's behaviour),
  on a schedule (hourly, daily at a time, weekly; run as a Workflow under the owner's identity), or only when an
  editor presses **Update for everyone**. "Data as of …" always shows. A failed scheduled run shows a banner on the
  workbook and emails the owner. Refreshing never loses calculated columns, formats, pivots or charts; a source column
  that was renamed or dropped no longer breaks the whole tab: the tab keeps working and lists what broke with **Fix**.
- **Import** (§6.8): drop an XLSX, CSV or TSV file (≤ admin limit, default 100 MB) on the Sheets page or a workbook;
  the detected column types show for confirmation; it becomes a new sheet tab.
- **Export** (§6.8): the current tab (data, sheet, pivot or chart data) or a selection as CSV or XLSX, with
  `sheet:export`. Masks and row filters stay applied. Every export is audited with its row count; an admin cap
  (default 1,000,000 rows) applies.
- **Dashboard exports** (S3 follow-up): scheduled reports and PDF exports of a dashboard draw sheet chart tiles
  instead of the placeholder "Sheets charts are not included in exports yet".

**Exit (product §8 S4): "Schedules and exports audited".** Concretely:

1. Integration test (fake clock + real workflow scheduler, `egret_test`): a schedule "daily 08:00
   Asia/Ho_Chi_Minh" creates the hidden flow with cron `0 8 * * *` and that zone; the trigger fires at 08:00 local
   (01:00 UTC), the run moves the workbook's refresh point, and writes one `sheet.refresh` audit row with
   `via: "schedule"` and `status: "ok"`. A run whose source the owner can no longer read writes `status: "failed"`,
   sets the workbook banner, and sends one email to the owner (recorded by a fake notifier). Product AC §6.7.
2. Integration test (fake engine) + live test (demo Trino): two users with different row filters and one masked
   column export the same data tab as CSV and as XLSX; each file holds only that user's rows, masked values masked;
   each export writes one `sheet.export` audit row whose `rows` equals the data rows in the file. With
   `export_max_rows = 1000` the file has 1000 rows and the audit row says `truncated: true`. A user without
   `sheet:export` gets `403` and no file.
3. Import test: the fixture `import_vi.xlsx` (dates incl. 1900-02-28/03-01, a 1904-system workbook, decimals
   `0.1`/`1234.5678`/`-0`, Vietnamese text with combining and precomposed forms, leading-zero codes `00123`) imports
   with the right types and characters (product AC §6.8).
4. E2E: schedule → run now → banner on failure; drop the source column used by a filter → tab still opens with
   "Fix"; import the fixture; export as two users; a dashboard PDF shows the sheet chart tile with each recipient
   seeing what the report owner sees (§6.9).

## 2. In and out of scope

| In S4 | Not in S4 (phase) |
|---|---|
| Refresh mode per workbook: `on_open` (default), `scheduled`, `manual` (§4) | Per-tab refresh modes (O1) |
| Schedules: hourly at minute M, daily at HH:MM, weekly on a day at HH:MM, in an explicit IANA zone | Cron text, several schedules per workbook, "every 15 minutes" |
| Scheduled run as the workbook owner through a hidden Workflow flow (`egret.sheets` namespace) | Refresh chained after a dbt job or pipeline (Later: "refresh after dbt run") |
| Failure banner + email to the owner (workspace SMTP, same seam as dbt job notifications) | Slack/webhook targets, notifying viewers |
| **Update for everyone** (editors) and **Run now** (owner) | Background prefetch of windows for viewers |
| Stale references after a source schema change: filters, sort, columns/order/frozen, pivot/chart fields → skipped + listed with Fix | Auto-rename mapping ("Region was renamed to Area: map it?") |
| Import XLSX (first visible sheet or a chosen sheet), CSV, TSV → **new sheet tab**, values only | Import formulas, formats, several sheets at once, import into a data tab / lakehouse table (write-back) |
| Type detection + confirmation: text, number, percent, date, datetime, boolean; date order; decimal separator | Custom parse formats, column split |
| Export: data tab (all rows of the view, or a selection), sheet tab (values), pivot/chart (flat result table) as CSV or XLSX | Pivot export in cross-tab layout (O4), XLSX with formulas/charts, PDF of a workbook, export to S3/email |
| Export jobs with progress, cancel, 1-hour download | Scheduled exports of a workbook (Later) |
| `sheet:export` enforced on the server; `export_max_rows`, `import_max_mb`, `refresh_schedules` admin settings | New permissions (none) |
| Admin list of workbook schedules (§6.11 "usage list: schedules") | Full usage list (workbooks, last opened) |
| Dashboard report/PDF draws sheet chart tiles (as the report owner) | Dashboard filters on sheet tiles (S3 O6) |
| Audit: `sheet.refresh` (manual/schedule/update), `sheet.export`, `sheet.import`, `sheet.refresh_settings` | — |

## 3. Decisions (Lead, with reasons)

| # | Decision | Reason |
|---|---|---|
| S4-1 | Sheets reads are live and pinned per session (S1). A **refresh point** is a stored map `table key → Iceberg snapshot id` plus `refreshed_at`, one per workbook. In `scheduled`/`manual` mode every open pins to the refresh point instead of the latest snapshot | Nothing evaluated is stored (S2 rule): a snapshot id is metadata, each viewer still reads with their own identity, masks and row filters. All viewers see the same "as of" |
| S4-2 | Refresh mode and schedule are **per workbook** and live in a table (`sheets.refresh_policies`), not in the workbook doc | Restoring an old version must not change a schedule or its hidden flow; one point for all tabs keeps tabs, lookups and pivots consistent |
| S4-3 | The personal **Refresh** button (S1 `POST …/tabs/{tab}/refresh`) stays personal: it gives the caller a session on the latest snapshot and the label says "Latest data (only you)". It never moves the shared point | A viewer's click must not change what others see; this keeps S1 behaviour and needs no write right |
| S4-4 | The point moves only by (a) the scheduled run (as the **owner**), (b) **Update for everyone** by a user with write on the workbook, (c) **Run now** by the owner. All three are the same job (`refresh::run_point`) | One code path for validation, audit and failure handling |
| S4-5 | Only the **owner** (`sheets.workbooks.created_by`) may create, change or delete a schedule; a ws admin (`sheet:manage`) may only pause it | The run uses the owner's identity; letting an editor schedule work under someone else's identity is an escalation |
| S4-6 | Schedules compile to a **hidden managed flow** `egret.sheets` / `refresh-<workbook id>` with one `Schedule` trigger and one task `io.egret.sheets.RefreshWorkbook`, `managed_by = 'sheets'`, kept in step through a port `SheetRefreshFlowPort` (same shape as dbt `JobFlowPort`). `managed.rs` treats `egret.sheets` as reserved and refuses the task type in user flows | Reuses the scheduler, retries, run history and monitoring; same security rules as dbt hidden flows |
| S4-7 | The task reaches sheets through `SheetRefreshPort` (in `egret-analytics-api`, installed once by `egret-bin`, OnceLock like `dbt_run_job::install`) | No crate cycle; workflow does not depend on `egret-sheets` |
| S4-8 | A scheduled run builds the owner's `WorkspaceContext` with a shared helper `egret_workspace::context::for_user(db, workspace, user)` (new; B4 checks whether one exists first). The same helper serves the dashboard report path (§6.9) | Both background paths must act as a real, current member with current roles; a removed or deactivated owner fails closed |
| S4-9 | **Stale references are skipped, not fatal.** On every read (open, window, count, index, summary, viz) the server drops filters/sort keys/column entries that name a column not in the viewer's current schema, and returns them as `stale` in `OpenTabResponse`. The doc is not changed by the server; **Fix** in the client removes them with a normal doc PUT | Product §6.7 "keeps working where it can". The server must not rewrite a shared doc because one viewer's schema differs (a masked or hidden column for that viewer) |
| S4-10 | Exports run on the server as **jobs**: `POST …/export` → `202` job; the client polls, may cancel, then downloads once within 1 hour. Files go to object storage (`egret-storage`) under `sheets-exports/<ws>/<job>`; only the job's creator may download | 1M rows take tens of seconds: progress + cancel (product §7 "every operation > 1 s"), no proxy timeouts, the audit row count is the server's own count |
| S4-11 | Data-tab export reads through a new **streaming** port method `QueryExecPort::execute_stream_as` (Trino pages via `nextUri`), as the viewer, at the session's pins, with the tab's filters, sort, order, hidden columns and calculated columns. Other engines: default implementation = one `execute_as` with `max_rows = min(cap, 100_000)` | Bounded memory for 1M rows; non-Trino sources stay correct with a lower cap and a plain warning |
| S4-12 | XLSX writer: `rust_xlsxwriter` in constant-memory mode; CSV: `csv` crate (already in the lock file), UTF-8 with BOM, `,` separator, CRLF | Streaming XLSX in Rust; the BOM makes Excel read Vietnamese text correctly |
| S4-13 | Values in files: CSV raw values (ISO dates, exact DECIMAL text, no thousands separators); XLSX typed cells (numbers, dates with a date format, booleans), column number formats mapped (§7.3); DECIMAL with > 15 significant digits written as text | Excel doubles lose precision past 15 digits; a wrong total is worse than a text cell |
| S4-14 | **CSV injection:** a text cell whose first character is `=`, `+`, `-`, `@`, TAB or CR is written with a leading `'` in CSV. XLSX text cells are written as strings (never formulas) and need no prefix. Import does the reverse guard: a value starting with `=` is imported as text, never as a formula | OWASP CSV injection; a file from Egret must not run formulas on open, and an imported file must not plant formulas |
| S4-15 | Import parses on the server (`calamine` for XLSX, `csv` + `encoding_rs` for CSV/TSV) in two steps: upload → preview (types, first 20 rows, kept 1 hour); commit with confirmed types → server builds `SheetContent`, stores it with `store::put_content`, returns a sheet tab whose `content` ref the client adds by the normal doc PUT (S2 rule: a new tab keeps a ref already stored for this workbook) | One parser, one type detector, audited; no new doc path; workbook cell cap checked by the existing save |
| S4-16 | Pivot and chart export = the **flat result** of the viz run (dimensions, then values; total rows labelled "Total") — O4 | The cross-tab layout is built in the browser (`pivot/engine.ts`); a flat table is exact and auditable now |
| S4-17 | Dashboard report/PDF: `render::payload` runs a `sheet_chart` card through `SheetChartPort::run` **as the report owner** (same rule as chart cards: "a report must never render data its owner could not open") and puts its rows in the payload; the print page draws it with `ChartRenderer`. Workbook and tab names stay unprinted unless the card has its own title (S3 rule) | Removes the S3 placeholder with the existing report identity model |
| S4-18 | Handlers by area: `routes_refresh.rs`, `routes_export.rs`, `routes_import.rs`; code in `crates/egret-sheets/src/{refresh/**, export/**, import/**}` | Parallel tasks do not touch one file (S2-15 rule) |

## 4. Refresh

### 4.1 Modes

| Mode | Open reads | "Data as of" shows | Who moves the point |
|---|---|---|---|
| `on_open` (default; S1–S3 behaviour) | latest snapshot | open time | nobody (no point) |
| `scheduled` | refresh point (fallback §4.4) | `refreshed_at` of the point | schedule (owner), Run now (owner), Update for everyone (write) |
| `manual` | refresh point (fallback §4.4) | `refreshed_at` | Update for everyone (write), Run now (owner) |

Switching from `on_open` to `scheduled`/`manual` takes a point at once (as the caller; §4.3). Switching to `on_open`
deletes the point and the schedule's flow. A non-Iceberg source (view, SQL source, other engine; `pinned = false`)
has no snapshot: in every mode it reads live, and its tab says "Live data: this source cannot be held at a point in
time" (the run still validates it, §4.3).

### 4.2 Schedule

`RefreshSchedule { cadence: "hourly" | "daily" | "weekly", minute: 0..59, hour: 0..23 (daily/weekly), weekday:
"mon".."sun" (weekly), timezone: IANA string }` → cron: hourly `M * * * *`, daily `M H * * *`, weekly `M H * * D`
(`D` 1=Mon … 7=Sun → cron `1`…`0`). Timezone validated with `chrono_tz`; default in the UI is the browser's zone.
`enabled` false = paused (flow kept, trigger off, no catch-up; same as dbt). Admin setting `refresh_schedules =
"block"` refuses new schedules (`403 schedules_blocked`) and pauses none (existing ones keep running; the admin list
shows them).

> **2026-12-29 (Airflow A1):** the schedule is a row of `automation.sheet_refreshes`, not a hidden workflow flow
> (plan D1, D13); a repair loop keeps it equal to `sheets.refresh_policies`. The cron is evaluated with the A1 rule
> (D8): a daily or weekly schedule runs **once per local day** — the spring gap day runs once, the repeated autumn
> hour runs once — and an hourly schedule runs every real hour. A run may start up to **30 minutes late** once after
> a restart (D6); later firings are skipped to the next time. A schedule in an archived workspace is not
> claimed and does not pause; it stays due until the workspace is active again.

### 4.3 The refresh run (`refresh::run_point`)

Input: workbook id, actor (`Schedule` → owner via S4-8, `Update` → caller, `RunNow` → owner = caller), trigger time.

1. Load the current workbook version (a trashed workbook → `skipped`, flow disabled, no email).
2. For each data tab and each lookup table its calculated columns use (S2 `lookup_snapshots`): `source::resolve` as
   the actor, `current_snapshot`, `describe`, compile the S2 `CalcPlan`, compile filters/sort **with stale-skip**
   (S4-9), run `SELECT count(*)` over the compiled view (validation; 60 s timeout).
3. All tabs OK → store the new point (`pins`, `refreshed_at = now`, `by`, `trigger`), status `ok`. Some tab fails →
   keep the old point, status `failed` with per-tab reasons (codes in §6.3); the banner shows; owner email (schedule
   and Run now only; Update for everyone shows the error to the caller instead).
4. Evict this workbook's index/viz/model caches for all viewers (S1 `index` scope eviction, S3 `VizCache`).
5. Audit `sheet.refresh` with `{ via: "schedule"|"update"|"run_now", status, tabs: n, failed_tabs: [keys], version }`.
   No row counts, no values, no engine text (the owner's count would disclose rows other viewers cannot see).

Overlap: a run while another runs for the same workbook → the second is `skipped` (`refresh_running`). Retries: the
flow task has 1 retry after 5 minutes for engine timeouts only.

> **2026-12-29 (Airflow A1):** before every attempt the scheduler checks the owner is active, `sheets` is on for
> the workspace (off → skipped, `Next`, schedule kept) and the owner has `sheet:write` on the workbook (no →
> paused as `owner_no_access` with one audit event `sheet.refresh_paused`, no query, no email). The retry is
> stored as `retry_at`, not slept in the task: a timeout-only attempt 1 returns `RetryAfter(300 s)` with no email;
> attempt 2 returns `Next` and emails if failed. Any other failure is `Next` and emails. A lost source stays a
> failure (`source_forbidden`), not a pause. `SheetRefreshPort` gained `ScheduledRun` (firing time and attempt) and
> `AfterRun` on its result for this. When a first timeout's retry will not run (skipped as late, or an
> edit cancels it), the owner gets the failure email the retry held back (`SheetRefreshPort::retry_given_up`,
> with `SheetRefreshFlowPort::pending_retry` to see a pending retry).

### 4.4 Reading at a point

`open_data` (S1) gets the point: for each table key of the viewer's resolution, pin the point's snapshot id if the
point has that key, else the latest (and add `warnings: point_partial`). If Iceberg refuses the snapshot (expired by
`expire_snapshots`), retry with the latest and return warning `point_expired` "Data from 08:00, 22 Dec is no longer
kept. Showing the latest data." `data_as_of` = `refreshed_at` when the point was used. The session claims carry the
pins as today; window/count/viz need no change.

### 4.5 Failure banner and notification

`RefreshStatus { state: "ok"|"failed"|"running"|"skipped", at, via, tabs: [{ key, code, message }] }` is returned by
`GET /{id}/refresh` and inlined in `GET /{id}` (`refresh_status`, readers). Readers see "The 08:00 refresh failed.
You are seeing data from 07:00, 23 Dec." Users with write see the per-tab reason and **Fix**/**Run now**. The email
goes to the owner only, through `SheetNotifier` (port; `egret-bin` implements it with the workspace SMTP settings like
`DbtNotifier`); subject "Egret Sheets: refresh of <workbook> failed", body = time, tabs, plain reasons, link. No SMTP
→ banner only, audited `sheet.refresh_notify_failed` (kind only).

### 4.6 Owner lifecycle

Owner removed from the workspace or deactivated → the run fails closed with `owner_inactive`, the schedule is paused,
the banner says "Paused: the owner can no longer run it. A workspace admin can transfer the workbook." (S1 ownership
transfer, if present; else O3). Workbook trashed → flow disabled; restored → flow enabled again with the same
schedule; permanently deleted → flow removed (port `remove`). Duplicate → no schedule (mode `on_open`).

> **2026-12-29 (Airflow A1):** the owner can also lose `sheet:write` while still a member (demoted to viewer, or
> denied on the workbook or its folder). That pauses the schedule with code `owner_no_access`, no query and no
> email; the banner text for both pause codes is now "Paused: the owner can no longer update this workbook.
> Restore their access, or duplicate the workbook and schedule the copy." (there is no ownership-transfer route;
> `POST …/duplicate` makes the caller the owner of the copy). Trash/restore/delete act on the schedule row.

### 4.7 Stale references (S4-9)

`StaleRef { kind: "filter"|"sort"|"column"|"frozen"|"pivot_field"|"chart_field", tab: string, column: string, label:
string, index: integer|null }`. Rules per location (the server never fails a read for these):

| Location | Rule |
|---|---|
| `tabs[i].filters[j].column` not in source ∪ calc | filter skipped (rows **not** filtered by it), `StaleRef{kind:"filter"}`, warning shows "A filter on Region was skipped: Region is no longer in sales.orders" |
| `tabs[i].sort[j].column` | sort key skipped |
| `tabs[i].columns[j].id`, `order[]`, `frozen` | entry ignored (S1 already appends missing source columns to the order); listed as `column` |
| calculated column referencing a missing column | unchanged S2 behaviour: `broken` with message; listed by S2 `BrokenFormulas` |
| pivot/chart field | unchanged S3 `viz_field_missing`; listed as `pivot_field`/`chart_field` in the open response of that tab |

A masked column is still in the schema, so its filters are never skipped. A column the viewer cannot see because of
a column-level deny (not a mask) counts as missing for that viewer, so the filter is skipped for them. A skipped
filter can only show *more of the viewer's own* rows, never rows they may not read, because the engine applies row
filters. Tested (§10).

## 5. Import

### 5.1 Flow

1. `POST /{id}/imports` (multipart, field `file`; `sheet:write` + write on the workbook). Size > `import_max_mb` →
   `413 import_too_large` "This file is 140 MB; the limit is 100 MB." The upload is streamed to object storage
   (`sheets-imports/<ws>/<import id>`), never fully in memory.
2. Server sniffs the format from content (ZIP + `xl/workbook.xml` → XLSX; else text → CSV/TSV); the extension is a
   hint only. `.xls` (BIFF), `.xlsb`, `.ods`, encrypted XLSX → `415 import_format` "Save the file as .xlsx or .csv
   and try again."
3. Preview: sheets list (XLSX), chosen sheet (first visible), detected header row, columns with detected types and
   samples, first 20 rows as typed cells, warnings. Kept 1 hour (`expires_at`); a later commit → `410
   import_expired`.
4. Commit `{ sheet, header, columns: [{ index, type, name }], date_order, decimal_sep, tab_name }` → server re-reads
   the whole sheet with the confirmed types, builds `SheetContent`, checks limits, stores it, returns `{ tab:
   SheetTab{kind: sheet, content}, rows, cols, cells, warnings }`. The client appends the tab with the doc PUT and
   switches to it. Audit `sheet.import { format, bytes, rows, cols, cells, sheet_count }` (no file name, no values).

### 5.2 Type detection (per column, on the first 10,000 non-empty cells; deterministic)

| Type | XLSX | CSV/TSV | Stored as |
|---|---|---|---|
| `number` | numeric cell with a non-date format | `-?\d+([.,]\d+)?` with the detected decimal separator, optional thousands separators of the other kind, optional leading `+`; `1e5` allowed | number input |
| `percent` | numeric cell with `%` format | `12%`, `12,5%` | number (0.12) with percent format |
| `date` | numeric cell with a date format, time part 0 (1900 and 1904 systems; serial 60 = the fake 1900-02-29 → `#VALUE!` warning) | `YYYY-MM-DD`; `D/M/YYYY` or `M/D/YYYY` (order: any first part > 12 decides; all ≤ 12 → `date_order` default `dmy`, shown with a toggle); `.` and `-` separators | date input with date format |
| `datetime` | date format with time | ISO `YYYY-MM-DD[ T]HH:MM[:SS]` | datetime input |
| `boolean` | boolean cell | `TRUE`/`FALSE` (any case) | boolean input |
| `text` | string cell, or mixed column | anything else | text input |

Rules: a value with a leading zero followed by digits (`00123`, `0912345678`) makes the column `text` (codes, phone
numbers, VN tax codes). A column with any value that fails the chosen type → in preview, the cell is shown red and the
commit stores that cell as text with warning `import_type_mismatch` (count per column). Empty strings and whitespace
→ blank. Text cells keep exact Unicode (NFC is **not** applied: the file's form is kept). Text > 32,767 chars →
truncated with warning (Excel limit). A value starting with `=` is stored as a text input, never a formula (S4-14).
Merged cells → value in the top-left cell only, warning `merged_cells`. Hidden rows/columns are imported. Formulas →
their cached values, warning `formulas_as_values` (O6).

CSV specifics: encoding by BOM (UTF-8, UTF-16 LE/BE), else valid UTF-8, else Windows-1258 then Windows-1252
(`encoding_rs`), shown in preview with an override; delimiter by sniffing `,` `;` `\t` `|` over the first 64 KB;
RFC 4180 quotes and embedded newlines; CR, LF, CRLF; ragged rows padded.

### 5.3 Limits

`import_max_mb` (default 100, 1 … 100); the resulting sheet must fit `max_sheet_rows` and the workbook total
`max_cells` (S2, 200,000 non-empty cells) → `400 import_too_many_cells` "This sheet has 1,250,000 filled cells; a
workbook holds 200,000. Import fewer rows or columns." checked at commit **before** storing (preview shows the count
and the same sentence in advance). Max columns 16,384 (XLSX). Parse time limit 120 s (`503 import_timeout`). Zip bomb
guard: uncompressed XLSX parts > 10 × `import_max_mb` → `415 import_format`.

## 6. Export

### 6.1 What is exported

| Tab kind | Scope `tab` | Scope `selection` |
|---|---|---|
| data | every row of the view (tab filters + sort; visible columns in display order, calc columns incl. error codes as text `#DIV/0!`), at the request's session pins, as the viewer | rows `r0..=r1` of that same ordered view (OFFSET/LIMIT on a total order: sort keys + all visible columns), columns `c0..=c1` of the visible order |
| sheet | the viewer's evaluated values (S2 model), used range, values only | the range |
| pivot / chart | flat viz result (S4-16) for the saved viz, as the viewer (S3 `run_viz`) | not offered (`400 invalid_input`) |

Header row: column labels (`TabColumn.label` or name). Masked values are exported as the engine returns them for the
viewer. File name: `<workbook> - <tab>.csv|xlsx` (sanitised: `/\:*?"<>|` and control characters → `_`, ≤ 120 chars).

### 6.2 Jobs

`POST /{id}/tabs/{tab}/export { format: "csv"|"xlsx", scope: "tab"|"selection", selection?: CellRange, session? }`
→ `202 ExportJob`. Checks: read on the object, `sheet:export` (`export_action("sheet")` from `egret-bi::shares`,
removing its TODO), session belongs to this tab (data tabs; S1 `session_expired` otherwise). Job states `queued →
running → done | failed | cancelled | expired`; `rows_written` updates every 10,000 rows. Per viewer at most 2 running
exports (`429 too_many_exports`). Row cap: `min(export_max_rows, 1_048_575 for xlsx)`; more rows → stop at the cap,
`truncated: true`, warning "Only the first 1,000,000 rows were exported (workspace limit)". Engine timeout for an
export: 10 minutes. `DELETE` cancels (drops the stream; engine cancel via S1 `cancel.rs` when a query id exists).
`GET …/file` streams the object once, then marks the job `downloaded` and deletes the object; never-downloaded files
are deleted after 1 hour by a sweeper (every 5 minutes). Server restart → `running` jobs become `failed`
("The export stopped when the server restarted. Try again.").

### 6.3 Errors (plain words; no engine text)

| Code | HTTP | Message |
|---|---|---|
| `export_forbidden` | 403 | "You can open this workbook but not download its data. Ask a workspace admin for export rights." |
| `too_many_exports` | 429 | "You already have 2 downloads in progress. Wait for one to finish." |
| `export_gone` | 410 | "This download has expired or was already used. Export again." |
| `export_timeout` | 503 | "The export took more than 10 minutes. Add a filter or export fewer columns." |
| `import_too_large` | 413 | "This file is {n} MB; the limit is {limit} MB." |
| `import_format` | 415 | "Save the file as .xlsx or .csv and try again." |
| `import_too_many_cells` | 400 | §5.3 sentence |
| `import_expired` | 410 | "This upload has expired. Drop the file again." |
| `schedules_blocked` | 403 | "A workspace admin has turned off refresh schedules." |
| `not_owner` | 403 | "Only the owner of this workbook can change its schedule." |
| refresh tab reasons | — | `source_forbidden` (S1 text), `source_missing` "sales.orders no longer exists", `engine_timeout` "Counting rows took more than 60 seconds", `owner_inactive` §4.6, `engine_error` "The query engine could not read sales.orders. Try again later." |

## 7. API (OpenAPI; frozen by Backend Task B1 before parallel work)

Sheets routes under `/api/v1/ws/{ws}/sheets`. Problem shape with `code` as S1.

### 7.1 New and changed endpoints

| Method + path | Permission / object check | Body → response |
|---|---|---|
| `GET /{id}/refresh` | read on object | → `RefreshPolicy` |
| `PUT /{id}/refresh` | write on object; schedule fields owner only (S4-5); ws admin may set `enabled=false` only | `RefreshPolicyUpdate` → `RefreshPolicy`; 400/403 (`not_owner`, `schedules_blocked`) |
| `POST /{id}/refresh/run` | write on object (`via: update`); owner → `via: run_now` | — → `RefreshStatus` (runs inline, ≤ 60 s per tab; 409 `refresh_running`) |
| `POST /{id}/tabs/{tab}/open` | unchanged | `OpenTabResponse` + `stale`, `warnings`, `refresh_mode`, `point_at` |
| `GET /{id}` | unchanged | `Workbook` + `refresh_status: RefreshStatus \| null` |
| `POST /{id}/tabs/{tab}/export` | read on object + `sheet:export` | `ExportRequest` → `202 ExportJob` |
| `GET /{id}/exports/{job}` | job creator | → `ExportJob` |
| `GET /{id}/exports/{job}/file` | job creator | → file (`text/csv; charset=utf-8` or `application/vnd.openxmlformats-officedocument.spreadsheetml.sheet`) |
| `DELETE /{id}/exports/{job}` | job creator | → `204` |
| `POST /{id}/imports` | write on object + `sheet:write` | multipart `file` → `201 ImportPreview` |
| `GET /{id}/imports/{import}` | uploader | `?sheet=&encoding=&delimiter=` → `ImportPreview` (re-preview another sheet/encoding) |
| `POST /{id}/imports/{import}/commit` | uploader + write on object | `ImportCommit` → `ImportResult` |
| `DELETE /{id}/imports/{import}` | uploader | → `204` |
| `GET /schedules` | `sheet:manage` | → `SheetSchedules` (admin list) |
| `GET/PUT /settings` | unchanged | + `import_max_mb`, `export_max_rows`, `refresh_schedules` |
| automation `GET /render/{token}` payload | unchanged | `RenderCard` of `card_type = sheet_chart` gains `sheet_chart: SheetChartInfo` and its data entry gets `rows` (§6.9) |

### 7.2 Schemas (names fixed for the contract test)

```jsonc
RefreshMode        "on_open" | "scheduled" | "manual"
RefreshSchedule    { cadence: "hourly"|"daily"|"weekly", minute: integer, hour: integer|null, weekday: "mon"|"tue"|"wed"|"thu"|"fri"|"sat"|"sun"|null, timezone: string }
RefreshPolicy      { mode: RefreshMode, schedule: RefreshSchedule|null, enabled: bool, owner_id: uuid,
                     point_at: date-time|null, next_run_at: date-time|null, status: RefreshStatus|null, can_edit_schedule: bool }
RefreshPolicyUpdate { mode: RefreshMode, schedule: RefreshSchedule|null, enabled: bool }
RefreshStatus      { state: "ok"|"failed"|"running"|"skipped", at: date-time, via: "schedule"|"update"|"run_now",
                     tabs: [ { key: string, code: string, message: string } ] }
StaleRef           { kind: "filter"|"sort"|"column"|"frozen"|"pivot_field"|"chart_field", tab: string, column: string, label: string, index: integer|null }
TabWarning         { code: "point_partial"|"point_expired"|"stale_refs"|"live_source", message: string }
OpenTabResponse    + { stale: [StaleRef], warnings: [TabWarning], refresh_mode: RefreshMode, point_at: date-time|null }
Workbook           + { refresh_status: RefreshStatus|null }
ExportFormat       "csv" | "xlsx"
ExportRequest      { format: ExportFormat, scope: "tab"|"selection", selection: CellRange|null, session: string|null }
ExportJob          { id: uuid, state: "queued"|"running"|"done"|"failed"|"cancelled"|"expired", format: ExportFormat,
                     rows_written: integer, truncated: bool, file_name: string, bytes: integer|null,
                     error: { code: string, message: string }|null, created_at: date-time, expires_at: date-time }
ImportColumnType   "text"|"number"|"percent"|"date"|"datetime"|"boolean"
ImportColumn       { index: integer, name: string, detected: ImportColumnType, samples: [string], mismatches: integer }
ImportPreview      { id: uuid, format: "xlsx"|"csv"|"tsv", bytes: integer, sheets: [ { name: string, rows: integer, cols: integer, hidden: bool } ],
                     sheet: string|null, encoding: string|null, delimiter: string|null, header: bool,
                     date_order: "dmy"|"mdy"|"ymd", decimal_sep: "."|",", columns: [ImportColumn],
                     rows: [[Cell]], total_rows: integer, cells: integer, warnings: [ImportWarning], expires_at: date-time }
ImportWarning      { code: "formulas_as_values"|"merged_cells"|"import_type_mismatch"|"text_truncated"|"fake_leap_day"|"too_many_cells", message: string, column: integer|null, count: integer|null }
ImportCommit       { sheet: string|null, header: bool, columns: [ { index: integer, type: ImportColumnType, name: string } ],
                     date_order: "dmy"|"mdy"|"ymd", decimal_sep: "."|",", tab_name: string }
ImportResult       { tab: SheetTab, rows: integer, cols: integer, cells: integer, warnings: [ImportWarning] }
SheetSchedule      { workbook_id: uuid, workbook_name: string, owner_id: uuid, owner_name: string, schedule: RefreshSchedule,
                     enabled: bool, next_run_at: date-time|null, status: RefreshStatus|null }
SheetSchedules     { items: [SheetSchedule] }
```

`Cell` is the S1/S2 cell DTO. `ExportJob.file_name` is the sanitised name; `bytes` is set when `done`.

### 7.3 XLSX number formats (export)

| `TabColumn.format` (S1) | XLSX format |
|---|---|
| number, decimals d | `#,##0` / `#,##0.0…` (d zeros) |
| percent, d | `0%` / `0.0…%` |
| currency `VND` / `USD` / other | `#,##0 "₫"` / `"$"#,##0.00` / `#,##0.00 "<code>"` |
| date / datetime | `yyyy-mm-dd` / `yyyy-mm-dd hh:mm:ss` |
| text | `@` |

### 7.4 Audit (added)

`sheet.refresh` (`via`, `status`, `tabs`, `failed_tabs`), `sheet.refresh_settings` (`mode`, `cadence`, `enabled`;
no zone/time needed beyond cadence), `sheet.refresh_notify_failed` (`kind`), `sheet.export` (`tab`, `kind`,
`format`, `scope`, `rows`, `columns`, `truncated`, `bytes`, `job`), `sheet.import` (§5.1). Values, filter values,
file names and email addresses never in audit rows. A refused export (`403`) is not audited as an export (the
platform's authz denial log covers it).

### 7.5 Settings (added; can only tighten, like S2 limits)

`import_max_mb` (100; 1 … 100), `export_max_rows` (1,000,000; 1 … 1,000,000), `refresh_schedules`
(`"allow"` | `"block"`, default `allow`). Server config: `EGRET_SHEETS__EXPORT_DIR_PREFIX` (default
`sheets-exports`), `EGRET_SHEETS__EXPORT_TTL_SECS` (3600).

### 7.6 Migration `0306_sheets_s4.sql` (renumber to the next free number at rebase)

```sql
CREATE TABLE sheets.refresh_policies (
  workbook_id  uuid PRIMARY KEY REFERENCES sheets.workbooks(id) ON DELETE CASCADE,
  mode         text NOT NULL CHECK (mode IN ('on_open','scheduled','manual')),
  schedule     jsonb NULL,                    -- RefreshSchedule; NOT NULL iff mode = 'scheduled'
  enabled      boolean NOT NULL DEFAULT true,
  point        jsonb NULL,                    -- { "pins": { "<table key>": <snapshot id> }, "by": uuid, "via": text }
  point_at     timestamptz NULL,
  status       jsonb NULL,                    -- RefreshStatus
  updated_by   uuid NOT NULL,
  updated_at   timestamptz NOT NULL DEFAULT now(),
  CHECK ((mode = 'scheduled') = (schedule IS NOT NULL))
);
CREATE TABLE sheets.export_jobs (
  id           uuid PRIMARY KEY,
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  workbook_id  uuid NOT NULL REFERENCES sheets.workbooks(id) ON DELETE CASCADE,
  tab_key      text NOT NULL,
  created_by   uuid NOT NULL,
  format       text NOT NULL CHECK (format IN ('csv','xlsx')),
  state        text NOT NULL,
  rows_written bigint NOT NULL DEFAULT 0,
  truncated    boolean NOT NULL DEFAULT false,
  object_key   text NULL,
  file_name    text NOT NULL,
  bytes        bigint NULL,
  error        jsonb NULL,
  created_at   timestamptz NOT NULL DEFAULT now(),
  expires_at   timestamptz NOT NULL
);
CREATE INDEX ON sheets.export_jobs (created_by, state);
CREATE INDEX ON sheets.export_jobs (expires_at) WHERE object_key IS NOT NULL;
CREATE TABLE sheets.import_uploads (
  id           uuid PRIMARY KEY,
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  workbook_id  uuid NOT NULL REFERENCES sheets.workbooks(id) ON DELETE CASCADE,
  created_by   uuid NOT NULL,
  object_key   text NOT NULL,
  format       text NOT NULL,
  bytes        bigint NOT NULL,
  created_at   timestamptz NOT NULL DEFAULT now(),
  expires_at   timestamptz NOT NULL
);
```

Workflow side: `workflow.flows.managed_by` accepts `'sheets'` (check constraint or enum, whichever exists; B4
checks).

## 8. Frontend

- **Refresh** (`components/sheets/refresh/`): status bar "Data as of 08:00, 23 Dec · Scheduled daily 08:00" or
  "Latest data (only you)" after a personal Refresh; **Refresh settings** dialog (radio: Every time it opens / On a
  schedule / Only when updated by an editor; schedule picker: cadence, time, weekday, zone with search; owner-only
  fields disabled for others with "Only Lan (owner) can change the schedule"); **Update for everyone** and **Run
  now** buttons; failure banner (readers: one sentence; writers: per-tab reasons + Fix/Run now); "Paused" state.
- **Stale references** (`components/sheets/refresh/StaleRefs.tsx`): warning bar "2 settings refer to columns that
  are no longer in sales.orders" → panel listing each with **Fix** (removes it via `docOps`) and **Fix all** (one doc
  change, one undo step). Shown only to users with write; readers see the one-line warning.
- **Export** (`components/sheets/export/`): File menu and tab menu "Download → CSV / Excel", selection context menu
  "Download selection"; hidden without `sheet:export` (from the existing permissions hook) and the server still
  refuses. Progress toast with rows written, Cancel, and Download when done (auto-download once); truncated warning.
  Chart tab: "Download data" (flat) plus the existing image export from `ChartExportMenu` (also gated).
- **Import** (`components/sheets/import/`): drop zone on the Sheets list page (new workbook "Imported <file>") and on
  a workbook (new tab); upload progress; preview dialog with sheet picker, header toggle, per-column type select
  (detected type first; mismatched cells red), date order and decimal separator toggles, encoding/delimiter override
  for CSV, the cell count and limit, warnings; Import → tab appears and is selected; one undo removes it.
- **Print page** (`routes/print/PrintObject.tsx`): `sheet_chart` cards draw `ChartRenderer` from
  `sheet_chart.viz_type/params` and the rows; error → the existing placeholder text replaced by "This chart could not
  be drawn for this report."; the placeholder constant is removed.
- **Admin** (`routes/admin/...sheets settings`): three new fields; "Schedules" table (workbook, owner, cadence, next
  run, last status, Pause).
- **Looks:** light/dark × 100/125 screenshots of the refresh dialog, failure banner, stale panel, import preview
  (Vietnamese file), export progress, admin schedules; 768 px works; 390 px view-only (download allowed, import and
  settings hidden).

## 9. Dashboard reports with sheet charts (S4-17)

`render::payload::run_card` for `card_type = "sheet_chart"`: build the owner context (S4-8), call
`SheetChartPort::run(ctx, workbook_id, tab_key)`; map `Gone` → card error "removed", `Forbidden` → "no access",
others → "could not be drawn"; the error never names the workbook. Audit `sheet.open` with `via: "report"`. The
payload card carries `sheet_chart` (viz type + params) so the page renders without a second call. Tests: two report
owners with different row filters get different rows; a recipient never changes what is drawn.

## 10. Security

- **Identity:** scheduled runs and report renders act as the owner through `for_user`; a removed/deactivated owner
  fails closed (mutation: fall back to a service identity → test fails). Update for everyone runs as the caller.
- **Refresh point safety:** viewers read at the point with their own identity; a test proves a viewer with a row
  filter still sees only their rows at a point taken by the owner (who sees all rows), and that point pins of a
  table the viewer cannot resolve are ignored.
- **Stale-skip safety:** skipping a filter can only widen within the viewer's own readable rows (engine row filters
  apply); test with a row-filtered viewer and a skipped filter.
- **Hidden flows:** `egret.sheets` reserved (create/rename/import refused), `io.egret.sheets.RefreshWorkbook` refused
  in user flows and in Subflow targets (`refuse_managed_only_tasks` extended); tests mirror the dbt ones.
- **Export:** `sheet:export` checked on the server (and not only hidden in UI); job and file reachable only by their
  creator (another user, even a ws admin → 404); object keys are random UUIDs; files deleted after download or 1 h;
  CSV injection guard (S4-14); cross-workspace ids → 404.
- **Import:** content sniffing, no `.xlsm` macros executed (calamine reads values only), zip-bomb and time guards,
  formula-text guard, upload readable only by the uploader, deleted after commit or 1 h.
- **Resource limits:** 2 exports per viewer, 10 min export timeout, 120 s import parse, 1 h TTLs, caps from settings.

## 11. Quality targets (S4 acceptance)

| Target | Pass |
|---|---|
| Schedule fires on time | trigger at 08:00 local ±1 min in the integration test; DST zone (`Europe/Berlin`) last-Sunday-of-March run happens once. **2026-12-29 (Airflow A1):** daily and weekly fire exactly once on each change day and hourly fires every real hour (D8) |
| Failure visible | banner + one email + audit `failed` within the same run |
| Export 1M rows × 10 cols (Trino demo) | CSV < 60 s, XLSX < 120 s, server RSS growth < 300 MB during the export |
| Export matches the grid | first and last 100 rows of the file = window reads at the same pins (live test) |
| Import 100 MB CSV | preview < 10 s, commit refused with the cell-cap sentence (fits the 200k cap only when small) |
| Import fixture | AC §6.8 exact types and characters |
| Stale refs | open never fails for a dropped column used by a filter/sort/format; Fix all = one undo |
| Looks | QA visual review light/dark × 100/125 |

## 12. Docs

`egret-data/docs`: `platform/explore/sheets/refresh.md` (modes, schedules, banner, Update for everyone, what viewers
see), `platform/explore/sheets/import-export.md` (types, limits, CSV injection note, masks in exports),
`platform/explore/dashboards.md` (sheet tiles now in reports/PDF), `platform/explore/sheets/settings.md` (3 new
settings, schedules list), `platform/governance/audit.md` (new events), REST reference, known limitations (pivot
export flat, values-only import/export, one schedule per workbook, non-Iceberg sources live), Vietnamese pages,
screenshots.

## 13. Open decisions for the owner (recommendation first)

| # | Question | Recommendation | Alternative |
|---|---|---|---|
| O1 | Refresh mode per workbook or per data tab? | **Per workbook** (S4-2): one "as of" for all tabs, pivots agree with grids | Per tab (more control; mixed "as of" on one screen, more UI) |
| O2 | Who may set a schedule? | **Owner only** (it runs as the owner); admins can pause | Any editor, run as that editor (schedule owner ≠ workbook owner; harder to explain) |
| O3 | Owner leaves the workspace | **Pause + banner**; admin transfers ownership, the new owner resumes | Keep running as a service identity (breaks the per-identity model; not recommended) |
| O4 | Pivot export format | **Flat table with "Total" rows** in S4 | Cross-tab layout as on screen (+3–4 days: port `buildPivot` layout to Rust or export from the browser with a server audit call) |
| O5 | Export delivery | **Server job + one-time download within 1 hour** | Direct streaming download (no progress/cancel; proxy timeouts on 1M rows) |
| O6 | XLSX formulas on import | **Import values only**, warn | Import formulas through the S2 whitelist (`#NAME?` for unsupported; +1 week, more tests vs Excel) |
| O7 | Personal Refresh in `scheduled` mode | **Allowed, labelled "Latest data (only you)"** | Disable personal Refresh in scheduled mode (everyone always on the point) |
| O8 | Reports with sheet charts | **Draw them as the report owner** (same as chart cards) | Keep the placeholder until per-recipient rendering exists |
| O9 | Failure notification | **Email to the owner + banner** | Also notify editors; Slack targets (Later) |
| O10 | Ambiguous CSV dates (`03/04/2026`) | **Day-month-year by default**, toggle in preview | Use the browser locale |

## 14. Risks

- `execute_stream_as` is new in the query port; Trino paging and cancel must be right (B6 starts with a 1-hour check
  of the connector's `nextUri` loop; stop and report if it needs more than a new method + Trino impl).
- Building a `WorkspaceContext` for a user outside a request may not exist (S4-8). B4 checks first; if it needs auth
  changes beyond a helper, stop and report.
- `rust_xlsxwriter` and `calamine` are new dependencies: license check (MIT/Apache) and `cargo deny` in B5/B8.
- Generalising `managed.rs` from dbt-only touches workflow security code; Sonnet only, with dbt hidden-flow tests
  kept green.
- Iceberg snapshot expiry can make a point unusable earlier than expected; the fallback is tested (§4.4) and the
  docs say points older than the table's snapshot retention fall back to latest.
