# R5 Egret Sheets — S0 spike report

Date: 2026-12-22. Spec: `docs/en/specs/2026-12-21-r5-sheets-s0-design.md`. Plan: `docs/en/plans/2026-12-21-r5-sheets-s0.md`.
Spike branch: `spike/r5-sheets-s0` (local only, head `e4dfebfbc`). Raw results live on that branch under
`spikes/r5-sheets/results/` (`tables.md`, `backend.md`, `formula.md`, `grid.md`).

Every task was reviewed by Egret QA in its own thread; the last review of each task was APPROVED with no S1–S3 open.

## Verdict

**Go.** Every §6 target passes or is measured as required. The decision gate (§6, FE research §7.10) is not
triggered: scroll, typing and StrictMode all pass on the vendored Glide fork, so D5 stands (Glide fork + Egret Excel
layer). No week on Univer's renderer and no IronCalc-UI fallback is needed.

Two targets pass only with a change found during S0 (bounded expanded-OR seek, Task 3b). S1 must build on that SQL
shape, not on the row-value form from §4.

## §6 targets

Engine: Trino 483, single coordinator, 8 GB heap, Iceberg via the embedded lakekeeper REST catalog on rustfs.
Table `iceberg.spike_r5.lineitem_100m` (100,000,000 rows, 8 files, 2.14 GiB). Times are wall-clock medians of 3 runs
unless stated.

| Target | Pass line | Measured | Result |
|---|---|---|---|
| First screen, no sort, 100M rows | < 2 s cold, median of 3 | 95 ms (max 105 ms) | Pass |
| Boundary index build, natural key | measured; size < 2 MB | 20.9 s build, 2.10 GB peak heap; 10,000 entries (~240 KB as 3 × bigint) | Pass |
| Jump to row 1 / 50,000,000 / 99,999,801 | < 2 s warm; exact landing | Row-value seek: 2.51 / 2.86 / 1.55 s (miss). Bounded expanded-OR seek (Task 3b): 116 / 230 / 95 ms, max 288 ms; all landings exact | Pass (with Task 3b) |
| Sort by non-unique column + tie-breaker | report only; progress < 60 s | `l_shipdate DESC, l_orderkey, l_linenumber`: index 134.9 s, 2.50 GB; bounded jump to 50M 1.51 s, exact | Measured; over 60 s (see S1 changes) |
| Snapshot pin | pinned window identical after 1,000 inserts; live count changed | Pinned window identical; live count +1,000; live window differs; rows removed afterwards | Pass |
| Tie-breaker on a table without a key | which hidden column works, or "Parquet fallback needed" | Trino 483 exposes only `$path`, `$file_modified_time`, `$partition` (no row position). `events_nokey` has 46 fully duplicate rows even with them, and both change under `OPTIMIZE` | No hidden column works. Display: `ORDER BY` all columns. Edit/delete: needs a key or a Parquet row-position fallback |
| Ctrl+Down edge; whole-column Sum | p95 < 500 ms / < 3 s | Edge: row-value 1.86 s p95 (miss); bounded probe p95 428 ms (re-laid copy 114 ms). `sum(l_extendedprice)` 617 ms; `count(l_comment)` 1.29 s | Pass (with Task 3b) |
| Compiler | 15 functions, ≥ 150 golden, 100% Trino parity | 15 functions, 286 golden cases (17 hand-checked, 7 marked "IronCalc differs"), parity 286/286; tab-query golden 49/49 | Pass |
| Grid scroll | p95 frame < 16.7 ms Chromium; FF/WebKit measured | Chromium 100%/125%: p95 16.7 ms, 0% dropped (rAF quantised to 16.6–16.8). Firefox 17.08 ms (headless tick). WebKit 17.0 ms at 100%, 35 ms at 125% | Pass (Chromium); FF/WebKit measured |
| Go to row 99,999,999; 10 random jumps | exact; zero drift | Exact on 3 browsers; 10/10 jumps exact; back to row 0 gives `scrollTop` 0; drag-to-end reaches the last row | Pass |
| Typing, StrictMode, 30 ms/key | 20/20 exact incl. Vietnamese and CJK; Unikey sequence keeps the cell | 140/140 exact (20 strings × 3 browsers × input methods + Chromium CDP IME); Unikey "Backspace + character" kept the cell over 20 repeats | Pass |
| Clipboard | 40 fixtures round-trip | 44 fixtures (23 Excel, 10 Google Sheets, 5 LibreOffice, 6 TSV), 74 unit tests, incl. real CF_HTML | Pass |
| Point mode | 30-case script matches Excel | 56 unit cases (§2.2 rows plus strings, sheet-qualified refs, IME, modifiers, bounds) + 20 e2e × 3 browsers on IronCalc WASM; Firefox 5 × 20 green after the focus fix | Pass |

## Findings that change S1

1. **Seek SQL.** Trino keeps `(a, b) > (x, y)` as a per-row `ROW` comparison and does not use Iceberg `sorted_by`,
   so every jump scans 100M rows. S1 uses the bounded expanded-OR form from Task 3b
   (`a > x OR (a = x AND b > y)` plus an upper bound from the next index entry).
2. **Table layout.** The Task 1 table's `sorted_by` is metadata only; files overlap the whole key range. A clustered
   rewrite made jumps ~2.6× and Ctrl+Down ~3.8× faster. S1 recommends `OPTIMIZE`/sorted writes for tables opened
   in Sheets and shows a hint when file stats cannot prune.
3. **Sorted views.** A sort index on a non-unique column takes 135 s at 100M rows. S1 needs: a progress line,
   cancel, caching of the index per snapshot, and the first screen served before the index is ready.
4. **Tables without a key.** Display is fine with `ORDER BY` all columns. Editing such a table needs a declared key;
   S1 makes data tabs on keyless tables read-only until one is set.
5. **Cancel.** `DELETE /v1/query/{id}` sent while the query is QUEUED is silently dropped. S1 retries until the query
   is RUNNING or FAILED.
6. **Clipboard (must-fix).** Copy across several tables needs one global cell budget, a multi-table test, and a
   100,000 / 100,001 ragged-table boundary test.
7. **IronCalc 0.9.1 limits.** The WASM API returns only formatted values (no raw decimals); dates come back as
   formatted numbers. Copying `wasm_bg.wasm` (2.09 MB) into the production build is unverified. S1 adds a build test
   and a raw-value accessor (upstream request or patch).
8. **Focus.** The sheet-mode Firefox first-key loss came from Glide refocusing its canvas via
   `requestAnimationFrame` while the input sink refocused with `setTimeout(0)`. The fix refocuses synchronously on
   `focusin`. In the product the listener must be scoped to the grid container (or paused while a dialog/menu is
   open), because a document-level listener would steal focus from any non-form focusable element.
9. **Performance thresholds.** The 4× CPU-throttle fling test allows one 70 ms long task: the measured 53 ms task is
   Glide's 200 ms-debounced dev accessibility-tree rebuild after scrolling stops (confirmed by disabling it). S1
   re-measures on a production build and tightens the threshold.

## "Looks as good as Google Sheets" (spec §6.2) — status

Done in S0: 21 px rows, light grey gridlines, A/B/C headers with field names and type icons, one accent on the active
column, row-number gutter, formula bar and name box, numbers/dates right-aligned, timestamps shown whole, dark mode;
screenshots at 100% and 125%, light and dark.

Open, carried to the S1 visual backlog:
- Side-by-side comparison with Google Sheets (needs a signed-in account; owner sign-off).
- A distinct colour and border per pointed reference, and coloured references inside the editor.
- Editor alignment while editing numbers.
- `l_comment` column ≥ 130 px; header labels like `l_extendedp…` (ellipsis with tooltip today).
- Fit test reads only row 0 and measures with the same function that truncates; add a pixel check on more rows.

## Spike housekeeping (not decision-relevant)

- The Glide fork needs a `PATCHES.md` listing each vendor change.
- The worker-terminate test counts calls through a global wrapper; S1 should wrap the `Worker` constructor instead.
- Firefox and WebKit headless expose no `longtask` entries; long tasks are measured on Chromium only.

## Next steps

1. Owner approves this report (go with D5).
2. Lead writes the S1 spec and plan (OpenAPI contract first) with the changes above.
3. Cleanup per the plan: drop schema `iceberg.spike_r5` and its catalog/override, remove worktree `wt/r5-sheets-s0`
   and branch `spike/r5-sheets-s0`, delete `/tmp/egret-lead-share/fe-research/` and `/tmp/egret-lead-share/r5-s0/`.
