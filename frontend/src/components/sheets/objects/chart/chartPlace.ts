/** Where a dragged chart lands: its corner on a cell, its size free in pixels (plan G5 C1). Pure. */
import type { Anchor, ChartPx } from "@/api/generated/model";
import type { CellOp } from "../../grid/sheet/types";
import { lineAt, type DragModel } from "../objectMove";
import type { Axis, Box } from "../geometry";
import { chartOps, MAX_PX, MIN_PX, type ChartObjectDoc } from "./chartOps";

export type ChartGrip = "move" | "n" | "ne" | "e" | "se" | "s" | "sw" | "w" | "nw";
export interface ChartPlace {
  anchor: Anchor;
  px: ChartPx;
}

const between = (n: number, low: number, high: number) => Math.max(low, Math.min(n, high));

/** One side at the far end: any pixel within the limits. */
const farSide = (px: number, by: number, zoom: number, min: number, max: number) => between(Math.round(px + by / zoom), min, max);

/** One side at the near end: the corner stays on a line of the sheet and the far end stays where it is. */
function nearSide(axis: Axis, line: number, start: number, px: number, by: number, zoom: number, min: number, max: number): { line: number; px: number } {
  const end = start + px * zoom;
  let next = Math.min(axis.count - 1, lineAt(axis, between(start + by, end - max * zoom, end - min * zoom)));
  // The nearest line may lie just past a limit: the one before it, or after it, is inside.
  while (next > 0 && end - axis.offset(next) < min * zoom) next -= 1;
  while (next < axis.count - 1 && end - axis.offset(next) > max * zoom) next += 1;
  return next === line ? { line, px } : { line: next, px: between(Math.round((end - axis.offset(next)) / zoom), min, max) };
}

export function dragChart(grip: ChartGrip, from: ChartPlace, box: Box, dx: number, dy: number, rows: Axis, cols: Axis, zoom: number): ChartPlace {
  if (grip === "move") {
    return { px: from.px, anchor: { r: Math.min(rows.count - 1, lineAt(rows, box.y + dy)), c: Math.min(cols.count - 1, lineAt(cols, box.x + dx)) } };
  }
  let { r, c } = from.anchor;
  let { w, h } = from.px;
  if (grip.includes("e")) w = farSide(w, dx, zoom, MIN_PX.w, MAX_PX.w);
  if (grip.includes("s")) h = farSide(h, dy, zoom, MIN_PX.h, MAX_PX.h);
  if (grip.includes("w")) ({ line: c, px: w } = nearSide(cols, c, box.x, w, dx, zoom, MIN_PX.w, MAX_PX.w));
  if (grip.includes("n")) ({ line: r, px: h } = nearSide(rows, r, box.y, h, dy, zoom, MIN_PX.h, MAX_PX.h));
  return { anchor: { r, c }, px: { w, h } };
}

export const placeOfChart = ({ anchor, px }: ChartObjectDoc): ChartPlace => ({ anchor: { r: anchor.r, c: anchor.c }, px: { w: px.w, h: px.h } });

/** The drag of a chart, for `useObjectDrag`. Its near sides move the corner too: both ops go in one request, which is one undo step. */
export function chartDrag(chart: ChartObjectDoc, zoom: number): DragModel<ChartGrip, ChartPlace> {
  return {
    key: chart.id,
    place: placeOfChart(chart),
    drag: (grip, from, box, dx, dy, rows, cols) => dragChart(grip, from, box, dx, dy, rows, cols, zoom),
    ops: (from, to): CellOp[] => {
      const start = { ...chart, ...from };
      return [...chartOps.resize(start, to.px), ...chartOps.move(start, to.anchor)];
    },
    scrolls: grip => ({ x: grip !== "n" && grip !== "s", y: grip !== "e" && grip !== "w" }),
  };
}
