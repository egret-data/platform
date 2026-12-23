# R5 Egret Sheets G7a — Excel-style cell formatting (merge, borders, colours, fonts, alignment)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or
> superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.
> TDD (superpowers `test-driven-development`): write the test, run it and **paste the red output**, write the code,
> run it green, commit. Then `verification-before-completion`: claim done only with the command output in the report.

**Goal:** Sheet cells get the Format menu of Google Sheets: merge (all / horizontally / vertically / unmerge),
borders with presets, style and colour, fill and text colour, font family and size, strikethrough, vertical
alignment, wrap / overflow / clip, paint format, clear formatting, custom number formats. Formatting is stored, sent
to every viewer, undoable, and survives row/column inserts and deletes.
**Architecture:** Visual style lives only in our stored sheet content (`sheet::content::StyleAttrs` / `StoredStyle`,
deduplicated, id = hash of attributes). IronCalc keeps receiving only `num_fmt` (`sheet/model.rs` `write_cell`):
fonts, fills, borders and merges do not change values, so **no IronCalc mapping is added** (the S4/G7b XLSX writer
reads our content, not IronCalc). Merges are a per-sheet list in content (`merges`). The existing `format` op and
`StylePatch` are **extended** (the spec's `set_style` = today's `format`); new ops `borders`, `merge`, `unmerge`;
`CopyMode::Formats` serves paint format.
**Tech Stack:** Rust (serde, utoipa, sha2), React 19, Glide fork (`@glide-grid` custom draw), vitest, Playwright.
**Spec:** `docs/en/specs/2026-12-23-r5-sheets-grid-first-ui.md` §12 (G7a), D10 default (G7a now, G7b after G6).

**Parts:**
- **G7a-BE** (Egret Backend DS) — T1–T6. Starts now, on today's sheet tabs; independent of G1/G2.
- **G7a-FE** (Frontend DS) — T7–T10. Starts when the G1 toolbar (G1 T3) has merged and G7a-BE T1 (contract) has
  merged. Separate brief.

**Base:** `feat/r5-sheets-g7a-be` from `origin/main`, worktree `/home/viethq/Documents/egret-data/wt/r5g7a-be`.
FE: `feat/r5-sheets-g7a-fe` from `main` after G1, worktree `wt/r5g7a-fe`. If S4 B5/B8 (import parser, writers) are
on main, do not touch them: their merge/style handling is G7b.

## Global Constraints

- **Stored content stays canonical and backward compatible.** Every new `StoredStyle` field is
  `#[serde(default, skip_serializing_if = …)]` and declared in **alphabetical order**; existing content (S2/S3)
  re-canonicalises **byte-identical** and keeps its style ids. `merges` in `SheetContent` is
  `#[serde(default, skip_serializing_if = "Vec::is_empty")]`, sorted by `(r0, c0)`, stored as `[r0, c0, r1, c1]`.
- **Style fields** (API `CellStyle`, stored, patch) — exact names (spec §12.3):

  | Field | Type | Allowed values | Default |
  |---|---|---|---|
  | `font` | string | `Inter`, `Arial`, `Calibri`, `Courier New`, `Georgia`, `Roboto Mono`, `Times New Roman`, `Verdana` | none (= Inter) |
  | `size` | integer | 6–72 | none (= 10) |
  | `color` | string | `#rrggbb`, stored lower-case | none (= theme text) |
  | `fill` | string | `#rrggbb`, stored lower-case | none |
  | `strike` | bool | | false |
  | `v` | enum | `top`, `middle`, `bottom` | none (= bottom) |
  | `wrap` | enum | `overflow`, `wrap`, `clip` | none (= overflow) |
  | `borders` | object | `{top,right,bottom,left}` each `null` or `{style, color}`; `style` ∈ `thin`, `medium`, `thick`, `dashed`, `dotted`, `double`; `color` `#rrggbb` | none |
  | `num_fmt` | string | as today, plus custom: ≤ 100 chars, no control characters | none |

  Invalid values → 400 `invalid_op` with field `ops[i].style.<field>` and a plain sentence
  (`"Font size must be a whole number from 6 to 72."`).
- **Borders are stored per cell side.** An edge between two cells is drawn if either side has it; when both have
  it the **bottom/right cell of the pair loses** (the top/left cell's side wins), so rendering is deterministic.
- **Merge rules (spec §12.3):**
  - `merge {range, mode: all|horizontal|vertical}`: `all` → one area; `horizontal` → one area per row; `vertical`
    → one per column. Areas of one cell are skipped; if none remain → 400 `invalid_op` "Select at least two cells
    to merge.".
  - The top-left input of each area is kept; other inputs in the area are cleared (the inverse restores them).
    Styles of hidden cells are kept (not shown); the area renders with the top-left cell's style, and its outer
    borders from the edge cells.
  - Existing merges fully inside the range are replaced; a merge that **partly** overlaps the range → 400
    `merged_cell` "You can't merge across part of a merged area (B2:C3).".
  - `unmerge {range}` removes every merge that intersects the range (Google behaviour); values are not restored.
  - **Objects:** a merge that intersects a connected table or pivot footprint → 409 `object_overlap` naming it. Until
    G2, `sheet::objects::footprints(tab) -> Vec<(String /*name*/, CellRange)>` is a stub returning `[]` (G2 T7
    replaces it). Write the call and its test with a fake footprint list.
  - **Writes into hidden cells:** `set`, `set_range`, `set_all`, `copy`, `move` dst and `fill` dst that would put a
    **non-empty** input into a hidden cell of a merge → 400 `merged_cell` "C3 is inside the merged area B2:D4. Type
    in B2 instead."; empty inputs are ignored.
  - `fill` whose src or dst cuts through a merge → 400 `merged_cell` (G7a; relaxed later if asked).
  - `copy` with mode `all` or `formats`, and `move`: merges fully inside the source are reproduced at each
    destination repetition (and removed from the source on `move`); a destination that cuts through an existing
    merge → 400 `merged_cell`.
  - **Line ops:** insert inside a merge (strictly after its first line, at or before its last) grows it; at or
    before its first line shifts it; delete shrinks it, removes it when all its lines go or when it becomes one cell.
    The inverse restores merges exactly.
  - Formulas pointing at a hidden cell read empty (its input is empty; no engine change).
- **Large ops:** `borders`, `merge`, `unmerge` count their range area in `ops::cells_touched`; over
  `MAX_CELLS_PER_REQUEST` (100,000) → refused as today. `merges` per sheet ≤ 10,000 (400 `invalid_op`).
- **Permissions:** unchanged — every op needs `sheet:write` like `format`; viewers get styles and merges in
  snapshots.
- Audit: unchanged shape; no colours, fonts or values in audit rows.
- Frontend: `docs/en/frontend-rules.md`, `frontend/AGENTS.md`, FE-TEST-4 gate, client only via `npm run gen:api`.

## Review Focus

1. **Old content hashes**: an S3 sheet with bold and a number format re-saves with the same `sha256` content ref and
   the same style ids → T1 (`old_content_is_byte_identical`).
2. **Merge B2:D4 holding values in B2, C3, D4, then undo** → C3/D4 cleared, `=C3` elsewhere shows empty; undo
   restores C3 and D4 inputs and the formula value; content hash equals the start → T3.
3. **Insert 2 rows at row 3 through a merge B2:D4, then delete rows 2–4** → B2:D6, then the merge shrinks to B2:D3;
   undo twice → B2:D4 → T5.
4. **Paste text into C3 (hidden cell of B2:D4)** → 400 `merged_cell`, nothing written, rev unchanged → T4.
5. **Borders "outer" on B2:D4 then "none" on C3** → C3 loses its sides and the facing sides of B3, D3, C2, C4 inside
   the range; rendering of B2:D4's outer box unchanged elsewhere → T2.

Rules for every task:
- TDD with the red output pasted; negative tests; the listed mutations **plus at least 2 of your own**, each run and
  reported killed/survived; `rtk gain`; report ends with "Đã dọn" and `df -h /`.
- Check the main branch first: if a listed function already exists, extend it; do not duplicate.
- Check every caller of a changed function (`codegraph callers`): `style_restore`, `apply_patch`, `full_patch`,
  `insert_lines`, `delete_lines`, `shifting`, `fill`, `Grid::to_content`, `from_content`.
- Edge cases named in a task are tests, not suggestions. Do not close issues.
- QA (Egret QA) reviews each PR in a new thread. DS: at most 2 rework rounds, then the task moves to Sonnet.

Commands (only these forms):
- Cargo: `flock /tmp/egret-rust-build.lock systemd-run --user --scope -q -p MemoryMax=10G -p MemoryHigh=8G -E CARGO_BUILD_JOBS=6 -E CARGO_TARGET_DIR=/home/viethq/.cache/egret-target -E DATABASE_URL=postgres://egret:egret@localhost:5432/egret_test -- cargo …`
  with `-q --message-format short`; nextest `--status-level fail --final-status-level fail --hide-progress-bar`.
- Node/vitest/playwright: `flock /tmp/egret-node-test.lock systemd-run --user --scope -q -p MemoryMax=6G -p MemoryHigh=5G -- …`.
- Mutations: same wrappers + `timeout 300`, in a scratch worktree of your own.
- Logs to `/tmp/<bot>-g7a-<step>.log`; read `tail -60` / `grep -E "error|FAIL|panicked"`.
- TDD loop: filtered tests only (`nextest run -p egret-sheets -E 'test(<name>)'`, `npx vitest run <file>`); full
  suite once at the end.
- Backend gate: `cargo fmt --check`, `cargo clippy -p egret-sheets --all-targets -- -D warnings`,
  `cargo nextest run -p egret-sheets`, `committed_openapi_json_is_current`. FE gate: FE-TEST-4.
- One Rust build at a time (`pgrep -a rustc`); wait while available RAM < 12 GB.

---

## PR split

| PR | Tasks | Bot |
|---|---|---|
| G7a-BE-1 contract | T1 | Egret Backend DS |
| G7a-BE-2 styles + borders | T2 | Egret Backend DS |
| G7a-BE-3 merges | T3, T4, T5 | Egret Backend DS |
| G7a-BE-4 paint format + polish | T6 | Egret Backend DS |
| G7a-FE-1 render | T7, T8 | Frontend DS |
| G7a-FE-2 Format menu + toolbar | T9, T10 + docs | Frontend DS |

---

## T1 — contract: style fields, merge/borders ops, OpenAPI frozen (G7a-BE)

**Files:** `crates/egret-sheets/src/dto.rs` (`CellStyle`, `StylePatch`, `CellOp`, `CELL_OP_TAGS`, `CopyMode`,
`SheetSnapshot`, `ApplyOpsResponse`), `crates/egret-sheets/src/sheet/content.rs` (`StoredStyle`, `StyleAttrs`,
`SheetContent.merges` — fields only), `crates/egret-sheets/tests/g7a_contract_dto.rs`, `openapi.json`,
`frontend/src/api/generated/**`.
**Interfaces:**
```rust
pub enum VAlign { Top, Middle, Bottom }                       // snake_case
pub enum Wrap { Overflow, Wrap, Clip }
pub enum BorderStyle { Thin, Medium, Thick, Dashed, Dotted, Double }
pub struct BorderSide { pub style: BorderStyle, pub color: String }
pub struct Borders { pub top: Option<BorderSide>, pub right: Option<BorderSide>,
                     pub bottom: Option<BorderSide>, pub left: Option<BorderSide> }
// CellStyle gains (all #[serde(default, skip_serializing_if = …)]):
pub font: Option<String>, pub size: Option<u8>, pub color: Option<String>, pub fill: Option<String>,
pub strike: bool, pub v: Option<VAlign>, pub wrap: Option<Wrap>, pub borders: Option<Borders>,
// StylePatch gains the same fields with the existing `present` semantics (absent keeps, null resets, value sets);
// `borders` in a patch is per side: BordersPatch { top/right/bottom/left: Option<Option<BorderSide>> } with `present`.
pub enum BorderPreset { All, Outer, Inner, Horizontal, Vertical, Top, Bottom, Left, Right, None }
pub enum MergeMode { All, Horizontal, Vertical }
// CellOp gains (tags appended after "freeze": "borders", "merge", "unmerge"):
Borders { tab: Option<String>, range: CellRange, preset: BorderPreset, #[serde(default)] side: Option<BorderSide> }, // side required unless preset = none
Merge   { tab: Option<String>, range: CellRange, mode: MergeMode },
Unmerge { tab: Option<String>, range: CellRange },
// CopyMode gains `Formats`.
// SheetSnapshot gains: #[serde(default)] pub merges: Vec<CellRange>,   (always serialised, [] when none)
// ApplyOpsResponse gains: #[serde(default, skip_serializing_if = "Vec::is_empty")] pub merges: Vec<TabMerges>,
pub struct TabMerges { pub tab: String, pub ranges: Vec<CellRange> }   // full merge list of every tab whose merges changed
```
Ops still answer `501`-style 400 `invalid_op` "not implemented yet" for `borders`/`merge`/`unmerge` until T2/T3.

- [ ] **Red:** `g7a_contract_dto.rs`: (a) `old_content_is_byte_identical` — a fixture S3 content JSON (bold + num_fmt
      + widths) → `canonicalise` → same bytes and same style ids; (b) a style with every new field round-trips and its
      derived id differs from the same style without `fill`; (c) `StylePatch` `{"fill": null}` = reset,
      `{}` = keep, `{"borders": {"top": null}}` resets only top; (d) each new op parses via `ApplyOpsRequest::parse`;
      `borders` with preset `outer` and no `side` → field `ops[0].side`; (e) OpenAPI has `VAlign`, `Wrap`,
      `BorderStyle`, `BorderSide`, `Borders`, `BorderPreset`, `MergeMode`, `TabMerges`, the three ops, `CopyMode`
      includes `formats`, `SheetSnapshot.merges` required; (f) `SheetContent` without merges has no `merges` key.
      Run → red (paste).
- [ ] Implement fields and DTOs; regenerate `openapi.json` and the client (`npm run gen:api`), `npx tsc -b` green.
- Edge cases: `size: 0`, `size: 73`, `color: "red"`, `color: "#ABCDEF"` (accepted, stored `#abcdef`),
  `font: "Comic Sans MS"` → validation errors are T2's, but serde must accept the raw values (test that they reach
  validation, not a serde error); a stored style with an unknown extra key → `from_content` error as today.
- Mutations: serialise `strike: false` (test a fails); drop `Formats` from `CopyMode` (test e fails).
- [ ] Commit `feat(sheets): G7a contract — cell style fields, borders, merge and unmerge ops`.

## T2 — style patch validation, borders presets, rendering-neutral storage (G7a-BE)

**Files:** `crates/egret-sheets/src/sheet/content.rs` (`StyleAttrs` fields, `from_stored`, `stored`, `api`,
`is_default`), `crates/egret-sheets/src/sheet/ops.rs` (`full_patch`, `apply_patch`, `validate_patch`, the
`Borders` arm), `crates/egret-sheets/src/sheet/borders.rs` (new), `tests/g7a_styles.rs`.
```rust
pub fn validate_patch(index: usize, p: &StylePatch) -> Result<(), OpFailure>;  // values from the table above
pub fn expand_borders(range: &CellRange, preset: BorderPreset, side: Option<&BorderSide>)
    -> Vec<(CellRange, BordersPatch)>;                                        // pure; tested alone
```
- Preset expansion (per cell side): `all` → every side of every cell; `outer` → top of row r0, bottom of r1, left
  of c0, right of c1; `inner` → horizontal + vertical; `horizontal` → only the **bottom** side of rows r0..r1-1 (never the
  top of rows r0+1..r1; with the top/left-wins rule one side per edge is enough); `vertical` → only the **right**
  side of columns c0..c1-1; `top/bottom/left/right` → that edge of the range; `none` →
  clear all four sides of every cell in the range **and** the facing side of the cells just outside the range (row
  r0-1 bottom, row r1+1 top, col c0-1 right, col c1+1 left), when those exist.
- `colour` normalised to lower-case before hashing (two spellings → one style id).
- `style_restore` must restore new fields (it uses `full_patch`, extend it); undo of `borders` restores the cells
  just outside too (`none` preset).
- [ ] **Red:** `g7a_styles.rs`: every invalid value in the table → 400 with the exact field and sentence; patch
      `fill` on B2:C3 then undo → content hash equal to start; `expand_borders` unit tests for each preset on a 3×3
      range (expected `(range, patch)` lists in the test); `none` on C3 inside an outer box on B2:D4 (Review Focus 5);
      `#ABCDEF` and `#abcdef` → same style id; `format` with only `strike: true` keeps an existing `fill`. Run → red.
- [ ] Implement.
- Edge cases: `none` on A1 (no row 0−1 or column 0−1 neighbours) → no panic; `outer` on a 1×1 range sets four sides;
  a 100,000-cell `all` → accepted; 100,001 → refused (existing limit sentence); patch on empty cells creates styled
  empty cells only when the result is non-default (existing `patched_default` path).
- Mutations: skip lower-casing colours (id test fails); `none` without the outside neighbours (Review Focus 5 test
  fails).
- [ ] Gate; commit `feat(sheets): fonts, colours, fill, alignment, wrap and border presets on sheet cells`.

## T3 — merge and unmerge with inverses (G7a-BE)

**Files:** `crates/egret-sheets/src/sheet/content.rs` (`Grid.merges: Vec<CellRange>`, `from_content`,
`to_content`, `normalise` keeps merges sorted and drops 1-cell ones), `crates/egret-sheets/src/sheet/merges.rs`
(new), `crates/egret-sheets/src/sheet/ops.rs` (`Merge`/`Unmerge` arms), `sheet/model.rs` (`snapshot` +
`sync` carry merges), `routes_cells.rs` (`merges` in the response), `sheet/objects.rs` (stub `footprints`),
`tests/g7a_merges.rs`.
```rust
pub fn areas(range: &CellRange, mode: MergeMode) -> Vec<CellRange>;           // skips 1-cell areas
pub fn partial_overlap<'a>(merges: &'a [CellRange], range: &CellRange) -> Option<&'a CellRange>;
pub fn hidden_owner(merges: &[CellRange], r: u32, c: u32) -> Option<CellRange>;  // Some if (r,c) is a non-anchor cell
```
- Inverse of `merge`: `unmerge` of the new areas, then the previous merges that were replaced (as `merge all`
  ops), then `set_range`/`set` ops restoring cleared inputs. Inverse of `unmerge`: `merge all` per removed area.
- [ ] **Red:** `g7a_merges.rs`: Review Focus 2; `horizontal` on B2:D4 → 3 merges B2:D2, B3:D3, B4:D4; `vertical` on a
      single row → nothing to merge → 400; merge over a partly overlapping merge → 400 `merged_cell` naming it; merge
      replacing an inner merge → one merge, undo → inner merge back; unmerge with a range touching one cell of B2:D4
      removes it; merge intersecting a fake footprint `[("Orders", A1:F17)]` → 409 `object_overlap` with "Orders";
      snapshot of a viewer has `merges`; `changed` lists the cleared cells. Run → red.
- [ ] Implement.
- Edge cases: merge of an empty range → ok (no inputs to clear); 10,001st merge → 400; merge A1:ZZ1 (702 columns)
  → ok; merges sorted in stored content regardless of op order (two ops in reverse order → same hash).
- Mutations: keep hidden inputs instead of clearing (Review Focus 2 fails); unmerge only fully contained merges
  (touch test fails).
- [ ] Commit `feat(sheets): merge and unmerge sheet cells with undo`.

## T4 — writes, copy, move and fill around merges (G7a-BE)

**Files:** `crates/egret-sheets/src/sheet/ops.rs` (`Set`, `SetRange`, `SetAll`, `Copy`, `Move`, `Fill` arms;
`shifting`; `fill`), `sheet/merges.rs`, `tests/g7a_merges_writes.rs`.
- Rules from Global Constraints ("Writes into hidden cells", fill, copy/move carry merges, `CopyMode::Formats` copies
  styles and merges, no inputs).
- [ ] **Red:** Review Focus 4; `set_range` with an empty string landing on a hidden cell → ok; `copy` mode `all`
      of B2:D4 (merged) to F2 → merge F2:H4 created, undo removes it; `copy` dst 2× src repeats merges twice;
      `move` B2:D4 → F10 moves the merge and its value, undo back; `fill` from A1 down across a merge → 400;
      `copy` mode `formats` of a bold merged area onto plain cells → styles + merge, inputs unchanged; `copy` mode
      `values` ignores merges. Run → red.
- [ ] Implement.
- Edge cases: a destination merge fully covered by the paste of a merged source of the same shape → replaced (not
  "partial"); `set_all` over a range containing a merge → only the anchor gets the input, hidden cells skipped;
  cross-tab copy (`src.tab` ≠ path tab) carries merges to the destination tab and the response `merges` lists that tab.
- Mutations: allow non-empty writes into hidden cells (Review Focus 4 fails); forget to remove the source merge on
  `move` (move test fails).
- [ ] Commit `fix(sheets): edits, copy, move and fill respect merged cells`.

## T5 — merges follow row and column inserts and deletes (G7a-BE)

**Files:** `crates/egret-sheets/src/sheet/ops.rs` (`insert_lines`, `delete_lines` + their inverses),
`sheet/merges.rs` (`shift(merges, axis, at, count, insert) -> Vec<CellRange>`), `tests/g7a_merges_shift.rs`.
- [ ] **Red:** Review Focus 3; insert at a merge's first row shifts it (does not grow); insert just after its last
      row → unchanged; delete all its rows → removed, undo → back with its value; delete leaving one cell → removed;
      columns: same four cases. Run → red.
- [ ] Implement (pure `shift` unit-tested first, then wired).
- Edge cases: two adjacent merges and an insert between them; a delete at the sheet's last row; inverse of a delete
  that removed 3 merges restores all 3 in sorted order (hash equal).
- Mutations: grow on insert at the first line (shift test fails); omit merges from the delete inverse.
- [ ] Commit `feat(sheets): merged areas grow, shrink and move with row and column edits`.

## T6 — clear formatting, custom number formats, size guards (G7a-BE)

**Files:** `ops.rs` (`Clear` arm), `content.rs`, `tests/g7a_polish.rs`.
- `clear` `formats`/`all` resets every style field incl. borders; it does **not** unmerge (Google behaviour).
- Custom `num_fmt`: ≤ 100 chars, no control characters; IronCalc gets it as today; an IronCalc-unparseable format
  shows the raw value (check what `model.rs` does today and keep it; add a test).
- [ ] **Red:** clear formats on a bordered merged area → no borders, merge kept; `num_fmt` 101 chars → 400;
      `"0.00\u0007"` → 400; `"#,##0.0,,\"M\""` → stored and the formatted text from IronCalc is returned. Run → red.
- [ ] Implement; full crate gate once; `rtk gain`.
- [ ] Commit `feat(sheets): clear formatting resets new styles; custom number format guard`.

---

## T7 — style rendering in the Glide fork (G7a-FE, after G1 T3 and G7a-BE T1)

**Files:** `frontend/src/components/sheets/grid/sheet/cellPaint.ts`, `grid/theme/sheetTheme.ts`,
`grid/sheet/SheetCellSource.ts` (styles + merges from snapshot/`changed`/`merges`), `grid/sheet/__tests__/`.
- Paint fill, text colour, font family/size, strike, vertical align, wrap/clip/overflow (overflow into empty right
  neighbours, as Google), borders by the top/left-wins rule (draw each edge once).
- [ ] **Red (vitest, canvas mock):** paint commands for a cell with fill + right border + strike; overflow text stops
      at the next non-empty cell; `clip` never overflows; both-sides border drawn once. Run → red.
- [ ] Implement. Mutations: draw both sides of a shared edge; overflow into a non-empty neighbour.
- [ ] Commit `feat(sheets): render fonts, colours, fills, wrap and borders`.

## T8 — merged cells: rendering, selection, navigation (G7a-FE)

**Files:** `grid/sheet/SheetTabGrid.tsx` (Glide `spans`/custom draw for merged areas), `grid/sheet/merges.ts`
(new: `ownerOf`, `expandSelection`, `step`), `grid/input/keymap.ts`, `shell/NameBox.tsx`, tests.
- Clicking any cell of a merge selects the whole area; arrows step over it; name box shows the top-left address;
  editing a merge edits its anchor; typing while a hidden cell is "active" is impossible by construction.
- [ ] **Red:** `merges.test.ts` (pure): `ownerOf`, `expandSelection` (a drag from A1 to C3 that touches B2:D4 grows
      to A1:D4), `step` right from A3 over B2:D4 lands on E3. `SheetTabGrid.keys.test.tsx`: ArrowRight from A3 → E3;
      name box shows `B2` when C3 is clicked. Run → red.
- [ ] Implement. Mutations: no selection growth; step into hidden cells.
- [ ] Commit `feat(sheets): merged cells render and select as one cell`.

## T9 — Format menu and toolbar groups (G7a-FE)

**Files:** `shell/menuModel.ts` (new actions), `shell/Toolbar.tsx`, `shell/format/{ColorPicker,BorderPicker,FontPicker,NumberFormatDialog}.tsx`,
tests.
- Format menu (Google order): Number ▸ (formats + Custom number format…), Text ▸ (Bold, Italic, Underline,
  Strikethrough), Alignment ▸ (Left/Center/Right, Top/Middle/Bottom), Wrapping ▸ (Overflow/Wrap/Clip), Font size ▸,
  Merge cells ▸ (Merge all / horizontally / vertically / Unmerge), Borders… , Clear formatting (Ctrl+\\).
- Toolbar adds: font ▾, size ▾, S (strike), text colour ▾, fill colour ▾, borders ▾, merge ▾, vertical align ▾,
  wrap ▾, paint format (one click = once, double click = sticky until Esc; uses `copy` mode `formats`).
- Colour picker: 10×6 palette + custom hex input (validated `#rrggbb`) + Reset; keyboard-navigable grid.
- Merge confirms first when hidden cells hold values: dialog "Merging keeps only the upper-left value." (Cancel /
  OK). Merge items disabled with tooltip on a single cell, on read-only, and (G3+) over a table/pivot
  (`object_overlap` from the server → toast with the server sentence until G3 adds client-side detection).
- [ ] **Red:** merge with values → confirm dialog, Cancel sends nothing, OK sends `merge`; custom hex typed char by
      char with `userEvent.type` (`#12g` invalid, `#12ab9f` valid); Borders ▸ Outer sends one `borders` op with
      preset `outer`; paint format double-click stays armed for two pastes, Esc disarms; read-only → all disabled;
      Ctrl+\\ sends `clear formats`. Run → red.
- [ ] Implement. Mutations: skip the confirm; send per-cell `format` ops instead of one `borders` op.
- [ ] Commit `feat(sheets): Format menu and toolbar for fonts, colours, borders and merge`.

## T10 — e2e, screenshots, docs (G7a-FE)

- [ ] Playwright `sheets-g7a-format-mock.spec.ts`: merge/unmerge with undo, borders outer + none, fill + text colour,
      wrap, paint format; real-stack `sheets-g7a-format-real.spec.ts` if the stack is up (else "not run").
- [ ] FE-TEST-4 gate once. Docs PR in `egret-data/docs` (Platform › Sheets › Formatting, en + vi) with screenshots.
- [ ] Commit `test(sheets): G7a formatting e2e and screenshots`.

---

## Kế hoạch dọn dẹp (cleanup)

| Task | Creates | Who cleans, when |
|---|---|---|
| T1–T6 | worktree `wt/r5g7a-be`, branches `feat/r5-sheets-g7a-be-*`; build output only in `/home/viethq/.cache/egret-target` | Egret Backend DS removes `/tmp/egret-backend-ds-g7a-*.log`, mutation scratch worktrees, any test container (`docker rm -vf`) at the end of each task; Lead removes the worktree + branch (`git worktree remove`, `git worktree prune`) right after each PR merges |
| T7–T10 | worktree `wt/r5g7a-fe`; `node_modules` symlinked to `wt/fe-nm-source` (no copy); `frontend/dist`, `test-results/`, `playwright-report/` | Frontend DS deletes `dist`, Playwright output and logs at the end of each task; Lead removes the worktree after merge |
| Docs PR | docs worktree (node_modules from `wt/qa-docs`) | Lead after merge |

Check `df -h /` before starting; under 200 GB free → tell Lead, do not start.
