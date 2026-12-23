// Fill handle, its double-click and Ctrl+D / Ctrl+R as `fill` ops (spec §6.3). The browser only says which cells
// to fill from which; the server copies, shifts references and continues series (S2-9). `dst` always includes `src`,
// like Excel's AutoFill destination.
import type { CellOp, CellRange } from "./types";

interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

const toRange = (r: Rect): CellRange => ({ r0: r.y, c0: r.x, r1: r.y + r.height - 1, c1: r.x + r.width - 1 });
const contains = (outer: CellRange, inner: CellRange) => outer.r0 <= inner.r0 && outer.c0 <= inner.c0 && outer.r1 >= inner.r1 && outer.c1 >= inner.c1;
const same = (a: CellRange, b: CellRange) => a.r0 === b.r0 && a.c0 === b.c0 && a.r1 === b.r1 && a.c1 === b.c1;

/** A fill-handle drag in any of the four directions (the grid's pattern source and destination); Ctrl held → series. */
export function fillFromHandle(source: Rect, destination: Rect, series: boolean): CellOp | null {
  const src = toRange(source);
  const dst = toRange(destination);
  if (!contains(dst, src) || same(dst, src)) return null;
  return { op: "fill", src, dst, series };
}

export interface FillDataSource {
  rowCount(): number;
  input(row: number, col: number): string;
}

/** The last row of a block of data in `col` that starts at `from`, or -1 when `from` is empty. */
function blockEnd(source: FillDataSource, col: number, from: number): number {
  const rows = source.rowCount();
  if (col < 0 || from >= rows || source.input(from, col) === "") return -1;
  let row = from;
  while (row + 1 < rows && source.input(row + 1, col) !== "") row++;
  return row;
}

/** Double-click on the fill handle: down to the last row of the adjacent column's data (left first, then right). */
export function fillDownToData(src: CellRange, source: FillDataSource): CellOp | null {
  for (const col of [src.c0 - 1, src.c1 + 1]) {
    const end = blockEnd(source, col, src.r1 + 1);
    if (end > src.r1) return { op: "fill", src: { ...src }, dst: { ...src, r1: end }, series: false };
  }
  return null;
}

/** Ctrl+D: the selection's top row down over it; one cell copies the cell above. */
export function fillDownKey(sel: CellRange): CellOp | null {
  if (sel.r0 === sel.r1) {
    if (sel.r0 === 0) return null;
    return { op: "fill", src: { ...sel, r0: sel.r0 - 1, r1: sel.r0 - 1 }, dst: { ...sel, r0: sel.r0 - 1 }, series: false };
  }
  return { op: "fill", src: { ...sel, r1: sel.r0 }, dst: { ...sel }, series: false };
}

/** Ctrl+R: the selection's left column right over it; one cell copies the cell on the left. */
export function fillRightKey(sel: CellRange): CellOp | null {
  if (sel.c0 === sel.c1) {
    if (sel.c0 === 0) return null;
    return { op: "fill", src: { ...sel, c0: sel.c0 - 1, c1: sel.c0 - 1 }, dst: { ...sel, c0: sel.c0 - 1 }, series: false };
  }
  return { op: "fill", src: { ...sel, c1: sel.c0 }, dst: { ...sel }, series: false };
}
