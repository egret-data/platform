// Copy of the grid's selection: counted before anything is read, so a million-row selection is refused at once
// instead of reading (and freezing on) every cell as Glide's own copy does.
import type { CompactSelection, GridSelection } from "@glide-grid";
import type { ViewColumn } from "../../doc/docOps";
import { cellDisplayText } from "../cellMapping";
import type { Cell, CellSource } from "../source/CellSource";
import { MAX_WINDOW_ROWS } from "../source/ServerWindowSource";
import type { CellRange, CellStyle } from "../sheet/types";
import { rememberCopy, withOrigin, type EgretOrigin } from "./egretAttrs";
import { serializeClipboard } from "./excelHtml";
import { ClipboardBudget, MAX_CLIPBOARD_BYTES, MAX_CLIPBOARD_CELLS, type ClipboardCell, type ClipboardGrid } from "./tsv";

/** Spec §S1 / `sheets.copy_max_cells`: the default cap; the setting is not sent to the client yet. */
export const COPY_MAX_CELLS = MAX_CLIPBOARD_CELLS;

export interface CopyPlan {
  /** Visible column indexes, left to right. */
  cols: readonly number[];
  /** A contiguous row span `[from, to)`, or the selected rows. */
  rows: { from: number; to: number } | CompactSelection;
  cells: number;
}

/** What one Ctrl+C did, for the screen to say. */
export type CopyOutcome =
  | { kind: "copying"; cells: number }
  | { kind: "copied"; cells: number }
  | { kind: "no_row_count" }
  | { kind: "too_large"; cells: number; max: number }
  | { kind: "too_many_bytes"; bytes: number; max: number }
  | { kind: "failed"; error: unknown };

/** The serialized copy is over `MAX_CLIPBOARD_BYTES` (UTF-8, the larger of its TSV and HTML flavours). */
export class CopyPayloadTooLarge extends Error {
  constructor(
    readonly bytes: number,
    readonly max: number,
  ) {
    super(`the copy is ${bytes} bytes, over ${max}`);
    this.name = "CopyPayloadTooLarge";
  }
}

function span(from: number, to: number): number[] {
  return Array.from({ length: Math.max(0, to - from) }, (_, i) => from + i);
}

/** The cells Glide's copy would take from `selection` (its current range, else whole rows, else whole columns). */
export function planCopy(selection: GridSelection, columnCount: number, rowCount: number): CopyPlan | null {
  const current = selection.current;
  if (current !== undefined) {
    const { x, y, width, height } = current.range;
    const cols = span(Math.max(0, x), Math.min(columnCount, x + width));
    const from = Math.max(0, y);
    const to = Math.min(rowCount, y + height);
    return { cols, rows: { from, to }, cells: cols.length * Math.max(0, to - from) };
  }
  if (selection.rows.length > 0) {
    return { cols: span(0, columnCount), rows: selection.rows, cells: selection.rows.length * columnCount };
  }
  if (selection.columns.length > 0) {
    const cols = selection.columns.toArray().filter(c => c >= 0 && c < columnCount);
    return { cols, rows: { from: 0, to: rowCount }, cells: cols.length * rowCount };
  }
  return null;
}

function rowsOf(plan: CopyPlan): number[] {
  return "from" in plan.rows ? span(plan.rows.from, plan.rows.to) : plan.rows.toArray();
}

/** One row of the copy, or null when a cell of it is not cached. */
function readRow(row: number, plan: CopyPlan, source: CellSource, views: readonly ViewColumn[]): ClipboardCell[] | null {
  const out: ClipboardCell[] = [];
  for (const col of plan.cols) {
    const view = views[col];
    if (view === undefined) continue;
    const value = source.peek(row, view.index);
    if (value === undefined) return null;
    out.push({ value, display: cellDisplayText(value, view) });
  }
  return out;
}

/** The copy from cached rows only; null when any row is missing (then `loadCopyGrid`). Call within the cap. */
export function peekCopyGrid(plan: CopyPlan, source: CellSource, views: readonly ViewColumn[]): ClipboardGrid | null {
  const cells: ClipboardCell[][] = [];
  for (const row of rowsOf(plan)) {
    const read = readRow(row, plan, source, views);
    if (read === null) return null;
    cells.push(read);
  }
  return { cells };
}

/**
 * The copy, fetching missing rows one window at a time and reading each as it lands (the source's cache is
 * smaller than a full copy, so earlier rows may be evicted by later windows). Call within the cap.
 */
export async function loadCopyGrid(
  plan: CopyPlan,
  source: CellSource,
  views: readonly ViewColumn[],
  signal?: AbortSignal,
): Promise<ClipboardGrid> {
  const rows = rowsOf(plan);
  const cells: ClipboardCell[][] = [];
  let i = 0;
  while (i < rows.length) {
    const row = rows[i]!;
    let read = readRow(row, plan, source, views);
    if (read === null) {
      await source.ensure(row, MAX_WINDOW_ROWS, signal);
      read = readRow(row, plan, source, views);
      if (read === null) throw new Error(`row ${row + 1} did not load`);
    }
    cells.push(read);
    i += 1;
  }
  return { cells };
}

/** UTF-8 length; a string's UTF-16 length is a lower bound, so a short one skips the encode. */
function utf8Bytes(text: string, max: number): number {
  if (text.length * 3 <= max) return text.length;
  return new TextEncoder().encode(text).length;
}

/**
 * TSV and Excel HTML for the clipboard, charged against one `copy_max_cells` budget; either flavour over
 * `maxBytes` (UTF-8) throws `CopyPayloadTooLarge`.
 */
export function copyPayload(
  grid: ClipboardGrid,
  maxCells: number = COPY_MAX_CELLS,
  maxBytes: number = MAX_CLIPBOARD_BYTES,
  origin?: EgretOrigin,
): { text: string; html: string } {
  const plain = serializeClipboard(grid, { budget: new ClipboardBudget(maxCells) });
  const payload = origin === undefined ? plain : { text: plain.text, html: withOrigin(plain.html, origin) };
  const bytes = Math.max(utf8Bytes(payload.text, maxBytes), utf8Bytes(payload.html, maxBytes));
  if (bytes > maxBytes) throw new CopyPayloadTooLarge(bytes, maxBytes);
  if (origin !== undefined) rememberCopy(payload.text, origin);
  return payload;
}

/** What a sheet-tab copy reads from its source. */
export interface SheetCopySource {
  peek(row: number, col: number): Cell | undefined;
  input(row: number, col: number): string;
  display(row: number, col: number): string;
  style(row: number, col: number): CellStyle;
}

/**
 * A sheet tab's range as clipboard cells (value, formatted text, formula, number format, bold) plus what was typed in
 * each cell; null while a row of it is not loaded (`ensure` first). Call within `COPY_MAX_CELLS`.
 */
export function sheetCopyGrid(source: SheetCopySource, range: CellRange): { grid: ClipboardGrid; inputs: string[][] } | null {
  const cells: ClipboardCell[][] = [];
  const inputs: string[][] = [];
  for (let r = range.r0; r <= range.r1; r++) {
    const row: ClipboardCell[] = [];
    const typed: string[] = [];
    for (let c = range.c0; c <= range.c1; c++) {
      const value = source.peek(r, c);
      if (value === undefined) return null;
      const input = source.input(r, c);
      const style = source.style(r, c);
      const cell: ClipboardCell = { value, display: source.display(r, c) };
      if (input.startsWith("=")) cell.formula = input;
      if (style.num_fmt !== null) cell.format = style.num_fmt;
      if (style.b) cell.bold = true;
      row.push(cell);
      typed.push(input);
    }
    cells.push(row);
    inputs.push(typed);
  }
  return { grid: { cells }, inputs };
}

/** The sheet-tab copy with its Egret origin (inputs and source range) on the HTML flavour. */
export function sheetCopyPayload(grid: ClipboardGrid, origin: EgretOrigin, maxBytes: number = MAX_CLIPBOARD_BYTES): { text: string; html: string } {
  return copyPayload(grid, COPY_MAX_CELLS, maxBytes, origin);
}

/** The bounding range of a data-tab copy plan, for the Egret origin a sheet tab reads back on paste. */
export function planRange(plan: CopyPlan): CellRange {
  const rows = plan.rows;
  const [r0, r1] = "from" in rows ? [rows.from, rows.to - 1] : [rows.first() ?? 0, rows.last() ?? 0];
  return { r0, c0: Math.min(...plan.cols), r1, c1: Math.max(...plan.cols) };
}
