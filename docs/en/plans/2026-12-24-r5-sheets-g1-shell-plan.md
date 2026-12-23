# R5 Egret Sheets G1 — spreadsheet shell on today's model (frontend only)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or
> superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.
> TDD (superpowers `test-driven-development`): write the test, run it and **paste the red output**, write the code,
> run it green, commit. Then `verification-before-completion`: claim done only with the command output in the report.

**Goal:** The workbook page looks and works like a spreadsheet (Google Sheets layout), on today's document model:
menu bar, one-row toolbar, editable name box, one formula bar, sheet tabs at the bottom, a status bar for every tab,
and one right side panel that hosts Version history, Columns, and the pivot and chart editors. No backend change.
**Architecture:** `routes/explore/SheetView.tsx` is split into a `WorkbookShell` (layout) plus hooks that keep today's
logic. New components live in `frontend/src/components/sheets/shell/`. One action table (`menuModel.ts`) drives the
menu bar, toolbar and shortcut hints, so an action is defined once. Tab kinds (data, sheet, pivot, chart) stay; the
shell renders today's pane for the active tab kind in a `WorkbookGrid` slot that leaves room for G3's `ObjectLayer`.
**Tech Stack:** React 19, TypeScript, TanStack Query, shadcn primitives in `components/ui` (`dropdown-menu`,
`tooltip`, `popover`), vendored Glide fork (`@glide-grid`), vitest + Testing Library, Playwright.
**Spec:** `docs/en/specs/2026-12-23-r5-sheets-grid-first-ui.md` §4.1, §5.4, §7, §8 (G1). Approved look: the G0 mock
(owner sign-off 2026-12-23 23:16). Inventory: Egret Frontend's G1 inventory (component fates, tests at risk) — its
§4 split is the task list below.

**Base:** branch `feat/r5-sheets-g1-shell` from `origin/main`, worktree `/home/viethq/Documents/egret-data/wt/r5g1-shell`.
`node_modules`: symlink to the shared `wt/fe-nm-source/frontend/node_modules` (never `npm ci` in the worktree, never
point at a worktree that will be removed). One PR for G1 (5 commits, T1–T5) plus T6 in the same PR; docs PR in
`egret-data/docs` with refreshed screenshots.

## Global Constraints

- **Frontend only.** No change under `crates/`, no `openapi.json` change, no `npm run gen:api` diff. If a task seems to
  need an API change, stop and report.
- Rules: `docs/en/frontend-rules.md` (MUST rules) and `frontend/AGENTS.md`. Never add a file to
  `eslint-rules/legacy.js`. No prettier.
- Strings are English literals (no i18n library in `frontend/src`; same as the rest of the app).
- **Menu set (spec D7):** File, Edit, View, Insert, Format, Data, Help, labels and order as in the G0 mock
  (`MENUS` object). Items whose feature is not built yet are **not rendered** (no dead items), except the S4 slots
  in T3, which render disabled with a tooltip.
- **Shortcuts in G1:** hints are shown next to every item; only shortcuts that already work today are bound
  (Ctrl+Z, Ctrl+Y / Ctrl+Shift+Z, Ctrl+C/X/V, Ctrl+B/I/U, Delete). Alt-key sequences and new bindings are G6.
  A menu shortcut never steals a key from the grid `FocusSink`/`keymap.ts` while a cell editor is open.
- **One undo story:** keep today's `undoAny`/`redoAny` (doc undo + sheet undo). Edit > Undo and the toolbar call the
  same function. A single stack is G2+.
- **a11y:** `role="menubar"` with roving tabindex (Left/Right across menus, Down opens, Esc closes and returns focus
  to the menu button), `role="toolbar"` with roving tabindex and `aria-pressed` on toggles, side panel
  `role="complementary"` with `aria-label`, name box `aria-label="Name box"`, formula bar `aria-label="Formula bar"`.
  A polite live region announces the active cell (`"B5, 1200"`) on selection change, debounced 150 ms.
- Read-only viewers (no write permission, `lib/sheetPermissions.ts`): every write item and toolbar button is
  disabled (not hidden), with the tooltip "You can view this workbook but not edit it".
- **Bundle:** the shell adds no new dependency. Add `scripts/assert-sheets-lazy.mjs` + `test:bundle:sheets`:
  the Sheets route chunk is lazy (not in the entry chunk) and `xlsx`/`monaco` are not pulled into it.
- **Not in G1:** fonts, colours, borders, merge (G7a-FE), zoom, freeze from View (G6), connected-table objects (G3),
  pivot into cells (G4), floating charts (G5), find and replace (G6).

## Review Focus

1. **A former header action disappears.** Every action of today's header (Undo, Redo, Refresh data, Columns, Insert
   pivot, Insert chart, Version history, Move to trash, workbook rename) is reachable by role and name after T3 →
   `MenuBar.test.tsx` (`every_former_header_action_is_reachable`).
2. **Typing in a cell while a menu shortcut matches** (Ctrl+B inside the cell editor) bolds nothing and inserts
   nothing twice → T3 (`shortcut_does_not_fire_while_editing`).
3. **Name box jumps outside the grid** (`ZZZ1`, `A100001`) → error state, selection unchanged; `Sheet 2!C3` with a
   space-quoted name `'Sheet 2'!C3` switches tab → T4.
4. **Pivot editor moved to the side panel still edits the same doc**: dragging a field to Rows dispatches the same
   `pivotOps` update as before; closing the panel keeps the result → T5.
5. **Read-only viewer**: all write items disabled in menus and toolbar, name box and formula bar still navigate →
   T3/T4.

Rules for every task:
- TDD with the red output pasted; negative tests; the listed mutations **plus at least 2 of your own**, each run and
  reported killed/survived; `rtk gain`; report ends with "Đã dọn" and `df -h /`.
- Type into inputs with `userEvent.type` (char by char), never `fireEvent.change` of a whole value.
- Check every caller and parent of a component you change (`codegraph callers`), not only the component.
- QA (Egret QA) reviews the PR in a new thread.

Commands (only these forms):
- Node/vitest/playwright: `flock /tmp/egret-node-test.lock systemd-run --user --scope -q -p MemoryMax=6G -p MemoryHigh=5G -- …`
  (mutations: same wrapper + `timeout 300`). Output to `/tmp/egret-frontend-g1-<step>.log`; read `tail -60` or
  `grep -E "FAIL|Error|✗"`.
- TDD loop: `npx vitest run <file>` only. Full gate once at the end.
- Gate (FE-TEST-4): `npm run lint`, `npx tsc -b`, `npm run test`, `npm run build`, `npm run test:bundle`,
  `npm run test:bundle:xlsx`, `npm run test:bundle:monaco`, `npm run test:bundle:sheets` (new).
- Playwright: only the Sheets specs listed in T6, mock mode; ports 4173–4175 and 4190 are off-limits.
- Wait while available RAM < 12 GB (`free -g`).

---

## File ownership

| Task | Files |
|---|---|
| T1 | `components/sheets/shell/{SidePanel.tsx,panels.ts}`, `shell/__tests__/SidePanel.test.tsx`, `SheetView.tsx` (panel wiring only), `VersionHistory.tsx`, `ColumnsPanel.tsx` (container only) |
| T2 | `TabStrip.tsx`, `chrome/StatusBar.tsx`, `SheetView.tsx` (layout order), `__tests__/TabStrip.test.tsx`, `chrome/__tests__/StatusBar.test.tsx` |
| T3 | `shell/{MenuBar.tsx,Toolbar.tsx,menuModel.ts,shortcuts.ts}`, `shell/__tests__/{MenuBar,Toolbar,menuModel}.test.tsx`, `chrome/{InsertMenu,FormatMenu}.tsx` (re-used as items), `SheetView.tsx` (header removed), `routes/explore/__tests__/SheetView*.test.tsx` |
| T4 | `shell/{NameBox.tsx,nameBoxParse.ts,WorkbookFormulaBar.tsx}`, `shell/__tests__/{NameBox,nameBoxParse,WorkbookFormulaBar}.test.tsx`, `grid/sheet/SheetTabGrid.tsx` (imperative `jumpTo`), `grid/SheetGrid.tsx` (imperative `jumpTo`), retire `grid/sheet/SheetFormulaBar.tsx` + `chrome/FormulaBar.tsx` (logic moved) |
| T5 | `viz/{PivotTabPane,ChartPane}.tsx` split into `PivotEditor`/`PivotResult`, `ChartEditor`/`ChartPreview`, `shell/panels.ts`, `viz/__tests__/*` |
| T6 | `frontend/tests/e2e/sheets-*.spec.ts` (list in T6), `scripts/assert-sheets-lazy.mjs`, `package.json` script, docs PR |

---

## T1 — SidePanel host and panel registry

**Files:** see ownership. **Interfaces:**
```ts
// shell/panels.ts
export type PanelKind = 'history' | 'columns' | 'pivot' | 'chart' | 'connections'
export interface PanelState { kind: PanelKind; tabKey?: string; openerId?: string }
export function useSidePanel(): {
  panel: PanelState | null
  open(p: PanelState, opener?: HTMLElement | null): void   // replaces any open panel
  close(): void                                            // returns focus to the opener if still mounted
}
// shell/SidePanel.tsx
export function SidePanel(props: { panel: PanelState | null; onClose(): void; children: React.ReactNode }): JSX.Element | null
```
- Width 320 px default, resizable 280–560 px by a drag handle (`role="separator"`, arrow keys ±16 px), width kept
  in `localStorage` key `egret.sheets.sidePanelWidth`. Title row with the panel name and a close button
  (`aria-label="Close panel"`).

- [ ] **Red:** `SidePanel.test.tsx`: (a) nothing rendered when `panel=null`; (b) one panel at a time — opening
      `columns` while `history` is open replaces it; (c) `Esc` inside the panel closes it and focus returns to the
      opener button; (d) opener unmounted → focus goes to the grid container (`data-testid="workbook-grid"`), not
      `body`; (e) `role="complementary"` with the panel's name; (f) resize handle: ArrowRight ×2 → width +32,
      clamps at 560; stored width `"9999"` in localStorage → 560; `"abc"` → 320. Run → red (paste).
- [ ] Implement; wire Version history and Columns into the panel behind today's header buttons (header removed in T3).
- Edge cases (tests): Esc while a dropdown inside the panel is open closes the dropdown only, not the panel;
  opening the same panel kind twice keeps one instance (no remount, scroll position kept).
- Mutations: remove the focus-return call (test c fails); drop the clamp (test f fails).
- [ ] Commit `feat(sheets): side panel host for history, columns and editors`.

## T2 — Sheet tabs at the bottom and a status bar for every tab kind

**Files:** see ownership.
- Layout order (DOM and visual): menu bar → toolbar → name box + formula bar → grid row (`WorkbookGrid` + side
  panel) → bottom bar (`TabStrip` left, `StatusBar` right). `TabStrip` keeps rename, drag-move, delete with
  dependents, duplicate; adds a `+` button (`aria-label="Add sheet"`: menu "Sheet" / "Data table…" as today's new-tab
  menu) and an all-sheets list button (`aria-label="All sheets"`, a menu of every tab, active one checked).
- `StatusBar` for **every** tab: data tabs as today (stats via `summary`, row count, Go to row); sheet tabs compute
  Sum / Average / Count of the selected numeric cells from loaded cells (`SheetCellSource`); when the selection has
  cells not loaded (snapshot truncated) show "Count only" and the count of loaded cells, never a wrong sum. Pivot and
  chart tabs show nothing on the left. "Data as of HH:mm" + row count of the active data tab (or the data tab a
  pivot/chart reads) moves from the TabStrip chip to the status bar right end, once.
- Formatting: numbers with `Intl.NumberFormat(undefined, {maximumFractionDigits: 2})`; Sum/Avg hidden when fewer
  than 2 numeric cells are selected; Count counts non-empty cells.

- [ ] **Red:** `TabStrip.test.tsx`: TabStrip renders after the grid in DOM order (`compareDocumentPosition`);
      `+` opens the add menu; All sheets lists every tab and selecting one activates it. `StatusBar.test.tsx`: on a
      sheet tab a 2×2 selection of `1, 2, "x", empty` → `Sum 3 · Avg 1.5 · Count 3`; one numeric cell → only
      `Count 1`; a selection reaching past a truncated snapshot → "Count only"; "Data as of" appears exactly once in
      the page. Run → red.
- [ ] Implement; move the "Data as of" chip; update existing TabStrip/StatusBar tests whose DOM moved (keep their
      behaviour assertions).
- Edge cases: tab names with spaces and 40 chars truncate with a tooltip; 30 tabs overflow scrolls horizontally with
  the active tab scrolled into view; `-0`, `1e21`, `"1,200"` (text) — text is not summed.
- Mutations: sum text cells that look numeric (test fails); render the as-of chip twice (count test fails).
- [ ] Commit `feat(sheets): sheet tabs at the bottom and a status bar for every tab`.

## T3 — Menu bar and toolbar replace the header buttons

**Files:** see ownership. **Interfaces:**
```ts
// shell/menuModel.ts — the one action table
export interface ShellAction {
  id: string                       // 'edit.undo', 'insert.pivot', 'file.history', …
  menu: 'File'|'Edit'|'View'|'Insert'|'Format'|'Data'|'Help'
  label: string
  shortcut?: string                // shown as a hint; bound only if `bind: true`
  bind?: boolean
  write?: boolean                  // disabled for read-only viewers
  enabled(ctx: ShellContext): boolean
  run(ctx: ShellContext): void
  toolbar?: { icon: LucideIcon; group: string; pressed?(ctx: ShellContext): boolean }
}
export function buildActions(): ShellAction[]
```
- Items in G1 (mock labels): **File** New workbook, Open…, Make a copy, *Import file…* (disabled slot),
  *Export as Excel (.xlsx)* and *Export current sheet as CSV* (disabled slots), Version history, Move to trash.
  **Edit** Undo, Redo, Cut, Copy, Paste, Delete values, Go to row… (data tabs). **View** Gridlines (toggle, kept in
  `localStorage`), Data connections panel → opens `columns` panel on a data tab. **Insert** Data table… (today's
  OpenSourceDialog; renamed to "Connected table…" in G3), Pivot table, Chart, Sheet. **Format** Number, Currency,
  Percent, Plain text, the rest of today's FormatMenu formats, Bold, Italic, Underline, Align left/center/right,
  Clear formatting. **Data** Refresh, Columns… (data tabs). **Help** Keyboard shortcuts (dialog listing the table),
  Egret Sheets docs (link).
- **S4 slots:** Import/Export render disabled with tooltip "Arrives with import and export (S4)" while the generated
  client has no `importSheet`/`createExport` functions (check `api/generated` at build time by import; no runtime
  probing). T7 wires them later.
- **Toolbar** (one row, groups separated): Undo, Redo │ number formats ($, %, .0←, .00→, 123▾) │ B, I, U │ align ▾ │
  Insert pivot, Insert chart │ Refresh. Toggles show `aria-pressed` from the active cell's style.
- Header row keeps only: workbook name (editable, as today), save state ("Saved · v14"), Share (unchanged).

- [ ] **Red:** `MenuBar.test.tsx`: `every_former_header_action_is_reachable` (Undo, Redo, Refresh data, Columns,
      Insert pivot, Insert chart, Version history, Move to trash by `getByRole('menuitem', {name})` after opening its
      menu); keyboard: focus File, ArrowRight → Edit, ArrowDown opens, Esc closes and focus returns to Edit;
      read-only ctx → every `write` item has `aria-disabled="true"`. `menuModel.test.ts`: action ids unique; every
      bound shortcut is unique; every `toolbar` action also has a menu entry. `Toolbar.test.tsx`: Bold `aria-pressed`
      follows the active cell; roving tabindex (one tab stop). `shortcut_does_not_fire_while_editing`: open the cell
      editor, press Ctrl+B → no `format` op sent, the editor keeps focus. Run → red.
- [ ] Implement; delete the header buttons from `SheetView.tsx`; re-use InsertMenu/FormatMenu logic as actions.
- Edge cases: the S4 slots are disabled for owners too and say why; a menu opened by mouse and closed by clicking the
  grid returns focus to the grid; Ctrl+Z inside the formula bar editor undoes text, not the sheet.
- Mutations: drop `write` from Move to trash (read-only test fails); bind Ctrl+B globally without the editing guard
  (editing test fails).
- [ ] Update `routes/explore/__tests__/SheetView*.test.tsx` queries (header buttons → menu items) without weakening
      assertions; list every changed assertion in the report.
- [ ] Commit `feat(sheets): menu bar and toolbar replace the header buttons`.

## T4 — Editable name box and one formula bar

**Files:** see ownership. **Interfaces:**
```ts
// shell/nameBoxParse.ts
export type Jump =
  | { kind: 'cell'; tab?: string; r: number; c: number }
  | { kind: 'range'; tab?: string; r0: number; c0: number; r1: number; c1: number }
  | { kind: 'tab'; tab: string }                    // a tab name (data/pivot/chart tabs)
export type ParseResult = { ok: true; jump: Jump } | { ok: false; error: string }
export function parseNameBox(text: string, tabNames: string[], limits: { rows: number; cols: number }): ParseResult
// SheetTabGrid / SheetGrid imperative handle
export interface GridHandle { jumpTo(j: Jump): void; focus(): void }
```
- Name box shows the active address (`B5`, or `A1:D20` for a range, top-left first). Typing + Enter jumps and returns
  focus to the grid; Esc restores the old text. Dropdown lists the tabs (tables and named ranges come with G2/G3).
- On a data tab, `B5` means column B, row 5 of the visible columns (same as today's Go to row for rows).
- One `WorkbookFormulaBar` wraps `FormulaEditor`: mode `cell` (sheet tabs, today's SheetFormulaBar behaviour incl.
  point mode and F4) or `column` (data tab, selected header = calculated column, today's chrome/FormulaBar
  behaviour). Pivot/chart tabs: read-only "Pivot table" / "Chart" text.

- [ ] **Red:** `nameBoxParse.test.ts`: `B5`, `b5`, `$B$5`, `A1:D20`, `D20:A1` (normalised), `Sheet2!C3`,
      `'Sheet 2'!C3`, `'It''s'!A1`, `Orders` (tab name, case-insensitive), `ZZ1` ok, `AAA1` error, `A0` error,
      `A100001` error (limits.rows=100000), empty / spaces only error, `=A1` error, `Sheet9!A1` with no such tab error.
      `NameBox.test.tsx`: type `C7` char by char + Enter → `jumpTo({cell C7})` and grid focused; Esc restores `B5`;
      invalid → `aria-invalid="true"` and the message, selection unchanged. `WorkbookFormulaBar.test.tsx`: on a data
      tab header the bar edits the calc column and dispatches the same calc op as the old bar (parity); on a sheet
      cell, typing `=SUM(` and clicking a cell inserts the ref (point mode parity). Run → red.
- [ ] Implement; add `jumpTo` to both grids; remove `SheetFormulaBar`/`chrome/FormulaBar` after their tests move to
      the new component (keep every behaviour assertion).
- Edge cases: jumping to a hidden column/row (width 0) selects it and scrolls; a range larger than the viewport scrolls
  to its top-left; read-only viewer can still navigate; name box with a 31-char sheet name.
- Mutations: accept `A0` (parse test fails); skip focus return (NameBox test fails).
- [ ] Commit `feat(sheets): editable name box and one formula bar`.

## T5 — Pivot and chart editors in the side panel

**Files:** see ownership.
- `PivotTabPane` splits into `PivotEditor` (fields list + Rows/Columns/Values/Filters zones, stacked vertically for
  ~320 px) rendered in the side panel, and `PivotResult` (Explore `PivotTable`) filling the tab. Same for
  `ChartEditor` / `ChartPreview`. Opening a pivot or chart tab opens its editor panel; the user may close it; a
  toolbar/menu item "Edit pivot" / "Edit chart" (Insert menu neighbourhood, and double-click on the result header)
  reopens it.
- State stays in `useSheetViz` / `pivotOps` (no logic moves).

- [ ] **Red:** `PivotTabPane.test.tsx`: on opening a pivot tab the field list is inside `getByRole('complementary')`
      and not inside the tab pane; dragging a field to Rows (existing DnD helper) dispatches the same `pivotOps`
      update as the old test expects; closing the panel keeps the result table mounted. Same three for
      `ChartPane.test.tsx`. Switching from a pivot tab to a sheet tab closes the pivot panel; switching back reopens it.
      Run → red.
- [ ] Implement; keyboard path of `sheets-s3-pivot-keyboard` still works inside the panel.
- Edge cases: narrow panel (280 px) — zone chips wrap, no horizontal scroll; read-only viewer sees the editor
  disabled; a pivot whose source tab was deleted shows today's error inside the panel.
- Mutations: render the editor in the tab again (complementary test fails); reset viz state on panel close (result
  test fails).
- [ ] Commit `feat(sheets): pivot and chart editors in the side panel`.

## T6 — e2e, bundle check, screenshots and docs

- [ ] Update Playwright (mock mode) for the new layout, keeping each test's intent: `sheets-s2-tabstrip-mock`,
      `sheets-workbook-polish-mock`, `sheets-s3-exit`, `sheets-s3-pivot-keyboard`, `sheets-s3-checks`,
      `sheets-status-mock`, `sheets-s2-clipboard-mock`, `sheets-s2-sheettab-mock`, `sheets-calc-mock`; regenerate
      `sheets-visual-s3-mock` baselines and the screenshot specs `sheets-f6-shots-mock`, `sheets-s2-docs-shots-mock`.
      Add `sheets-g1-shell-mock.spec.ts`: menu keyboard walk, name box jump, side panel open/close, read-only.
- [ ] `scripts/assert-sheets-lazy.mjs` + `"test:bundle:sheets"` (pattern of `assert-dbt-lazy.mjs`); red first by
      pointing it at a build where the Sheets route is imported eagerly (paste), then green.
- [ ] Full gate once (commands above). Real-stack specs (`sheets-s2-real`, `sheets-status-real`) only if the local
      stack is up; otherwise say "not run".
- [ ] Docs PR in `egret-data/docs` (Platform › Sheets pages, en + vi mirror): new layout, menus, name box, side
      panel; replace screenshots. Tick Docs in the platform PR template.
- [ ] Commit `test(sheets): G1 shell e2e, bundle check and screenshots`.

## T7 — (later, Frontend DS) Import / Export menu wiring

When S4 B6 (imports) and B9 (exports) are merged and the client is regenerated: wire File > Import file… to the S4
import dialog and File > Export to the export job flow (S4 plan F3/F4 behaviour, re-homed). Separate brief, separate
PR. Not part of the G1 PR.

---

## Kế hoạch dọn dẹp (cleanup)

| Task | Creates | Who cleans, when |
|---|---|---|
| T1–T6 | worktree `wt/r5g1-shell`, branch `feat/r5-sheets-g1-shell`; `node_modules` is a symlink to `wt/fe-nm-source` (never a copy) | Egret Frontend removes `/tmp/egret-frontend-g1-*.log`, Playwright `test-results/` and `playwright-report/` in the worktree, any mutation worktree, at the end of the task; Lead runs `git worktree remove` + `git worktree prune` and deletes the branch right after the PR merges |
| T6 | `dist/` in the worktree, Playwright browsers cache (shared, keep) | Frontend deletes `frontend/dist` when done |
| Docs PR | docs worktree under `wt/` (node_modules from `wt/qa-docs`) | Lead removes after merge |

Check `df -h /` before starting; under 200 GB free → tell Lead, do not start.
