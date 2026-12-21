# R5 Egret Sheets: frontend research — an Excel-like interaction set

Status: **approved by the owner on 2026-12-21** (Glide fork + Egret Excel layer; ~60 then ~120 functions). Written by Egret Lead on 2026-12-21. Companion to `2026-12-21-r5-sheets-technical-research.md`; this document replaces its §7 "Grid" choice.
Owner's ask (2026-12-21): "research kỹ phần frontend, làm sao có tập thao tác giống với Excel nhất có thể".

Sources: Excel keyboard reference (https://support.microsoft.com/en-us/office/keyboard-shortcuts-in-excel-1798d9d5-842a-42b8-9c99-9b7213f0040f), Google Sheets shortcuts (https://support.google.com/docs/answer/181110), GitHub/npm data for each library read on 2026-12-21, and the source of Glide, IronCalc, Univer, FortuneSheet and RevoGrid read from shallow clones. Anything not confirmed is marked *unverified*.

## 1. Verdict

- **No open-source library gives Excel-level interaction for both tab types.** Full spreadsheet UIs (IronCalc, Univer, FortuneSheet) keep the whole sheet in browser memory, so they cannot show a 100M-row data tab. Grids that can (Glide) have no spreadsheet behaviour.
- **Recommendation: one Egret grid, two data sources.**
  - Renderer and virtualiser: a **vendored fork of Glide Data Grid** (MIT). Upstream is close to dormant, so we own the fork from day one.
  - On top, an **Egret interaction layer** that copies Excel: keymap, selection, editor with IME, point mode, clipboard, fill, undo, status bar.
  - Behind one `CellSource` interface: `ServerWindowSource` (data tabs, windows from the server) and `IronCalcSource` (sheet tabs, IronCalc WASM in a Web Worker).
  - Port logic from **IronCalc's own web UI** (point mode, F4, reference colours, autofill rules) and **Univer's open core** (Excel-format HTML clipboard). Both licences are permissive; we keep their LICENSE files and copyright headers (Univer ships no NOTICE file).
- Result: the same Excel feel on data tabs and sheet tabs, with no paid components.
- **Fallback** if the spikes fail: sheet tabs on a fork of IronCalc's UI, data tabs on Glide. That means two UIs that behave slightly differently.

## 2. Target interaction set (what "like Excel" means for v1)

Reference product (frontend rule FE-REF-1/2): **Microsoft Excel 365 for Windows**, with Google Sheets as the reference wherever a browser blocks an Excel shortcut. Shortcuts default to Excel's bindings, not Google Sheets' own.

P0 = v1 must have, P1 = next phase, P2 = later. "Data tab" says how the behaviour adapts to a 100M-row, read-only, server-windowed table.

### 2.1 Navigation and selection (P0)

| Interaction | Excel behaviour | Data tab |
|---|---|---|
| Arrows, PgUp/PgDn, Home | Move the active cell and collapse the selection; PgDn moves one screen | same |
| Ctrl+Arrow (Mac Cmd+Arrow) | Jump to the edge of the data region (last non-blank before a blank, or next non-blank, or sheet edge) | Asks the server for the next blank/non-blank change in sort order (spinner on the cell); target p95 < 500 ms |
| Ctrl+Home / Ctrl+End | A1 (first unfrozen cell) / last used cell | Ctrl+End = last row from the server's row count |
| Ctrl+G, F5, Name Box | Go to `B12`, `A1:C9`, `Sheet2!A1`, defined names | "Go to row 57,000,000" scrolls there and fetches that window |
| Shift+Arrow, Ctrl+Shift+Arrow, Shift+click, drag | Extend from the anchor; auto-scroll past the edge | Ctrl+Shift+Down uses the server edge |
| Ctrl+click / Ctrl+drag | Add another range (multi-range selection) | allowed; work on it capped |
| Ctrl+Space / Shift+Space, header clicks | Whole column / whole row | Kept **symbolic** ("rows 1–100M"), never loaded |
| Ctrl+A | 1st press: current region; 2nd: whole sheet | symbolic; totals computed on the server |
| Enter/Tab inside a selection | Move the active cell within the selection without losing it | same |
| Alt+PgDn/PgUp, End mode, Ctrl+Backspace | P1 | same |

### 2.2 Editing (P0, sheet tabs and computed-column formulas)

Excel has three edit modes, and copying them exactly is what makes a grid "feel like Excel":
- **Enter mode** — typing over a cell; arrows commit the entry and move.
- **Edit mode** — F2 or double-click; arrows move the caret.
- **Point mode** — inside a formula after `=`, an operator, `(` or `,`: arrows or a click **insert a reference** (`=A1+` then ↓ gives `=A1+A3`); Shift+Arrow extends it into a range. F2 toggles modes.

| Interaction | Excel behaviour |
|---|---|
| Type-to-replace | First key replaces the content; the first character is never lost |
| Enter / Shift+Enter / Tab / Shift+Tab | Commit, then move; **Tab, Tab, Enter returns to the start column on the next row** |
| Esc | Cancel the edit or the copy marquee |
| Alt+Enter (Mac Option+Return) | New line in the cell; turns on wrap |
| Ctrl+Enter | Write into every selected cell, adjusting relative refs |
| Ctrl+D / Ctrl+R | Fill down / right with ref adjustment and formats |
| Delete vs Backspace | Delete clears every selected cell; Backspace clears the active cell and enters edit mode |
| F4 (Mac Cmd+T) | Cycle `A1 → $A$1 → A$1 → $A1` |
| Reference colours | Each ref in the formula gets a colour and a coloured border on the grid; dragging the border moves or resizes the ref |
| Function autocomplete | `=VL` lists functions; Tab inserts `VLOOKUP(`; a tooltip shows the arguments with the current one in bold |
| Formula bar | Same text as the in-cell editor, expandable |
| P1 | value autocomplete from the column, Ctrl+; date, Ctrl+` show formulas, Ctrl+' copy formula from above |

On data tabs, cells are read-only. Editing applies to computed-column formulas, and point mode inserts column references (`[Revenue]`), not A1.

### 2.3 Fill handle (P0 sheet tabs)

- Drag the handle in any direction. One number is copied, while Ctrl+drag makes a +1 series.
- Two or more numbers make a linear series. Dates step by day.
- Weekday and month names wrap around (Mon…Sun, Jan…Dec, full and short).
- `Item1`/`Q1` increments the number, and `Q1` cycles to `Q4`.
- Formulas are copied with relative-reference adjustment. Dragging back inside the selection clears it.
- Double-click the handle to fill down as far as the data in the next column.
- P1: Auto Fill Options button, right-drag menu, Series dialog. P2: Flash Fill (Ctrl+E).
- Glide's own fill only repeats the pattern. Egret writes the series engine and ports the rules from IronCalc.

### 2.4 Clipboard (P0)

- **Copy:** Ctrl+C draws a marching-ants marquee that stays until Esc or an edit, and you can paste several times.
- **Cut:** Ctrl+X moves.
  - Pasted formulas keep their references.
  - Formulas that pointed at the cut cells are updated to the new place.
  - The marquee ends after one paste.
- **Paste:**
  - Pasting copied formulas shifts relative references.
  - One cell pasted into a larger selection fills all of it.
  - Ctrl+Shift+V pastes values only (P0).
  - The Paste Special dialog (Ctrl+Alt+V: formulas, formats, transpose, skip blanks) is P1.
- **What Egret writes:**
  - `text/plain`: TSV of the displayed values, with Excel's quoting.
  - `text/html`: an Excel-style table with `mso-number-format` and `x:num` raw values, so Excel, Google Sheets and LibreOffice keep the numbers and formats.
  - Egret metadata (formulas, types) in HTML `data-` attributes, so a copy inside Egret round-trips exactly.
- **What Egret reads:** `text/html` first, using `x:num` and `mso-number-format` from Excel and `data-sheets-*` from Google Sheets. Otherwise it falls back to TSV.
- **Data tabs:** copying a visible or modest range is instant. Above the cap (proposed 100k cells or 10 MB), Egret offers "Export CSV/XLSX" instead, as a server job that is audited.
- Keyboard copy and paste use the browser's copy/paste events, which need no permission. "Paste" from a menu needs `navigator.clipboard.read()`; when the browser blocks it, show "Use Ctrl+V", as Google Sheets does.

### 2.5 Structure, formats, data tools

| Pri | Item | Excel behaviour | Data tab |
|---|---|---|---|
| P0 | Undo / redo | Ctrl+Z / Ctrl+Y (Mac Cmd+Shift+Z); 100 steps; a paste or fill is one step | View changes only (sort, filter, widths, computed columns) |
| P0 | Insert / delete | Ctrl+Plus / Ctrl+Minus; dialog unless whole rows/columns are selected | Columns only |
| P0 | Resize / autofit | Drag the header border; double-click autofits | Autofit over loaded rows |
| P0 | Freeze panes | Freeze rows/columns; Ctrl+Home goes to the first unfrozen cell | Header row always frozen |
| P0 | Number formats | Ctrl+Shift+1…6, Ctrl+1 Format Cells, Excel format codes (`#,##0.00;[Red]-#,##0`) | Per column, display only |
| P0 | Ctrl+B / I / U | Toggle on the selection | — |
| P0 | Find (Ctrl+F) / Replace (Ctrl+H) | Within sheet or workbook; match case or whole cell; look in values or formulas | Find runs on the server; no replace |
| P0 | Filter / sort | Ctrl+Shift+L; Alt+Down opens the dropdown: sort, search, value checklist with (Select All) and (Blanks) | Value list = server `DISTINCT` with counts and search |
| P0 | Context menu | Right-click, Shift+F10, Menu key | Reduced menu |
| P0 | Status bar | Sum, Average, Count of the selection; a click copies the value | Server aggregate, cancellable, "≈" while running |
| P0 | Sheet tabs | Ctrl+PgDn/PgUp (also Alt+Down/Up, as Google Sheets does); double-click renames; drag reorders | same |
| P1 | Hide / unhide, borders, merge, wrap, alignment, conditional formatting, zoom (Ctrl+wheel), notes, validation dropdown, hyperlinks (Ctrl+K) | Excel behaviour | Conditional formatting compiled to SQL `CASE` |

### 2.6 Shortcuts the browser does not give us

- **Never reach the page:** Ctrl+N, Ctrl+T, Ctrl+W, Ctrl+Tab (Mac: Cmd+N, Cmd+T, Cmd+W, Cmd+Q). Egret does not bind them.
- **Ctrl+PgUp/PgDn** switch browser tabs in Chrome and Firefox. Bind Alt+Up/Down as well, as Google Sheets does. Whether Chrome lets a page catch Ctrl+PgDn is *unverified*; spike 8 checks it.
- **Ctrl+= / Ctrl+−** are browser zoom. Bind Ctrl+Alt+= / Ctrl+Alt+− (Google Sheets) as well as Ctrl+Shift+=.
- **Can be taken over (preventDefault):** Ctrl+F, H, D, R, G, P, F5, Ctrl+wheel.
- **Ctrl+K:** the app's command palette already uses it in SQL Lab (`frontend/src/components/sqllab/SqlTab.tsx:205-221`). Inside a sheet, Ctrl+K inserts a link as in Excel, and the palette is not mounted there.
- **Mac:**
  - Cmd replaces Ctrl.
  - F2 becomes Ctrl+U, and F4 becomes Cmd+T.
  - Ctrl+Space (select column) clashes with the macOS input-source switch, which matters to Vietnamese users. Offer the column header click and a menu item as alternatives.

## 3. Library survey (checked 2026-12-21)

| | Glide Data Grid | IronCalc web UI | Univer open core | FortuneSheet | Jspreadsheet CE | RevoGrid core | react-datasheet-grid |
|---|---|---|---|---|---|---|---|
| Licence | MIT | MIT OR Apache-2.0 | Apache-2.0; Pro paid | MIT | MIT | MIT; Pro paid | MIT |
| Latest | 6.0.3 stable (2024-02); 6.0.4-alpha24 (2025-10) | 0.9.1 (2026-10) | 1.6.3 (2026-12-05) | 1.0.4 (2025-11) | 5.0.4 (2025-08) | 4.35.0 (2026-12-15) | 4.11.6 (2026-03) |
| 2026 commits | 3 | 100+ | very active | 0 | 19 | very active | few |
| Rendering | canvas | canvas | canvas | canvas + DOM | DOM | DOM, virtual | DOM, virtual |
| React 19 | alpha only, open bugs #1202 #1198 | yes | yes | yes | ? | wrapper | yes |
| Fill with series | repeat only | yes | yes | yes | yes? | copy only | no |
| Multi-range select | yes | ? | yes | yes | ? | Pro | no |
| Clipboard HTML out / in | yes / yes | no / partial | yes / yes | ? / yes | ? | ? / yes | ? |
| Undo | no | yes | yes | yes | yes | partial | yes? |
| Formula bar, point mode | no | yes | yes | partial | partial | no | no |
| Freeze, merge | yes, horizontal span only | yes | yes | yes | yes | pinned; merge Pro | partial |
| Rows | 100M+ (scaled scroll in alpha) | capped 1,048,576 | in memory | in memory | in memory | ? | in memory |
| Async windowed source | **yes** | no | no | no | no | Pro | no |
| IME / Vietnamese Telex | **no handling** | **no handling** | yes (hidden contenteditable) | ? | yes (DOM) | yes (DOM) | yes (DOM) |
| Screen reader | ARIA shadow table | none | none | none | partial | WCAG plugin | partial |

Links: https://github.com/glideapps/glide-data-grid · https://github.com/ironcalc/IronCalc (`@ironcalc/workbook`) · https://github.com/dream-num/univer (paid features at https://univer.ai/pricing: collaboration, XLSX import/export, pivot, charts, print) · https://github.com/ruilisi/fortune-sheet · https://github.com/jspreadsheet/ce · https://github.com/revolist/revogrid (Pro at https://rv-grid.com/pro) · https://github.com/nick-keller/react-datasheet-grid.

Ruled out:
- Luckysheet is archived, and x-spreadsheet and wolf-table have been dead since 2021–2024.
- Quadratic's repo returns 404; its last licence was non-commercial.
- EtherCalc has an unclear licence and an old architecture.
- sheet-happens has no licence file.
- ReactGrid is stale.
- Handsontable, AG Grid Enterprise and Univer Pro were already rejected for their licences.

Sizes, measured from the npm tarballs:
- Glide: about 106 kB gzip.
- IronCalc UI: 168 kB gzip, plus 718 kB gzip of WASM.
- Univer core: 4.5 MB unpacked.

Everything loads lazily under the Sheets route (frontend rule FE-ROUTE-2).

## 4. Hard problems and how we solve them

1. **100M rows vs the browser's height limit (~33.5M px in Chrome/Safari, lower in Firefox).**
   - Data tabs use a fixed row height. A scroll layer maps native wheel and trackpad movement 1:1 onto a virtual position, and switches to proportional mapping when you drag the scrollbar or jump far. Glide's alpha has this (PR #1052).
   - Plan B is a scrollbar drawn on the canvas, as Univer does.
   - Sheet tabs use a prefix-sum index over variable row heights.
2. **Vietnamese input on a canvas grid.**
   - An input method only works if a text field already has focus *before* the first key. Egret keeps one hidden, always-focused textarea placed over the active cell.
   - Navigation keys are ignored while `isComposing` or `keyCode 229`.
   - The first input or `compositionstart` switches to Enter mode in the same frame, without moving focus.
   - Why this matters: Unikey and EVKey on Windows send *Backspace + new character*. If the editor opens late (Glide bug #1202, about 300 ms on React 19), that Backspace reaches the grid and clears the cell.
   - Test matrix:
     - Windows Unikey and EVKey (Telex and VNI);
     - macOS built-in Vietnamese;
     - Linux ibus-bamboo and fcitx5-unikey;
     - Japanese and Chinese IMEs.
3. **Clipboard limits.**
   - Keyboard copy, cut and paste use the copy/cut/paste events.
   - Large server-side copies use `navigator.clipboard.write` with a Promise item while the server builds the TSV.
   - Above about 20k cells, Egret writes TSV only, without HTML.
4. **Focus model.**
   - One focus sink handles all grid keys. The formula bar edits the same buffer.
   - Keymap contexts are grid, edit, point, formula bar, menu and dialog. Esc unwinds them one at a time.
   - Clicking the grid in point mode does not steal focus from the editor.
   - The app has no global hotkey registry today (each feature handles its own keys), so the keymap lives inside the Sheets module.
5. **Accessibility.**
   - A hidden ARIA `role="grid"` table mirrors the visible window, with `aria-rowcount` = the true total. Glide already does this.
   - A polite live region announces "B5, 42, formula SUM(B1:B4)".
   - This follows the app's existing grid pattern (`frontend/src/components/sqllab/ResultsGrid.tsx:252,290`) and the jsx-a11y lint rules.
6. **Frozen panes on canvas.** Four clipped quadrants, with selection, fill and reference borders drawn across them.
7. **60 fps.**
   - Draw imperatively on the canvas, with no React render per scroll, and reuse the buffer on scroll.
   - Cache text measurement and handle devicePixelRatio.
   - Prefetch ±2 screens of windows and show placeholders while they load.

## 5. Fit with the current frontend

From `frontend/AGENTS.md` and `docs/en/frontend-rules.md`:
- **Stack:** React 19.2, TS 5.9, Vite 8, react-router 7, react-query + orval hooks generated from `openapi.json`, Tailwind v4 tokens, shadcn/Radix components.
- **No existing grid fits.** There is no virtualisation library, no canvas grid, no clipboard reading and no app-level undo. Sheets builds all of these in its own module.
- **New dependencies:** the vendored Glide fork and `@ironcalc/wasm`. Both load only on the lazy Sheets route, with an `assert-sheets-lazy.mjs` bundle test (FE-ROUTE-2).
- **Formula bar:** a plain input with Egret's own tokenizer and autocomplete, modelled on the SQL Lab completer (`frontend/src/components/sqllab/sqlAliases.ts`, `schemaIndex.ts`). Monaco is not used: it is too heavy, and the formula bar must be the same buffer as the in-cell editor.
- **Context menu:** the existing `onContextMenu` + DropdownMenu pattern, with Shift+F10 (`frontend/src/components/dbt/studio/FileExplorer.tsx:135-144`).
- **Reuse:** `PivotTable` and `ChartRenderer` for S3.
- **Naming:** avoid the component name `Sheet`, because `components/ui/sheet.tsx` is the side drawer. Use `Workbook*` / `SheetGrid`.
- **UI text** stays English (FE-COPY-1); Vietnamese stays in the docs only. *Vietnamese typing* is still a P0 requirement.
- **Tests:** Vitest for the keymap, fill series, clipboard parsing and the reference shifter (pure functions, run as tables of Excel cases). Playwright scripts the interaction cases. Visual checks measure layout, as the repo's e2e already does.

## 6. Effort (rough)

About **7–8 engineer-months for the P0 set**. The research agent estimated this; the plan will refine it.

| Work | Estimate |
|---|---|
| Fork and React 19 fixes, scroll scaling | ~3 weeks |
| `CellSource` + windowing | ~3 weeks |
| Keymap, selection, navigation with server edges | 3–4 weeks |
| Editor, IME, point mode, autocomplete | ~5 weeks |
| Clipboard | ~3 weeks |
| Fill | ~2 weeks |
| Formats, toolbar, freeze, resize | ~3 weeks |
| Filter/sort UI | ~3 weeks |
| Accessibility | ~2 weeks |
| Cross-browser and IME test harness | ~3 weeks |

This cuts across S1–S5:
- S1 gets the grid, navigation, selection, copy, filter/sort and the status bar.
- S2 gets editing, point mode, fill and paste.
- The rest follows the phases.

## 7. Frontend spikes (part of S0, 2–5 days each)

1. **100M-row scroll** on the vendored Glide alpha, in Chrome, Firefox and Safari at 90/100/125% zoom.
   - Pass: wheel scroll stays smooth (p95 frame < 16.7 ms).
   - Pass: dragging the scrollbar reaches the last row.
   - Pass: "go to row 99,999,999" lands exactly.
   - Pass: no drift after 10 jumps.
2. **Vietnamese and other IMEs from navigation mode**, using the always-focused textarea prototype, over the matrix in §4.2.
   - Pass: 20 of 20 strings ("Tiếng Việt có dấu", "người", "日本語") typed straight onto a selected cell come out exact.
   - Pass: no first character lost, and no stray Backspace clearing the cell.
3. **Clipboard round-trip** with Excel (Windows and Mac), Google Sheets and LibreOffice, on a 10×10 block of integers, decimals, %, dates, leading zeros, multi-line text, bold or fill colours, and formulas.
   - Pass: values, number formats and bold survive both ways.
   - Pass: a copy inside Egret keeps formulas with shifted references.
   - Pass: cut updates the formulas that depended on the cut cells.
4. **Point mode on IronCalc WASM.**
   - Pass: a 30-case script taken from §2.2 matches Excel (arrows insert references, Shift extends, F2 toggles, F4 cycles, reference colours, Tab autocomplete, Tab-Tab-Enter).
5. **React 19 StrictMode** with the fork.
   - Pass: Glide bugs #1202 and #1198 do not reproduce.
   - Pass: Playwright typing at 30 ms per key loses nothing.
6. **Server data edge and selection totals** on a 100M-row table.
   - Pass: the Ctrl+Down edge query has p95 < 500 ms.
   - Pass: a whole-column Sum/Count can be cancelled and returns in < 3 s, or shows "≈".
7. **Large copy** of 10k, 100k and 1M cells as TSV and as HTML, in Chrome and Safari.
   - Pass: cap thresholds are set so that a copy under the cap takes < 1 s and < 200 MB.
8. **Reserved shortcuts** (Ctrl+PgUp/PgDn, Ctrl+=, Ctrl+Shift+0, Ctrl+Space, Cmd+Arrow) checked in each browser and OS.
   - Pass: a final published keymap with its fallbacks.
9. **Screen readers** (NVDA + Chrome, VoiceOver + Safari).
   - Pass: arrow keys announce the address, value and formula, along with the headers.
10. **Decision gate:** if spikes 1, 2 and 5 fail on the Glide fork, spend 1 week trying Univer's renderer layer alone, or move to a fully custom canvas grid.

## 8. Risks

- **Vietnamese and other input methods across operating systems** are the biggest UX risk; spike 2 comes first.
- **Scroll feel on Firefox** with scaled scrolling.
- **We own a forked grid indefinitely**, because upstream Glide is slow.
- **Server latency** for Ctrl+Arrow edges, totals and filter value lists on cold data.
- **Scope creep toward full Excel.** Hold to the P0 list and record anything else as P1/P2.

## 9. Cleanup plan (Kế hoạch dọn dẹp)

- Library clones for this research live in `/tmp/egret-lead-share/fe-research/`. Nothing was installed or run. The Lead deletes the folder after the owner's review (`rm -rf /tmp/egret-lead-share/fe-research`).
- Spike prototypes go in worktree `wt/r5-sheets-s0` on branch `spike/r5-sheets-s0`.
  - Their `node_modules`, Playwright traces and browser profiles are deleted at the end.
  - Only the measurement report merges.
  - The worktree is removed afterwards (`git worktree remove`, `git worktree prune`).
