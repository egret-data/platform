/** Where the keys go between a sheet's cells and the tables over them (plan G3, keyboard contract). Pure: no focus, no DOM. */
import type { CellRange } from "@/api/generated/model";

export interface CellPos {
  r: number;
  c: number;
}

export interface KeyEventLike {
  key: string;
  ctrlKey?: boolean;
  metaKey?: boolean;
  altKey?: boolean;
  shiftKey?: boolean;
  isComposing?: boolean;
}

/** What a table shows: its first and last data row on screen, the rows its source has (null until counted) and its columns. */
export interface TableView {
  firstRow: number;
  lastRow: number;
  rows: number | null;
  cols: number;
}

export type NavResult = { to: "table"; row: number; col: number } | { to: "host"; r: number; c: number } | { to: "scroll" } | { to: "stay" };

const ARROWS = new Set(["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight"]);
const between = (n: number, low: number, high: number) => Math.max(low, Math.min(n, high));
const covers = (f: CellRange, r: number, c: number) => r >= f.r0 && r <= f.r1 && c >= f.c0 && c <= f.c1;
const crosses = (a: CellRange, b: CellRange) => a.r0 <= b.r1 && a.r1 >= b.r0 && a.c0 <= b.c1 && a.c1 >= b.c0;

/** The sheet row a data row is drawn on; one scrolled out of the box counts as its first or last row. */
export const hostRowOf = (row: number, view: Pick<TableView, "firstRow">, f: CellRange) => between(f.r0 + 2 + row - view.firstRow, f.r0 + 2, f.r1);

/** The data cell nearest to a sheet cell in the table's box: the caption and the header lead to the first row on screen. */
export function entryCell(at: CellPos, view: TableView, f: CellRange): { row: number; col: number } {
  const last = Math.max(view.firstRow, Math.min(view.lastRow, (view.rows ?? Infinity) - 1));
  return { row: between(view.firstRow + at.r - f.r0 - 2, view.firstRow, last), col: between(at.c - f.c0, 0, Math.max(0, view.cols - 1)) };
}

/**
 * Where a key pressed in a table goes; null when the key is not one that moves (the grid, the table or the browser has it).
 * Past the end of the sheet there is no cell to leave to: the selection stays on the table's edge.
 */
export function tableKey(e: KeyEventLike, at: { row: number; col: number }, view: TableView, footprint: CellRange, sheet: { rows: number; cols: number } = { rows: Infinity, cols: Infinity }): NavResult | null {
  if (e.isComposing === true || e.ctrlKey === true || e.metaKey === true || e.altKey === true) return null;
  const { row, col } = at;
  const lastCol = Math.max(0, view.cols - 1);
  const f = footprint;
  const down = (): NavResult => {
    if (view.rows !== null && row >= view.rows - 1) return { to: "stay" };
    return row >= view.lastRow ? { to: "scroll" } : { to: "table", row: row + 1, col };
  };
  const right = f.c1 + 1 < sheet.cols ? f.c1 + 1 : null;
  if (e.key === "Escape") return f.r1 + 1 < sheet.rows ? { to: "host", r: f.r1 + 1, c: f.c0 } : { to: "table", row: view.lastRow, col: 0 };
  if (e.key === "Tab") {
    const r = hostRowOf(row, view, f);
    if (e.shiftKey === true) return f.c0 > 0 ? { to: "host", r, c: f.c0 - 1 } : { to: "table", row, col: 0 };
    return right === null ? { to: "table", row, col: lastCol } : { to: "host", r, c: right };
  }
  if (e.key === "Enter") return e.shiftKey === true ? { to: "table", row: Math.max(0, row - 1), col } : down();
  if (!ARROWS.has(e.key) || e.shiftKey === true) return null;
  switch (e.key) {
    case "ArrowDown":
      return down();
    case "ArrowUp":
      if (row > 0) return { to: "table", row: row - 1, col };
      return f.r0 > 0 ? { to: "host", r: f.r0 - 1, c: Math.min(f.c0 + col, f.c1) } : { to: "stay" };
    case "ArrowLeft":
      if (col > 0) return { to: "table", row, col: col - 1 };
      return f.c0 > 0 ? { to: "host", r: hostRowOf(row, view, f), c: f.c0 - 1 } : { to: "stay" };
    default:
      if (col < lastCol) return { to: "table", row, col: col + 1 };
      return right === null ? { to: "stay" } : { to: "host", r: hostRowOf(row, view, f), c: right };
  }
}

/**
 * A range that is dragged or stretched from `anchor`, cut where it meets a table: it stops at the table's edge, on the side that
 * keeps more cells. A table the anchor itself is under does not cut it.
 */
export function clampHostRange(anchor: CellPos, range: CellRange, footprints: readonly CellRange[]): CellRange {
  let out = range;
  for (const f of footprints) {
    if (covers(f, anchor.r, anchor.c) || !crosses(out, f)) continue;
    const cuts: CellRange[] = [];
    if (anchor.r < f.r0) cuts.push({ ...out, r1: f.r0 - 1 });
    if (anchor.r > f.r1) cuts.push({ ...out, r0: f.r1 + 1 });
    if (anchor.c < f.c0) cuts.push({ ...out, c1: f.c0 - 1 });
    if (anchor.c > f.c1) cuts.push({ ...out, c0: f.c1 + 1 });
    const cells = (x: CellRange) => (x.r1 - x.r0 + 1) * (x.c1 - x.c0 + 1);
    out = cuts.reduce((best, cut) => (cells(cut) > cells(best) ? cut : best));
  }
  return out;
}

/** Where a jump along one row or column (Ctrl+arrow) ends when tables lie on its way: on the last cell before the first of them. */
export function stopBefore(from: CellPos, to: CellPos, footprints: readonly CellRange[]): CellPos {
  const line = clampHostRange(from, { r0: Math.min(from.r, to.r), c0: Math.min(from.c, to.c), r1: Math.max(from.r, to.r), c1: Math.max(from.c, to.c) }, footprints);
  return { r: to.r >= from.r ? line.r1 : line.r0, c: to.c >= from.c ? line.c1 : line.c0 };
}
