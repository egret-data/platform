import type { Anchor, CellRange, CellStyle, ObjectHeader, PivotView, SheetCell } from "@/api/generated/model";

/** One pivot as this viewer sees it on the sheet. */
export interface PivotPlace {
  id: string;
  name: string;
  view: PivotView;
  anchor: Anchor;
  /** The cells it covers on screen: its output, those of the picture before while `held`, else its anchor alone. */
  range: CellRange;
  /** Its new values are not known yet, and the picture before is still shown, dimmed. */
  held: boolean;
  /** `row:column` on the sheet → the group label there. */
  toggles: ReadonlyMap<string, PivotToggle>;
}

/** A group label that opens and closes; `at` is relative to the pivot's anchor, as the server takes it. */
export interface PivotToggle {
  id: string;
  at: Anchor;
  collapsed: boolean;
}

/** The cells of the picture before, with the looks they had. */
export interface HeldPivot {
  id: string;
  range: CellRange;
  cells: ReadonlyMap<string, { cell: SheetCell; style: CellStyle }>;
}

export const cellKey = (r: number, c: number) => `${r}:${c}`;
export const contains = (range: CellRange, r: number, c: number) => r >= range.r0 && r <= range.r1 && c >= range.c0 && c <= range.c1;
export const intersects = (a: CellRange, b: CellRange) => a.r0 <= b.r1 && a.r1 >= b.r0 && a.c0 <= b.c1 && a.c1 >= b.c0;
export const within = (inner: CellRange, outer: CellRange) => contains(outer, inner.r0, inner.c0) && contains(outer, inner.r1, inner.c1);

function moved(range: CellRange, dr: number, dc: number): CellRange {
  return { r0: range.r0 + dr, c0: range.c0 + dc, r1: range.r1 + dr, c1: range.c1 + dc };
}

/** The pivots of a sheet's object headers. A server without pivot cells sends none. */
export function placesOf(headers: readonly ObjectHeader[]): PivotPlace[] {
  return headers.flatMap((h): PivotPlace[] => {
    if (h.type !== "pivot" || h.pivot == null) return [];
    const { anchor, pivot: view } = h;
    const size = view.state === "ok" && view.extent != null ? view.extent : { rows: 1, cols: 1 };
    const toggles = new Map(view.toggles.map(t => [cellKey(anchor.r + t.r, anchor.c + t.c), { id: h.id, at: { r: t.r, c: t.c }, collapsed: t.collapsed }] as const));
    return [{ id: h.id, name: h.name, view, anchor, range: { r0: anchor.r, c0: anchor.c, r1: anchor.r + Math.max(1, size.rows) - 1, c1: anchor.c + Math.max(1, size.cols) - 1 }, held: false, toggles }];
  });
}

/** `next`, not calculated yet, shown in the size and with the group marks of the picture before, wherever its anchor is now. */
export function holdPlace(next: PivotPlace, before: PivotPlace): PivotPlace {
  const dr = next.anchor.r - before.anchor.r;
  const dc = next.anchor.c - before.anchor.c;
  const toggles = new Map([...before.toggles.values()].map(t => [cellKey(next.anchor.r + t.at.r, next.anchor.c + t.at.c), t] as const));
  return { ...next, range: moved(before.range, dr, dc), held: true, toggles };
}

/** The kept cells moved with the pivot's anchor. */
export function moveHeld(held: HeldPivot, dr: number, dc: number): HeldPivot {
  if (dr === 0 && dc === 0) return held;
  const cells = new Map([...held.cells.values()].map(x => [cellKey(x.cell.r + dr, x.cell.c + dc), { ...x, cell: { ...x.cell, r: x.cell.r + dr, c: x.cell.c + dc } }] as const));
  return { ...held, range: moved(held.range, dr, dc), cells };
}
