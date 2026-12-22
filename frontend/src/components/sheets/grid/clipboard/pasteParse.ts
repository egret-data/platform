// What a paste into a sheet tab sends (spec §9 "Clipboard", plan F5). The order of trust:
//   1. Egret marks of this workbook → a `copy` (or, for the cut range, `move`) op: the server shifts the refs;
//   2. Egret marks of a data tab of this workspace → the values as `set_range` with `from_data_tab` (decision O2);
//   3. Excel `x:num` + `mso-number-format`, then Google `data-sheets-value`/`data-sheets-numberformat` (S1 parser);
//   4. plain TSV.
// Formulas from outside Egret are pasted as their values; text the server would read as a number, date or formula is
// marked with a leading `'` so it stays text. Nothing over 100,000 cells is sent.
import type { CellOp, CellRange } from "../sheet/types";
import { recallCopy, readOrigin, trustOrigin, type EgretOrigin, type PasteTarget } from "./egretAttrs";
import { parseClipboard } from "./excelHtml";
import { ClipboardError, isErrorLiteral, isIsoDate, isIsoTimestamp, isPlainNumber, MAX_CLIPBOARD_CELLS, type ClipboardCell, type ClipboardGrid } from "./tsv";

export interface PasteContext {
  target: PasteTarget;
  /** The sheet tab pasted into. */
  tab: string;
  /** The grid selection; its top-left cell is where the paste starts. */
  selection: CellRange;
  /** Ctrl+Shift+V. */
  valuesOnly: boolean;
  /** The range a Ctrl+X marked and not yet pasted. */
  cut: { tab: string; range: CellRange } | null;
  maxCells?: number;
}

export type PastePlan =
  | {
      kind: "ops";
      ops: CellOp[];
      /** Cells the paste writes. */
      cells: number;
      dst: CellRange;
      /** The data tab the values came from (decision O2), else null. */
      fromDataTab: string | null;
      /** The paste was the cut range's `move`: the marquee ends. */
      usedCut: boolean;
    }
  | { kind: "too_large"; cells: number | null; max: number }
  | { kind: "empty" }
  | { kind: "unreadable" };

const height = (r: CellRange) => r.r1 - r.r0 + 1;
const width = (r: CellRange) => r.c1 - r.c0 + 1;
const sameRange = (a: CellRange, b: CellRange) => a.r0 === b.r0 && a.c0 === b.c0 && a.r1 === b.r1 && a.c1 === b.c1;

/** Excel: a selection that is an exact multiple of the copy repeats it; any other selection takes the copy's size. */
export function pasteDestination(rows: number, cols: number, selection: CellRange): CellRange {
  if (height(selection) % rows === 0 && width(selection) % cols === 0) return { ...selection };
  return { r0: selection.r0, c0: selection.c0, r1: selection.r0 + rows - 1, c1: selection.c0 + cols - 1 };
}

/** Text the server would read as something else when typed: a formula, number, date, boolean, error or `'`-marked text. */
function readsAsNonText(text: string): boolean {
  if (/^[=+\-@'\t\r\n\d.$€£¥%(]/.test(text)) return true;
  if (/^(true|false)$/i.test(text)) return true;
  return isPlainNumber(text) || isIsoDate(text) || isIsoTimestamp(text) || isErrorLiteral(text);
}

/** What to type into a sheet cell so it holds the clipboard cell's value. */
export function cellInput(cell: ClipboardCell): string {
  const { value } = cell;
  switch (value.t) {
    case "null":
      return "";
    case "b":
      return value.v ? "TRUE" : "FALSE";
    case "s":
      return readsAsNonText(value.v) ? `'${value.v}` : value.v;
    default:
      return value.v;
  }
}

/** One `format` op per run of equal number formats in a row of the destination. */
function formatOps(grid: ClipboardGrid, dst: CellRange): CellOp[] {
  const rows = grid.cells.length;
  const cols = grid.cells[0]?.length ?? 0;
  const ops: CellOp[] = [];
  for (let r = dst.r0; r <= dst.r1; r++) {
    let runStart = -1;
    let runFmt: string | undefined;
    const flush = (end: number) => {
      if (runFmt !== undefined && runStart >= 0) ops.push({ op: "format", range: { r0: r, c0: runStart, r1: r, c1: end }, style: { num_fmt: runFmt } });
    };
    for (let c = dst.c0; c <= dst.c1; c++) {
      const fmt = grid.cells[(r - dst.r0) % rows]![(c - dst.c0) % cols]?.format;
      const usable = fmt === "@" ? undefined : fmt;
      if (usable !== runFmt) {
        flush(c - 1);
        runStart = c;
        runFmt = usable;
      }
    }
    flush(dst.c1);
  }
  return ops;
}

function internalPlan(origin: EgretOrigin, ctx: PasteContext, max: number): PastePlan {
  const cut = ctx.cut;
  if (!ctx.valuesOnly && cut !== null && cut.tab === origin.tab && sameRange(cut.range, origin.range)) {
    const dst = { r0: ctx.selection.r0, c0: ctx.selection.c0, r1: ctx.selection.r0 + height(origin.range) - 1, c1: ctx.selection.c0 + width(origin.range) - 1 };
    const cells = height(dst) * width(dst);
    if (cells > max) return { kind: "too_large", cells, max };
    const op: CellOp = { op: "move", src: { tab: origin.tab, range: { ...origin.range } }, dst: { r: dst.r0, c: dst.c0 } };
    return { kind: "ops", ops: [op], cells, dst, fromDataTab: null, usedCut: true };
  }
  const dst = pasteDestination(height(origin.range), width(origin.range), ctx.selection);
  const cells = height(dst) * width(dst);
  if (cells > max) return { kind: "too_large", cells, max };
  const op: CellOp = { op: "copy", src: { tab: origin.tab, range: { ...origin.range } }, dst, mode: ctx.valuesOnly ? "values" : "all" };
  return { kind: "ops", ops: [op], cells, dst, fromDataTab: null, usedCut: false };
}

export function planPaste(payload: { html?: string; text?: string }, ctx: PasteContext): PastePlan {
  const max = ctx.maxCells ?? MAX_CLIPBOARD_CELLS;
  const html = payload.html ?? "";
  const text = payload.text ?? "";
  if (html.trim() === "" && text === "") return { kind: "empty" };
  const origin = (html.trim() !== "" ? readOrigin(html) : null) ?? recallCopy(text);
  const trust = trustOrigin(origin, ctx.target);
  if (trust === "internal" && origin !== null) return internalPlan(origin, ctx, max);

  let grid: ClipboardGrid;
  try {
    grid = parseClipboard({ html, text }, { maxCells: max });
  } catch (error) {
    if (error instanceof ClipboardError && error.code === "too_large") return { kind: "too_large", cells: null, max };
    if (error instanceof ClipboardError && error.code === "empty_clipboard") return { kind: "empty" };
    return { kind: "unreadable" };
  }
  const rows = grid.cells.length;
  const cols = grid.cells[0]?.length ?? 0;
  if (rows === 0 || cols === 0) return { kind: "empty" };
  const dst = pasteDestination(rows, cols, ctx.selection);
  const cells = height(dst) * width(dst);
  if (cells > max) return { kind: "too_large", cells, max };

  const inputs: string[][] = [];
  for (let r = 0; r < height(dst); r++) {
    const src = grid.cells[r % rows]!;
    const row: string[] = [];
    for (let c = 0; c < width(dst); c++) row.push(cellInput(src[c % cols]!));
    inputs.push(row);
  }
  const fromDataTab = trust === "data_tab" && origin !== null ? origin.tab : null;
  // TODO(B1): generated type — `from_data_tab` is on `set_range` in the B1 contract.
  const set: CellOp = fromDataTab === null ? { op: "set_range", r: dst.r0, c: dst.c0, inputs } : { op: "set_range", r: dst.r0, c: dst.c0, inputs, from_data_tab: fromDataTab };
  const ops: CellOp[] = [set, ...(ctx.valuesOnly ? [] : formatOps(grid, dst))];
  return { kind: "ops", ops, cells, dst, fromDataTab, usedCut: false };
}

/** The plain sentence for a paste that sent nothing; null when there is nothing to say. */
export function pasteNoticeText(plan: PastePlan): string | null {
  switch (plan.kind) {
    case "too_large": {
      const max = plan.max.toLocaleString("en-US");
      return plan.cells === null
        ? `This paste has more than ${max} cells. Paste up to ${max} cells at a time.`
        : `This paste would fill ${plan.cells.toLocaleString("en-US")} cells. Paste up to ${max} cells at a time.`;
    }
    case "unreadable":
      return "The clipboard could not be read. Copy the cells again and paste.";
    default:
      return null;
  }
}

/** Decision O2: said once, after the first paste of data-tab values into a sheet tab. */
export const DATA_TAB_PASTE_NOTICE =
  "You pasted values from a data tab. They are saved in this sheet and everyone who can open the workbook sees them, whatever their data access. Use SUMIFS or XLOOKUP to show data that follows each viewer’s access.";

/** A refusal the paste can cause, in plain words; null for any other error code. */
export function pasteProblemText(code: string | undefined): string | null {
  if (code === "paste_blocked") {
    return "Your admin has turned off pasting values from data tabs into sheet tabs. Use SUMIFS or XLOOKUP to show data-tab values instead.";
  }
  return null;
}
