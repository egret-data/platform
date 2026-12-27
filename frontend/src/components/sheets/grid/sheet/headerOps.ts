import { DEFAULT_COL_WIDTH, DEFAULT_ROW_HEIGHT, type SheetCellSource } from "./SheetCellSource";
import type { Measure, PaintGrid } from "./cellPaint";
import type { CellOp } from "./types";

export type Axis = "row" | "col";
export type HeaderAction = "insert_before" | "insert_after" | "delete" | "hide" | "unhide" | "freeze_to" | "unfreeze";

export { DEFAULT_ROW_HEIGHT };

/** Where Hide writes the size a line had and Show reads it back (a `SheetCellSource`). */
export interface SizeBook {
  size(axis: Axis, index: number): number;
  recall(axis: Axis, index: number): number | undefined;
  remember(axis: Axis, index: number, px: number): void;
}
const MIN_SIZE = { col: 24, row: 12 } as const;
export const MAX_SIZE = 2000;
const FIT_PADDING = 16;
const FIT_MIN = 40;
const FIT_MAX = 600;

/** A dragged size never reaches 0: hiding is its own action. */
export function clampSize(axis: Axis, px: number): number {
  return Math.round(Math.max(MIN_SIZE[axis], Math.min(MAX_SIZE, px)));
}

function sizes(from: number, to: number, px: number): Record<string, number> {
  const out: Record<string, number> = {};
  for (let i = from; i <= to; i++) out[String(i)] = px;
  return out;
}

/** The ops one header-menu action sends; `from..to` is the selected span of rows or columns (inclusive). */
export function headerOps(action: HeaderAction, span: { axis: Axis; from: number; to: number }, frozen: { rows: number; columns: number }, book?: SizeBook): CellOp[] {
  const { axis, from, to } = span;
  const count = to - from + 1;
  const insert = axis === "row" ? "insert_rows" : "insert_cols";
  const del = axis === "row" ? "delete_rows" : "delete_cols";
  const resize = (px: number): CellOp => (axis === "row" ? { op: "resize", rows: sizes(from, to, px) } : { op: "resize", cols: sizes(from, to, px) });
  switch (action) {
    case "insert_before":
      return [{ op: insert, at: from, count }];
    case "insert_after":
      return [{ op: insert, at: to + 1, count }];
    case "delete":
      return [{ op: del, at: from, count }];
    case "hide":
      if (book !== undefined) for (let i = from; i <= to; i++) if (book.size(axis, i) > 0) book.remember(axis, i, book.size(axis, i));
      return [resize(0)];
    case "unhide": {
      const fallback = axis === "row" ? DEFAULT_ROW_HEIGHT : DEFAULT_COL_WIDTH;
      const back: Record<string, number> = {};
      for (let i = from; i <= to; i++) back[String(i)] = book?.recall(axis, i) ?? fallback;
      return [axis === "row" ? { op: "resize", rows: back } : { op: "resize", cols: back }];
    }
    case "freeze_to":
      return [axis === "row" ? { op: "freeze", rows: to + 1, columns: frozen.columns } : { op: "freeze", rows: frozen.rows, columns: to + 1 }];
    case "unfreeze":
      return [{ op: "freeze", rows: 0, columns: 0 }];
  }
}

/** A drag-resize or an autofit as one `resize` op. */
export function resizeOp(axis: Axis, sizesByIndex: Record<string, number>): CellOp {
  return axis === "row" ? { op: "resize", rows: sizesByIndex } : { op: "resize", cols: sizesByIndex };
}

/** Double-click autofit: the widest text among the loaded cells of each column, in the look `styleOf` gives its cell, plus padding. */
export function autofitWidths(source: SheetCellSource, cols: readonly number[], measure: Measure, styleOf: PaintGrid["style"] = (row, col) => source.style(row, col)): Record<string, number> {
  const out: Record<string, number> = {};
  for (const col of cols) {
    const widest = source.loadedTexts(col).reduce((m, { row, text }) => Math.max(m, measure(text, styleOf(row, col))), 0);
    out[String(col)] = widest === 0 ? DEFAULT_COL_WIDTH : Math.round(Math.max(FIT_MIN, Math.min(FIT_MAX, widest + FIT_PADDING)));
  }
  return out;
}
