# R5 Egret Sheets S4 — implementation plan (refresh, import, export)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or
> superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.
> TDD (superpowers `test-driven-development`): write the test, run it and **paste the red output**, write the code,
> run it green, commit. Then `verification-before-completion`: claim done only with the command output in the report.

**Goal:** Workbook refresh modes (on open / scheduled as the owner / manual "Update for everyone") with a shared
refresh point, failure banner and owner email; stale column references that no longer break a tab; XLSX/CSV import
into a new sheet tab with type confirmation; governed CSV/XLSX export jobs; sheet charts in dashboard reports/PDF.
Exit: "Schedules and exports audited".
**Architecture:** `egret-sheets::refresh` stores a per-workbook refresh point (`table key → snapshot id`) that
`open_data` pins to; schedules are hidden managed Workflow flows (`egret.sheets`) whose task calls
`SheetRefreshPort` (installed by `egret-bin`) and runs as the owner via a shared `for_user` context helper.
`egret-sheets::export` streams the viewer's compiled view through a new `QueryExecPort::execute_stream_as` into
`csv`/`rust_xlsxwriter` writers inside a job; `egret-sheets::import` parses with `calamine`/`csv`+`encoding_rs`,
detects types, and stores a `SheetContent` the client adds by doc PUT. `egret-automation::render::payload` runs
`sheet_chart` cards through the S3 `SheetChartPort` as the report owner.
**Tech Stack:** Rust (axum, sqlx, utoipa, chrono-tz, csv, encoding_rs, calamine, rust_xlsxwriter), Trino 483,
Postgres, egret-storage (object store), React 19, TanStack Query, vitest, Playwright.
**Spec:** `docs/en/specs/2026-12-23-r5-sheets-s4-design.md` (§ numbers below refer to it).

**Base:** S4 branches are cut from `main` once S3 (#1317) has merged. Until then: from `feat/r5-sheets-s3-main`
(worktree `wt/r5s3-main`), rebase when S3 lands. Worktree per task `wt/r5s4-<task>`, branch
`feat/r5-sheets-s4-<task>`. Never touch `wt/r5s3-*`, `wt/r5s2-*` or `wt/r5s1-*`.

## Global Constraints

- Refresh modes `on_open` (default) | `scheduled` | `manual`; one policy and one point per workbook, in
  `sheets.refresh_policies`, never in the workbook doc (spec S4-2).
- Personal **Refresh** never moves the shared point (S4-3). The point moves only through `refresh::run_point`.
- Scheduled runs and report renders act as the **owner** through `for_user`; never a service identity; a removed or
  deactivated owner fails closed and pauses the schedule.
- Only the owner edits a schedule; ws admin (`sheet:manage`) may only pause (S4-5).
- Hidden flows: namespace `egret.sheets`, flow id `refresh-<workbook uuid>`, `managed_by = 'sheets'`, task
  `io.egret.sheets.RefreshWorkbook`.
- Reads never fail on a stale filter/sort/column reference: skip + `stale` list (S4-9). The server never rewrites a
  doc on read or refresh.
- Export needs read on the object **and** `sheet:export` via `egret_bi::shares::export_action("sheet")`; job and file
  visible only to their creator; file deleted after one download or 1 h; 2 running exports per viewer; cap
  `min(export_max_rows, 1_048_575 for xlsx)`; 10 min timeout.
- CSV: UTF-8 with BOM, `,`, CRLF, injection prefix `'` for text starting `= + - @ \t \r`. XLSX: typed cells, DECIMAL
  > 15 significant digits as text, constant-memory mode.
- Import: ≤ `import_max_mb` (default 100); content-sniffed; values only; `=…` imported as text; new sheet tab only;
  cell caps checked at commit before storing.
- Audit rows never contain cell values, filter values, file names or email addresses.
- Error codes and sentences exactly as spec §6.3; no engine text reaches the user.
- Migration `migrations/0306_sheets_s4.sql` (renumber at rebase). New crates: `calamine`, `rust_xlsxwriter` (licence
  check in the task that adds them).
- Frontend: rules in `docs/en/frontend-rules.md` and `frontend/AGENTS.md`; gate FE-TEST-4; client only via
  `npm run gen:api`; never add files to `eslint-rules/legacy.js`.

## Review Focus

1. **The owner who scheduled a workbook is removed from the workspace**: expect the next run to fail closed with
   `owner_inactive`, the schedule paused, the banner "Paused: …", one audit row, no query run as anyone else → B4
   (`removed_owner_pauses_schedule_and_runs_nothing`).
2. **A viewer with a row filter opens a workbook whose point was taken by the owner (who sees all rows)**: expect only
   the viewer's rows at that snapshot → B3 (`point_pins_snapshot_not_rows`).
3. **The source column used by a tab filter is dropped upstream**: expect the tab to open with the filter skipped and
   listed, not `400 unknown column`; Fix all removes it in one undo step → B2 (`dropped_filter_column_is_skipped_and_listed`)
   + F2.
4. **User B tries to download user A's export by job id** (same workspace, even a ws admin): expect 404, no audit
   export row → B9 (`other_user_cannot_read_or_download_job`).
5. **An imported CSV contains `=HYPERLINK("http://x","click")` and a cell `00123`**: expect text `=HYPERLINK(...)`
   (no formula) and text `00123` → B5 (`formula_text_is_imported_as_text`, `leading_zero_column_is_text`); the same
   cell exported to CSV gets the `'` prefix → B8.

Rules for every task:
- TDD with the red output pasted; negative tests; the listed mutations **plus at least 2 of your own**, each run and
  reported killed/survived; `rtk gain`; report ends with "Đã dọn" and `df -h /`.
- QA (Egret QA) reviews each task in a new thread before the next task on the same files starts. DS bots: at most 2
  rework rounds, then the task moves to Sonnet.
- Edge cases named in a task are tests, not suggestions. Type into inputs with `userEvent.type` (char by char).
- One PR per task; one PR on CI at a time; B1 merges first, then B3 (migration).
- Lead checks Claude quota before each assignment (SOUL rule): ≥ 85 % and > 2 days to reset → medium tasks go to DS.

Commands (only these forms):
- Cargo: `flock /tmp/egret-rust-build.lock systemd-run --user --scope -p MemoryMax=10G -p MemoryHigh=8G -- env DATABASE_URL=postgres://egret:egret@localhost:5432/egret_test CARGO_TARGET_DIR=/home/viethq/.cache/egret-target CARGO_BUILD_JOBS=6 cargo …`
- Node/vitest/playwright: `systemd-run --user --scope -p MemoryMax=8G -- …`; mutations `-p MemoryMax=4G` + `timeout 300`.
- Frontend gate (FE-TEST-4): `npm run lint`, `npx tsc -b`, `npm run test`, `npm run build`, plus touched bundle tests
  (`test:bundle:xlsx` must stay green: no XLSX library enters the main bundle).
- Backend gate: `cargo fmt --check`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo test -p <crate>`,
  `committed_openapi_json_is_current` when routes change; `cargo deny check` when `Cargo.lock` changes.
- Wait while available RAM < 12 GB. Ports 4173–4175 and 4190 are off-limits. Only one Rust build at a time.

---

## Wave plan and file ownership

| Wave | Backend | Frontend | Files that must not overlap |
|---|---|---|---|
| 0 | **B1** contract (DS) ‖ **B5** import parser + type detection (DS 2) | — | B1: `egret-sheets/src/{dto.rs,routes.rs,routes_refresh.rs,routes_export.rs,routes_import.rs}` (stubs), `egret-analytics-api/src/{lib.rs,sheet_refresh.rs}`, `egret-query-api/src/port.rs` (trait method + default only), `openapi.json`, generated client. B5: `egret-sheets/src/import/{mod.rs,xlsx.rs,csv.rs,detect.rs}`, `Cargo.toml` (+calamine) |
| 1 | **B3** refresh point, policy, migration, open at point (Sonnet, after B1) ‖ **B2** stale references (DS, after B1) ‖ **B8** CSV/XLSX writers (DS 2, after B5) | **F1** refresh UI (Frontend DS, after B1) ‖ **F4** import dialog (Frontend Sonnet, after B1) | B3: `egret-sheets/src/refresh/{mod.rs,point.rs,policy.rs}`, `routes_refresh.rs`, `routes_workbook.rs` (`open_data` pin lookup only), `migrations/0306_sheets_s4.sql`. B2: `egret-sheets/src/stale.rs`, `filters.rs`, `calc.rs` (sort fn), `routes_workbook.rs` (`stale` field fill, separate fn). B8: `egret-sheets/src/export/{csv.rs,xlsx.rs,format.rs}`. F1: `components/sheets/refresh/{RefreshSettings.tsx,RefreshBanner.tsx,useRefresh.ts}`, `chrome/StatusBar.tsx`. F4: `components/sheets/import/**`, Sheets list page drop zone |
| 2 | **B4** managed flow + scheduled run as owner + notifier (Sonnet, after B3) ‖ **B6** import routes (DS, after B3 + B5) ‖ **B7** streaming port (DS 2, after B1; time-boxed) | **F2** stale refs panel (Frontend DS, after B1) ‖ **F3** export menu + progress (Frontend DS, after B1) | B4: `egret-workflow/src/{managed.rs,worker/handlers/sheets_refresh.rs}`, `egret-sheets/src/refresh/{run.rs,schedule.rs,flow.rs}`, `egret-workspace/src/context.rs` (`for_user`), `egret-bin/src/{sheets_wiring.rs,sheets_notify.rs}`. B6: `routes_import.rs`, `import/{store.rs,commit.rs}`. B7: `egret-query-api/src/port.rs` (impl), `egret-query/src/trino/stream.rs`. F2: `components/sheets/refresh/StaleRefs.tsx`, `doc/docOps.ts` (stale ops). F3: `components/sheets/export/**`, `chrome/FileMenu.tsx`, `TabStrip.tsx` (menu item) |
| 3 | **B9** export jobs + permission + sweeper (Sonnet, after B7 + B8) ‖ **B11** settings, audit, admin schedules (DS, after B4) | **F6** admin settings + schedules (Frontend DS, after B1) | B9: `routes_export.rs`, `export/{job.rs,run.rs,sweep.rs}`, `egret-bi/src/shares.rs` (remove TODO). B11: `settings.rs`, `audit.rs`, `routes_refresh.rs` (`/schedules` fn only). F6: `routes/admin/**/SheetsSettings*.tsx` |
| 4 | **B10** sheet charts in reports/PDF as the owner (Sonnet, after B4) | **F5** print page sheet chart (Frontend DS, after B10 contract part) ‖ **F7** polish + screenshots (Frontend DS, after F1–F6) | B10: `egret-automation/src/render/payload.rs`, `egret-analytics-api/src/bi.rs` (`RenderCard.sheet_chart`). F5: `routes/print/PrintObject.tsx` |
| 5 | **E1** e2e (DS 2 seeds + Frontend DS) → **D1** docs (Frontend DS) → **L1** report (Lead + QA) | | |

Routing summary: Sonnet — B3, B4, B9, B10 (Egret Backend), F4 (Egret Frontend). DS — B1, B2, B6, B11 (Egret Backend
DS); B5, B7, B8, E1 seeds (Egret Backend DS 2); F1, F2, F3, F5, F6, F7, D1, E1 Playwright (Egret Frontend DS).
B7 moves to Egret Backend if its 1-hour API check fails.

---

## B1 — contract first: DTOs, stub routes, OpenAPI frozen (Egret Backend DS)

**Files:** `crates/egret-sheets/src/dto.rs`, `crates/egret-sheets/src/routes.rs` (mount only),
`crates/egret-sheets/src/{routes_refresh.rs,routes_export.rs,routes_import.rs}` (stubs → `501 not_implemented`),
`crates/egret-analytics-api/src/{lib.rs,sheet_refresh.rs}`, `crates/egret-analytics-api/src/bi.rs`
(`RenderCard.sheet_chart: Option<SheetChartInfo>`), `crates/egret-query-api/src/port.rs`,
`crates/egret-sheets/tests/openapi_contract.rs`, `openapi.json`, `frontend/src/api/generated/**`.

**Interfaces:**
- Produces (Rust, `egret-sheets::dto`): every schema in spec §7.2 with those exact names and fields:
  `RefreshMode`, `RefreshSchedule`, `Cadence`, `Weekday`, `RefreshPolicy`, `RefreshPolicyUpdate`, `RefreshStatus`,
  `RefreshTabStatus`, `StaleRef`, `StaleKind`, `TabWarning`, `ExportFormat`, `ExportScope`, `ExportRequest`,
  `ExportJob`, `ExportState`, `ImportColumnType`, `ImportColumn`, `ImportPreview`, `ImportSheetInfo`,
  `ImportWarning`, `ImportCommit`, `ImportCommitColumn`, `ImportResult`, `SheetSchedule`, `SheetSchedules`;
  `OpenTabResponse` + `stale: Vec<StaleRef>` (always serialised, `[]`), `warnings: Vec<TabWarning>`,
  `refresh_mode: RefreshMode`, `point_at: Option<DateTime<Utc>>`; `Workbook` + `refresh_status: Option<RefreshStatus>`.
- Produces (ports, `egret-analytics-api::sheet_refresh`):
  ```rust
  pub struct RefreshFlowSpec { pub workspace: Uuid, pub workbook: Uuid, pub cron: String, pub timezone: String,
                               pub enabled: bool, pub by: Uuid }
  #[async_trait] pub trait SheetRefreshFlowPort: Send + Sync {
      async fn sync(&self, spec: RefreshFlowSpec) -> Result<(), String>;
      async fn remove(&self, workspace: Uuid, workbook: Uuid) -> Result<(), String>;
      async fn next_run(&self, workspace: Uuid, workbook: Uuid) -> Result<Option<DateTime<Utc>>, String>;
  }
  pub enum RefreshVia { Schedule, Update, RunNow }
  #[async_trait] pub trait SheetRefreshPort: Send + Sync {
      async fn run_scheduled(&self, workspace: Uuid, workbook: Uuid, fired_at: DateTime<Utc>) -> Result<RefreshOutcome, String>;
  }
  pub struct RefreshOutcome { pub state: String /* ok|failed|skipped */, pub failed_tabs: Vec<String> }
  ```
- Produces (`egret-query-api::port`): 
  ```rust
  pub type RowStream = Pin<Box<dyn Stream<Item = Result<Vec<Vec<serde_json::Value>>, QueryExecError>> + Send>>;
  pub struct StreamStart { pub columns: Vec<ColumnMeta>, pub rows: RowStream, pub query_id: Option<String> }
  async fn execute_stream_as(&self, identity: &RunIdentity, sql: &str, params: &[Param], max_rows: u64)
      -> Result<StreamStart, QueryExecError> { /* default: execute_as with min(max_rows, 100_000), one batch */ }
  ```
  (match the existing `execute_as_with_params` argument types exactly; the default impl lives in the trait).

- [ ] **Red:** extend `tests/openapi_contract.rs`: paths `GET/PUT /{id}/refresh`, `POST /{id}/refresh/run`,
      `POST /{id}/tabs/{tab}/export`, `GET/DELETE /{id}/exports/{job}`, `GET /{id}/exports/{job}/file`,
      `POST /{id}/imports` (multipart), `GET/DELETE /{id}/imports/{import}`, `POST /{id}/imports/{import}/commit`,
      `GET /schedules` exist; all §7.2 schemas exist; `OpenTabResponse` has `stale`, `warnings`, `refresh_mode`,
      `point_at`; `Workbook` has `refresh_status`; export declares 202/403/429; import declares 201/413/415;
      `PUT /refresh` declares 403. Run → red (paste).
- [ ] DTOs, ports, default `execute_stream_as`; stubs; mount with a per-route body limit for `POST /imports` of
      `100 MiB + 1 MiB` (`DefaultBodyLimit` on that route only; `SHEETS_BODY_LIMIT_BYTES` unchanged elsewhere).
      Regenerate `openapi.json` and the client. S1–S3 suites green.
- Edge cases (tests): an S3 doc re-serialises byte-identical (no doc field added); `RefreshSchedule` with
      `cadence: "weekly"` and `weekday: null` → serde ok (validation is B3's), round-trip exact; `OpenTabResponse`
      with no stale refs serialises `"stale": []`; `ExportJob.error: null` serialises `null`; default
      `execute_stream_as` on a fake port yields exactly one batch and stops at `max_rows`.
- Mutations: skip serialising empty `stale` (contract/serialisation test fails); drop the per-route body limit
  (test posting 2 MB to `/imports` stub expects 501, gets 413).
- [ ] Commit: `feat(sheets): S4 contract — refresh policy, export jobs, imports (stubs)`.

## B2 — stale references are skipped and listed (Egret Backend DS, after B1)

**Files:** `crates/egret-sheets/src/stale.rs` (new), `crates/egret-sheets/src/filters.rs` (`compile_with_calc`),
`crates/egret-sheets/src/calc.rs` (sort compile, ~line 483), `crates/egret-sheets/src/routes_workbook.rs`
(`open_data`: fill `stale` + `TabWarning::stale_refs` in a new fn `collect_stale`), window/count/index/summary call
sites that compile filters/sort, `crates/egret-sheets/tests/s4_stale.rs`.

**Interfaces:**
```rust
pub struct Compiled<T> { pub value: T, pub stale: Vec<StaleRef> }
pub fn compile_with_calc(..) -> Result<Compiled<CompiledFilters>, ApiError>;   // was Result<CompiledFilters, _>
pub fn compile_sort(..) -> Result<Compiled<SortSql>, ApiError>;
pub fn collect_stale(tab: &SheetTab, cols: &[ColumnMeta], calc: &CalcPlan) -> Vec<StaleRef>; // filters, sort, columns, order, frozen
```

- [ ] **Red:** `tests/s4_stale.rs` (fake engine): tab with filter `region eq "N"` and sort `region desc`; describe
      returns no `region` → `open` 200, `stale` = `[filter(region, index 0), sort(region, 0)]`, warning
      `stale_refs`, rows unfiltered; window/count/summary/index with the same session also 200 (today: 400). Run → red.
- [ ] **Red:** `refresh_never_changes_the_doc`: open + refresh + window → workbook version and doc bytes unchanged.
- [ ] **Red:** `skipped_filter_only_widens_within_viewer_rows`: engine fake applies a row filter for user B; with the
      tab filter skipped B still gets only B's rows (the SQL keeps the engine's identity; assert `execute_as` got B).
- [ ] Implement; a filter on a calc column that is `broken` stays the S2 behaviour (not stale).
- Edge cases: two filters, the first stale → second still applied, `index` 0 reported; column renamed `region →
      Region` (case differs, quoted ident) → stale; hidden column (present, hidden) → not stale; masked column → not
      stale; `frozen = 3` with only 2 visible columns left → clamp, listed `frozen`; a stale `columns[j]` with a
      format → ignored, listed `column`.
- Mutations: return 400 again for unknown filter columns (red test); report stale but still apply the filter SQL
  (SQL compile error test).
- [ ] Gate; commit `fix(sheets): skip and report filters, sort and columns that name dropped source columns`.

## B3 — refresh point, policy, migration, open at point (Egret Backend, after B1)

**Files:** `migrations/0306_sheets_s4.sql` (all three tables of spec §7.6 + the workflow `managed_by` value if a
constraint exists — check `\d workflow.flows` first), `crates/egret-sheets/src/refresh/{mod.rs,point.rs,policy.rs}`,
`crates/egret-sheets/src/routes_refresh.rs` (`get_policy`, `put_policy`, `run_now`),
`crates/egret-sheets/src/routes_workbook.rs` (`open_data`: point lookup; `get_workbook`: `refresh_status`),
`crates/egret-sheets/src/store.rs` (policy queries), `crates/egret-sheets/tests/{s4_refresh_point.rs,s4_refresh_policy.rs}`.

**Interfaces:**
```rust
pub struct RefreshPoint { pub pins: BTreeMap<String, i64>, pub at: DateTime<Utc>, pub by: Uuid, pub via: RefreshVia }
pub async fn load_policy(db: &PgPool, workbook: Uuid) -> Result<Option<PolicyRow>, ApiError>;
pub async fn run_point(st: &SheetsState, ctx: &WorkspaceContext, workbook: Uuid, via: RefreshVia) -> Result<RefreshStatus, ApiError>;
pub fn schedule_to_cron(s: &RefreshSchedule) -> Result<String, ApiError>;   // spec §4.2
pub fn validate_schedule(s: &RefreshSchedule) -> Result<(), ApiError>;      // minute/hour/weekday/tz (chrono_tz)
```
`run_point` follows spec §4.3 steps 1–5 (validation count with 60 s timeout per tab; advisory lock
`pg_try_advisory_xact_lock(hashtext('sheets.refresh:'||workbook))` → `skipped refresh_running`).

- [ ] **Red:** `s4_refresh_point.rs`: owner sets mode `manual` → point taken at snapshot S1; seed a new snapshot S2;
      viewer opens → session pinned S1, `data_as_of` = point time, `refresh_mode: manual`; viewer personal Refresh →
      S2 for that session only; another open → S1 again; editor `POST /refresh/run` → point S2, audit
      `sheet.refresh {via: update, status: ok}`. Run → red.
- [ ] **Red:** `point_pins_snapshot_not_rows`: owner (all rows) takes the point; viewer with a row filter opens → only
      viewer rows (fake engine records identity = viewer and pinned snapshot S1).
- [ ] **Red:** fallbacks: point lacks the table key (lookup added later) → latest + `point_partial`; engine rejects the
      snapshot → latest + `point_expired` sentence; non-Iceberg source → live + `live_source`.
- [ ] **Red:** `s4_refresh_policy.rs`: `PUT` schedule by an editor (not owner) → 403 `not_owner`; by a ws admin with
      `enabled:false` only → 200, with a schedule change → 403; `mode: scheduled` without schedule → 400;
      `minute: 60`, `hour: 24`, weekly without weekday, `timezone: "Mars/Base"` → 400 naming the field; cron golden
      table (hourly 15 → `15 * * * *`; daily 08:00 → `0 8 * * *`; weekly sun 07:30 → `30 7 * * 0`); switching to
      `on_open` deletes the point; a failing tab keeps the old point and stores `failed` with per-tab codes; the
      workbook GET shows `refresh_status` to a reader without engine text.
- [ ] Implement. In B3 the flow sync is a no-op port (B4 installs the real one); `next_run_at` = `null` until B4.
- Edge cases: two concurrent `run` → one `skipped`; trashed workbook → `skipped`, no audit `ok`; duplicate copies no
      policy; version restore leaves the policy untouched; point map key = S2 table key (same as `lookup_snapshots`).
- Mutations: let a personal Refresh update the point (open-again test fails); pin the point for tables the viewer
  resolves differently without checking the key (partial test fails); allow editors to change the schedule.
- [ ] Gate; commit `feat(sheets): workbook refresh modes with a shared refresh point`.

## B4 — schedules as hidden flows, run as the owner, failure email (Egret Backend, after B3)

**Files:** `crates/egret-workflow/src/managed.rs` (reserved namespaces list `["egret.dbt", "egret.sheets"]`,
`refuse_managed_only_tasks` + `io.egret.sheets.RefreshWorkbook`), `crates/egret-workflow/src/worker/handlers/
sheets_refresh.rs` (OnceLock `install(Arc<dyn SheetRefreshPort>)`, same shape as `dbt_run_job.rs`),
`crates/egret-sheets/src/refresh/{run.rs,schedule.rs,flow.rs}`, `crates/egret-workspace/src/context.rs` (`for_user`;
first check whether `egret_automation::evaluator::owner_identity` or an auth helper already builds a context for a
user id — reuse, do not duplicate), `crates/egret-bin/src/{sheets_wiring.rs,sheets_notify.rs}`,
`crates/egret-sheets/tests/s4_schedule.rs`, `crates/egret-workflow/tests/managed_sheets.rs`.

**Interfaces:**
```rust
pub async fn for_user(db: &PgPool, workspace: Uuid, user: Uuid) -> Result<WorkspaceContext, ContextError>; // Inactive | NotMember
#[async_trait] pub trait SheetNotifier: Send + Sync {
    async fn refresh_failed(&self, workspace: Uuid, owner: Uuid, workbook: Uuid, name: &str, status: &RefreshStatus) -> Result<(), String>;
}
```

- [ ] **API check first (≤ 1 h):** a managed flow with `managed_by = 'sheets'` can be created through the same store
      calls dbt uses; `for_user` can be built without request headers. Either needs auth changes beyond a helper →
      stop and report to the Lead.
- [ ] **Red:** `managed_sheets.rs`: creating/renaming/importing a user flow in `egret.sheets` → refused; a user flow
      task of type `io.egret.sheets.RefreshWorkbook` (top-level and inside a Subflow) → refused; dbt hidden-flow
      tests still green.
- [ ] **Red:** `s4_schedule.rs` (exit 1, fake clock + real scheduler, `egret_test`): owner PUTs daily 08:00
      `Asia/Ho_Chi_Minh` → flow `egret.sheets/refresh-<id>` with cron `0 8 * * *` and that zone, `next_run_at` =
      01:00 UTC next day; advance the clock → the task runs `run_scheduled`, point moves, audit `sheet.refresh {via:
      schedule, status: ok}`; owner loses read on the source → `failed`, banner status, fake notifier records exactly
      one call to the owner.
- [ ] **Red:** `removed_owner_pauses_schedule_and_runs_nothing`: remove the owner from the workspace → run returns
      `failed owner_inactive`, policy `enabled=false`, flow trigger disabled, the fake engine received **no** query.
- [ ] **Red:** lifecycle: trash → flow disabled; restore → enabled; permanent delete → flow removed; mode
      `on_open` → flow removed; `refresh_schedules = block` → 403 on new schedule, existing flow untouched;
      `Europe/Berlin` daily 02:30 on the DST-start day runs once.
- [ ] Implement; `egret-bin` installs both ports and `SheetNotifier` (email via workspace SMTP like `DbtNotifier`;
      no SMTP → audit `sheet.refresh_notify_failed {kind}`); retry 1× after 5 min for `engine_timeout` only.
- Edge cases: workbook renamed → flow id unchanged; owner transfers ownership (if S1 supports it) → next run uses the
      new owner; two workspaces with the same workbook name → separate flows; a run fired after the workbook was
      deleted → `skipped`, no email.
- Mutations: fall back to the service identity when `for_user` fails (no-query test fails); drop `egret.sheets` from
  the reserved list (managed test fails); email on `Update` failures too (notifier count test fails).
- [ ] Gate (sheets, workflow, bin); commit `feat(sheets): scheduled refresh as a hidden workflow run as the owner`.

## B5 — import parser and type detection (Egret Backend DS 2)

**Files:** `crates/egret-sheets/src/import/{mod.rs,xlsx.rs,csv.rs,detect.rs}`, `crates/egret-sheets/Cargo.toml`
(+`calamine` with default features off where possible; `encoding_rs`, `csv` already in the lock file),
`crates/egret-sheets/tests/fixtures/import/{import_vi.xlsx,import_1904.xlsx,merged.xlsx,formulas.xlsx,
utf16.csv,cp1258.csv,semicolon_vn.csv,quoted_newlines.csv,bomb.xlsx}` (generated by a checked-in script
`tests/fixtures/import/make_fixtures.py` — no hand-edited binaries; `bomb.xlsx` ≤ 50 KB on disk),
`crates/egret-sheets/tests/s4_import_parse.rs`.

**Interfaces:**
```rust
pub enum Format { Xlsx, Csv, Tsv }
pub fn sniff(head: &[u8]) -> Result<Format, ImportError>;                       // ZIP+xl/workbook.xml | text
pub struct RawSheet { pub name: String, pub hidden: bool, pub rows: Vec<Vec<RawCell>>, pub warnings: Vec<ImportWarning> }
pub enum RawCell { Empty, Text(String), Number(f64, Option<String> /* xlsx num fmt */), Bool(bool), Date(NaiveDateTime, bool /* has time */), Error(String) }
pub fn read_xlsx(path: &Path, sheet: Option<&str>, limits: &Limits) -> Result<(Vec<ImportSheetInfo>, RawSheet), ImportError>;
pub fn read_csv(path: &Path, opts: &CsvOpts, limits: &Limits) -> Result<RawSheet, ImportError>;  // encoding + delimiter detect
pub struct Detected { pub columns: Vec<ImportColumn>, pub header: bool, pub date_order: DateOrder, pub decimal_sep: char }
pub fn detect(sheet: &RawSheet) -> Detected;                                     // spec §5.2, first 10,000 non-empty cells
pub fn convert(sheet: &RawSheet, commit: &ImportCommit) -> Result<(SheetContent, Vec<ImportWarning>), ImportError>;
pub enum ImportError { Format, TooLarge, TooManyCells { cells: u64, limit: u64 }, Timeout }
```

- [ ] **Licence:** `cargo deny check licenses` with calamine added (MIT); paste the line.
- [ ] **Red:** `s4_import_parse.rs` AC §6.8: `import_vi.xlsx` → dates `2024-02-28`, `2024-02-29`, `1900-03-01`;
      decimals `0.1`, `1234.5678`, `-0` (→ 0); text `Nguyễn Văn Ả`, `Hà Nội` in both NFC and NFD forms kept byte-exact;
      `00123` → text; percent column → 0.125 with percent format; `import_1904.xlsx` → same dates. Run → red.
- [ ] **Red:** CSV: UTF-8 BOM, UTF-16 LE BOM, Windows-1258 (`cp1258.csv`), `semicolon_vn.csv` (`;`, `1.234,5` →
      decimal `,`), quoted newlines, CRLF/LF/CR, ragged rows padded; `03/04/2026` everywhere → `dmy` default;
      `13/04/2026` present → `dmy` certain; `04/13/2026` present → `mdy`.
- [ ] **Red:** security/limits: `formula_text_is_imported_as_text` (`=HYPERLINK(...)`, `=1+1` → text inputs);
      `formulas.xlsx` → cached values + `formulas_as_values`; `merged.xlsx` → top-left only + `merged_cells`;
      `bomb.xlsx` → `Format`; `.xls` BIFF header → `Format`; a text cell of 40,000 chars → truncated to 32,767 +
      warning; serial 60 in 1900 system → `fake_leap_day`; cells over `max_cells` → `TooManyCells` before building.
- [ ] Implement; parsing never panics (proptest 256 cases of random bytes into `sniff`/`read_csv` → Ok or Err).
- Edge cases: header row guess false when row 1 is all numbers; duplicate header names → `Region`, `Region (2)`;
      empty file → `Format` "This file has no rows."; column of `TRUE/false/True` → boolean; `1e5` → number;
      `+84912345678` → text (leading `+` and > 15 digits); `12,5%` with decimal `,` → 0.125.
- Mutations: drop the leading-zero rule (`00123` test fails); treat `=` cells as formulas (security test fails);
  ignore the 1904 flag (1904 test fails).
- [ ] Gate; commit `feat(sheets): parse XLSX and CSV files and detect column types for import`.

## B6 — import routes: upload, preview, commit (Egret Backend DS, after B3 + B5)

**Files:** `crates/egret-sheets/src/routes_import.rs`, `crates/egret-sheets/src/import/{store.rs,commit.rs}`,
`crates/egret-sheets/tests/s4_import_routes.rs`.

**Interfaces:** handlers `upload_import`, `get_import`, `commit_import`, `delete_import` per spec §5.1 / §7.1; upload
streamed to `egret-storage` key `sheets-imports/<ws>/<uuid>` and a temp file (never `Bytes` of the whole body);
commit uses `store::put_content` and returns `SheetTab { kind: Sheet, content: Some(ref), name: tab_name, key:
new_tab_key() }`.

- [ ] **Red:** upload `import_vi.xlsx` as an editor → 201 preview (types, 20 rows, `expires_at` +1 h); commit →
      `ImportResult` with a content ref; a doc PUT adding that tab → 200 and open shows the values (S2 path); audit
      `sheet.import {format, bytes, rows, cols, cells, sheet_count}` and no file name anywhere in the audit JSON.
      Run → red.
- [ ] **Red (negative):** viewer (read only) → 403; user without `sheet:write` → 403; another workspace's workbook id
      → 404; another user's `import_id` (same workspace) → 404 on GET/commit/DELETE; 101 MB body → 413
      `import_too_large` with the sentence; `.xls` → 415; commit after expiry (fake clock) → 410; commit exceeding
      `max_cells` → 400 with the spec sentence and **nothing stored** (`tab_contents` count unchanged); setting
      `import_max_mb = 5` → 6 MB file 413.
- [ ] Implement; sweeper deletes expired uploads (objects + rows) every 5 minutes (shared ticker with B9 if merged
      first; otherwise its own, B9 merges them).
- Edge cases: re-preview another XLSX sheet via `?sheet=`; CSV encoding override `?encoding=windows-1258`; commit
      with a column type override `number → text`; `tab_name` empty → "Imported"; name clash → "Imported (2)";
      parse over 120 s (fake slow reader) → 503 `import_timeout`, temp file removed.
- Mutations: skip the uploader check on commit (other-user test fails); store content before the cell-cap check
  (nothing-stored test fails).
- [ ] Gate; commit `feat(sheets): import XLSX and CSV files as new sheet tabs`.

## B7 — streaming reads for exports (Egret Backend DS 2, after B1; time-boxed)

**Files:** `crates/egret-query/src/trino/stream.rs` (new), `crates/egret-query/src/<query exec port impl>.rs`
(implement `execute_stream_as` for Trino), `crates/egret-query/tests/stream_as.rs`.

- [ ] **API check first (≤ 1 h):** the Trino client follows `nextUri` page by page and can be cancelled (DELETE on
      the query) when the stream is dropped. Needs more than a new method + Trino impl → stop and report; the task
      moves to Egret Backend.
- [ ] **Red:** fake Trino HTTP (wiremock or the existing test double): 3 pages of 2 rows → stream yields 3 batches,
      columns from the first page; `max_rows = 5` → 5 rows then the query is cancelled (DELETE recorded); dropping
      the stream after page 1 → DELETE recorded; a page with `error` → `QueryExecError` with no engine text in its
      user message; identity header = the caller (same as `execute_as_with_params`); bound params sent the same way.
- [ ] Live test (`#[ignore]`, demo Trino): 1,000,000-row table streamed, peak RSS growth < 100 MB (measure with
      `/proc/self/status` VmHWM before/after), paste numbers.
- Edge cases: empty result → zero batches + columns; Trino returns columns only on page 2 → still known before the
      first batch is yielded; timeout per page 60 s, total governed by the caller.
- Mutations: never send DELETE on drop (cancel test fails); collect all pages before yielding (RSS live test /
  batch-count test fails).
- [ ] Gate (`egret-query`, `egret-query-api`); commit `feat(query): stream Trino result pages through the query port`.

## B8 — CSV and XLSX writers (Egret Backend DS 2, after B5)

**Files:** `crates/egret-sheets/src/export/{mod.rs,csv.rs,xlsx.rs,format.rs}`, `crates/egret-sheets/Cargo.toml`
(+`rust_xlsxwriter` with `constant_memory`), `crates/egret-sheets/tests/s4_export_writers.rs`.

**Interfaces:**
```rust
pub trait TableWriter { fn header(&mut self, cols: &[ExportColumn]) -> Result<()>; fn rows(&mut self, rows: &[Vec<Value>]) -> Result<()>; fn finish(self: Box<Self>) -> Result<u64 /* bytes */>; }
pub struct ExportColumn { pub label: String, pub ty: ColumnType, pub format: Option<ColumnFormat> }
pub fn csv_writer(out: File) -> Box<dyn TableWriter>;    // BOM, ',', CRLF, injection guard
pub fn xlsx_writer(path: &Path, sheet_name: &str) -> Result<Box<dyn TableWriter>>; // constant memory
pub fn xlsx_num_format(f: &ColumnFormat) -> Option<String>;   // spec §7.3
pub fn safe_file_name(workbook: &str, tab: &str, ext: &str) -> String;
```

- [ ] **Licence:** `cargo deny check licenses` with rust_xlsxwriter (MIT/Apache-2.0); paste.
- [ ] **Red:** CSV: first bytes `EF BB BF`; `=SUM(A1)`, `+1`, `-x`, `@a`, `\tz`, `\rq` text → prefixed `'`; number
      `-5` (number type) → `-5` not prefixed; DECIMAL `12345678901234567890.12` exact text; date ISO; NULL → empty;
      quotes/commas/newlines quoted per RFC 4180; Vietnamese text round-trips. Run → red.
- [ ] **Red:** XLSX (read back with calamine from B5): numbers numeric, dates as date cells with `yyyy-mm-dd`,
      booleans, DECIMAL with 20 digits → string cell, text `=1+1` → string cell (not formula), `#DIV/0!` calc error →
      text; number formats per §7.3 table (golden of the format strings); 1,048,575 data rows + header accepted and
      row 1,048,577 refused by the writer guard.
- [ ] **Red:** `safe_file_name("Q1/Q2: sales*", "Tab|1", "csv")` → `Q1_Q2_ sales_ - Tab_1.csv`; 300-char names cut
      to 120 chars on a char boundary (Vietnamese text).
- Edge cases: zero rows → header only; 16,384 columns ok, 16,385 → error; text > 32,767 chars in XLSX → truncated
      and counted in a warning; `NaN`/`Infinity` doubles → empty cell + warning.
- Mutations: remove the injection prefix for `@` (test fails); write DECIMAL as f64 (precision test fails).
- [ ] Gate; commit `feat(sheets): write CSV and XLSX exports with typed cells and an injection guard`.

## B9 — export jobs, permission, download, sweeper (Egret Backend, after B7 + B8)

**Files:** `crates/egret-sheets/src/routes_export.rs`, `crates/egret-sheets/src/export/{job.rs,run.rs,sweep.rs}`,
`crates/egret-bi/src/shares.rs` (remove `TODO(R5 S4)`; no behaviour change), `crates/egret-sheets/tests/
{s4_export_jobs.rs,s4_export_exit.rs}`, `crates/egret-sheets/tests/live_s4_export.rs` (`#[ignore]`).

**Interfaces:**
```rust
pub async fn start_export(st, ctx, workbook, tab, req: ExportRequest) -> Result<ExportJob, ApiError>;  // 202
async fn run_job(st, job: JobRow, plan: ExportPlan, cancel: CancellationToken);  // tokio task; updates rows_written every 10k
pub enum ExportPlan { Data { sql: String, params: Vec<Param>, identity: RunIdentity, cols: Vec<ExportColumn>, window: Option<(u64,u64)> },
                      Values { content: EvaluatedRange }, Viz { run: VizRunResponse } }
pub async fn mark_running_failed_on_start(db: &PgPool);   // server restart rule
```
Data plan = the same compiled SQL the window route uses for this session (pins, filters with stale-skip, sort with a
total order, calc columns, visible columns in order) — call the existing compile fn, do not re-implement it.

- [ ] **Red:** `s4_export_exit.rs` (exit 2, fake engine): users A and B with different row filters and a masked
      column; each exports CSV and XLSX → each file has only that user's rows and masked values; one audit row each
      with `rows` = data rows in the file and no values; `export_max_rows = 1000` → 1000 rows, `truncated: true`,
      warning sentence. Run → red.
- [ ] **Red (negative):** user without `sheet:export` (custom role with `sheet:read` only) → 403 `export_forbidden`,
      no job row, no audit export; `other_user_cannot_read_or_download_job` (B, also as ws admin) → 404 on GET, file
      and DELETE; third running export → 429; second download → 410 `export_gone`; download after 1 h (fake clock) →
      410 and object deleted by the sweeper; session of another tab → `session_expired`; `scope: selection` on a pivot
      tab → 400; cross-workspace ids → 404.
- [ ] **Red:** cancel mid-stream → state `cancelled`, stream dropped (fake records cancel), partial object deleted;
      restart (`mark_running_failed_on_start`) → `failed` with the restart sentence; engine 10-min timeout (fake
      clock) → `export_timeout`.
- [ ] **Red:** sheet tab export = evaluated values (S2 model) for the used range; pivot export = flat viz rows incl.
      total rows labelled "Total".
- [ ] Live (`live_s4_export.rs`, demo Trino): 1M × 10 CSV < 60 s, XLSX < 120 s, RSS growth < 300 MB; first and
      last 100 rows equal window reads at the same pins. Paste numbers.
- Edge cases: selection rows `r0..=r1` beyond the row count → clipped; 0 rows → header only + audit `rows: 0`;
      non-Trino source → default port path, cap 100k + warning; workbook trashed during the job → job finishes,
      download still allowed for 1 h (audit exists).
- Mutations: check `sheet:read` instead of `sheet:export` (403 test fails); skip the creator check on download
  (other-user test fails); count rows before the cap (truncated test fails).
- [ ] Gate (sheets, bi); commit `feat(sheets): export tabs and selections as CSV or XLSX jobs, audited`.

## B10 — sheet charts in dashboard reports and PDF (Egret Backend, after B4)

**Files:** `crates/egret-automation/src/render/payload.rs` (`run_card` arm for `sheet_chart`),
`crates/egret-analytics-api/src/bi.rs` (`RenderCard.sheet_chart` filled), `crates/egret-automation/tests/
render_sheet_chart.rs`.

- [ ] **Red:** report owned by A with a `sheet_chart` card → payload rows = A's rows (fake `SheetChartPort` records
      ctx user = A); same dashboard, report owned by B → B's rows; recipient C never changes the rows; workbook
      trashed → card error "removed" without the workbook name; owner lost read → "no access"; audit `sheet.open
      {via: report}`; owner deactivated → whole report fails closed as for chart cards (no fallback identity).
      Run → red.
- [ ] Implement with `for_user` (B4) and the existing report owner logic; no names added to the payload beyond the
      card's own title override.
- Mutations: run the card as the service identity (owner test fails); include `workbook_name` in the error (name
  test fails).
- [ ] Gate (automation); commit `feat(automation): render sheet chart tiles in dashboard reports as the report owner`.

## B11 — settings, audit names, admin schedules list (Egret Backend DS, after B4)

**Files:** `crates/egret-sheets/src/settings.rs` (`import_max_mb`, `export_max_rows`, `refresh_schedules`),
`crates/egret-sheets/src/audit.rs` (constants `REFRESH_SETTINGS`, `REFRESH_NOTIFY_FAILED`, `EXPORT`, `IMPORT`; if
B3/B6/B9 already added local strings, replace them with the constants), `crates/egret-sheets/src/routes_refresh.rs`
(`list_schedules` only), `crates/egret-sheets/tests/s4_settings_schedules.rs`.

- [ ] **Red:** settings defaults and bounds (tighten-only: `import_max_mb = 101` → 400; `export_max_rows = 0` → 400;
      `refresh_schedules = "maybe"` → 400); `GET /schedules` as ws admin → items with owner name, cadence,
      `next_run_at`, status; as editor → 403; another workspace's schedules never listed; audit constants used by all
      S4 emit sites (grep test: no string literal `"sheet.export"` outside `audit.rs`). Run → red.
- Edge cases: a paused schedule listed with `enabled: false`, `next_run_at: null`; deleted owner → `owner_name`
      "Former member".
- Mutations: allow `export_max_rows` above the default (bound test fails); list schedules without the workspace
  filter (isolation test fails).
- [ ] Gate; commit `feat(sheets): S4 settings, audit events and the admin schedules list`.

## F1 — refresh status, settings dialog, banner (Egret Frontend DS, after B1)

**Files:** `frontend/src/components/sheets/refresh/{RefreshSettings.tsx,RefreshBanner.tsx,useRefresh.ts,
scheduleText.ts}`, `frontend/src/components/sheets/chrome/StatusBar.tsx`, tests beside each file.

- [ ] **Red:** `scheduleText.test.ts`: `{daily, 8:00, Asia/Ho_Chi_Minh}` → "Daily at 08:00 (Asia/Ho_Chi_Minh)";
      hourly 15 → "Every hour at :15"; weekly sun 07:30. `RefreshSettings.test.tsx`: owner sees all fields; editor
      sees schedule fields disabled with "Only <owner> can change the schedule"; switching to "On a schedule"
      requires a time; save sends `RefreshPolicyUpdate` exactly; 403 `not_owner` shows the server sentence.
      `RefreshBanner.test.tsx`: reader sees one sentence; writer sees per-tab reasons + Run now/Fix; paused state.
      Status bar: "Data as of 08:00, 23 Dec · Scheduled daily 08:00"; after personal Refresh "Latest data (only
      you)". Run → red.
- [ ] Implement with generated hooks; time zone select with search (default browser zone via
      `Intl.DateTimeFormat().resolvedOptions().timeZone`); "Update for everyone" visible with write only.
- Edge cases: `point_expired`/`point_partial`/`live_source` warnings shown as one line; dates in the viewer's locale;
      390 px → settings hidden, status visible.
- Mutations: show schedule fields enabled for editors (test fails); send `hour` for hourly cadence (payload test fails).
- [ ] FE gate; commit `feat(sheets): refresh settings, schedule picker and refresh banner`.

## F2 — stale references panel with Fix (Egret Frontend DS, after B1)

**Files:** `frontend/src/components/sheets/refresh/StaleRefs.tsx`, `frontend/src/components/sheets/doc/docOps.ts`
(`removeStaleRefs(doc, refs) → DocOp`), tests.

- [ ] **Red:** `docOps.test.ts`: removing `filter idx 0` and `sort idx 1` from a tab gives the exact doc; refs for a
      tab that no longer exists → no-op; `StaleRefs.test.tsx`: writer sees the list and Fix/Fix all; Fix all = one
      undo step (`docHistory`); reader sees only the one-line warning. Run → red.
- Edge cases: stale ref index shifted by a concurrent edit (match by column name + kind, not only index); empty list
      → nothing rendered.
- Mutations: Fix all as N ops (undo test fails); remove by index only (shifted test fails).
- [ ] FE gate; commit `feat(sheets): list stale column references with Fix`.

## F3 — export menu and progress (Egret Frontend DS, after B1)

**Files:** `frontend/src/components/sheets/export/{ExportMenu.tsx,useExportJob.ts,ExportToast.tsx}`,
`frontend/src/components/sheets/chrome/FileMenu.tsx`, `frontend/src/components/sheets/TabStrip.tsx` (menu item),
selection context menu entry, tests.

- [ ] **Red:** menu hidden without `sheet:export`; "Download selection" only with a selection on data/sheet tabs; job
      polling every 1 s until `done`, then one download via the file URL (anchor click mocked); Cancel sends DELETE;
      `truncated` shows the warning; 429/403/410 show the server sentence. Run → red.
- [ ] Chart tabs: "Download data" + the existing image export, both behind `sheet:export`.
- Edge cases: tab switched during an export → toast stays; reload → no auto-resume (job expires); poll stops on
      unmount.
- Mutations: download twice on `done` (single-download test fails); show menu without permission.
- [ ] FE gate (+`test:bundle:xlsx`: no XLSX writer added to the client); commit `feat(sheets): export tabs and selections as CSV or Excel`.

## F4 — import drop zone and preview dialog (Egret Frontend, after B1)

**Files:** `frontend/src/components/sheets/import/{ImportDropZone.tsx,ImportPreviewDialog.tsx,ColumnTypeSelect.tsx,
useImport.ts}`, Sheets list page (drop zone → new workbook "Imported <file>"), workbook (drop → new tab), tests.

- [ ] **Red:** drop on a workbook → upload progress → dialog with sheet picker, header toggle, per-column type select
      (detected first), mismatch count per column, date order and decimal toggles, encoding/delimiter (CSV only),
      cell count vs limit; changing sheet/encoding re-fetches the preview; Import → commit → doc PUT appends the tab
      and selects it; one undo removes it; 413/415/410 show server sentences; Cancel sends DELETE. Run → red.
- [ ] Keyboard-only path (Tab/Enter/arrow keys through the column selects); screen reader labels per column.
- Edge cases: 200 columns preview scrolls horizontally; Vietnamese column names; doc PUT conflict (409) after
      commit → reload doc and retry the append once; preview with `too_many_cells` disables Import with the sentence.
- Mutations: commit with detected types ignoring overrides (payload test fails); append the tab before commit
  returns (order test fails).
- [ ] FE gate; commit `feat(sheets): import XLSX and CSV with column type confirmation`.

## F5 — sheet charts on the print page (Egret Frontend DS, after B10's DTO)

**Files:** `frontend/src/routes/print/PrintObject.tsx` (+ test).

- [ ] **Red:** a `sheet_chart` card with rows renders `ChartRenderer` (viz type from `sheet_chart`); error → "This
      chart could not be drawn for this report."; title only from the card override; `SHEET_CHART_PRINT_PLACEHOLDER`
      removed (grep test). Run → red.
- Mutations: print the workbook name (test fails); keep the placeholder path for successful cards.
- [ ] FE gate; commit `feat(dashboards): draw sheet chart tiles in printed reports`.

## F6 — admin settings and schedules (Egret Frontend DS, after B1)

**Files:** `frontend/src/routes/admin/**/SheetsSettings*.tsx` (+ tests).

- [ ] **Red:** three new fields with bounds and helper text; schedules table (workbook, owner, cadence text from F1's
      `scheduleText`, next run, last status) with Pause (sends `enabled:false`); empty state. Run → red.
- Mutations: allow values above the default; Pause sends a schedule change (payload test fails).
- [ ] FE gate; commit `feat(sheets): admin settings for import, export and schedules`.

## F7 — visual polish and screenshots (Egret Frontend DS, after F1–F6)

- [ ] Light/dark × 100/125 of: refresh dialog, failure banner (reader + writer), stale panel, import preview
      (Vietnamese file), export toast, admin schedules, printed report with a sheet chart; 768 px; 390 px view-only.
      Screenshots to `/tmp/egret-lead-share/r5-s4/` for QA, then to the docs worktree in D1.

## E1 — e2e (Egret Backend DS 2 seeds, Egret Frontend DS writes Playwright; after B9, B10, F1–F5)

**Files:** `frontend/e2e/sheets-s4-*.spec.ts`, seed reused from S3 E1 + `iceberg.s4_orders`.

- [ ] Schedule daily at now+2 min in the browser zone → wait for the run (test hook to trigger the flow now) → status
      bar time updates; revoke the owner's source read → Run now → banner; restore.
- [ ] Drop the column used by a tab filter (seed `ALTER TABLE … DROP COLUMN`) → tab opens, warning, Fix all, undo.
- [ ] Import `import_vi.xlsx` → values and types visible; export the data tab as users A and B → downloaded CSVs
      differ by row filter; audit page lists both exports with row counts.
- [ ] Dashboard with a sheet chart tile → PDF export shows the chart (pixel check: non-placeholder).
- Teardown removes seeded users, policies, tables, flows, dashboards, export objects.

## D1 — docs in `egret-data/docs` (Egret Frontend DS, with F7)

**Files (docs repo, worktree `wt/r5-sheets-s4`):** spec §12 pages, Vietnamese pages under `i18n/vi/...`,
`platform/reference/rest-api/sheets.md` (`scripts/gen-api-reference.mjs`), screenshots from F7 in
`static/img/platform/sheets/`.

- [ ] Page per role: biz user (refresh, import, export), DA (modes, stale refs, types), DG (export rights, masks in
      files, audit), admin (settings, schedules, owner leaving).
- [ ] `npm run build` in the docs repo green; links checked.

## L1 — S4 report (Lead, Egret QA)

- [ ] Spec §11 measurements (export 1M rows, import 100 MB preview, DST schedule); exit 1–4 results; report
      `docs/en/reviews/2026-12-xx-r5-sheets-s4-report.md`; PO sign-off.

---

## Self-review (Lead, 2026-12-23)

- Spec coverage: §3 S4-1..4 → B3; S4-5..8 → B3/B4; S4-9 → B2/F2; S4-10..13 → B7/B8/B9/F3; S4-14 → B5/B8; S4-15 →
  B5/B6/F4; S4-16 → B9; S4-17 → B10/F5; §4.1–4.4 → B3; §4.5–4.6 → B4/F1; §4.7 → B2/F2; §5 → B5/B6/F4; §6 →
  B8/B9/F3; §7 → B1 (+B11 settings/audit, B3 migration); §8 → F1–F7; §9 → B10/F5; §10 → B2/B3/B4/B6/B9/B10; §11 →
  B7/B9/E1/L1; §12 → D1. No gaps found.
- Names checked across tasks: `RefreshPolicy`, `RefreshStatus`, `run_point`, `for_user`, `SheetRefreshFlowPort`,
  `SheetRefreshPort::run_scheduled`, `SheetNotifier`, `execute_stream_as`, `TableWriter`, `ExportPlan`, `StaleRef`,
  `collect_stale`, `ImportPreview`, `convert`.
- Risk gates: B4 and B7 start with a ≤ 1 h API check and stop-and-report.

## Kế hoạch dọn dẹp (cleanup plan)

| Created by | What | Who cleans, when |
|---|---|---|
| Every task | worktree `wt/r5s4-<task>` and branch `feat/r5-sheets-s4-<task>` | Lead after the PR merges: `git worktree remove`, `git worktree prune`, `git branch -D` |
| B-tasks | build output | only `/home/viethq/.cache/egret-target` (never a `target/` in the worktree); Lead prunes `debug/build/*` and `incremental/` hashes older than 2 days at the end of S4 |
| B5 | generated fixtures (checked in, small) and any large test files | large files (100 MB CSV for L1) live in `/tmp/egret-lead-share/r5-s4/`, never in git; bot deletes its temp files at the end |
| B6, B9 | test objects in the dev object store (`sheets-imports/`, `sheets-exports/`), temp files | tests delete their objects; bot checks the prefixes are empty at the end and reports it |
| B7, B9 | `iceberg.s4_perf_1m` for live measurements | the bot drops it after measuring |
| B4 | hidden flows in `egret_test` | test fixtures roll back; bot checks `workflow.flows WHERE namespace='egret.sheets'` is empty in the dev DB |
| F-tasks | worktree `frontend/node_modules`, Playwright traces, vitest coverage, downloaded files | bot at the end of each task (traces to the scratchpad); Lead deletes `node_modules` with the worktree. No symlink to another worktree's `node_modules`; reflink from `wt/pools-all-fe` only |
| E1 | seeded users, row filters, masks, `iceberg.s4_orders`, flows, e2e dashboards, export objects | E1 teardown; Lead runs `just demo-reset` if the owner is done with the demo |
| D1 | docs worktree `docs/wt/r5-sheets-s4`, its `node_modules`, `build/` | Lead after the docs PR merges |
| L1 | `/tmp/egret-lead-share/r5-s4/` | Lead after the S4 report merges |
| End of S4 | worktrees already in main, CI runners/volumes stopped, dind1 images | Lead: `docker exec egret-runners-dind1-1 docker image prune -af --filter until=72h` and `builder prune -af` |

Every bot report ends with "Đã dọn" and `df -h /`. The Lead checks `df -h /` before each assignment; under 200 GB free,
clean first.
