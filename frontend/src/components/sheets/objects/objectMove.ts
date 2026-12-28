/** Where a dragged table lands, and the ops that put it there: whole cells, inside the sheet. Pure; the drag and the dialog share it. */
import type { Anchor, CellRange, TableSize } from "@/api/generated/model";
import type { TableObject } from "../doc/objects";
import type { CellOp } from "../grid/sheet/types";
import type { Axis, Box } from "./geometry";

/** What is dragged: the caption moves the table, an edge or the corner resizes it. */
export type Grip = "move" | "right" | "bottom" | "corner";
export interface Place {
  anchor: Anchor;
  size: TableSize;
}

/** What `useObjectDrag` needs to know of one kind of object: how a grip moves it, and the ops of a change. */
export interface DragModel<G extends string, P> {
  /** Which object; another one, or another `place`, ends a drag. */
  key: string;
  place: P;
  /** The place after the grip was dragged by `dx`, `dy` sheet pixels. `box` is where the object stood when it was grabbed. */
  drag: (grip: G, from: P, box: Box, dx: number, dy: number, rows: Axis, cols: Axis) => P;
  /** The change from one place to the other, sent as one request; none when nothing changed. */
  ops: (from: P, to: P) => CellOp[];
  /** The ways the sheet scrolls along when the pointer nears its edge. */
  scrolls: (grip: G) => { x: boolean; y: boolean };
}

export const MAX_SIDE = 500;
/** The caption and the header come before the data rows. */
const HEAD = 2;
const between = (n: number, low: number, high: number) => Math.max(low, Math.min(n, high));

export const placeOf = (t: Pick<TableObject, "anchor" | "size">): Place => ({ anchor: { r: t.anchor.r, c: t.anchor.c }, size: { rows: t.size.rows, cols: t.size.cols } });
export const rangeOfPlace = ({ anchor: { r, c }, size }: Place): CellRange => ({ r0: r, c0: c, r1: r + size.rows + HEAD - 1, c1: c + size.cols - 1 });

/** The line that starts nearest to this pixel; `count` is the end of the sheet. */
export function lineAt(axis: Axis, px: number): number {
  const i = axis.indexAt(Math.max(0, px));
  return px - axis.offset(i) > axis.offset(i + 1) - px ? i + 1 : i;
}

/** The place after the grip was dragged by `dx`, `dy` sheet pixels. `box` is where the table stood when it was grabbed. */
export function dragPlace(grip: Grip, from: Place, box: Box, dx: number, dy: number, rows: Axis, cols: Axis): Place {
  const { anchor, size } = from;
  if (grip === "move") {
    return { size, anchor: { r: between(lineAt(rows, box.y + dy), 0, Math.max(0, rows.count - size.rows - HEAD)), c: between(lineAt(cols, box.x + dx), 0, Math.max(0, cols.count - size.cols)) } };
  }
  const high = lineAt(rows, box.y + box.h + dy) - anchor.r - HEAD;
  const wide = lineAt(cols, box.x + box.w + dx) - anchor.c;
  return {
    anchor,
    size: {
      rows: grip === "right" ? size.rows : between(high, 1, Math.min(MAX_SIDE, rows.count - anchor.r - HEAD)),
      cols: grip === "bottom" ? size.cols : between(wide, 1, Math.min(MAX_SIDE, cols.count - anchor.c)),
    },
  };
}

/** The ops from one place to the other; none when nothing changed. Of a move and a shrink the shrink goes first: the smaller table needs less room. */
export function placeOps(id: string, from: Place, to: Place): CellOp[] {
  const move: CellOp[] = from.anchor.r === to.anchor.r && from.anchor.c === to.anchor.c ? [] : [{ op: "object_move", id, anchor: to.anchor }];
  const resize: CellOp[] = from.size.rows === to.size.rows && from.size.cols === to.size.cols ? [] : [{ op: "object_resize", id, size: to.size }];
  return to.size.rows <= from.size.rows && to.size.cols <= from.size.cols ? [...resize, ...move] : [...move, ...resize];
}

/** The drag of a table. A grip changes its place or its size, never both, so this is one op. */
export function tableDrag(table: TableObject): DragModel<Grip, Place> {
  return {
    key: table.id,
    place: placeOf(table),
    drag: dragPlace,
    ops: (from, to) => placeOps(table.id, from, to),
    scrolls: grip => ({ x: grip !== "bottom", y: grip !== "right" }),
  };
}
