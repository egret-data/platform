# R5 Egret Sheets — real-time co-editing

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or
> superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.
> TDD (superpowers `test-driven-development`): write the test, run it and **paste the red output**, write the code,
> run it green, commit. Then `verification-before-completion`: claim done only with the command output in the report.

**Goal:** Up to 20 people edit one workbook at the same time. Nobody waits for control, nobody's typing is lost without a
message, and each person sees values under their own rights.
**Architecture:** A write carries the revision it was made on. The server moves it past every later change, applies it as
today and records in a log *what moved and which cells changed*. The S5 stream tells everyone that record, never a value.
Each browser then reads its visible cells through today's `cells/read`, computed as that person.
**Tech Stack:** Rust (axum, sqlx, IronCalc), Postgres `LISTEN/NOTIFY`, SSE, React/TypeScript.
**Spec:** `docs/en/specs/2026-12-24-r5-sheets-realtime-coedit.md` (approved 2026-12-28, D-C1 to D-C12).
**Read for this plan:** `origin/main` @ `f3eef6f79`; floating charts backend `feat/r5-sheets-g5-be` @ `4e36f6a81` (in
review; marked *G5*). Paths without a folder are in `crates/egret-sheets/src/`.
**Base:** `origin/main` after floating charts (G5) and conditional formatting are both complete there. No code before that.
**Accepted by Egret Lead 2026-12-28:** E1 to E12, and the default of every open point (see *Decided* at the end).

## Where the spec cannot be kept as written

The defaults D-C1 to D-C12 stay, with these changes. Each is the smallest one that works on today's code.

| # | Spec | Why it does not hold | Change |
|---|---|---|---|
| E1 | §5.1, §6.1: the stream sends the transformed ops, "the same bytes `GET` returns" | `GET` now removes the rules of tables, because a reader may be refused the source (`doc.rs:761`, `routes_workbook.rs:928`). Ops also carry sealed extract links and keys of pivot groups | The stream sends **steps**: rows/columns that moved, ranges of cells that changed, the author. No typed text, no object definition, no rule |
| E2 | §5.1: the stream computes and pushes `values` for its viewer | A sheet session belongs to one tab (`session.rs:225`), a stream to the whole workbook; the stream may run on another replica than the reads. Sending the token there would put it in a URL or a notification | Values are **read, not pushed**: after a step the browser calls `cells/read`, as the S5 live view already does. Rights are checked on every read |
| E3 | §5.2: replay the logged ops on each viewer's model | A pivot covers other cells for each viewer (`dto.rs:361`, `sheet/pivot_ops.rs:1`), and `copy` can paste the writer's own values. A replay as another viewer gives other cells or is refused | `advance` compares the stored content of the new revision with the model's and recalculates once. The result cannot differ from a reload |
| E4 | §3.1: `(client, client_seq)` makes a retry safe | Every write already has `X-Egret-Sheet-Write`; today only the last one is remembered (`collab/lease.rs:346`) | Keep that header as the key and look it up in the log. `client_seq` is not needed |
| E5 | §3.3: keep 5,000 entries or 24 h, **whichever is larger** | At 20 writes a second, 24 h is 1.7 million rows for one workbook | 24 h, at most 50,000 entries. A batch goes through at most 5,000 entries, then `version_too_old` |
| E6 | §3.4, D-C11: `PUT` answers `coedit_active` "while another stream is open" | Streams are counted per replica (`collab/hub.rs:33`), so no replica knows that nobody else is there | In co-edit mode a `PUT` that changes anything but the name always answers 409 `coedit_active`. Every such change has an op (T8) |
| E7 | §4: copy/fill/move over inserted or deleted lines split or clip | A clipped fill or series writes other values than the person asked for | Shifted when whole; `op_rejected` when a line inside `src` or `dst` was inserted or deleted |
| E8 | §4: "Rename: ops carry tab keys, so nothing changes" | A typed formula names tabs and tables by **name** (`store.rs:957-966`) | Formulas in the batch are rewritten with `Edit::Rename` |
| E9 | §6.6: a new `sheets_acl` notification | Nothing announces a changed grant today; S5 accepted the 30 s re-check (`collab/hub.rs:46`) | 30 s re-check only, and a check on every read and write |
| E10 | §9, §11: load test with 20 editors × 5 batches/s | That is 100 a second, over the spec's own cap of 50, and more than one workbook can calculate (below) | Load test: 20 editors × 1 batch/s on 10,000 cells |
| E11 | §9: "later viewers poll" above 100 streams per workbook | The limit is per replica and also 10 per person (`collab/hub.rs:34-36`) | Keep S5's limits and its polling fallback |
| E12 | D-C6: the offline queue is lost when the tab closes | S5 already keeps unsent ops in the tab's `sessionStorage`, also after a reload (`frontend/…/collab/unsentStore.ts`) | Keep that. After a reload they are sent again only when their base revision is still in the log |

## The spec's facts against `f3eef6f79`

| Spec §2 | Today |
|---|---|
| Ops endpoint `routes_cells.rs:248-285` | Holds; now `apply_ops`, `routes_cells.rs:775`. Bodies over the normal limit are allowed and take a place first (`:675`) |
| `If-Match`, 409 `version_conflict` | Holds, `:787`, `:804`, `store.rs:1254`. New: the lease answers first (`store.rs:1246`), and `applied` tells a repeated write |
| Row lock `store.rs:727` | Holds, `store.rs:1231`. Lock order is workbook, then lease |
| Op set | **No longer complete.** New: `object_order`, `comment_attach`, `pivot_toggle`, `extract`, `extract_update`, `extract_unlink`, `extract_relink`, `explode`, `cond_insert/update/delete/move`, `band_set/delete` (`dto.rs:1734-2104`). There is no `set_style` op: styles go through `format` |
| Object ops refused with `doc_schema` until G2 | **No longer.** They work on schema-2 documents (`routes_cells.rs:816`). `object_order` and `index` answer 501 until G5 merges (`sheet/charts.rs:45`) |
| Exact inverses | Holds, but `extract_relink` is sealed for its author (`extract/links.rs:53`), rules may be taken out (`routes_cells.rs:653`) and `comment_attach` is added at the end (`:1156`) |
| Ref rewrite | Holds, `sheet/shift.rs:39`, `:129`; `Edit::Rename` is new |
| Values read as the author | Holds, `routes_cells.rs:914`; pivot cells too (`:924`) |
| No op log, full tab content per save | Holds, `store.rs:1320` |
| Versions coalesce per author, 60 s, 200 kept | Holds, `store.rs:22-25`, `:1350` |
| Doc edits through `PUT` | Holds, `routes_workbook.rs:1402`. Also a chart's "own sheet" and "Move back" (*G5* C3), and formulas are rewritten in `store.rs:503`, `:635` |
| Model cache `(workbook, rev, viewer, session)` | **Changed.** The key also has the snapshots (`sheet/cache.rs:36`), and any newer revision drops the older models of **every** viewer (`:174`) |
| Lift as the viewer; 60 s | Holds, `sheet/cache.rs:21` |
| Evaluation permits | Holds, with a consequence the spec does not draw: **one calculation at a time per workbook** (`sheet/gate.rs:104`), at most 4 per server |
| Session 8 h, pins per viewer | Holds, `session.rs:26`; bound to one tab |
| `RELOAD_OVER` 20,000 | Holds, `sheet/mod.rs:38` |
| Frontend: one request in flight, 409 banner | **Changed.** Also the edit lease, kept ops, Reapply when `layout_rev` did not move (`collab/reapply.ts:26`), and asks that fail alone (`useSheetOps.ts`) |
| Frontend undo | **Changed.** One stack mixes cell steps and document steps (`doc/docHistory.ts`); depth 100 holds |
| SSE pattern in `egret-dbt` | Not needed: S5 has the stream (`collab/routes_stream.rs:66`) and one listener per replica (`collab/hub.rs:523`). Its event ids count per connection (`:184`), it lives 30 min, and it keeps only the newest state, so it cannot replay |
| Only the apps proxy uses WebSocket | **No longer**: `egret-engine-mgmt/src/engines.rs:8504` does too. D-C1 stays |
| S4 claim lock | Holds, `refresh/point.rs:555` |
| §6.10 of the product design | Holds, lines 162-166 |

## Measured

Throwaway program on `f3eef6f79`, release build, one thread, on a 32-core machine that was busy (load 12), run twice; the
range shows both runs. One sheet, 10 columns, 2 of them formulas (`=A*B+SUM(C:F)`), no tables, pivots or rules.

| Filled cells | Build a model | One edit, recalculated (p50) | Parse the stored content | Compare two contents | Model size |
|---|---|---|---|---|---|
| 1,000 | 2 ms | 0.6 ms | 0.1 ms | 0.04 ms | 0.3 MB |
| 10,000 | 21 ms | 6 ms | 1.2 ms | 0.6 ms | 2.8 MB |
| 50,000 | 107–112 ms | 41 ms | 8 ms | 6 ms | 14 MB |
| 100,000 | 226 ms | 87–97 ms | 16–19 ms | 13–16 ms | 27 MB |

An edit nothing depends on costs the same: every value is read again. What follows for 20 people on one workbook, where
calculations run one after another (calculated from the table, not measured):

| Filled cells | One round for 20 viewers | Most writes per second, nobody reading | Memory for 20 models |
|---|---|---|---|
| 10,000 | about 0.13 s | about 160 | 56 MB |
| 50,000 | about 0.95 s | about 24 | 280 MB |
| 100,000 | about 2.1 s | about 10 | 540 MB, over the 512 MB cache |

So "seen by others in under a second" is a promise for sheets up to about 10,000 filled cells. Larger ones slow down in a
controlled way (C6). Writers always go before readers (C5).

### Measured for T11 (`advance`)

Release build, one thread, 10 columns with 2 formulas (`=A*B+SUM(C:F)` and `=SUM(A:F)`), median of 3 builds and 5
advances (one cell edited each), on the same machine. "Advance after one edit" is `SheetModel::advance`; the read path also
parses the stored content once (`Grid::from_content`, column 4), and "Compare two contents" is `Grid` equality (column 5).

| Filled cells | Build a model | Advance after one edit (p50) | Parse the stored content | Compare two contents | Model size |
|---|---|---|---|---|---|
| 1,000 | 1.9 ms | 0.70 ms | 0.08 ms | 0.006 ms | 0.3 MB |
| 10,000 | 20.8 ms | 6.9 ms | 0.97 ms | 0.08 ms | 2.6 MB |
| 50,000 | 114 ms | 52 ms | 6.3 ms | 1.8 ms | 12.8 MB |
| 100,000 | 232 ms | 111 ms | 14 ms | 5.5 ms | 25.6 MB |

At 10,000 cells a read after one edit (parse 0.97 ms + advance 6.9 ms) is 7.9 ms against a 20.8 ms build: under half.
With one table (a fake lift formula over `Orders`) and with one pivot (a 5-row overlay with a formula reading it), same method:

| Variant | Filled cells | Build a model | Advance after one edit |
|---|---|---|---|
| one table | 10,000 | 24.3 ms | 11.2 ms |
| one table | 50,000 | 120 ms | 61 ms |
| one pivot | 10,000 | 20.3 ms | 9.6 ms |
| one pivot | 50,000 | 107 ms | 56 ms |

Beyond 10,000 cells the models are larger and the gain is under half only at 10,000; the bigger sizes hold about 0.45 of a
build (advance still recalculates every value). This is what the T11 acceptance check covers.

## Decisions in this plan

| # | Decision | Why |
|---|---|---|
| C1 | The log holds **steps**, not ops: `Insert`, `Delete`, `Move`, `Cells`, `Merged`, `Unmerged`, `Object`, `Rule`, `Band`, `Link`, `Tab`, `Renamed`, `Reset` | A late op needs only what moved and what changed. 44 ops become 13 kinds, so the rules stay few. No second copy of typed text |
| C2 | The transform only moves positions and rewrites formulas. **Refusals come from today's checks** in `apply_in`, run on the head as the writer | One set of rules for merges, footprints and limits; the writer's own pivots decide, as today |
| C3 | Inside a batch, later ops see the batch's earlier ones. So the log is carried through each op of the batch too | `[insert row 1, set A6]` against "row 4 deleted" is wrong otherwise. An undo of a delete is exactly such a batch |
| C4 | `set_all` with a formula, and only when a layout step lies in between, becomes `set_range` first | Each cell has its own references; moving only the first one is wrong |
| C5 | A **write lane** per workbook on each replica, held from reading the head to the commit; other replicas are caught by the revision check, 3 tries. At most one *reader* of a workbook waits for its calculation permit | Without the lane, concurrent writers calculate for nothing and run out of tries. Without the reader rule, 20 reads would stand before a write |
| C6 | `refresh_min_ms` in co-edit mode = 2 × last calculation × streams, between 250 ms and 5 s | Readers use at most about half of the workbook's calculation time |
| C7 | An **editor** is a client that wrote in the last 60 s, counted in the log inside the write | Right across replicas; reading along never takes a place |
| C8 | Co-edit mode needs `sheets.doc_schema = 2`. Otherwise the workbook keeps the lease | Only schema 2 has everything as ops |
| C9 | `active_tab` is not shared in co-edit mode; each browser keeps its own | Else one person's click moves everyone |

## Global Constraints

- **`sheets.coedit = off` (the default) keeps today's behaviour exactly**: lease, `If-Match`, answers, stream events,
  versions. No log row is written. The whole existing test suite runs unchanged with it off, in every PR.
- **Each person sees values under their own rights.** No step, event, presence, error or undo tells anyone about a masked
  column, a filtered row or a refused source. The event of a change is byte-identical for every receiver.
- `dropped`, `op_rejected` and evaluation errors go to the writer only.
- The log is never returned by a route and never written to audit or logs. Its `inverse` is only for a retry by the same
  person and is removed after 10 minutes.
- Audit stays one entry per write; permission checks stay on every request (Cedar, `sheet:write`, `sheet:read`).
- Batches are atomic (D-C3). Limits: 500 ops and 100,000 cells per request, 5,000 ops after the transform.
- **Sentences** (`{who}` is the display name):
  - `{who} deleted those rows, so {n} of your changes had no place.` (columns, sheet, object alike)
  - `{who} merged those cells, so {n} of your changes had no place.`
  - `{who} changed this at the same time. Your change was not made.`
  - `{n} cells were kept because {who} changed them.`
  - `20 people are editing. You can read along; editing opens when someone stops.`
  - `Offline. Your changes will be sent when you reconnect.`
  - `You can no longer edit this workbook. Your last changes are kept for you to copy.`
- UI changes update `egret-data/docs` and its screenshots; `docs/en/frontend-rules.md` applies.

## Frozen API contract (T1)

The short form. T1a to T1c have every field, code and example.

```rust
// Setting: sheets.coedit = "off" | "on", default "off".
EditState + mode: "lease" | "coedit"          // coedit: status "free", holder null, requests [], can.take_over false

// POST …/tabs/{tab}/cells, co-edit mode. X-Egret-Sheet-Write is required (400 without it).
ApplyOpsRequest  + base_rev, client, undo                 // undo: skip cells others changed since
ApplyOpsResponse + dropped: Vec<Dropped>, rebased: bool   // rebased: the sent positions moved

GET  …/sheets/{id}/stream?client=&from={rev}  → events edits, presence, resync beside those of S5
POST …/sheets/{id}/presence → 204
POST …/tabs/{tab}/cells/read + layout → + rev, layout

CellOp + tab_insert | tab_duplicate | tab_rename | tab_move | tab_delete | tab_restore | chart_own_sheet | chart_move_back
409 op_rejected | version_too_old | coedit_active | coedit_off | coedit_full
```

`WireStep` is built from a step by one function. `Sheet` means "read the layout of this sheet again"; `Doc` means "read
the workbook again" and says nothing more. Rules of a table give no wire step at all (T10).

```sql
-- 0316
CREATE TABLE sheets.workbook_ops (
  workbook_id uuid NOT NULL REFERENCES sheets.workbooks(id) ON DELETE CASCADE,
  seq bigint NOT NULL,                 -- the workbook's rev after the write
  author uuid NOT NULL, client uuid NOT NULL, write_id uuid NOT NULL,
  steps jsonb NOT NULL,
  undoes bigint[],                     -- the seqs this write takes back
  inverse jsonb,                       -- for a retry; NULL after 10 minutes or over 256 KB
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workbook_id, seq), UNIQUE (workbook_id, author, write_id));
ALTER TABLE sheets.workbook_versions ADD COLUMN authors uuid[];
```

**Together with the lease (S5).**

| Situation | Result |
|---|---|
| `off` | Today, exactly |
| `on`, new browser | No lease calls, no "Ask to edit", no "Take over" |
| `on`, a page loaded before the upgrade | Sends `If-Match` and no `base_rev`: written only when nothing changed since, else today's `version_conflict`. Its lease is accepted and not needed |
| `off` → `on` while someone holds the lease | Lease rows stay and run out. The next stream check sends `resync {mode}`; the browser sends what waits, then opens again |
| `on` → `off` | A write with `base_rev` and no `If-Match` answers 409 `coedit_off`; the browser opens again in lease mode; unsent changes are kept |
| Log with a gap (writes made while `off`) | The walk needs every `seq` from `base_rev + 1` to the head; a gap is `version_too_old` |
| Old and new replicas during an upgrade | The setting stays `off` until all replicas are new (docs) |

## Transform rules: op against op

**X** is the late op, **Y** is what was committed after its base. X's result is what gets applied. Pairs that are not
listed do not touch each other: X stays as it is (`unlisted_pairs_do_not_change_the_op` walks every pair of op tags and
fails when a new op has no row). "Refused" is `op_rejected` for the whole batch unless a code is given. All tests are in
`tests/ce_transform_*.rs`.

Groups: **write** = `set`, `set_range`, `set_all`, `clear`, `format`. **lines** = `insert_rows`, `delete_rows`, `insert_cols`, `delete_cols` ("insert", "delete" below).
**table/pivot** covers cells; a **chart** floats.

| X | Y | Result | Test |
|---|---|---|---|
| write | write, `fill`, `copy`, `extract`, `explode` on the same cell | X applies; the last one wins | `last_write_wins_on_a_cell` |
| write | insert at or before | moves by `count` | `a_write_moves_below_inserted_rows` |
| write | insert inside its range | splits in two; the inserted lines stay untouched | `a_range_splits_around_inserted_rows` |
| write | delete covers part / all | those cells are dropped / the op is dropped (`Deleted`) | `cells_in_deleted_rows_are_dropped` |
| write | `move` of its cells | follows to the new place, other sheet included | `a_write_follows_a_cut_block` |
| write | `move` onto its cells | X applies there | `a_write_on_a_move_target_stays` |
| write with input | `merge` hides its cell | that cell is dropped (`Merged`); `format` applies | `input_under_a_new_merge_is_dropped` |
| write | `unmerge` | unchanged | `an_unmerge_changes_no_write` |
| write with input | table/pivot now stands there | 409 `object_overlap`, as the writer sees it | `a_write_under_a_new_table_is_refused` |
| `set_all` with a formula | any lines or `move` | becomes `set_range`, then as above | `set_all_keeps_each_cells_references` |
| formula text | lines, `move` | rewritten like stored formulas; a dead reference is `#REF!` | `a_late_formula_is_rewritten_like_a_stored_one` |
| formula text | tab, table or column renamed | the new name | `a_late_formula_follows_a_rename` |
| formula text | tab or table deleted | text stays; shows the error a stored one shows | `a_late_formula_to_a_deleted_sheet` |
| `borders` | insert inside / delete part / all | range grows / shrinks / dropped | `borders_grow_with_inserted_rows` |
| `borders` | `borders`, `format`, `clear` | the last one wins, per side | `last_border_wins_per_side` |
| `resize` | lines | line numbers shift; deleted ones are dropped | `resize_follows_its_line` |
| `resize`, `freeze` | the same line / `freeze` | the last one wins | `last_resize_and_freeze_win` |
| `freeze` | lines | unchanged | `freeze_ignores_lines` |
| insert | insert before or at the same line | X lands after Y's lines | `two_inserts_at_one_line_keep_server_order` |
| insert | delete around it | goes to the first deleted line's place | `an_insert_in_deleted_rows_clamps` |
| insert, delete | `move` | unchanged | `lines_ignore_a_move` |
| insert | `merge` it now cuts | the merge grows (today's rule) | `an_insert_grows_a_new_merge` |
| insert, delete | table/pivot it now cuts | 409 `object_overlap` | `lines_through_a_new_table_are_refused` |
| insert, delete | chart, rule, band, link, comment, `home` | they follow, as today; a chart's size too (*G5*) | `lines_carry_everything_added_since` |
| delete | insert inside its lines | splits; the inserted lines survive | `a_delete_spares_inserted_rows` |
| delete | delete overlapping / same lines | only what is left / dropped | `two_deletes_delete_once` |
| delete | write by another person in its lines | X applies; undo brings the new text back | `undo_of_a_delete_restores_the_late_text` |
| `copy`, `fill` | write in `src` | takes the current cells, as the writer | `copy_reads_the_head` |
| `copy`, `fill`, `move` | lines before `src` or `dst` | shifts | `a_paste_shifts_as_a_whole` |
| `copy`, `fill`, `move` | lines inside `src` or `dst` | refused | `a_paste_across_changed_lines_is_refused` |
| `copy`, `fill`, `move` | `move` of `src`: whole / part | follows / refused; a `fill` whose source moved to another sheet answers `source_gone` | `a_paste_follows_its_source` |
| `move` | `move` of the same block | refused; the first one stands | `two_cuts_of_one_block_move_once` |
| `copy`, `fill`, `move` | `merge`, table/pivot in `dst` | 400 `merged_cell` / 409 `object_overlap` | `a_paste_onto_a_new_merge_or_table` |
| `copy` | another edit or refresh changed a pivot in `src` | the writer's own output now; 409 when they cannot see it | `copy_of_a_pivot_is_the_writers_view` |
| `merge` | write filled a cell it would hide | refused; no text is lost | `a_merge_never_hides_new_text` |
| `merge`, `unmerge` | lines inside / part deleted / all deleted | grows / shrinks / dropped (one cell left: dropped) | `a_merge_follows_lines` |
| `merge`, `unmerge` | `move` of the whole range / part | follows / `merge` refused, `unmerge` unchanged | `a_merge_follows_a_cut_block` |
| `merge` | `merge` overlapping / equal | refused / dropped | `two_merges_make_one` |
| `merge` | table/pivot there | 409 `object_overlap` | `a_merge_across_a_new_table` |
| `unmerge` | `unmerge` | dropped | `two_unmerges_are_one` |
| `object_insert` | lines before the anchor | anchor shifts | `an_object_lands_below_inserted_rows` |
| `object_insert`, `object_move` | anchor line deleted | chart: takes the next line; table/pivot: refused | `an_anchor_on_a_deleted_row` |
| `object_insert`, `object_move`, `object_resize` | new text, merge, table/pivot or filling chart there | 409 `object_overlap` | `an_object_never_covers_new_text` |
| `object_move`, `object_resize`, `object_order` | the same op on that object | the last one wins; `index` stops at the end | `last_move_resize_and_order_win` |
| `object_resize` of a chart | lines under it (*G5*) | X's size | `a_resize_beats_the_size_from_lines` |
| `object_order` | another object inserted, deleted, moved away | `index` as given, at most the end | `order_is_clamped` |
| `object_update` | `object_move`, `object_resize`, lines | takes the place and size of the head | `an_update_keeps_the_new_place` |
| `object_insert`, `object_update` of a chart over cells | lines, `move` on the sheet it reads | the range follows like a formula; all deleted: `gone` | `a_late_chart_reads_the_moved_cells` |
| `object_update` of a chart | its range followed lines since | X's own range, moved; not "changed by someone else" | `a_moved_range_is_not_a_conflict` |
| `object_update` | `object_update`, `pivot_toggle` on it | refused, the panel reloads (D-C4) | `the_second_update_is_refused` |
| `object_update` | only its **rules** changed | applies, stored rules stay; nothing is said | `an_update_does_not_tell_of_hidden_rules` |
| any object op, `pivot_toggle` | `object_delete`, `explode` of it | dropped (`Deleted`) | `ops_on_a_deleted_object_are_dropped` |
| any object op | the object went to another sheet | found by id, applied there | `an_object_op_finds_its_sheet` |
| `object_delete` | any change of it | X applies; undo brings back the changed one | `undo_of_a_delete_has_the_last_definition` |
| `pivot_toggle` with `at` | anything on that pivot | the group is named by its `key` on the writer's base first; no such key: dropped | `a_toggle_hits_the_group_that_was_clicked` |
| `pivot_toggle` | `pivot_toggle` of the same group by another person | dropped: both wanted the same | `two_people_open_one_group_once` |
| `cond_insert`, `cond_update`, `band_set` | lines, `move`, rename | ranges and formulas follow (`cond_rules::follow_all`) | `a_late_rule_follows_lines` |
| `cond_insert`, `cond_update`, `band_set` | all its cells deleted | dropped | `a_rule_without_cells_is_dropped` |
| `cond_insert`, `cond_move` | other rules came or went | place stops at the end | `rule_order_is_clamped` |
| `cond_update` | `cond_update` / `cond_delete` of it | refused / dropped | `the_second_rule_change_is_refused` |
| `cond_delete`, `band_delete` | the same | dropped | `a_rule_is_deleted_once` |
| `band_set` | another band there / the same `id` | 409 `object_overlap` / refused | `two_bands_never_share_a_cell` |
| rule op on a table | anything | **first** the writer must read the source (403), then this table applies | `a_refused_source_answers_before_the_transform` |
| `extract`, `extract_update`, `explode` | lines or input at the target; table moved, changed or deleted; link moved or gone | 409 `extract_review_changed` or `extract_source_gone`: never moved, the person reviews again | `an_extract_is_reviewed_again` |
| `extract`, `extract_update`, `explode` | anything else | applies | `an_extract_ignores_other_sheets` |
| `extract_unlink` | the link moved / is gone | applies by id / dropped | `an_unlink_finds_its_link` |
| `extract_relink` | lines, `move` | the range inside the seal follows; cells differ: does nothing (today) | `a_relink_follows_its_block` |
| `comment_attach` | lines, `move`, `merge` | the place follows; deleted: that item is dropped | `a_comment_goes_back_to_the_moved_row` |
| `comment_attach` | the thread was deleted | ignored (today) | `a_deleted_thread_stays_deleted` |
| any op on a sheet | `tab_delete` of it | dropped (`Deleted`); `copy`/`move` **from** it: refused | `ops_on_a_deleted_sheet_are_dropped` |
| `tab_delete` | input or an object by another person on it | refused | `a_sheet_with_new_text_is_not_deleted` |
| `tab_insert`, `tab_duplicate`, `tab_move` | sheets came or went | `index` at most the end | `sheet_order_is_clamped` |
| `tab_insert`, `tab_rename`, `tab_duplicate` | the name was taken | refused | `a_sheet_name_is_taken_once` |
| `tab_rename` | `tab_rename` of it | the last one wins; formulas follow both | `two_renames_keep_formulas` |
| `tab_restore` | the name was taken | restored with ` (2)`; formulas unchanged | `a_restored_sheet_gets_a_free_name` |
| `chart_own_sheet`, `chart_move_back` | chart deleted / already there | dropped | `a_chart_moves_to_its_own_sheet_once` |
| `chart_move_back`, `object_move` with `home` | lines on the home sheet | the anchor follows | `home_follows_the_rows_of_its_sheet` |
| `chart_move_back` | home sheet deleted | refused; the person picks a sheet (*G5* T8) | `move_back_without_a_home_sheet` |
| anything | restored version (`Reset`), gap, over 5,000 entries | `version_too_old`; unsent changes are kept to copy | `nothing_passes_a_restore` |
| an undo | a delete that was itself undone | the positions come back with the lines (T9) | `undo_reaches_through_an_undone_delete` |
| an undo | write by another client on its cells | those cells are skipped (`ChangedByOther`) | `undo_keeps_the_other_persons_cell` |

A chart's source range follows inserted, deleted and moved cells since `fix/sheets-chart-range` (`sheet/charts.rs`,
`follow_ranges`; `RangeSource.gone` when all of them are deleted). A late chart op takes the same path: the transform calls the
same function on the range it carries.

## Security: what could tell someone too much

| Path | Risk | Rule | Test |
|---|---|---|---|
| `edits` | Text, definitions, rules | Only `WireStep`, built from steps by a function without a wildcard arm | `every_receiver_gets_the_same_bytes`, `no_typed_text_in_the_stream` |
| Rule of a refused table | "Something about this table changed" | No wire step. People who can read the source get the new header at their next read. `rev` moves for everyone, as in S5 | `a_rule_change_on_a_refused_table_is_silent` |
| `presence` | A selected row far down in a table or pivot shows how many rows the sender sees | A selection that touches a table, a pivot's anchor or its output **for the sender** is sent as `object` without cells. When the size is not known: the pivot's anchor and everything right of and below it | `presence_never_gives_a_cell_inside_a_table_or_pivot` |
| `presence` on a data tab | same | `tab` only | same test |
| `dropped`, `op_rejected` | Reason names a hidden thing | Reasons come from steps, never from values. For a table whose source the writer cannot read: 403 before any reason | `a_refused_source_answers_before_the_transform` |
| Overlap with a pivot | Size of someone else's pivot | Checked with the writer's own pivots; others see `#SPILL!` as today | `an_overlap_uses_the_writers_pivot` |
| Undo | Inverse with rules, or a sealed link | `hide_rules_put_back` and the seal stay; `tab_restore` sends only `key` and `seq`, and the server checks every table source as for a new table | `restoring_a_sheet_needs_its_sources` |
| Retry | Someone else sends my `write_id` | The key includes the author; the answer has the inverse and `reload: true`, no values | `a_retry_belongs_to_its_author` |
| `advance` | Lifted values live longer | `lifted_since` never moves forward by an advance; the model is rebuilt after 60 s as today | `an_advanced_model_still_expires` |
| Models | Shared between viewers | Never, not even for workbooks without data | `the_viewer_is_part_of_the_key` (exists) |
| Lost access | A stream that stays open | 30 s re-check ends stream and presence; reads and writes are refused at once | `revoked_within_one_check` |

## Review Focus

1. **Undo of a row delete while someone inserts rows above and types below:** the rows return to the right place with their
   text, formulas, merges, comments and rules → T3, T6 (`fuzz_replay_equals_sequential`).
2. **Two people, one full access, one with a row filter and a masked column, on one sheet with a table, a pivot and a rule:**
   the captured stream of each holds nothing of the other → T10 (`every_receiver_gets_the_same_bytes`), T17 live.
3. **20 writers in the same second on two replicas:** every write lands or is answered with a reason, none is lost or made
   twice → T7 (`twenty_writers_two_replicas`).
4. **`sheets.coedit = off`:** not one changed answer → T7 (`off_is_byte_identical`).
5. **A big sheet:** at 50,000 cells a writer waits for at most one reader → T11 (`a_writer_waits_for_one_reader`).

Rules for every task:
- TDD with the red output pasted; negative tests; the listed mutations **plus at least 2 of your own**, each reported
  killed or survived. UI tests type with `userEvent.type`. Reports end with `rtk gain`, "Đã dọn" and `df -h /`.
- Check every caller of a function you change (`codegraph callers` / `impact`).
- Egret QA reviews each PR in a new thread. Two failed rounds → the task moves to the non-DS bot.

Commands (only these forms):
- Cargo: `flock /tmp/egret-rust-build.lock systemd-run --user --scope -q -p MemoryMax=10G -p MemoryHigh=8G -E CARGO_BUILD_JOBS=6 -E CARGO_TARGET_DIR=/home/viethq/.cache/egret-target -E DATABASE_URL=postgres://egret:egret@localhost:5432/egret_test -- cargo …`
  with `-q --message-format short`; nextest `--status-level fail --final-status-level fail --hide-progress-bar`;
  output to `/tmp/egret-ce-<task>-<step>.log`.
- Loop: `cargo nextest run -p egret-sheets -E 'test(<name>)'`. Mutations: same wrapper + `timeout 300`, scratch worktree.
- Rust gate: `cargo fmt --check`, `cargo clippy -p egret-sheets --all-targets -- -D warnings`,
  `cargo nextest run -p egret-sheets`, `committed_openapi_json_is_current`.
- Frontend gate: `npm run lint`, `npx tsc -b`, `npm run test`, `npm run build`, `npm run test:bundle`; client only by
  `npm run gen:api`. Heavy node runs: at most 6 GB, under `/tmp/egret-node-test.lock`.

## PR split and order

| PR | Task | Bot | Size | Starts after | In parallel with |
|---|---|---|---|---|---|
| CE-1 | T1a setting, mode, table; T1b the write; T1c stream, presence, read, client | Egret Backend DS | M | #1378 | |
| CE-2 | T2 steps of every op | Egret Backend DS 2 | M | T1 | T8, T12, T15 |
| CE-3 | T3 transform: cells, lines, formulas | Egret Backend | M | T2 | T8, T12 |
| CE-4 | T4 transform: merges, styles, rules, links, comments | Egret Backend DS 2 | M | T3 | T5, T7 |
| CE-5 | T5 transform: objects, extracts, sheets | Egret Backend DS | M | T3, T8 | T4, T7 |
| CE-6 | T6 fuzz, oracle, fixtures | Egret Backend | M | T4, T5 | T10, T11 |
| CE-7 | T7 commit path | Egret Backend | M | T3 | T4, T5 |
| CE-8 | T8 sheets and own sheet as ops | Egret Backend DS | M | T1 | T2, T3 |
| CE-9 | T9 undo on the server | Egret Backend | S | T6, T7 | T10, T11 |
| CE-10 | T10 stream, presence | Egret Backend | M | T7 | T11 |
| CE-11 | T11 cheaper reads, fair turns | Egret Backend DS 2 | M | T7 | T9, T10 |
| CE-12 | T12 positions in the browser | Egret Frontend DS | S | T1; fixtures from T6 | backend |
| CE-13 | T13 send and receive | Egret Frontend | M | T12; real server after T10 | T15 |
| CE-14 | T14 undo and sheet changes | Egret Frontend | M | T13, T8, T9 | T15, T16 |
| CE-15 | T15 people on the sheet | Egret Frontend DS | M | T1; real server after T10 | T13 |
| CE-16 | T16 offline, full, lost access, setting | Egret Frontend DS | S | T13 | T14 |
| CE-17 | T17 live tests, load, docs | Egret QA, Egret Frontend DS | M | all | |

Sizes: S up to 2 bot-days, M 3–5. About 50–60 bot-days in all, more than the spec's 36–44: the op set has doubled since.
Until T16 is merged the setting is refused with `"on" is not available yet`; tests set `coedit_ready` on the server.

---

## T1 — the contract, in three commits of one PR (S each)

**Built 2026-12-28** on `feat/r5-sheets-coedit-t1`, one commit per part. What the code made different from the first text of
this plan is changed below and listed in *Changed while building T1*.

No behaviour changes in T1: `coedit::READY` is false, so no workspace can be `on`. **After T1c the contract is frozen**; a later change needs Egret Lead and both frontend bots.

Rules for all three: new request fields are optional; new response fields are left out when empty, so every answer with the
setting off is byte-identical; ids are `uuid`, rows and columns are 0-based `u32`; every new struct in a request has
`deny_unknown_fields`; every code has its example in the route's `responses`.

### T1a — setting, mode, table (Egret Backend DS)

**Files:** `settings.rs`, `dto.rs` (`SheetsSettingsResponse`, `SheetsSettingsUpdate`), `collab/{dto.rs,routes_edit.rs}`,
new `coedit/mod.rs`, `migrations/0316_sheets_coedit.sql` (above), `openapi.json`, client, `tests/ce_contract_mode.rs`.

```rust
// settings.rs
pub const COEDIT_OFF: &str = "off";   pub const COEDIT_ON: &str = "on";
SettingSpec { key: "coedit", label: "Edit together",
    description: "`off`: one person edits a workbook at a time. `on`: up to 20 people do.",
    kind: Choice { default: COEDIT_OFF, choices: &[COEDIT_OFF, COEDIT_ON] } }
// coedit/mod.rs
pub const READY: bool = false;                 // T16 sets it; a server takes it as SheetService.coedit_ready
pub const MAX_EDITORS: u32 = 20;
pub fn mode(settings: &SheetsSettings, ready: bool, doc_schema: u32) -> EditMode   // Coedit only when on, ready and doc_schema 2
// collab/dto.rs
#[serde(rename_all = "snake_case")] pub enum EditMode { #[default] Lease, Coedit }
EditState + #[serde(default, skip_serializing_if = "is_lease")] pub mode: EditMode      // absent = lease
```

| Request | Answer |
|---|---|
| `PUT` settings `{"coedit":"on"}`, `READY` false, schema 2 | 400 `invalid_input`, field `coedit`: `"on" is not available yet` |
| the same with `doc_schema = 1`, `READY` or not | 400 `invalid_input`, field `coedit`: `Editing together needs document schema 2 (sheets.doc_schema)` |
| `{"coedit":"yes"}` | 400 `invalid_input`, field `coedit`, as for every choice |

Example of `GET …/{id}/edit` in co-edit mode, for a person who can write:

```json
{ "mode": "coedit", "status": "free", "holder": null, "remaining_ms": null, "idle_ms": null, "handover": null,
  "requests": [], "can": { "edit": true, "take_over": false, "comment": true },
  "rev": 4182, "version": 96, "layout_rev": 4100, "doc_rev": 4170, "refresh_point_at": null, "refresh_min_ms": 250 }
```

- [ ] **Red:** the three refusals; a change of the setting is audited as `sheet.settings_update` like the others.
- [ ] **Red:** `EditState` in lease mode serialises byte-identical to today; `mode` is `lease` with `doc_schema = 1`.
- [ ] **Red:** the migration runs on a database with workbooks, versions and leases; deleting a workbook deletes its log; the same
      `(workbook_id, author, write_id)` twice is refused by the database, with another author it is not.
- Mutations: default `on`; send `mode` always; leave `doc_schema` out of `mode()`.
- **Acceptance:** `binary(ce_contract_mode)` green, all existing tests unchanged.

### T1b — the write (Egret Backend)

**Files:** `dto.rs`, `routes_cells.rs` and `routes_workbook.rs` (`SheetsHttpError`, `responses`), new `coedit/dto.rs`,
`openapi.json`, client, `tests/ce_contract_write.rs`.

```rust
ApplyOpsRequest
  + #[serde(default)] base_rev: Option<i64>     // the rev the ops were made on; replaces If-Match in co-edit mode
  + #[serde(default)] client: Option<Uuid>      // the browser tab, as in GET …/stream; required with base_rev
  + #[serde(default)] undo: bool                // base_rev is then the rev of the write it takes back
ApplyOpsResponse
  + #[serde(skip_serializing_if = "Vec::is_empty")] dropped: Vec<Dropped>
  + #[serde(skip_serializing_if = "Not::not")]      rebased: bool
pub struct Dropped { index: u32, cells: u32, reason: DropReason, by: Option<Person> }   // index: in the sent ops
#[serde(rename_all = "snake_case")] pub enum DropReason { Deleted, Merged, ChangedByOther }
```

New ops. `key` and `ids` are made by the client, `[a-z0-9]{1,16}`, unused in the workbook; `index` past the end is the end.

| Op | Fields | Inverse |
|---|---|---|
| `tab_insert` | `key`, `name`, `index: u32`, `content?: string` (stored content of this workbook, as an import gives it) | `tab_delete` |
| `tab_duplicate` | `from`, `key`, `name`, `ids: {old object id: new id}` (all objects of `from`); it goes right after `from` | `tab_delete` |
| `tab_rename` | `key`, `name` | `tab_rename` |
| `tab_move` | `key`, `index: u32` in the list without it | `tab_move` |
| `tab_delete` | `key` | `tab_restore` |
| `tab_restore` | `key`, `seq: i64` (the rev that deleted it) | `tab_delete` |
| `chart_own_sheet` | `id`, `key`, `name` | `chart_move_back` |
| `chart_move_back` | `id`, `to_tab`, `anchor: Anchor` | `chart_own_sheet` |

```json
POST …/tabs/s1/cells        X-Egret-Sheet-Write: 6f0c…
{ "session": "v1.…", "base_rev": 4182, "client": "0b7e…", "ops": [{ "op": "set", "r": 11, "c": 2, "input": "=SUM(A1:A9)" },
                                                               { "op": "clear", "range": { "r0": 4, "c0": 0, "r1": 4, "c1": 3 }, "what": "all" }] }
200  { "rev": 4190, "version": 96, "changed": [{ "r": 13, "c": 2, "i": "=SUM(A1:A11)", "v": { "t": "n", "v": "42" }, "f": null, "s": 0 }],
       "styles": [], "inverse": [{ "op": "set", "tab": "s1", "r": 13, "c": 2, "input": "" }], "rows": 40, "cols": 6, "reload": false,
       "rebased": true, "dropped": [{ "index": 1, "cells": 4, "reason": "deleted", "by": { "id": "9a…", "name": "Lan" } }] }
```

| Status, code | When | `details` | Sentence |
|---|---|---|---|
| 400 `invalid_input` | `base_rev` without `client` or without `X-Egret-Sheet-Write`; with an `If-Match` that differs; over the head | field `client`, `X-Egret-Sheet-Write`, `base_rev` | names the field |
| 409 `op_rejected` | the batch cannot apply to what is there now | `{ "index": 2, "reason": "changed", "by": {…} }`; `reason`: `changed`, `source_gone`, `cut`, `name_taken`, `text_would_be_hidden`, `sheet_in_use` | `Lan changed this at the same time. Your change was not made.` |
| 409 `version_too_old` | `base_rev` is not in the log any more, or a version was restored since | `{ "current_rev": 9120 }` | `This change is based on an old state of the workbook. Reload and enter it again.` |
| 409 `coedit_full` | a 21st editor (C7) | `{ "limit": 20 }` | `20 people are editing. You can read along; editing opens when someone stops.` |
| 409 `coedit_active` | `PUT` of more than the name, in co-edit mode | `{}` | `This workbook is edited together. Reload the page to continue.` |
| 409 `coedit_off` | `base_rev` without `If-Match`, or presence, in lease mode | `{}` | `Editing together is off. Reload the page to continue.` |
| 501 `not_implemented` | one of the eight ops until T8; `base_rev` until T7 | | as today |

- [ ] **Red:** requests of today parse and answers of today serialise byte-identical (recorded bodies of 20 op tags).
- [ ] **Red:** each op round-trips; `CELL_OP_TAGS` holds 44 tags; an unknown field in a new op is 400 with its path.
- [ ] **Red:** each code has status, `details` and sentence as in the table; `by` is left out when the person is not known.
- [ ] **Red:** `openapi.json` has an example for the 200 and for each new code; the examples parse into the Rust types.
- Mutations: make `client` required always; drop `by` from the schema; accept `base_rev` without the write id.
- **Acceptance:** `binary(ce_contract_write)` green; T2 and T8 can start.

### T1c — stream, presence, read, generated client (Egret Backend)

**Files:** `collab/routes_stream.rs`, `coedit/{dto.rs,routes.rs}`, `routes.rs`, `dto.rs`, `openapi.json`, client,
`frontend/src/components/sheets/collab/types.ts` (`LiveEvent`), `tests/ce_contract_stream.rs`.

```rust
StreamQuery { client: Uuid, from: Option<i64> }      // replay the steps after this rev; ignored in lease mode
pub struct EditsEvent { rev: i64, author: Person, client: Uuid, steps: Vec<WireStep>, refresh_min_ms: u64 }
#[serde(tag = "step", rename_all = "snake_case")]
pub enum WireStep { Lines { tab, axis: LineAxis, at: u32, count: u32, insert: bool }, Moved { from, src: CellRange, to, dst: CellAddr },
                    Cells { tab, ranges: Vec<CellRange> /* at most 200 */ }, Sheet { tab }, Doc }
#[serde(rename_all = "snake_case")] pub enum LineAxis { Rows, Cols }
pub struct PresenceEvent { client: Uuid, user: Option<Person>, color: Option<u8>, tab: Option<String>, sel: Option<CellRange>,
                           object: Option<String>, editing: bool, left: bool }
#[serde(rename_all = "snake_case")] pub enum ResyncReason { TooOld, Restored, Mode }
pub struct ResyncEvent { reason: ResyncReason }
pub struct PresenceRequest { client: Uuid, tab: String, sel: Option<CellRange>, editing: bool }
ReadCellsRequest  + #[serde(default)] layout: bool
ReadCellsResponse + #[serde(skip_serializing_if = "Option::is_none")] rev: Option<i64>, layout: Option<SheetSnapshot>
                    // both only when `layout` was asked; the snapshot has `cells: []` and `truncated: false`
```

```text
event: edits
data: {"rev":4190,"author":{"id":"9a…","name":"Lan"},"client":"77…","steps":[{"step":"lines","tab":"s1","axis":"rows","at":3,"count":2,"insert":true},
       {"step":"cells","tab":"s1","ranges":[{"r0":3,"c0":0,"r1":4,"c1":2}]}],"refresh_min_ms":250}

event: presence
data: {"client":"77…","user":{"id":"9a…","name":"Lan"},"color":3,"tab":"s1","sel":{"r0":6,"c0":1,"r1":6,"c1":1},"object":null,"editing":true,"left":false}

event: presence
data: {"client":"77…","user":null,"color":null,"tab":null,"sel":null,"object":null,"editing":false,"left":true}

event: resync
data: {"reason":"restored"}
```

`POST …/sheets/{id}/presence`: 204; 400 `invalid_input` (a tab that is not there, a range outside the sheet); 403 as every read;
404; 409 `coedit_off`. The client never retries any of them. It does not say whether that `client` has a stream: the stream may be
on another replica, as in E6; whoever stops sending is gone after 30 s.

- [ ] **Red:** each event serialises exactly as above; `every_wire_step_is_listed` fails for a new variant without an example.
- [ ] **Red:** the stream of today is byte-identical without `from`; the presence route answers 409 `coedit_off`.
- [ ] **Red:** `cells/read` without `layout` is byte-identical; with it 501 until T11.
- [ ] **Red:** the generated client compiles; `LiveEvent` knows the three events and ignores one it does not know.
- Mutations: put the typed text into `Cells`; send `rev` always; rename `left`.
- **Acceptance:** `binary(ce_contract_stream)` green, `npx tsc -b` and the client digest green. **Contract frozen.**

## T2 — the steps of every op (Egret Backend DS 2, M)

**Files:** new `coedit/steps.rs`; `sheet/ops.rs` (`Applied`), `sheet/cond_ops.rs`, `extract/write.rs`; `tests/ce_steps.rs`.

**Interfaces.** Produces: `steps_of(ops, &Applied, before: &WorkbookDoc, after: &WorkbookDoc) -> Vec<Step>` in the order the
ops applied; `Step` with serde; `wire(&[Step]) -> Vec<WireStep>`.

- [ ] **Red:** one test per op tag (36 today, 44 with T8): the exact steps. `every_op_tag_has_steps` fails for a new tag.
- [ ] **Red:** `copy`, `fill`, `set_all` give the cells that were really written, as few rectangles (at most 200, then the box around).
- [ ] **Red:** `explode` gives `Cells` and `Object deleted`; an `object_update` that renames a table gives `Renamed`.
- [ ] **Red:** `no_typed_text_in_the_stream`: a marker text put in every string field of every op never appears in `wire`.
- Edge cases: an op that changes nothing gives no step; a move onto itself; a rule edited to the same value.
- Mutations: put the rule in the step's wire form; skip dependents on another sheet; merge two rectangles into one box.
- **Acceptance:** `binary(ce_steps)` green.

## T3 — transform: cells, lines, formulas (Egret Backend, M)

**Files:** new `coedit/{transform.rs,position.rs}`; `sheet/shift.rs` (visibility only); `tests/ce_transform_cells.rs`.

**Interfaces.** Produces:
`rebase(batch: Vec<CellOp>, log: &[Entry], names: &Names) -> Result<Rebased, Rejected>`,
`Rebased { ops, dropped }`, and `Position::{Live(r, c), Parked { seq, offset }}` for T9. `names` follows renames while walking.

- [ ] **Red:** each row of the table with X = write, formula text, borders, resize, freeze, insert, delete, copy, fill, move.
- [ ] **Red:** `later_ops_of_a_batch_see_the_earlier_ones` (C3): `[insert row 1, set A6]` against "row 4 deleted", and the undo of a
      delete against an insert above it. The log is carried through each op of the batch.
- [ ] **Red:** a batch with two or more line or move ops against a `move` on the same sheet is refused (the one pair that is not
      carried both ways).
- [ ] **Red:** formulas: quoted sheet names, whole rows and columns, `$`, a formula that names its own sheet, text in quotes.
- [ ] **Red:** more than 5,000 ops after splitting → `version_too_old`; `base_rev` = head returns the same ops without a copy.
- Edge cases: line 0 and the last line; an insert that pushes a cell off the sheet; `set_range` with rows of unequal length.
- Mutations: a tie puts X before Y; carry the log past the batch's first op only; rewrite only the first formula of `set_all`.
- **Acceptance:** `binary(ce_transform_cells)` green.

## T4 — transform: merges, styles, rules, links, comments (Egret Backend DS 2, M)

**Files:** `coedit/transform.rs`; `sheet/cond_rules.rs`, `extract/links.rs`, `collab/places.rs` (visibility); `tests/ce_transform_style.rs`.

**Interfaces.** Consumes: T3. Uses `merges::shift_range`, `cond_rules::follow_all`, `follow_bands`; no second copy of a rule.

- [ ] **Red:** each table row with X = `merge`, `unmerge`, `cond_*`, `band_*`, `extract_unlink`, `extract_relink`, `comment_attach`.
- [ ] **Red:** `a_merge_never_hides_new_text`, also when the text came by `copy`, `fill` or an extract, and when it was cleared again
      (then the merge applies).
- [ ] **Red:** a relink is opened, moved and sealed again for the same person; one sealed for someone else stays 400.
- [ ] **Red:** the comment places of a save are moved with the **transformed** ops (`store.rs:1432`).
- Edge cases: a rule over several ranges with one deleted; `horizontal` merges when a row is inserted; 1,000 comment items.
- Mutations: keep a merge of one cell; skip the formula in a rule; use the sent ops for the comments.
- **Acceptance:** `binary(ce_transform_style)` green.

## T5 — transform: objects, extracts, sheets (Egret Backend DS, M)

**Files:** `coedit/transform.rs`; `tests/ce_transform_objects.rs`.

**Interfaces.** Consumes: T3 and the ops of T8.

- [ ] **Red:** each table row with X = an object op, `pivot_toggle`, an extract op, a sheet op, `chart_*`.
- [ ] **Red:** `an_update_does_not_tell_of_hidden_rules`: a writer without the source updates a table whose rules changed: applied,
      rules kept, nothing in the answer.
- [ ] **Red:** `a_toggle_hits_the_group_that_was_clicked`: another person's sort moved the groups in between.
- [ ] **Red:** `an_extract_is_reviewed_again` for each cause; an extract is never moved.
- Edge cases: an object moved to another sheet and back; its id used again after a delete; a filling chart; `home` on a sheet
  renamed and then deleted.
- Mutations: take the anchor from the late update; look for the object only on the sent sheet; move an extract's target.
- **Acceptance:** `binary(ce_transform_objects)` green; `unlisted_pairs_do_not_change_the_op` green.

## T6 — fuzz against an oracle, shared fixtures (Egret Backend, M)

**Files:** new `tests/ce_fuzz.rs`, `tests/fixtures/coedit/positions.json`; the op generator moves from `sheet/ops.rs` tests to `tests/ce_common/`.

- [ ] **Red:** `fuzz_replay_equals_sequential`: 2–5 clients make random batches on old revisions, a model server commits them in random
      order. After each commit: applying the log's result again gives the same content hash; no merge, band or footprint
      overlaps; no text under a table; every surviving write is at the place a slow oracle gives. The oracle tags each cell
      with an id and moves the tags, and shares no code with `position.rs`.
- [ ] **Red:** both orders of any two single-op batches end equal, except where the table says "the last one wins" or "refused".
- [ ] **Red:** the fuzz finds each of 5 mutations of T3–T5 within the CI budget.
- [ ] Seeds: CI 3 fixed × 2,000 rounds, at most 60 s in total; nightly random seed, printed on failure (`SHEETS_FUZZ_SEED`).
- [ ] Export positions for T12: 500 cases, checked in, with a test that they are current.
- Edge cases: the generator reaches every op tag at least 50 times per CI run, asserted.
- **Acceptance:** `binary(ce_fuzz)` green; the report lists the bugs the fuzz found.

## T7 — commit path (Egret Backend, M)

**Files:** new `coedit/{log.rs,lane.rs}`; `routes_cells.rs`, `store.rs`, `collab/lease.rs`, `coedit/sweep.rs`; `tests/ce_commit.rs`.

**Interfaces.** Consumes: T2, T3. Produces: `coedit::commit(..)`, `log::{tail(wb, from), append, find_write}`, `lane::enter(wb)`.
Order: lane → retry lookup → read the head and the tail → rights and source checks on the head → rebase → apply → save with
the row lock: setting read again, revision checked, log row, editor count, `notify` → leave the lane.

- [ ] **Red:** `off_is_byte_identical`: a recorded set of 60 requests (writes, conflicts, leases, restore) answers the same as on main,
      and no log row exists.
- [ ] **Red:** `twenty_writers_two_replicas`: two services on one database, 20 writers × 10 writes: 200 log rows without a gap, all text
      there, no 503.
- [ ] **Red:** `a_retry_returns_the_first_answer`: the connection drops after the commit; the same `write_id` gives the same `rev` and
      `inverse`, `reload: true`, and writes nothing, also when others wrote in between.
- [ ] **Red:** the 21st editor gets 409 `coedit_full`; one of the 20 stops for 60 s, then it works (fake clock).
- [ ] **Red:** the lease is ignored in co-edit mode, also one held by someone else; the row is not changed.
- [ ] **Red:** versions: three people writing in turn for 50 s give one version with three `authors`; a labelled version is never joined.
- [ ] **Red:** the sweeper keeps 24 h and at most 50,000 entries, clears `inverse` after 10 min, and takes
      `pg_try_advisory_xact_lock(hashtext('sheets.ops:' || id))`, so two replicas never do one workbook twice.
- [ ] Measure and report: p50 and p95 of a commit at 10,000 and 50,000 cells, with the time spent storing the tab content (D-C8).
- Edge cases: the setting changes between the check and the save; trash during a write; an extract with a large body waits
  outside the lane; a lane whose holder was cancelled frees at once.
- Mutations: append the log outside the transaction; look up the retry without the author; hold the lane while reading the body.
- **Acceptance:** `binary(ce_commit)` and the whole crate green with the setting off.

## T8 — sheets and a chart's own sheet as ops (Egret Backend DS, M)

**Files:** new `sheet/tab_ops.rs`; `store.rs`, `routes_workbook.rs`; `tests/ce_tab_ops.rs`.

**Interfaces.** Produces the eight ops of the contract; they work in both modes. In co-edit mode `PUT` answers 409
`coedit_active` unless only the name differs, and a restore writes `Reset`.

- [ ] **Red:** each op gives the same stored document as today's `PUT` for that change (compared as bytes), its inverse restores it.
- [ ] **Red:** `restoring_a_sheet_needs_its_sources`: undo of `tab_delete` by someone who cannot read a table's source → 403, nothing
      restored, and the answer names no rule.
- [ ] **Red:** the content of a deleted sheet stays for 24 h (`pinned_until`), so `tab_restore` works after 200 versions.
- [ ] **Red:** `tab_rename` rewrites formulas on every sheet; `tab_duplicate` gives objects new ids and copies no extract link.
- [ ] **Red:** an import adds its sheet with `tab_insert { content }`; a `content` of another workbook is refused.
- Edge cases: the last sheet cannot be deleted; 20 sheets; a chart on a dashboard keeps its id; the key exists already.
- Mutations: put the rules into the answer of `tab_delete`; let `PUT` through in co-edit mode; drop the pin.
- **Acceptance:** `binary(ce_tab_ops)` green, the `PUT` tests unchanged.

## T9 — undo on the server (Egret Backend, S)

**Files:** `coedit/{transform.rs,undo.rs}`; `tests/ce_undo.rs`.

**Interfaces.** Consumes: `Position::Parked` (T3), `undoes` (T7). A request with `undo: true` has `base_rev` = the write it undoes.

- [ ] **Red:** `undo_keeps_the_other_persons_cell`: skipped with `ChangedByOther` and the name; the other cells are undone. A format change
      by another person does not protect the text, and the other way round.
- [ ] **Red:** `undo_reaches_through_an_undone_delete`: type in row 5, delete row 5, undo, undo: the first text is undone. Also with
      another person inserting rows in between, and when their insert split the deleted block.
- [ ] **Red:** my own later changes in the same browser tab do not stop my undo; those from my second tab do.
- [ ] **Red:** undo of everything by one person leaves every cell last written by others unchanged (added to the T6 fuzz).
- Edge cases: redo; an undo of 1,200 ops sent as three requests; the undone write is no longer in the log → `version_too_old`.
- Mutations: compare authors instead of clients; forget parked positions at the next entry.
- **Acceptance:** `binary(ce_undo)` and `binary(ce_fuzz)` green.

## T10 — stream and presence (Egret Backend, M)

**Files:** `collab/{hub.rs,routes_stream.rs}`, new `coedit/presence.rs`; `tests/{ce_stream.rs,ce_presence.rs}`.

**Interfaces.** The hub reads the log tail once per workbook and replica and shares it; each stream keeps its last `rev`.
Presence goes over a second channel `sheets_presence`, is kept in memory for 30 s and is never stored or logged.

- [ ] **Red:** `every_receiver_gets_the_same_bytes`: an owner, a reader with a row filter and a masked column, and a reader refused the
      source; every op tag is written once; the three captured streams are equal apart from `state`.
- [ ] **Red:** `a_rule_change_on_a_refused_table_is_silent`.
- [ ] **Red:** `no_event_is_lost_when_the_listener_dies`: kill its connection during 100 writes; every stream gets each `rev` once, in order.
- [ ] **Red:** `from` replays; older than the log → `resync {too_old}`; a restore → `resync {restored}`; a slow reader (over 256 waiting
      events) → `resync`, others are not held up.
- [ ] **Red:** `presence_never_gives_a_cell_inside_a_table_or_pivot`, with the sender's pivot larger than the receiver's, and before the
      sender's pivot has a size.
- [ ] **Red:** presence needs `sheet:read` on each request; a `client` belongs to the first person who used it; at most 20/s per client, more is ignored; gone
      after 30 s, on close and on `revoked`.
- [ ] **Red:** `off` sends no `edits` and no `presence`; the presence route answers 409.
- Edge cases: the same person in two tabs (two entries, one colour); a name longer than 100 characters; a payload over 8 KB is
  not sent; impersonation shows as in S5.
- Mutations: send `Doc` for a table's rule; use the receiver's pivots for the redaction; build the event per receiver.
- **Acceptance:** both binaries and `binary(s5_stream)` green.

## T11 — cheaper reads and fair turns (Egret Backend DS 2, M)

**Files:** `sheet/{cache.rs,model.rs,gate.rs}`, `routes_cells.rs` (`read_cells_on`); `tests/ce_advance.rs`.

**Interfaces.** Produces: `SheetModel::advance(&mut self, next: Vec<(key, name, Arc<Grid>)>) -> Result<(), String>` (a
changed sheet set, renamed sheet or changed table builds a new model; `sources`/`set_sources` carry the data-source digest),
`ModelCache::take_older(&key) -> Option<(rev, SheetModel)>`, `ModelCache::take_keeping_older`/`keep_older(workbook)`, and
`EvalGate::acquire_reader`/`run_reader` taking one `Lane::Readers(workbook)` permit before the workbook's own. In co-edit
mode a newer revision no longer drops other viewers' models (today `sheet/cache.rs:174`). `coedit_refresh_min_ms` and
`EvalGate::refresh_min_ms(workbook, streams)` implement C6.

- [x] **Red:** `an_advanced_model_equals_a_new_one`: 300 random write sequences, every cell, format, note and style equal, with tables,
      pivots, merges and refused formulas.
- [x] **Red:** sheets added, removed or renamed, or a changed table → a new model, never an advance.
- [x] **Red:** `an_advanced_model_still_expires`: 60 s after its values were read, however often it advanced.
- [x] **Red:** `a_writer_waits_for_one_reader`: 20 reads waiting, a write comes: it runs second.
- [x] **Red:** `refresh_min_ms` follows C6, from the last measured time, 250 ms at least and 5 s at most.
- [x] **Red:** `cells/read` with `layout: true` gives the same layout as `open`, and `rev` is the revision the cells are from.
- [x] Measure: the table of "Measured" again, with `advance`, plus one table and one pivot.
- Edge cases: two revisions at once; an evaluation that times out (the model is dropped, the next read builds); over 512 MB.
- Mutations: refresh `lifted_since` on advance; take another viewer's model; skip cells that became empty; plus taking the
  oldest revision instead of the newest, using the writer lane for readers, and advancing a changed table.
- **Acceptance:** `binary(ce_advance)` green; at 10,000 cells a read after one edit costs less than half of a build.

## T12 — positions in the browser (Egret Frontend DS, S)

**Files:** new `frontend/src/components/sheets/coedit/{positions.ts,positions.test.ts}`.

**Interfaces.** Produces: `remap(pos, steps)`, `remapRange(range, steps)` → new place or `null`; no formula work.

- [ ] **Red:** all 500 cases of `positions.json` equal the server's answer.
- [ ] **Red:** the selection, the copied range's outline, an open cell editor, the name box and find results move with inserted rows; when
      the row is gone, the selection goes to the next one and an open editor keeps its text and says so.
- Edge cases: whole rows and columns; frozen panes; a selection over several ranges.
- Mutations: move on a tie the other way; drop a range when only part is gone.
- **Acceptance:** `npx vitest run src/components/sheets/coedit` green.

## T13 — send and receive (Egret Frontend, M)

**Files:** new `coedit/{coeditQueue.ts,useCoedit.ts,overlay.ts}`; `grid/sheet/{useSheetOps.ts,SheetCellSource.ts}`, `collab/{liveStream.ts,gate.ts}`; tests.

**Interfaces.** Consumes: T1, T12. `useSheetOps` keeps its interface, so the grid, dialogs and panels do not change. The mode
comes from `EditState.mode`; the lease code is not loaded in co-edit mode.
The shown sheet is always: the server's cells at `rev` R + my unanswered edits, moved through the steps up to R.

- [ ] **Red:** typing never waits: 10 quick entries while others write; each shows at once and ends at its place; one request at a time.
- [ ] **Red:** an `edits` event of someone else reads the visible rows once, at most every `refresh_min_ms`; my own events read nothing.
- [ ] **Red:** an answer that arrives before, after or without its event gives the same screen.
- [ ] **Red:** `rebased: true` puts the pending cells at their new place; `dropped` shows the sentence with the name; `op_rejected` keeps
      typed text in the list to copy and goes on with what waits.
- [ ] **Red:** a cell of mine overwritten by someone else flashes in their colour and the status bar says `{who} changed C4`. While I type in
      it, my text stays and Enter wins.
- [ ] **Red:** panels and dialogs: `op_rejected` on an object reloads the panel and says why (D-C4).
- [ ] **Red:** `off`: the existing `useSheetOps.*.test.tsx` pass without a change.
- Edge cases: a batch of 1,200 ops in three requests with others' writes between; `resync` while a dialog is open; two sheets
  open one after the other; the stream is refused (429) → poll as in S5.
- Mutations: remap with my own steps; clear the overlay on the answer instead of the read; read on every event.
- **Acceptance:** vitest green.

## T14 — undo and sheet changes (Egret Frontend, M)

**Files:** `doc/{docHistory.ts,useWorkbookEditor.ts}`, new `coedit/docOps.ts`; `TabStrip.tsx`, `objects/chart/ownSheet.ts` (*G5*); tests.

**Interfaces.** Produces: `toOps(before, after): CellOp[]` for each change the editor makes to the document today.

- [ ] **Red:** every edit of `doc/docOps.ts` and `ownSheet.ts` maps to ops; an unmapped change throws in tests, never a silent `PUT`.
- [ ] **Red:** in co-edit mode the stack holds only cell steps, each with the `rev` it was made at; undo sends `undo: true`; someone else's
      changes never enter it; it is emptied on `resync`.
- [ ] **Red:** `{n} cells were kept because {who} changed them.`; a step that is refused or too old leaves the stack with a message, and the
      next Ctrl+Z works.
- [ ] **Red:** switching sheets saves nothing (C9); the open sheet is deleted by someone else → the next one opens, with a message.
- [ ] **Red:** a workbook name still saves with `PUT`.
- Edge cases: undo of a deleted sheet with a chart that a dashboard uses; undo while the first request is not answered.
- Mutations: keep document steps in co-edit mode; send the undo with the newest `rev`.
- **Acceptance:** vitest green.

## T15 — people on the sheet (Egret Frontend DS, M)

**Files:** new `coedit/{PresenceAvatars.tsx,presenceStore.ts,presencePaint.ts}`; `shell/MenuBar.tsx`, `TabStrip.tsx`, `SheetTabGrid.tsx`; tests.

- [ ] **Red:** up to 5 avatars and `+3`; a list with names, sheet and "viewing" or "editing"; clicking a person goes to their cell.
- [ ] **Red:** 8 colours by person, collisions moved on; light and dark, contrast at least 3:1; never the only sign (name tag).
- [ ] **Red:** others' selections: 2 px outline, name tag for 3 s, dashed while editing; right with frozen panes, at 75 % and 150 % zoom, and
      after inserted rows. `object` outlines the whole table or pivot.
- [ ] **Red:** my selection is sent at most 5 times a second, and the last one always; nothing is sent when the page is hidden.
- [ ] **Red:** a screen reader hears who joined, at most once in 10 s; moving selections are not announced; avatars are one tab stop.
- Edge cases: 100 people; my own second tab ("You, another tab"); two people with one name; 390 px: avatars only.
- Mutations: send every mouse move; draw selections of another sheet; keep a person who left.
- **Acceptance:** vitest green; screenshots with 3 people in light and dark.

## T16 — offline, full, lost access, the setting (Egret Frontend DS, S)

**Files:** new `coedit/CoeditBanner.tsx`; `collab/unsentStore.ts`, the workspace settings page; `coedit::READY = true`; tests.

- [ ] **Red:** the offline sentence after 5 s; typing goes on up to 2,000 ops, then read-only; back online everything is sent once.
- [ ] **Red:** reload with unsent ops: sent again when their base is in the log, else listed to copy.
- [ ] **Red:** `coedit_full`: read-only with its sentence; editing opens by itself when there is a place.
- [ ] **Red:** write access lost: read-only at the next answer or within 30 s, unsent changes listed. Read access lost: today's page, and no
      cell, kept text or person stays in the browser.
- [ ] **Red:** the setting in Workspace settings, with one line on what changes, and "needs document schema 2" when it is off there.
- Edge cases: the setting changes while people type; sign-out clears the kept ops, as today.
- Mutations: send twice after reconnect; keep the presence list after `revoked`.
- **Acceptance:** vitest green.

## T17 — live tests, load, docs (Egret QA, then Egret Frontend DS; M)

- [ ] Real stack, two and three browsers: type and see; insert above while the other types below; same cell; undo that skips; delete a
      sheet someone is on; restore a version; offline and back.
- [ ] Live leak check, three people (all, masked and filtered, refused source): the raw stream, all answers and the presence of each
      are searched for the values only the others may see, and for their row counts.
- [ ] Load, on 2 replicas: 20 editors × 1 batch/s for 5 min at 10,000 cells: commit p95 under 150 ms, seen by others p95 under 1 s, no
      `resync`, no lost write. The same at 50,000 cells: report the numbers; pass is no error and no lost write.
- [ ] Upgrade: a page opened before it, with a lease, then the setting on; the setting off again while people type.
- [ ] Accessibility: axe without serious findings; the whole flow by keyboard.
- [ ] Docs say how fast others see a change with 20 people: under a second up to about 10,000 filled cells, about 2 s at 50,000 and
      about 4 s at 100,000 (the measured numbers of this task replace these).
- [ ] Docs in `egret-data/docs`: "Edit together", "Undo when others edit", "Who sees what", limits, the setting and upgrade order;
      screenshots. "One editor at a time" stays, for `off`.
- **Acceptance:** all green, evidence pasted. After one week on our own workspace the owner decides on `on` as default (D-C10).

---

## Changed while building T1

| Was | Is | Why |
|---|---|---|
| Three PRs; whoever merges second regenerates | One PR, three commits | Owner: fewer CI runs |
| Migration `0314` | `0316` | `0314` is on main, `0315` is taken by a branch in review |
| `mode(settings, doc_schema)`; "tests set the mode directly" | `mode(settings, ready, doc_schema)`; tests set `SheetService.coedit_ready` | `READY` is a constant; T7, T10 and T11 need a server that can co-edit before T16 |
| `READY` false is answered first | Schema 1 is answered first | Else that sentence could not be reached or tested before T16 |
| Settings answers | `coedit` is absent when `off` | Byte-identical answers, and the same audit entries |
| `If-Match` required in the API document | Optional there | A co-edit write has none. A write with neither still gets 428 |
| `base_rev` with one editor at a time: `coedit_off` | Only without `If-Match`. With an equal `If-Match` it is written | Nothing can have changed in between, so `base_rev` and `undo` ask for nothing more |
| `details` of `op_rejected` in prose | Schema `OpRejected`, enum `RejectReason` | The frontend gets the types |
| `EditQuery` + `from` | New `StreamQuery { client, from }` | `GET …/edit` shares `EditQuery` and has no `from` |
| `from` | Ignored with one editor at a time; 501 in co-edit mode until T10 | `hello` says everything there |
| `presence`: order of the answers not said | 403/404, 400 for the shape, 409 `coedit_off`, 400 for `tab` and `sel`, then 501 until T10 | `sel` may be whole rows, columns or the whole sheet, over the 100,000 cells of a read |
| The mode changes on the next stream check: T10 | T1a already sends `state` with the new `mode` then; T10 adds `resync {mode}` | The check reads it anyway |

**Left for T7:** a co-edit write over about 1 MB. Such a body is read only after `If-Match` is checked, so without one it gets 428
as today. **`off_is_byte_identical`** exists since T1a as `tests/ce_off_same.rs`: 108 answers, stream frames and audit entries
recorded on the server before T1. T7 adds that no log row exists.

## Changed while building T8

| Was | Is | Why |
|---|---|---|
| `sheets.coedit = off`: "No log row is written"; migration `0316`: rows only while co-editing is on | `tab_delete` writes one `sheets.workbook_ops` row at the write's `rev` in both modes (`steps: [{"step": "tab", "deleted": {tab, index, active}}]`) and pins the deleted tab's content 24 h. T2/T7 read `deleted` as the sheet's definition | `tab_restore` sends only `key` and `seq` (frozen contract) and must work with one editor at a time and after 200 versions; versions coalesce and are pruned, so the deleted sheet's definition has nowhere else to outlive them |
| No code given for a `tab_restore` `seq` not in the log, or a `tab_insert` `content` not stored for the workbook | `tab_restore` with a `seq` outside the 24 h log: 409 `version_too_old` (`details.current_rev`); `tab_insert` with a `content` ref not stored for this workbook: 400 `invalid_op` (not silently emptied as a PUT) | A missing record is the log gap of §"Together with the lease"; a foreign ref is refused, never turned into an empty tab |
| Batches of sheet ops beside other ops | A request carrying a sheet op must carry sheet ops only; a mixed batch is 400 `invalid_op` "A sheet op must be sent alone" | T8 edits the document before the grid model; T3/T5's transform can lift this |
| `tab_duplicate` carries only `from, key, name, ids` | The server copies today's frontend `duplicateTab`: unique table names (a filling table takes the sheet's name), a chart reading the copied sheet gets the new tab key, copied tables lose their conditional rules; `ids` names every object of `from` | Same stored document as a PUT; GET strips table rules, so a PUT copy never carries them |
| `tab_rename` and active tab not said | `tab_rename` also renames a filling table; `tab_insert`, `tab_duplicate` and `chart_own_sheet` make the new tab active; `tab_delete` and `chart_move_back` move active like `removeTab`/`moveBack`; `tab_restore` restores active when the deleted sheet was active | Same stored document as PUT. C9 keeps the browser's own active tab; the stored document still moves like today |
| `chart_move_back` names any `to_tab` | `to_tab` equal to the chart's own sheet is 400 `invalid_op` | The contract deletes the sheet it leaves; G5's same-sheet fallback needs its own op or decision |
| `restoring_a_sheet_needs_its_sources`: "every table source as for a new table" | `tab_restore` probes every table source of the restored sheet (`probe_source`, not only sources new to the document) before validate/store; 403 `source_forbidden`; `tab_delete` and `tab_restore` answers carry no object, rule or filter | The caller's right can be gone since the delete, and the person who deleted it is checked again; a rule or filter never leaks in an answer |
| "a restore writes `Reset`" | Version restore writes one `workbook_ops` row at the new `rev`, `steps: [{"step": "reset"}]`, in co-edit mode only | Same log without gaps; with `off` answers stay byte-identical |
| `PUT` in co-edit mode refuses more than the name | Compared ignoring `active_tab` (C9); a name-only save keeps stored `active_tab` | Browsers differ in active tab; the stored document keeps the server's |
| `tab_restore` undo and table rules | Restored tables keep their rules in the stored document from the delete record; every answer (success, 403, delete) has no rules, filters or objects | Undo keeps a table's rules for those who read its source; readers never see them in answers |

## Changed while building T2

**Built 2026-12-29** on `feat/r5-sheets-coedit-t2`, from T8 `a67119d3b`.

| Was | Is | Why |
|---|---|---|
| C1's 13 step kinds list no layout kind; `resize`/`freeze` pushed into none | Added `Step::Layout { tab, rows, cols, frozen }` (wire `Sheet`) | T3 transforms a late `resize` against lines ("line numbers shift", last resize/freeze wins); the step must say which rows/cols or freezing changed |
| 44 ops → steps; `comment_attach` listed among the ops | `comment_attach` writes no `Step` | Comments already travel on S5's `comments` event (store notifies `LiveKind::Comments`); a late `comment_attach` is transformed against the lines/move/merge steps, and nothing else needs its position |
| `Cells` carried only ranges | Log `Cells` also carries `what: "text" \| "style"` (omitted when both); `wire` drops it | T9 undo checks text vs format separately ("a format change protects nothing"), T3 needs to know whether a style-only write protects text |
| Steps were just "the step", order unspecified | Per op: head (lines/move/merged/unmerged/layout), then `Cells` (tabs by key), then tail (object/rules/bands/links/renames). `wire` keeps positional steps in order and appends one `Sheet` per tab in first-seen order, then one `Doc` | Deterministic replay order and one read hint per tab; table rules (`object: Some(table)`) produce no wire step |
| Insert/delete/move would record touched cells | They record only formulas actually rewritten (`rewrote`), at final coordinates; moved cells ride the `Lines`/`Moved` step | Touched cells include old and new positions of moved cells; a receiver shifts them with the line/move step |
| `object_update` always an Object step | If only a table's `cond_formats` differ (ignoring rules), it emits `Rule` steps scoped to the table and no Object step; definition changes emit `Object Updated` plus `Renamed` for table name or column-id changes | Silent rule change on a refused table (T10), and T4's "an update that does not tell of hidden rules" / second-update conflict must not fire on a rules-only edit |
| Links only on extract ops | Any op that moves, removes or adds a link emits `Link Updated/Removed/Added` (lines, move, clear, unlink, relink, extract/update); an extract update emits one `Updated`, not the inner clear's `Removed` | T5 must see "link moved or gone"; internal ops of an extract are not separate user steps |
| `tab_delete` only | All 8 sheet ops emit `Tab` steps (`deleted` keeps T8's exact stored JSON `{"step":"tab","deleted":{...}}`; optional `inserted`/`restored`/`moved`/`chart_own`/`chart_back` under the same tag) or `Renamed` for a tab rename; chart own/move back also emit `Object Moved` | T5 needs the tab list evolution; T8's `load_deleted_tabs` stays byte-compatible |
| "an op that changes nothing gives no step" only named move-onto-itself | Also no step for: set/set_range/set_all with the same text, fill `src == dst`, unmerge of no merges, merge of the identical area, resize/freeze to the same value, `cond_update` same rule, `cond_move` to the same place, `band_set` same band, `object_order` no move, `object_move` same place, extract_relink with other cells | Same outcome, none observable |
| T2 files: `coedit/steps.rs`, ops/cond_ops/write | Also added `Extracted::from_cells` in `extract/plan.rs` | Lets `tests/ce_steps.rs` exercise extract/update/explode without an engine |

## Changed while building T3

**Built 2026-12-29** on `feat/r5-sheets-coedit-t3`, PR CE-3.

| Was | Is | Why |
|---|---|---|
| `copy`, `fill`, `move` against a `move` of `src`: "follows / refused" | A `fill` whose source was moved to another sheet answers 409 `op_rejected` `source_gone`; `copy` and `move` follow the whole block | A `fill` carries one `tab` only: its source is on the target tab, so a whole-block move of `src` to another sheet cannot be followed; refusing is honest about it |

## Changed while building T7

| Was | Is | Why |
|---|---|---|
| C5: a write another replica got in front of is tried 3 times | At least 3 times, then while 10 s last (100 tries at most) | With two replicas and 20 writers, 3 tries gave 409 `version_conflict` (`twenty_writers_two_replicas`). A page without `base_rev` is not retried: its conflict is the answer |
| T7 passes the transform "the names a formula uses" | The names at the writer's base: the head's sheet and table names with the renames of the tail taken back | With the head's names, a row inserted before a rename did not move a formula sent with the old name |
| `pivot_toggle` with `at`: the group is named by its key on the writer's base | The server keeps no pivot output of an old rev, so no groups are passed: a late toggle by `at` of a pivot that changed since is dropped | Naming the group would need the writer's base result stored or computed again |
| Order: rebase, then apply | With nothing logged since `base_rev` the transform is not run; ops go through as sent | Nothing to move past |
| A retry answers `rev` and `inverse` | `workbook_ops.inverse` holds `{version, rows, cols, inverse}`; after 10 minutes, or over 256 KB, a retry answers an empty `inverse` and `rows`/`cols` 0 with `reload: true` | The retry answer needs the other three too |
| Not said: a batch whose every op is dropped | Nothing is written and `rev` stays; `rows`/`cols` 0, `reload: true`, `dropped` says who | There is no write to log |
| Not said: `undo: true` on an old `base_rev` | 501 `not_implemented`, nothing written, until T9 | An undo must leave out what others changed since |
| `extract_review_changed`, `extract_source_gone` from the transform | The existing answers, without the other person's name | The frozen codes have no `details` |
| An extract reads its source in the write lane | Read before the lane and kept across the tries; rev and rights (export, paste, source access) checked inside. Column masks are not read again inside. `extract_not_alone` now also applies on the co-editing path | A one-cell write in another tab waited over 8 s |
| Retry lookup, then head | Head, then retry lookup | A retry through a second replica answered 500 or "dropped by yourself" |
| Write right checked once per request | Checked on every try inside the lane (one resolve and one permission check) | A right taken away between tries still wrote |
| A failing workbook ends the sweep | The sweep logs it and goes on. No index on `created_at`: no migration was otherwise needed | One bad workbook kept every other log from being pruned |
| Batch ops carry the log by pushing the op through each step | Two-way transform: the op moves through each committed step, the step through the op as it was before it. On a tie the committed lines come first | With two or more committed line steps, cells were dropped or written into another row |
| S3.3 (`client` belongs to the first user; one person counts once of 20) in T7 | Done in T10 | Presence has the same rule; one place for both |

Measured (D-C8): release build, one client, 100 one-cell writes per row, 10 columns with 2 formulas, no tables or rules, the
machine busy (load 20 to 50). "Rebased" is sent 5 revisions old. Times in ms.

| Filled cells | Commit p50 / p95 | Commit rebased p50 / p95 | Serialize and hash the tab p50 / p95 | Store the tab content p50 / p95 |
|---|---|---|---|---|
| 10,000 | 21 / 24 | 18 / 20 | 1.8 / 2.2 | 6.6 / 8.8 |
| 50,000 | 95 / 104 | 85 / 107 | 13 / 19 | 33 / 37 |

The database load of 20 writers on a large sheet was not measured.

## Changed while building T10

**Built 2026-12-29** on `feat/r5-sheets-coedit-t10`, PR CE-10.

| Was | Is | Why |
|---|---|---|
| Not said: a save of the whole document (rename) while co-editing | It writes a log row with no steps under the nil client; this touches `store.rs` and `routes_workbook.rs` | It moves `rev`, and a `rev` without a row reads as a lost write: every stream was told to resync |
| `presence` on a data tab: `tab` only | No test: a schema-2 document has no data tabs. The redaction still gives a selection only on a sheet tab | A stored schema-1 data tab is read as a table on a sheet |
| `refresh_min_ms` in `edits` and `EditState` from C6 | A fixed 1000 ms from `coedit_refresh_min_ms` in `collab/hub.rs` | T11 is not merged; its function also takes the stream count and the last calculated time, and is wired there |
| A `client` belongs to the first person (presence and writes) | Presence ignores another person's post; a write under another person's `client` is made and logged under the writer's own user id | Refusing the write would lose what was typed. A browser where a second person signs in keeps the `client` it had: its frames carry the user id instead, so T13 must know its own writes by the `rev` of the answer, not only by `client` |
| `MAX_EDITORS` counts tabs | Counts other people who wrote in the last 60 s | One person with many tabs is one editor |
| Presence is kept for late joiners | Each replica keeps only what arrived while its listener was up; an entry posted before that comes back with the tab's next keep-alive | Presence is never stored |

## Changed while building T11

**Built 2026-12-29** on `feat/r5-sheets-coedit-t11`, PR CE-11.

| Was | Is | Why |
|---|---|---|
| In co-edit mode a newer revision no longer drops other viewers' models (today `sheet/cache.rs:174`) | The cache keeps other viewers' models only for a workbook marked by a co-editing read (`ModelCache::keep_older`); lease mode keeps today's drop rule exactly | The cache has no workspace mode and the write path is outside T11's files; the mark is set by `read_cells_on` in co-edit mode. With the setting off, the existing cache tests and `ce_off_same` are unchanged |
| `SheetModel::advance(&mut self, next: Vec<(key, name, Arc<Grid>)>)` | Returns `Result<(), String>`: shape checked before any write, so a refused advance changes nothing. `SheetModel::sources`/`set_sources` carry a digest of `doc::data_sources`; `read_cells_on` compares it before advancing | A table rename or source change changes no sheet count or tab name, so the digest is what makes a changed table build a new model. `data_sources` also covers a table's columns and calculated columns |
| `Lane::Readers(workbook)` | `EvalGate::acquire_reader`/`run_reader` take it before the workbook's permit; used by the co-edit `cells/read` path (`read_cells_on`), never by lease reads or writes | Freezes the C5 rule to the paths this task owns; `a_writer_waits_for_one_reader` covers the gate |
| `refresh_min_ms` follows C6 | `coedit_refresh_min_ms(last, streams)` and `EvalGate::refresh_min_ms(workbook, streams)`; `run_blocking` records each workbook's last calculated time | Wiring it into the stream event and `EditState` belongs to T10, not to T11's files |
| `cells/read` with `layout` is 501 | Built: `layout` is the same `SheetSnapshot` as `open` with `cells: []` and `truncated: false`, and `rev` is the loaded row's rev (not the head when a read answers) | T1c's 501 is removed from the route and `openapi.json`; `npm run gen:api` removed the 501 response type. `a_read_says_the_rev_its_cells_are_from_not_the_newest` bumps the head on the database while the read waits at the gate |
| Two revisions at once | A read of rev R never takes a model of rev R+1, and saves keep both cached | `two_revisions_at_once_keep_both_models` and `take_older` picks the newest lower rev |
| Over 512 MB | Reuses `put`'s existing refusal; `an_advanced_model_over_the_cap_is_not_kept` advances a model, then proves the cache keeps neither | No new cap logic |
| Timeout | Reuses `with_model`'s rule: a read that times out never puts a model, the next read builds | Existing 503 tests (`s2_sheet_ops`) cover it; the read path calls the same gate |

## Not verified in this plan

- Recalculation was measured without tables, pivots and rules, on one sheet, on a busy machine; T11 measures again with one table and one pivot (Measured for T11).
- The time to store a whole tab per write (D-C8) and the database load of 20 writers were not measured. T7 does.
- The numbers for 20 viewers are calculated, not run. T17 runs them.
- *G5* line following (`resize_with_lines`, `shift_homes`) was read on a branch that is still in review. T5 checks it again on main.
- No UI was tried out; the presence drawing is from the spec only.

## Decided

Egret Lead, 2026-12-28; every default was taken.

| # | Question | Answer |
|---|---|---|
| 1 | Large sheets with many readers slow down | Accepted. With 20 people a change shows after about 2 s at 50,000 cells and 4 s at 100,000; the docs say so (T17). A cheaper recalculation is later work |
| 2 | Deleting a sheet in which someone just typed | Refused, with their name (`op_rejected`, `sheet_in_use`) |
| 3 | A late delete of rows someone just typed in | Goes through; undo brings the text back |
| 4 | A chart's source range does not follow rows | Fixed on its own before T5: `fix/sheets-chart-range` |
| 5 | Up to 30 s to close a stream after lost access | Accepted; every read and write is refused at once |

## Later work

- **Cheaper recalculation.** Today every edit reads every value of the workbook again (`sheet/model.rs:380`), and one calculation
  runs at a time per workbook. Candidates, cheapest first: read again only the cells that depend on the edit; one shared model
  for workbooks without any table, pivot or lookup on data (needs its own security review, because a model is never shared
  today). Start when the load test of T17 or a customer shows the need.
- Snapshots instead of storing the whole sheet per write (D-C8), if T7's measurement misses the target.
- Presence and undo that survive a reload.

## Kế hoạch dọn dẹp (cleanup)

| Task | Creates | Who cleans, when |
|---|---|---|
| T1–T17 | worktree `wt/ce-<task>`, branch `feat/r5-sheets-coedit-<task>` | the task's bot removes logs `/tmp/egret-ce-*`, scratch worktrees and test containers (`docker rm -vf`) at the end; Lead runs `git worktree remove` + `git worktree prune` and deletes the branch right after the merge |
| Rust tasks | output only in `/home/viethq/.cache/egret-target`; never `target/` in a worktree | Lead, at the end of the batch: hashes older than 2 days |
| Frontend tasks | `node_modules` only linked from `wt/fe-nm-source`; screenshots in `/tmp/egret-ce-*` | the bot removes the files after attaching them to the PR |
| T7, T10 | second service on one test database, killed connections | the test itself; no database is left behind |
| T17 live and load | live stack with 2 replicas, test users, load workbook | QA: `docker compose … down -v`, users and workbooks removed the same day |
| End of co-editing | dind images and build cache | Lead: `docker exec egret-runners-dind1-1 docker image prune -af --filter until=72h` and `docker builder prune -af` there |

Check `df -h /` before each task; under 200 GB free → tell Lead and do not start.
