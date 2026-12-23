# R5 Egret Sheets S2 — implementation plan (formulas, sheet tabs, copy/paste)

> For bots: follow this plan task by task with TDD (superpowers `test-driven-development`): write the test, run it
> and **paste the red output**, write the code, run it green, commit. Then `verification-before-completion`: claim
> done only with the command output in the report.

**Goal:** Excel formulas on data tabs (compiled to SQL) and sheet tabs (IronCalc), sheet tabs, copy/paste; exit
"function list published and tested".
**Spec:** `docs/en/specs/2026-12-22-r5-sheets-s2-design.md` (§ numbers below refer to it).
**Architecture:** `egret-sheets-formula` (parser, registry, data-tab compiler) + `egret-sheets` (doc, ops, IronCalc
model, lifting, routes) + frontend `components/sheets/{formula,grid,…}`.
**Tech:** Rust, `ironcalc_base` 0.9.1, Trino 483, Postgres, React 19 + vendored Glide fork, vitest, Playwright.

**Base:** S2 branches are cut from `main` once both S1 branches have merged. If S1 is still open when a task
starts, cut from `feat/r5-sheets-s1-fe` (it contains the backend tip) and rebase onto `main` when S1 lands. Worktree
per task: `wt/r5s2-<task>`, branch `feat/r5-sheets-s2-<task>`.

Rules for every task:
- TDD with the red output pasted; negative tests; the listed mutations **plus at least 2 of your own**, each run and
  reported killed/survived; `rtk gain`; report ends with "Đã dọn" and `df -h /`.
- QA (Egret QA) reviews each task in a new thread before the next task on the same files starts. DS bots: at most 2
  rework rounds, then the task moves to Sonnet.
- Edge cases named in a task are tests, not suggestions. Type into inputs with `userEvent.type` (char by char).
- One PR per task; one PR on CI at a time; B1 merges first.

Commands (only these forms):
- Cargo: `flock /tmp/egret-rust-build.lock systemd-run --user --scope -p MemoryMax=10G -p MemoryHigh=8G -- env DATABASE_URL=postgres://egret:egret@localhost:5432/egret_test CARGO_TARGET_DIR=/home/viethq/.cache/egret-target CARGO_BUILD_JOBS=6 cargo …`
- Node/vitest/playwright: `systemd-run --user --scope -p MemoryMax=8G -- …`; mutations `-p MemoryMax=4G` + `timeout 300`.
- Frontend gate (FE-TEST-4): `npm run lint`, `npx tsc -b`, `npm run test`, `npm run build`, plus touched bundle tests.
  Regenerate the client only with `npm run gen:api`.
- Backend gate: `cargo fmt --check`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo test -p <crate>`,
  `committed_openapi_json_is_current` when routes change.
- Wait while available RAM < 12 GB. Ports 4173–4175 and 4190 are off-limits. Only one Rust build at a time (the
  flock above enforces it).

---

## Wave plan and file ownership

| Wave | Backend | Frontend | Files that must not overlap |
|---|---|---|---|
| 0 | **B1** contract (DS) ‖ **B2** formula crate core (Sonnet) ‖ **B3** golden tooling (DS 2) | **F1** formula editor core (Sonnet) | B1: `egret-sheets/src/{dto.rs,routes*.rs}`, `openapi.json`, generated client. B2: `crates/egret-sheets-formula/src/**`. B3: `tools/sheets-golden/**`, `crates/egret-sheets-formula/tests/golden/**`. F1: `frontend/src/components/sheets/formula/**` |
| 1 | **B4** data-tab compiler (Sonnet, after B2) ‖ **B6** sheet store + model + basic ops (DS 2, after B1) | **F4** tab strip (DS, after B1) ‖ F1 cont. | B4: formula crate `compile_tab.rs, criteria.rs, lookup.rs, errors.rs`. B6: `egret-sheets/src/sheet/**`, `routes_cells.rs`, migration. F4: `TabStrip.tsx`, `doc/docOps.ts` (tab ops only) |
| 2 | **B5** wire calc columns (DS, after B1+B4) ‖ **B8** shifting ops + series (DS 2, after B6) | **F2** calc columns UI (DS, after F1+B1) ‖ **F3** sheet tab grid (Sonnet, after F1+B1) | B5: `egret-sheets/src/{tab.rs,doc.rs,index.rs,filters.rs,summary.rs,edge.rs,window.rs}`, `routes_formula.rs`. B8: `egret-sheets/src/sheet/{shift.rs,series.rs}`. F2: `ColumnMenu.tsx`, `chrome/FormulaBar.tsx`, `calc/**`. F3: `grid/sheet/**`, `chrome/FormatMenu.tsx` |
| 3 | **B7** lifting + per-viewer (Sonnet, after B5+B6) ‖ **B9** limits, settings, audit (DS, after B6) | **F5** clipboard + fill (DS, after F3; API from B1) | B7: `egret-sheets/src/sheet/lift.rs`. B9: `settings.rs`, `audit.rs`. F5: `grid/clipboard/**`, `grid/sheet/fill*.ts` |
| 4 | **E1** e2e (DS 2 + Frontend DS) | **F6** polish + screenshots (DS) ‖ **D1** docs (Frontend DS) | — |
| 5 | **L1** S2 report (Lead + QA) | | — |

Bot names: DS = Egret Backend DS / Egret Frontend DS, DS 2 = Egret Backend DS 2, Sonnet = Egret Backend / Egret
Frontend. Tasks marked Sonnet carry security, per-viewer rights, the compiler design or the editing core; per the
2026-12-15 rule they start on Sonnet. Until 2026-12-25 the DS bots run Claude Opus 5.5 (new threads only).

---

## B1 — contract first: DTOs, stubbed routes, OpenAPI frozen (Egret Backend DS)

**Files:** `crates/egret-sheets/src/dto.rs`, `crates/egret-sheets/src/routes.rs` (mount only),
`crates/egret-sheets/src/routes_workbook.rs` (move S1 handlers, no behaviour change),
`crates/egret-sheets/src/routes_formula.rs`, `crates/egret-sheets/src/routes_cells.rs` (stubs),
`crates/egret-sheets/tests/openapi_contract.rs`, `openapi.json`, `frontend/src/api/generated/**`.

- [ ] **Red:** extend `tests/openapi_contract.rs`: assert paths `GET /functions`, `POST /{id}/formula/check`,
      `POST /{id}/tabs/{tab}/cells`, `POST /{id}/tabs/{tab}/cells/read` exist with schemas `FunctionDoc,
      FormulaCheckRequest, FormulaCheckResponse, CalcColumn, SheetSnapshot, SheetCell, CellStyle, CellRange, CellOp,
      ApplyOpsRequest, ApplyOpsResponse`; `TabKind` enum contains `data` and `sheet`; `ColumnMeta` has `calc`,
      `formula`, `error`; `Cell` `e` variant has optional `m`; `FilterOp` has `is_error`; `cells` declares the
      `If-Match` header and responses 409/413/428/400. Run → red (paste).
- [ ] DTOs exactly as spec §5, §5.1, §6.3, §7.2. `CellOp` = `#[serde(tag = "op", rename_all = "snake_case")]` enum
      with one variant per §6.3 row. `SheetTab` gets `calculated: Vec<CalcColumn>` (`#[serde(default,
      skip_serializing_if = "Vec::is_empty")]`), `content: Option<String>`, and `source: Option<TabSource>`.
- [ ] Move S1 handlers to `routes_workbook.rs` (pure move: `git diff -M` shows a rename + small edits). New handlers
      return `501 not_implemented`. `routes.rs` keeps only `sheets_app()` and mounting.
- [ ] Regenerate `openapi.json` (`committed_openapi_json_is_current` green) and the frontend client
      (`npm run gen:api`). All S1 tests still green (`cargo test -p egret-sheets`).
- Edge cases (tests): serde round-trip of every `CellOp` variant from a hand-written JSON literal (not from the
      struct); an unknown `op` → `invalid_input` naming `ops[0].op`; an S1 doc without `calculated`/`content`
      parses and re-serialises byte-identical; `Cell::E { m: None }` serialises without `m`; `ApplyOpsRequest` with
      501 ops rejected by the validator.
- Mutations: make `source` required again (S1 docs with sheet tabs must fail → the sheet-tab doc test catches it);
      serialise `CellRange` fields as `row0` (contract test catches it).
- Done when: contract test green, S1 suite green, `openapi.json` + generated client in one commit.

## B2 — formula crate core: parser, AST, registry, row functions (Egret Backend)

**Files:** `crates/egret-sheets-formula/{Cargo.toml,src/lib.rs,src/ast.rs,src/parse.rs,src/registry.rs,
src/compile_row.rs,src/trino.rs,src/params.rs,src/errors.rs}`, `Cargo.toml` (workspace member),
`crates/egret-sheets-formula/tests/{registry.rs,compile_row.rs,injection.rs}`.
Port from `spike/r5-sheets-s0:crates/egret-sheets-formula/**` (read with `git show`), production quality: no
`TAB_ERROR_PREFIX`, no inlined literals.

- [ ] **Red:** `tests/registry.rs` — the registry has exactly the 64 names of spec §8 with the listed categories and
      paths; every entry has syntax, summary, ≥ 1 arg doc; `is_refused("WEBSERVICE")` etc. for every refused name in
      §8; lookups are case-insensitive. Run → red.
- [ ] **Red:** `tests/compile_row.rs` — golden SQL + params for operators and row functions on spec §4.2 rules:
      blank arithmetic/concat/comparison, `"3"+1`, `"a"+1` → `e` = `#VALUE!|bad_number|`, `1/0` → `#DIV/0!|div_zero|`,
      `IF` propagates only the taken branch's `e`, `IFERROR` clears `e`, `ROUND(-2.5,0) = -3`, `ROUND` ≥ 1e25 DOUBLE
      path. Each compiled column returns `CompiledColumn { v_sql, e_sql, ty, deps }`. Run → red.
- [ ] **Red:** `tests/injection.rs` — formulas with `'`, `"`, `;`, `--`, `/*`, `\`, `’`, a column named `select` or
      `a"b`: assert every user string appears only in `params`, identifiers only as `q_ident` output; proptest
      (256 cases) over random ASTs: the SQL parses with `sqlparser` (Trino/Generic dialect) and contains exactly one
      statement. Run → red.
- [ ] Implement: `parse(formula, ctx) -> Result<Ast, FormulaError>` on `ironcalc_base::expressions::parser`
      (`new_parser_english`), mapping structured refs `[@c]`, `[c]`, `T[c]` (spike `ast.rs`); limits 8,192 chars,
      depth 64, 2,000 nodes → `FormulaError::TooLarge`. `compile_row(ast, schema, now) -> CompiledColumn`.
- [ ] `FormulaError` → `(code, reason, arg)` table (spec §7.2 reasons) in `errors.rs`; `Display` gives the plain
      sentence; no engine text anywhere.
- [ ] Gate green; `cargo test -p egret-sheets-formula`.
- Edge cases: `=` alone → parse error with span; `=[@ Revenue ]` (spaces) resolves; unknown column → `#REF!`
      reason `unknown_column` naming it; unregistered function → `#NAME?` "Egret does not support FOO yet";
      `=SUM(` unterminated → error span at end; formula of 8,193 chars → `TooLarge`.
- Mutations: inline string literals instead of params (injection test must fail); drop `e` propagation in `IF`
      (golden fails); `ROUND` half-even.

## B3 — golden parity tooling and cases (Egret Backend DS 2)

**Files:** `tools/sheets-golden/{Dockerfile,recalc.sh,README.md,make_cases.py}`,
`crates/egret-sheets-formula/tests/golden/{cases.xlsx,cases.tsv,tab_cases.tsv,hand.tsv}`,
`crates/egret-sheets-formula/tests/support/{golden.rs,trino.rs}`, `crates/egret-sheets-formula/tests/coverage.rs`.

- [ ] Docker image `egret-sheets-golden` (Debian slim + `libreoffice-calc-nogui`, pinned version in the Dockerfile):
      `recalc.sh cases.xlsx` opens headless, recalculates, writes `cases.tsv` (`formula \t inputs-json \t expected
      cell JSON` like S0). No LibreOffice on the host; image removed in cleanup.
- [ ] `make_cases.py` (run with `python3 -I`) builds `cases.xlsx` from a readable `cases.src.tsv`: ≥ 8 cases per
      function per path in spec §8 (≥ 512), each function with blank, text-coercion, error-propagation and boundary
      cases; date cases include 1900-02-29 avoidance, month overflow, end of month; Vietnamese text
      (`"Hà Nội"`, combining marks) for text functions.
- [ ] `hand.tsv`: cases from Microsoft's function pages where LibreOffice is known to differ (mark `#hand`, cite the
      page URL in a column).
- [ ] **Red:** `tests/coverage.rs` — for every registry function and each of its paths, count golden cases ≥ 8;
      fails listing the missing ones. Run → red until cases exist (B2 registry may land after: the test reads the
      §8 list from `tests/golden/expected_functions.txt` until B2 merges, then switches to the registry — one-line
      change noted in the PR).
- [ ] Harness `support/golden.rs`: loads cases; `support/trino.rs`: runs compiled SQL on the demo Trino (env
      `EGRET_TRINO_URL`, skipped with a printed reason when unset, never silently passing).
- Edge cases: a case whose LibreOffice result is an error cell round-trips as `{"t":"e","v":"#N/A"}`; decimals keep
      exact text (`0.1+0.2` → `0.3` as Excel shows 15 significant digits); dates come out as serial + format.
- Mutations: drop one function's cases (coverage test fails naming it); flip a LibreOffice expected value (the
      IronCalc side in B6/Trino side in B4 must fail — verify once B2/B4 land and record in the PR).

## B4 — data-tab compiler: aggregates, criteria, lookups, DAG (Egret Backend, after B2)

**Files:** `crates/egret-sheets-formula/src/{compile_tab.rs,criteria.rs,lookup.rs,dag.rs}`,
`crates/egret-sheets-formula/tests/{compile_tab.rs,parity_trino.rs,parity_tab_trino.rs}`.

- [ ] **Red:** `tests/compile_tab.rs` — `compile_tab(&TabInput, Dialect::Trino) -> CompiledTab` (spec §4.3):
      golden SQL for (a) two calc columns with a dependency, (b) `SUM(Sales[Revenue])` → `sum(...) OVER ()`,
      (c) `SUMIFS` with literal criteria → grouped `LEFT JOIN`, (d) `SUMIFS` with a **row-dependent operator
      criterion** (`[@Threshold]` holding `">10"`) → `CASE` over operators + `LIKE` for wildcards, (e) `XLOOKUP` to
      another data tab with `row_number() = 1` on `__ord`, (f) `INDEX(T[c], MATCH(x, T[k], 0))`, (g) a cycle →
      both columns in `broken` with the "refers to itself through" message, (h) an unknown column → that column
      `broken`, the others compile. Run → red.
- [ ] **Red:** parity on Trino (`tests/parity_trino.rs`, `parity_tab_trino.rs`) over B3 goldens for every D-path
      function; 100% required. Run → red.
- [ ] Implement; sort key for a calc column = `(e IS NOT NULL, v)`; filter op `is_error`.
- [ ] Mixed result types (`IF(x,1,"a")`) → `FormulaError::Type` "Both results of IF must be numbers, or both text"
      (S2-12). Cross-database lookup → `Unsupported` "Lookups work between data tabs on the same database".
- [ ] Measure on the demo stack (1M-row seeded table) and record in the PR: first window with 10 calc columns;
      `count(*)` over a `SUMIFS` dynamic-criteria column. Extrapolate to 10M; if > 10 s, raise it with the Lead
      (spec §13 fallback).
- Edge cases: criteria `"<>"` (non-blank), `"="` (blank), `"~*"` literal star, case-insensitive `"EAST"`; lookup
      value blank; lookup table with duplicate keys returns the first by `__ord`; `TEXT` with an unsupported code →
      `#VALUE!` reason `unsupported_format`; `TODAY()` uses `NowContext`, not `current_date`.
- Mutations: criteria compare case-sensitively; lookup without `row_number() = 1` (duplicates multiply rows — test
      counts rows); cycle detection off (stack overflow must not happen: depth guard test).

## B5 — wire calculated columns into `egret-sheets` (Egret Backend DS, after B1 + B4)

**Files:** `crates/egret-sheets/src/{doc.rs,tab.rs,index.rs,filters.rs,summary.rs,edge.rs,window.rs,mask.rs,
routes_formula.rs}`, `crates/egret-sheets/tests/s2_calc_columns.rs`.

- [ ] **Red:** doc validation (spec §5 rules): calc on a sheet tab → `invalid_input` `tabs[1].calculated`; bad id;
      name clash with a source column (case-insensitive); 51 calc columns; sort/filter on a calc id accepted.
- [ ] **Red:** `open` returns `ColumnMeta` with `calc`, `formula`, `error` and `masked` derived per spec §6.5 (fake
      mask flags: dependency masked → `true`, unknown → `null`); window cells of a broken column are `#REF!`;
      `e` column → `Cell::E { v, m }` with the sentence table; summary/edge/count over a calc column use the compiled
      SQL (fake `QueryExecPort` records SQL and params); index cache key includes the compiled SQL hash.
- [ ] **Red:** PUT renaming a calc column `Net` → `Margin` rewrites `[@Net]` in other calc columns; renaming a data
      tab rewrites `Sales[...]` refs in calc columns of other tabs (sheet-tab content rewrite is B8).
- [ ] `GET /functions` from the registry; `POST /formula/check` (no engine call; spans from the parser).
- [ ] Gate; S1 suites green.
- Negative: Viewer grantee PUT adding a calc column → 403; `formula/check` on another workspace's id → 404;
      formula text with `'; DROP` → stays a param (assert recorded params).
- Mutations: skip masked propagation for transitive deps; leave calc SQL hash out of the index key (stale index
      test fails); pass engine error text into `m`.

## B6 — sheet tab storage, IronCalc model, basic ops, open (Egret Backend DS 2, after B1)

**Files:** `migrations/0304_sheets_s2.sql` (renumber at rebase), `crates/egret-sheets/src/sheet/{mod.rs,content.rs,
model.rs,ops.rs,cache.rs,whitelist.rs}`, `crates/egret-sheets/src/routes_cells.rs`, `crates/egret-sheets/src/store.rs`
(content refs + pruning only), `crates/egret-sheets/tests/s2_sheet_ops.rs`, `crates/egret-sheets-formula/tests/parity_sheet_ironcalc.rs`.

- [ ] **API check first (≤ 1 h):** confirm in `ironcalc_base` 0.9.1: `set_user_input`, `evaluate`,
      `get_cell_value_by_index` (raw), formatted text, `set_sheet_state` very-hidden, `insert_rows`,
      `delete_columns`, `extend_to`, `extend_copied_value`, `move_cell_value_to_area`. Missing one → stop and report.
- [ ] **Red:** content canonicalisation: same content with keys/cells in different order → same sha256; style dedupe;
      PUT creating a sheet tab without `content` gets the empty hash; a client-sent `content` is ignored.
- [ ] **Red:** ops `set`, `set_range`, `clear`, `format`, `resize`, `freeze` (others in B8): changed cells include
      dependents across sheet tabs (`Inputs!B2` changes `Summary!C3`); `inverse` restores byte-identical content
      (property test: random op sequences then inverses → original hash); `If-Match` stale → 409, missing → 428;
      coalescing within 60 s same user keeps the version, other user → new version; pruning deletes orphan
      `tab_contents` rows only.
- [ ] **Red:** whitelist: `=WEBSERVICE("x")`, `=INDIRECT("A1")`, `=CELL("filename")`, `=FILTER(A:A,B:B)` →
      `#NAME?` with "Egret does not support … yet" even though IronCalc knows some; `=__x!A1` → `#REF!`.
- [ ] **Red:** IronCalc parity: every S-path golden case of B3 evaluates equal (`parity_sheet_ironcalc.rs`).
- [ ] `open` for a sheet tab returns `SheetSnapshot` (≤ 50,000 cells by row, `truncated`), `cells/read` by range.
      Model cache LRU keyed `(workbook, rev, viewer, session)` with a byte cap; eviction test.
- [ ] Limits: 200,000 cells → `413 sheet_too_large` with counts; 100,000 cells per request; 5 s eval → 503.
- Negative: Viewer grantee `cells` → 403; session of another viewer → 403; tab key of a data tab → `400 invalid_op`
      "This is a data tab"; op index reported on failure.
- Mutations: store evaluated values in content (a test greps content for a value); cache key without viewer;
      inverse of `format` forgets `null` resets.

## B7 — lifting data-tab references in sheet formulas, per viewer (Egret Backend, after B5 + B6)

**Files:** `crates/egret-sheets/src/sheet/lift.rs`, `crates/egret-sheets/src/session.rs` (pins for referenced data
tabs), `crates/egret-sheets/tests/s2_lift.rs`, integration test on the demo stack `tests/s2_lift_live.rs`.

- [ ] **Red (fake engine):** spec §6.4 steps 1–5: rewrite to `__x` cells; one query per data tab per round with
      ≤ 200 expressions (201 → two queries); criteria from a cell that itself depends on a lifted value → second
      round; 5 nested levels → `#N/A` reason `too_many_rounds`; bare `Sales[Revenue]` → `#VALUE!` with the spec
      sentence; the data tab's own UI filters are **not** applied, its row filters are (engine).
- [ ] **Red (per viewer):** viewers A and B get different fake engine answers → each `open` shows their own value;
      after both opened, A's model/lifted cache never serves B (key test); nothing lifted is written to Postgres
      (query `sheets.*` for the value); session pins include every referenced data tab's snapshot.
- [ ] **Live:** on the demo stack with two users and different row filters, `=SUMIFS(Sales[amount], Sales[region],
      "north")` differs and equals the direct `SELECT sum(...)` as each user.
- [ ] Measure: 100 lifted `SUMIFS` over the 1M-row table (record; extrapolate to 10M; target < 5 s).
- Negative: lookup to a data tab on another database → `#VALUE!` plain sentence; data tab the viewer cannot read →
      the cell shows `#REF!` "You do not have access to sales.orders", the rest of the sheet evaluates.
- Mutations: run lifted SQL as the owner instead of the viewer (two-viewer test fails); cache lifted results per
      workbook not per viewer; drop the round limit (test must time out at 5 s → 503, not hang).

## B8 — reference-shifting ops and fill series (Egret Backend DS 2, after B6)

**Files:** `crates/egret-sheets/src/sheet/{shift.rs,series.rs}`, `crates/egret-sheets/src/sheet/ops.rs` (new arms),
`crates/egret-sheets/tests/s2_shift_ops.rs`.

- [ ] **Red:** `copy` (all/values/formulas) shifts relative refs, keeps `$` parts, dst larger than src repeats;
      `set_all` (Ctrl+Enter) adjusts from the top-left; `move` rewrites dependents to the new place and leaves the
      source empty; `insert_rows/cols` shift refs; `delete_rows/cols` turn refs into `#REF!`; tab rename (PUT)
      rewrites `'Old name'!A1` in all sheet contents (new hashes) and `Old[...]` data-tab refs; each op's `inverse`
      restores the original hash.
- [ ] **Red:** series (`fill` with `series` and auto rules): `1` alone copies, Ctrl (`series: true`) → +1; `1,3` →
      5,7; dates by day; `Mon` → Tue…Sun→Mon; `January`/`Jan`; `Item1` → `Item2`; `Q1` → … `Q4` → `Q1`; formulas
      copied with relative shift; dragging back inside clears (dst inside src → `clear`).
- Edge cases: shift past column ZZ or row 100,000 → `#REF!` like Excel past its edge; copy across sheet tabs keeps
      `Other!A1` absolute tab part; mixed `$A1` / `A$1`.
- Mutations: series wraps `Q4` → `Q5`; `move` without dependent rewrite; inverse of `delete_rows` omits styles.

## B9 — limits, settings, audit (Egret Backend DS, after B6)

**Files:** `crates/egret-sheets/src/{settings.rs,audit.rs}`, `crates/egret-sheets/tests/s2_settings_audit.rs`.

- [ ] **Red:** settings of spec §7.4 validated (positive ints, upper bounds; `paste_from_data` enum) and enforced
      (`max_cells`, `max_calc_columns`, `max_sheet_rows`); `sheets.paste_from_data = block` → ops carrying
      `from_data_tab: true` return `403 paste_blocked` "Your admin does not allow pasting data-tab values into
      sheet tabs; use SUMIFS or XLOOKUP instead".
- [ ] **Red:** audit `sheet.update` for ops with version, op count, `cells_touched`; `sheet.paste` with cell count when
      `from_data_tab`; no cell value or input text in any audit row (assert on the JSON).
- Mutations: `max_cells` off by one; audit includes inputs.

---

## F1 — formula editor core (Egret Frontend)

**Files:** `frontend/src/components/sheets/formula/{tokenize.ts,pointMode.ts,editorState.ts,FormulaEditor.tsx,
Autocomplete.tsx,ArgTooltip.tsx,refColors.ts,f4.ts}` + tests beside them. Port `pointMode.ts` and its 56 cases
from `spike/r5-sheets-s0:spikes/r5-sheets/grid/src/input/pointMode.ts` (read with `git show`).

- [ ] **Red:** `tokenize.test.ts` — refs (`A1`, `$A$1`, `A1:C9`, `A:A`, `Inputs!B2`, `'Q1 plan'!B2`, `[@Net]`,
      `Sales[Revenue]`, `'Sales 2026'[Unit price]`), strings with `""`, numbers `1e5`, `%`, functions; spans exact.
- [ ] **Red:** `pointMode.test.ts` (ported) + data-tab cases: after `=`/operator/`(`/`,` arrows insert a ref; on a data
      tab a header click inserts `[@Col]`, another tab's header inserts `Tab[Col]`; Shift+Arrow extends to a range;
      F2 toggles Edit/Point.
- [ ] **Red:** `f4.test.ts` — F4 cycles `A1 → $A$1 → A$1 → $A1 → A1` on the ref under the caret, also inside ranges.
- [ ] **Red:** `FormulaEditor.test.tsx` (RTL, `userEvent.type`): typing `=vl` shows `VLOOKUP` first; Tab inserts
      `VLOOKUP(`; tooltip bolds the current argument as commas are typed; Esc closes the list first, then cancels;
      check request debounced 250 ms (fake timers; MSW handler on the generated client) underlines the error span;
      Vietnamese IME composition does not trigger autocomplete mid-composition.
- [ ] Ref colours: 8-colour palette, same order as the S0 visual backlog item; exposes `refs[]` for the grid to draw
      borders.
- Gates: FE-TEST-4. No route changes.
- Mutations: autocomplete on composition events; F4 skips `A$1`.

## F2 — calculated columns on data tabs (Egret Frontend DS, after F1 + B1)

**Files:** `frontend/src/components/sheets/calc/{AddCalcColumn.tsx,calcOps.ts,BrokenFormulas.tsx}`,
`ColumnMenu.tsx`, `chrome/FormulaBar.tsx`, `doc/docOps.ts` (calc ops), `grid/SheetGrid.tsx` (error tooltip only).

- [ ] **Red:** column menu "Add calculated column" adds `{ id: c_*, name, formula }` to the doc and to `order` after
      the clicked column; selecting a calc header puts its formula in the formula bar; Enter saves (autosave path,
      then re-open session as S1); undo/redo covers add/edit/rename/delete.
- [ ] **Red:** error cell tooltip = `m` + " in row 1,204" (row formatted with the user's locale); broken columns list
      with Fix focusing the formula bar; a calc column with `masked: true` shows the masked header mark.
- [ ] **Red:** sort/filter menu on a calc column works like a source column; filter "Is error" present only for calc
      columns.
- Mutations: new calc column not added to `order`; tooltip shows the raw `e` code without `m`.

## F3 — sheet tab grid and editing (Egret Frontend, after F1 + B1)

**Files:** `frontend/src/components/sheets/grid/sheet/{SheetCellSource.ts,useSheetOps.ts,editKeys.ts,
HeaderMenus.tsx}`, `frontend/src/components/sheets/chrome/FormatMenu.tsx`, `doc/docHistory.ts` (mixed undo stack).

- [ ] **Red:** `SheetCellSource` implements `CellSource` over `SheetSnapshot` + `cells/read` for `truncated`; merges
      `ApplyOpsResponse.changed`; `reload: true` re-opens.
- [ ] **Red:** edit keys (frontend research §2.2): type-to-replace keeps the first char (incl. Unikey
      Backspace+char), Enter/Shift+Enter/Tab/Shift+Tab, Tab-Tab-Enter returns to the start column, Esc cancels,
      Alt+Enter newline, Ctrl+Enter → `set_all`, Delete → `clear contents` over the selection, Backspace clears the
      active cell and enters edit mode.
- [ ] **Red:** `useSheetOps` sends ops with `If-Match: rev`, shows the typed text at once and the value on response,
      queues ops while one is in flight (order kept), `409` → reload prompt keeping the unsent ops as "Unsaved copy"
      (S1 pattern); undo/redo applies `inverse`/redo ops; one paste/fill = one step; 100 steps.
- [ ] **Red:** formats: Ctrl+Shift+1…6, Ctrl+B/I/U, Format menu with custom code input → `format` op; header menus
      insert/delete rows/cols, resize (drag + double-click autofit over loaded cells), hide (width 0), freeze.
- [ ] Coloured reference borders from F1 drawn on the grid while editing.
- Mutations: ops sent in parallel (order test fails); Tab-Tab-Enter returns to column A instead of start column.

## F4 — tab strip for two kinds (Egret Frontend DS, after B1)

**Files:** `frontend/src/components/sheets/TabStrip.tsx`, `doc/docOps.ts` (tab ops only).

- [ ] **Red:** + menu (New sheet tab → `kind: "sheet"` without content; New data tab → S1 source dialog); double-click
      rename (validation of spec §4.1 names: 31 chars, forbidden chars, `__` prefix, case-insensitive duplicates,
      message in plain words); drag reorder; duplicate; delete with confirm; Ctrl+PgDn/PgUp and Alt+Down/Up switch
      tabs; tab kind icon (table vs grid).
- Mutations: duplicate-name check case-sensitive; Alt+Down not bound.

## F5 — clipboard and fill handle in sheet tabs (Egret Frontend DS, after F3)

**Files:** `frontend/src/components/sheets/grid/clipboard/{pasteParse.ts,egretAttrs.ts,copySelection.ts}`,
`grid/sheet/{fillHandle.ts,marquee.ts}`; fixtures in `grid/clipboard/__fixtures__/` (reuse the S0 44 fixtures).

- [ ] **Red:** paste parse order: Egret `data-egret-*` (same workspace → `copy` op with src range) → Excel `x:num` +
      `mso-number-format` → Google `data-sheets-value`/`data-sheets-numberformat` → TSV; numbers/dates/Vietnamese
      text intact for every fixture; one cell into a larger selection fills it; Ctrl+Shift+V → values only;
      paste larger than 100,000 cells → plain message, nothing sent.
- [ ] **Red:** copy out: text cells starting with `= + - @` (and `\t`, `\r`) carry `x:str` and
      `mso-number-format:"\@"` in HTML; TSV unchanged; Egret attrs contain inputs (formulas) and the source range.
- [ ] **Red:** Ctrl+X marquee → paste sends `move`, marquee ends after one paste; Esc clears marquee; copy marquee
      stays for repeated pastes.
- [ ] **Red:** fill handle drag in four directions → `fill`; Ctrl+drag → `series: true`; double-click fills down to
      the end of the adjacent column's data; Ctrl+D / Ctrl+R → `fill`.
- [ ] Paste from a data tab into a sheet tab sets `from_data_tab: true`, shows the one-time notice (decision O2),
      handles `403 paste_blocked`.
- Mutations: HTML copy without `x:str` for `=`-text; Egret attrs trusted from another workspace (must fall back to
      values).

## F6 — visual polish and screenshots (Egret Frontend DS, after F2–F5)

- [ ] Autocomplete list, argument tooltip, error tooltip, coloured refs, fill handle, marquee, tab strip +, Format
      menu to the S1 visual bar; dark mode tokens from `cssTokens.ts`.
- [ ] Screenshots light/dark × 100/125: data tab with calc columns + formula bar, autocomplete open, sheet tab with
      a SUMIFS summary, error tooltip, fill handle drag, paste notice. Lead adds the Google Sheets side-by-side.

---

## E1 — e2e (Egret Backend DS 2 seeds, Egret Frontend DS writes Playwright; after B7, B8, F5)

**Files:** `frontend/e2e/sheets-s2-*.spec.ts`, seed script reused from S1 E1 (`test/r5-sheets-e1-seed`).

- [ ] Two users with different row filters + one masked column (reuse S1 seed): shared workbook with a data tab
      (calc column over the masked column) and a sheet tab `=SUMIFS(Sales[amount], Sales[region], A2)`: each user
      sees their own total (equal to a direct SQL count), masked/NULL in the calc column, never the clear value.
- [ ] Paste Excel and Google fixtures into a sheet tab (clipboard via `page.evaluate` dispatching a paste event with
      the fixture HTML): values and formats right; copy inside Egret → paste shifts refs.
- [ ] Type formulas char by char (`=SUM(` + arrow keys point mode); autocomplete; undo/redo; close and reopen →
      everything older than 2 s kept.
- [ ] After the run: query `sheets.*` and assert no evaluated value of the e2e appears (spec §10).
- Teardown removes seeded users, policies and tables (S1 E1 teardown).

## D1 — docs in `egret-data/docs` (Egret Frontend DS, with F6)

**Files (docs repo, worktree `wt/r5-sheets-s2`):** `platform/explore/sheets/formulas.md`,
`platform/explore/sheets/sheet-tabs.md` (editing, formats, fill, copy/paste), `platform/explore/sheets/functions.md`
(generated, spec §8.3), `platform/explore/sheets/settings.md` (new keys), `platform/reference/permissions.md` (no new
permission; paste rule), `platform/reference/rest-api/sheets.md` (`scripts/gen-api-reference.mjs`),
`platform/known-limitations.md` (mixed types, D-path TEXT codes, server recalc), Vietnamese pages under
`i18n/vi/...` per the vi docs rule, screenshots from F6 in `static/img/platform/sheets/`.

- [ ] Page per role: biz user (sheet tabs, copy/paste), DA (calculated columns, SUMIFS over data tabs), DG (per-viewer
      values, masks, paste rule, audit), admin (settings).
- [ ] `npm run build` in the docs repo green; links checked.

## L1 — S2 report (Lead, Egret QA)

- [ ] Measure spec §11 (demo stack; 100M checks on the spike engine if still present, else a 10M-row seeded table);
      parity numbers; Google Sheets side-by-side; report `docs/en/reviews/2026-12-xx-r5-sheets-s2-report.md`;
      PO sign-off (polish checklist 8 groups).

---

## Kế hoạch dọn dẹp (cleanup plan)

| Created by | What | Who cleans, when |
|---|---|---|
| Every task | worktree `wt/r5s2-<task>` and branch `feat/r5-sheets-s2-<task>` | Lead after the PR merges: `git worktree remove`, `git worktree prune`, `git branch -D` |
| B-tasks | build output | only `/home/viethq/.cache/egret-target` (never a `target/` in the worktree); Lead prunes `debug/build/*` and `incremental/` hashes older than 2 days at the end of S2 |
| B3 | Docker image `egret-sheets-golden`, recalculation temp dirs | B3 bot after committing goldens: `docker image rm egret-sheets-golden`, temp dirs in the scratchpad deleted; anyone regenerating goldens later rebuilds it and removes it again |
| B4, B7 | 1M-row seeded table reuse (S1), any extra test tables `iceberg.s2_*` | the bot drops `iceberg.s2_*` at the end of its task; the S1 seed stays until E1 teardown |
| F-tasks | worktree `frontend/node_modules`, Playwright traces, vitest coverage | bot at the end of each task (traces to the scratchpad); Lead deletes `node_modules` with the worktree. No symlink to another worktree's `node_modules` |
| E1 | seeded users, row filters, masks, tables | E1 teardown; Lead runs `just demo-reset` if the owner is done with the demo |
| D1 | docs worktree `docs/wt/r5-sheets-s2`, its `node_modules`, `build/` | Lead after the docs PR merges |
| L1 | spike engine and `iceberg.spike_r5` if still present; `/tmp/egret-lead-share/r5-s2/` | Lead after the S2 report merges |
| End of S2 | worktrees already in main, CI runners/volumes stopped, dind1 images | Lead: `docker exec egret-runners-dind1-1 docker image prune -af --filter until=72h` and `builder prune -af` |

Every bot report ends with "Đã dọn" and `df -h /`. The Lead checks `df -h /` before each assignment; under 200 GB free,
clean first.
