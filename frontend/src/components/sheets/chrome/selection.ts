import type { GridSelection } from "@glide-grid";
import type { RowsRange } from "@/api/generated/model";

/** Rows one `{from, to}` summary may span (the server's `SUMMARY_MAX_ROWS`, B6). */
export const SUMMARY_MAX_ROWS = 100_000;

/** What the status bar summarises: one column's half-open row range, a whole column, or several columns. */
export type SheetSelection =
  | { kind: "cells"; column: string; from: number; to: number }
  | { kind: "column"; column: string }
  | { kind: "multi" };

export type SummaryPlan =
  | { kind: "none" }
  | { kind: "multi" }
  | { kind: "too_large" }
  | { kind: "request"; column: string; rows: RowsRange | "all" };

/**
 * The grid's selection in summary terms. `columnIds` are the visible columns in grid order, so a grid
 * column index maps to a source column id.
 */
export function selectionFromGrid(gs: GridSelection, columnIds: readonly string[]): SheetSelection | null {
  if (gs.columns.length > 0) {
    if (gs.columns.length !== 1 || gs.rows.length > 0) return { kind: "multi" };
    const column = columnIds[gs.columns.first() ?? -1];
    return column === undefined ? null : { kind: "column", column };
  }
  if (gs.rows.length > 0) return { kind: "multi" };
  const current = gs.current;
  if (current === undefined) return null;
  if (current.rangeStack.length > 0 || current.range.width !== 1) return { kind: "multi" };
  const column = columnIds[current.range.x];
  if (column === undefined) return null;
  return { kind: "cells", column, from: current.range.y, to: current.range.y + current.range.height };
}

/**
 * Which `/summary` call a selection needs. A whole column, or a range that covers every row, asks for
 * `all`; any other range larger than the cap is refused here rather than sent.
 */
export function planSummary(selection: SheetSelection | null, total: number | null): SummaryPlan {
  if (selection === null) return { kind: "none" };
  if (selection.kind === "multi") return { kind: "multi" };
  if (selection.kind === "column") return { kind: "request", column: selection.column, rows: "all" };
  const rows = selection.to - selection.from;
  if (rows < 2) return { kind: "none" };
  if (total !== null && selection.from === 0 && selection.to >= total) {
    return { kind: "request", column: selection.column, rows: "all" };
  }
  if (rows > SUMMARY_MAX_ROWS) return { kind: "too_large" };
  return { kind: "request", column: selection.column, rows: { from: selection.from, to: selection.to } };
}
