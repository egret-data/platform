# R5 Egret Sheets G2 — document "v3": objects, anchors, object ops, migration (backend)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or
> superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.
> TDD (superpowers `test-driven-development`): write the test, run it and **paste the red output**, write the code,
> run it green, commit. Then `verification-before-completion`: claim done only with the command output in the report.

**Goal:** Every tab can be a sheet that holds **objects** (connected table, pivot, chart) anchored at a cell. Object
ops go through `POST …/cells` with inverse ops; footprints never overlap each other or filled cells; row/column
inserts move anchors; old documents upgrade without data loss and keep every id that sessions, viz sources and
dashboard cards use.
**Owner:** **Egret Backend (Sonnet)** — migration and a multi-module design (team rule). Starts **after S4 B4**
(its current task). Do not assign to a DS bot.
**Architecture:** `WorkbookDoc.schema` gains value `2`; `doc::upgrade` turns a schema-1 doc into schema 2
deterministically. Reads resolve a source id with one function (`doc::resolve_source`) that finds a schema-1 data tab
or a schema-2 table object, so the session/window/count/summary/edge/refresh/viz routes keep their `{tab}` path
segment. Object ops are new `CellOp` variants applied by `sheet::ops` next to cell ops, editing the doc's
`objects` in the same transaction that stores content (one rev, one version). A rollout switch keeps documents at
schema 1 until the G3 frontend can show objects.
**Tech Stack:** Rust (axum, serde, utoipa, sqlx), IronCalc 0.9.1 (unchanged), Postgres.
**Spec:** `docs/en/specs/2026-12-23-r5-sheets-grid-first-ui.md` §5.2, §5.3, §7, §8 (G2), §11 (G3 spike), §12.3
(merge vs object rule).

**Naming:** the spec calls the new document "v3". On the wire today's documents are `schema: 1`
(`doc.rs` refuses anything else), so the new document is **`schema: 2`**. "v2 → v3" in the spec = `1 → 2` here.

**Base:** branch `feat/r5-sheets-g2-doc` from `origin/main` after S4 B1 has merged (B1 freezes the S4 DTOs this
plan extends). Worktree `/home/viethq/Documents/egret-data/wt/r5g2-doc`. If G7a-BE has merged first, rebase on it
and implement `sheet::objects::footprints` for real (G7a-BE left a stub).

## Global Constraints

- **Ids:** one namespace per document: tab keys and object ids are unique together, `[a-z0-9]{1,16}`. A migrated
  data/pivot/chart tab's **key becomes the object id**; its new host sheet tab gets a fresh key (`doc::fresh_key`:
  the first of `s1`, `s2`, … not taken — deterministic for the same input). `active_tab` that named a migrated tab
  is remapped to its host sheet.
- **Names:** sheet tab names and table object names are unique together (case-folded, as `validate_tab_names` does
  today), because `Orders[Col]` (lift) and `Sheet!A1` share the name space. A migrated host sheet keeps the old tab
  name; the table object takes the same name (allowed only for this host/object pair; lift resolves the table).
- **Footprints** (`sheet::objects::footprint(obj) -> Option<CellRange>`):
  - table, `fill_sheet: false`: rows `anchor.r ..= anchor.r + 1 (caption) + 1 (header) + size.rows - 1`, columns
    `anchor.c ..= anchor.c + size.cols - 1`; `size.rows` 1–500 (default 15), `size.cols` 1–500 (set by the client
    from the source's column count at insert);
  - table, `fill_sheet: true`: the whole sheet; nothing else (no cell input, no other object except charts) may
    exist on that sheet;
  - pivot: `anchor` 1×1 until G4 stores an output extent (`extent: Option<{rows, cols}>`, written only by G4);
  - chart: `None` (floats; never blocks cells).
- **Overlap rule:** footprints may not overlap each other, nor cells with a non-empty input. Styles under a footprint
  are allowed (kept, not shown). Violations answer **409 `object_overlap`** with the object's name in the message:
  `"That would overlap the table \"Orders\" (A1:F17). Move the table or pick another place."`
- **Cell ops into a footprint** (`set`, `set_range`, `set_all`, `copy`, `move` dst, `fill` dst) with a non-empty
  input → 409 `object_overlap`. `clear` over a footprint is allowed (clears cells only, never objects).
- **Line ops:** insert rows/cols at or before an anchor shifts it; an insert strictly inside a table/pivot footprint
  → 409 `object_overlap` ("Insert rows above or below the table"); a delete that intersects a table/pivot footprint
  → 409; a chart whose anchor row/col is deleted moves to the first remaining line after it (clamped). Undo restores
  anchors exactly (inverse ops).
- **Rollout switch:** `SheetsConfig.doc_schema: u32` (config key `[sheets] doc_schema`, env
  `EGRET_SHEETS__DOC_SCHEMA`, default **1**, allowed 1|2, validated at startup). With 1: documents are read and
  written as schema 1 (a stored schema-2 doc is still readable), object ops answer 409 `doc_schema` "Objects are not
  enabled on this server yet". With 2: upgrade on read and on save, write schema 2. The switch flips to 2 in G3's PR.
- **No SQL migration.** The doc lives in `sheets.workbooks.doc` (JSONB) and versions; upgrade is in code.
  Version restore of a schema-1 version upgrades it when the switch is 2.
- Session routes and dashboard `sheet_chart` cards keep working with the old ids (object id = old tab key).
- Every new error code and sentence is listed in T1's OpenAPI descriptions; no engine text reaches the user.
- Limits: ≤ 50 objects per sheet, ≤ 200 per document (400 `invalid_doc`).

## Review Focus

1. **A dashboard card made from a chart tab before the upgrade** still renders after upgrade (same workbook, id =
   old tab key) → T3 (`upgraded_chart_keeps_dashboard_card`).
2. **A viewer with a row filter** opens a migrated table object: rows still filtered for them; the session token from
   before the upgrade still works for `window` → T4 (`session_before_upgrade_still_reads`).
3. **Insert 3 rows at row 1 above a table at A5 and a chart at H2, then undo**: anchors A8/H5, then back to A5/H2;
   content hash and doc bytes equal to before → T5 (`insert_rows_moves_anchors_and_undo_restores`).
4. **Paste a 10×10 block that lands half on a table footprint** → 409 `object_overlap`, nothing written, rev
   unchanged → T5.
5. **Two upgrades of the same schema-1 doc** give byte-identical output (deterministic keys) → T3.

Rules for every task:
- TDD with the red output pasted; negative tests; the listed mutations **plus at least 2 of your own**, each run and
  reported killed/survived; `rtk gain`; report ends with "Đã dọn" and `df -h /`.
- Check every caller of a function you change (`codegraph callers`/`impact`), especially `doc::validate_with`,
  `check_viz_tabs`, `check_calc_columns` and the lift tab list.
- QA (Egret QA) reviews each PR in a new thread.

Commands (only these forms):
- Cargo: `flock /tmp/egret-rust-build.lock systemd-run --user --scope -q -p MemoryMax=10G -p MemoryHigh=8G -E CARGO_BUILD_JOBS=6 -E CARGO_TARGET_DIR=/home/viethq/.cache/egret-target -E DATABASE_URL=postgres://egret:egret@localhost:5432/egret_test -- cargo …`
  with `-q --message-format short`; nextest `--status-level fail --final-status-level fail --hide-progress-bar`.
  Output to `/tmp/egret-backend-g2-<step>.log`; read `tail -60` / `grep -E "error|FAIL|panicked"`.
- TDD loop: `cargo nextest run -p egret-sheets -E 'test(<name>)'`. Full crate suite once at the end.
- Mutations: same wrapper + `timeout 300`, in a separate scratch worktree.
- Gate: `cargo fmt --check`, `cargo clippy -p egret-sheets -p egret-config --all-targets -- -D warnings`,
  `cargo nextest run -p egret-sheets -p egret-config`, `committed_openapi_json_is_current`; frontend
  `npm run gen:api` committed (client diff only), `npx tsc -b` green (the FE ignores new fields).
- One Rust build at a time (`pgrep -a rustc`); wait while available RAM < 12 GB.

---

## PR split

| PR | Tasks | Merge order |
|---|---|---|
| G2-1 contract | T1 | first |
| G2-2 upgrade + resolve | T2, T3, T4 | second |
| G2-3 object ops + shifting | T5, T6, T7 | third |

## T1 — contract: DTOs, ops, OpenAPI frozen

**Files:** `crates/egret-sheets/src/dto.rs`, `crates/egret-config/src/lib.rs` (`SheetsConfig.doc_schema`),
`crates/egret-sheets/tests/g2_contract_dto.rs`, `openapi.json`, `frontend/src/api/generated/**`.
**Interfaces (Rust, `egret-sheets::dto`):**
```rust
pub struct Anchor { pub r: u32, pub c: u32 }
pub struct TableSize { pub rows: u32 /*1..=500*/, pub cols: u32 /*1..=500*/ }
pub struct ChartPx { pub w: u32 /*120..=4000*/, pub h: u32 /*80..=4000*/ }
pub struct PivotExtent { pub rows: u32, pub cols: u32 }        // written by G4 only
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SheetObject {
    Table { id: String, name: String, anchor: Anchor, size: TableSize, #[serde(default)] fill_sheet: bool,
            source: TabSource, #[serde(default)] columns: Vec<TabColumn>, #[serde(default)] order: Vec<String>,
            #[serde(default)] sort: Vec<SortSpec>, #[serde(default)] filters: Vec<FilterSpec>,
            #[serde(default, skip_serializing_if = "Vec::is_empty")] calculated: Vec<CalcColumn>,
            #[serde(default)] frozen: FrozenConfig },
    Pivot { id: String, name: String, anchor: Anchor, viz: SheetViz,
            #[serde(default, skip_serializing_if = "Option::is_none")] extent: Option<PivotExtent> },
    Chart { id: String, name: String, anchor: Anchor, px: ChartPx, viz: SheetViz },
}
// SheetTab gains:
#[serde(default, skip_serializing_if = "Vec::is_empty")] pub objects: Vec<SheetObject>,
// CellOp gains (tag names in CELL_OP_TAGS, spec §5.2 order after "freeze"):
ObjectInsert { tab: Option<String>, object: SheetObject },
ObjectMove   { tab: Option<String>, id: String, anchor: Anchor, #[serde(default)] to_tab: Option<String> },
ObjectResize { tab: Option<String>, id: String, #[serde(default)] size: Option<TableSize>, #[serde(default)] px: Option<ChartPx> },
ObjectUpdate { tab: Option<String>, object: SheetObject },   // same id/type/anchor; replaces the definition
ObjectDelete { tab: Option<String>, id: String },
// OpenTabResponse gains (sheet tabs):
#[serde(default, skip_serializing_if = "Vec::is_empty")] pub objects: Vec<ObjectHeader>,
pub struct ObjectHeader { pub id: String, #[serde(rename = "type")] pub kind: String /* table|pivot|chart */,
    pub name: String, pub anchor: Anchor, pub footprint: Option<CellRange>,
    pub columns: Vec<ColumnMeta> /* tables; [] otherwise */, pub data_as_of: Option<DateTime<Utc>>, pub pinned: bool }
// ApplyOpsResponse gains:
#[serde(default, skip_serializing_if = "Vec::is_empty")] pub objects: Vec<TabObjects>,  // full object list of every tab whose objects changed
pub struct TabObjects { pub tab: String, pub objects: Vec<SheetObject> }
```
`extract` / `explode` are **not** in G2 (G6 owns them; their tags are reserved in a comment only).

- [ ] **Red:** `g2_contract_dto.rs`: (a) a schema-1 S3 doc re-serialises byte-identical (no `objects` key);
      (b) each `SheetObject` variant round-trips; unknown `type` → error naming `objects[0].type`; (c) every new op
      parses via `ApplyOpsRequest::parse` and an unknown tag still reports `ops[i].op`; (d) `ApplyOpsResponse` with no
      object change has no `objects` key; (e) OpenAPI has `SheetObject` (discriminator `type`), `ObjectHeader`,
      `TabObjects`, the five ops, 409 on `POST …/cells` lists `object_overlap` and `doc_schema`;
      (f) `SheetsConfig` default `doc_schema = 1`, `3` rejected at load. Run → red.
- [ ] Implement DTOs (no behaviour; object ops answer 409 `doc_schema` for now); regenerate `openapi.json` + client.
- Edge cases: `size.rows = 0` / `501` → serde ok, validation is T2's (keep DTO dumb); `fill_sheet` absent → false;
  `ChartPx` missing `h` → error with field path.
- Mutations: make `objects` always serialise (test a fails); drop a tag from `CELL_OP_TAGS` (test c fails).
- [ ] Commit `feat(sheets): G2 contract — sheet objects, object ops (stubs)`.

## T2 — validation of schema-2 documents

**Files:** `crates/egret-sheets/src/doc.rs`, `crates/egret-sheets/src/sheet/objects.rs` (new: `footprint`,
`overlaps`, `fresh_key`), `crates/egret-sheets/tests/g2_doc_validate.rs`.
```rust
pub fn footprint(obj: &SheetObject, sheet_limits: (u32, u32)) -> Option<CellRange>;
pub fn first_overlap<'a>(objs: &'a [SheetObject], candidate: &CellRange, skip_id: Option<&str>) -> Option<&'a SheetObject>;
pub fn validate_objects(doc: &WorkbookDoc, limits: &Limits) -> Result<(), ValidationError>;  // called from validate_with when schema == 2
```
- `validate_with` accepts schema 1 and 2; schema 2: every tab `kind = sheet`, no `source`/`calculated`/`viz` on tabs,
  ids unique across tabs and objects, names unique (rule above), sizes in range, objects ≤ 50/sheet ≤ 200/doc,
  footprints inside 100,000 × 702 and not overlapping each other; table calc columns checked like today's data-tab
  calc columns (`check_calc_columns` iterates tables); viz sources (`check_viz_tabs`) resolve `VizSource::Tab(id)` to a
  table object and `VizSource::Pivot(id)` to a pivot object anywhere in the doc.
- [ ] **Red:** each rule above with one failing doc and the expected `ValidationError.field`
      (`tabs[1].objects[0].size.rows` etc.); a valid doc with a table at A1 (15×6) and a chart at H2 passes; a pivot
      whose viz source names a chart → error. Run → red.
- [ ] Implement.
- Edge cases: table anchored at row 99,990 with 15 rows → error (past the sheet); a table and a pivot extent touching
  (adjacent, not overlapping) → ok; `fill_sheet` table plus a chart on the same sheet → ok, plus a pivot → error;
  id `s1` used by a tab and an object → error.
- Mutations: use `<` instead of `<=` in the overlap test (adjacent case flips); skip the id-uniqueness check.
- [ ] Commit `feat(sheets): validate sheet objects in schema-2 documents`.

## T3 — upgrade schema 1 → 2 (deterministic)

**Files:** `crates/egret-sheets/src/doc.rs` (`pub fn upgrade(doc: WorkbookDoc) -> WorkbookDoc`), call sites in
`routes_workbook.rs` (get/put/restore) behind `doc_schema == 2`, `crates/egret-sheets/tests/g2_upgrade.rs`.
- Mapping (spec §5.3): data tab → host sheet (fresh key, same name) with a table object (id = old key, anchor A1,
  `fill_sheet: true`, `size {rows: 15, cols: max(1, visible columns or 1)}`, all display settings and calc columns
  moved); sheet tab → unchanged; pivot tab → host sheet + pivot object at A1; chart tab → host sheet + chart object
  at B2 (`px 640×360`). Tab order kept; `active_tab` remapped.
- [ ] **Red:** `g2_upgrade.rs`: one doc with all four kinds → expected schema-2 doc (fixture file
      `tests/fixtures/g2/upgrade_all_kinds.{in,out}.json`); `upgrade(upgrade(x)) == upgrade(x)` for schema-2 input;
      two runs byte-identical; `upgraded_chart_keeps_dashboard_card` (render a `sheet_chart` card by
      `(workbook, old chart key)` through the S3 `SheetChartPort` fake → same SQL as before); restore of a schema-1
      version with the switch at 2 returns schema 2; with the switch at 1 nothing changes (byte-identical GET). Run → red.
- [ ] Implement.
- Edge cases: a doc whose keys already use `s1`, `s2` → host keys skip them. Today `validate_tab_names` only checks
  sheet-tab names against `tab_name_problem` and only forbids a clash when one side is a sheet tab, so **two data /
  pivot / chart tabs may share a name, and their names may hold characters a sheet name refuses** (`[ ] : * ? / \`,
  length). The host sheet name is therefore made valid (refused characters → `_`, trimmed to the limit) and
  de-duplicated with ` (2)`, ` (3)` in tab order; the table object keeps the original name only if it is unique
  among table names, else the same suffix. Tests: two data tabs both named `Orders`; a pivot tab named `Q1/Q2`;
  a pivot tab whose source is a data tab → its viz source id still resolves (same id).
- Mutations: anchor charts at A1 (fixture diff); non-deterministic key (HashMap iteration) — prove the test catches it.
- [ ] Commit `feat(sheets): upgrade workbook documents to schema 2 with sheet objects`.

## T4 — resolve source ids in session, window, viz and lift

**Files:** `crates/egret-sheets/src/doc.rs` (`resolve_source`, `resolve_viz`), `routes_workbook.rs` (`open_data`,
open of a sheet tab: `objects` headers), `window.rs`/`count.rs`/`summary.rs`/`edge.rs`/`index.rs` call sites that
look up a data tab, `routes_viz.rs`, `sheet/lift.rs` + `lift_engine.rs` (tab list), `tests/g2_resolve.rs`.
```rust
pub enum SourceRef<'a> { DataTab(&'a SheetTab), Table { host: &'a SheetTab, obj: &'a SheetObject } }
pub fn resolve_source<'a>(doc: &'a WorkbookDoc, id: &str) -> Option<SourceRef<'a>>;
pub fn resolve_viz<'a>(doc: &'a WorkbookDoc, id: &str) -> Option<(&'a SheetTab, &'a SheetViz)>;
```
- Every current lookup of "the data tab with key X" goes through `resolve_source` (grep: `kind == TabKind::Data`,
  `TabKind::Data =>`); list each converted call site in the report.
- Open on a sheet tab returns `objects: Vec<ObjectHeader>`; table headers carry `columns`, `data_as_of`, `pinned`
  from a describe of the source **as the viewer** (masks apply); windows still load lazily via the object id.
- Lift: table names come from table objects (schema 2) or data tabs (schema 1).
- [ ] **Red:** `g2_resolve.rs` (fake engine): with the switch at 2, `open/window/count/summary/edge` by the object id
      return the same rows as the schema-1 doc by tab key; `session_before_upgrade_still_reads` (session minted
      against the schema-1 doc, switch flipped to 2, window still 200 with the same rows); viewer with a row filter
      → only their rows; masked column masked in `ObjectHeader.columns`; `=SUM(Orders[Amount])` in a sheet cell
      resolves the table object; `{tab}` = a chart object id on `/window` → 404 like today for a non-data tab. Run → red.
- [ ] Implement.
- Edge cases: an id that is a host sheet key on `/window` → 404 (not the table inside it); describe failure for one
  table → its header has `columns: []` and the sheet still opens (other objects fine).
- Mutations: resolve host keys as their table (404 test fails); skip the viewer identity on describe (mask test fails).
- [ ] Commit `feat(sheets): resolve table and viz objects by id in reads and lift`.

## T5 — object ops with inverses and the overlap rule for cell ops

**Files:** `crates/egret-sheets/src/sheet/ops.rs` (object arms, overlap guard in input-writing arms),
`sheet/objects.rs`, `routes_cells.rs` (doc + content in one transaction; `objects` in the response),
`tests/g2_object_ops.rs`.
- Inverses: insert ↔ delete (delete's inverse carries the full object); move ↔ move back (incl. `to_tab`); resize ↔
  resize to previous; update ↔ update with the previous object.
- Overlap checks run on the state **after** earlier ops of the same request (ops apply in order; a failing op fails
  the whole request, nothing stored, rev unchanged — same as today).
- Writing an input into a footprint → 409 `object_overlap`; `ObjectInsert` over filled cells → 409.
- Audit: one row per request as today, plus `objects_changed: n` (no names, no values).
- [ ] **Red:** insert table at A1 then `set` B3 → 409 with the table name; insert over a filled cell → 409; move a
      table to free space then undo (apply `inverse`) → doc bytes and content hash equal to the start; resize rows
      15 → 40 hitting a cell at A30 → 409; delete then undo restores calc columns and filters exactly; paste 10×10
      half on a footprint → 409, rev unchanged (`changed` empty); chart over filled cells → ok (floats); object ops
      with the switch at 1 → 409 `doc_schema`; viewer without write → 403 as other ops. Run → red.
- [ ] Implement.
- Edge cases: `ObjectMove` with `to_tab` into a `fill_sheet` sheet → 409; two objects swapped in one request (move A
  away, move B into A's place, move A into B's old place) → ok; 500 ops limit counts object ops; `clear` over a
  footprint keeps the object.
- Mutations: compute overlap against the state before the request (swap test fails); omit calc columns from the
  delete inverse (undo test fails).
- [ ] Commit `feat(sheets): object insert, move, resize, update and delete as cell ops with undo`.

## T6 — anchors follow row and column inserts and deletes

**Files:** `crates/egret-sheets/src/sheet/ops.rs` (`insert_lines`, `delete_lines`), `sheet/objects.rs`
(`shift_anchors(objs, axis, at, count, insert) -> Result<Vec<AnchorChange>, Conflict>`), `tests/g2_shift.rs`.
- Rules from Global Constraints (shift at/before anchor; inside footprint → 409; delete intersecting → 409; chart
  clamp). The inverse of a line op also restores anchors (append `ObjectMove` inverses).
- Formulas that point into a table footprint are not rewritten by anchor moves (cells under a table are empty; lift
  refs use names).
- [ ] **Red:** `insert_rows_moves_anchors_and_undo_restores` (Review Focus 3); insert inside a table → 409; delete
      rows 3–4 crossing a table at A1 (17 rows tall) → 409; delete the chart's anchor row → chart at the next row,
      undo → back; insert columns left of a table → anchor c+N; insert at row 100,000 − 2 pushing a table past the
      last row → 409 (existing max-rows rule wording). Run → red.
- [ ] Implement.
- Edge cases: insert exactly at `anchor.r` shifts (not "inside"); insert at `anchor.r + height` (just below) does not
  move it; columns and rows symmetric (one test per axis).
- Mutations: treat insert at anchor as inside (edge test fails); forget inverse anchor moves (undo test fails).
- [ ] Commit `feat(sheets): move object anchors with row and column inserts and deletes`.

## T7 — merges and objects (only if G7a-BE has merged)

- [ ] Replace G7a-BE's `footprints` stub with `sheet::objects::footprint`; red test: merging A1:B2 with a table at
      B2 → 409 `object_overlap` naming the table; a table inserted over a merge → 409.
- [ ] Commit `feat(sheets): merged cells may not cross sheet objects`.

## Wrap-up

- [ ] Full gate once; `rtk gain`; report: SHAs per PR, converted lookup call sites (T4), mutation table, what was
      not run.
- No docs PR in G2 (no user-visible change while the switch is 1). G3's PR flips the switch and carries docs.

---

## Kế hoạch dọn dẹp (cleanup)

| Task | Creates | Who cleans, when |
|---|---|---|
| T1–T7 | worktree `wt/r5g2-doc`, branches `feat/r5-sheets-g2-*`; build output only in `/home/viethq/.cache/egret-target` (never a `target/` in the worktree) | Egret Backend removes `/tmp/egret-backend-g2-*.log`, mutation scratch worktrees, test containers (`docker rm -vf`), at the end of each task; Lead removes the worktree (`git worktree remove` + `git worktree prune`) and branch right after each PR merges |
| T4 live checks (if any) | local stack containers/volumes | Backend: `docker compose … down -v` when done |
| End of G2 | stale hashes in `egret-target/debug/{build,incremental}` older than 2 days | Lead, per the disk routine |

Check `df -h /` before starting; under 200 GB free → tell Lead, do not start.
