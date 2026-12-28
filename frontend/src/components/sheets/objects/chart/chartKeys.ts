/** A chart from the keyboard: where one press puts it, the order of Tab, and what it is called (plan G5 T9). Pure, but for what finds and shows it on the page. */
import type { SheetObject } from "@/api/generated/model";
import { CHART_TYPES } from "@/components/chart/chartTypes";
import { formatAddress } from "../../shell/nameBoxParse";
import type { Axis } from "../geometry";
import { MAX_PX, MIN_PX, type ChartObjectDoc } from "./chartOps";
import type { ChartPlace } from "./chartPlace";

export type ArrowKey = "ArrowUp" | "ArrowDown" | "ArrowLeft" | "ArrowRight";
export const isArrow = (key: string): key is ArrowKey => key === "ArrowUp" || key === "ArrowDown" || key === "ArrowLeft" || key === "ArrowRight";

const between = (n: number, low: number, high: number) => Math.max(low, Math.min(n, high));
const sizeOf = (axis: Axis, line: number) => axis.offset(line + 1) - axis.offset(line);

/** The next line that shows, or the one it is on at the end of the sheet. */
function nextLine(axis: Axis, line: number, by: 1 | -1): number {
  for (let i = line + by; i >= 0 && i < axis.count; i += by) if (sizeOf(axis, i) > 0) return i;
  return line;
}

/** One side longer or shorter up to the next line of the sheet. An edge within a pixel of a line is on it: the zoom rounds. */
function nextSize(axis: Axis, line: number, px: number, by: 1 | -1, zoom: number, min: number, max: number): number {
  const start = axis.offset(line);
  const edge = start + px * zoom;
  const end = axis.offset(axis.count);
  let to: number;
  if (by === 1 && edge >= end - 1) to = edge + sizeOf(axis, nextLine(axis, axis.count, -1));
  else {
    let i = axis.indexAt(edge);
    if (by === 1) while (axis.offset(i) <= edge + 1) i += 1;
    else {
      i += 1;
      while (i > 0 && axis.offset(i) >= edge - 1) i -= 1;
    }
    to = axis.offset(i);
  }
  return between(Math.round((to - start) / zoom), min, max);
}

/** Where one press of an arrow puts the chart, with Shift its size; null when it can go no further. */
export function stepChart(key: ArrowKey, size: boolean, from: ChartPlace, rows: Axis, cols: Axis, zoom: number): ChartPlace | null {
  const by = key === "ArrowRight" || key === "ArrowDown" ? 1 : -1;
  const across = key === "ArrowLeft" || key === "ArrowRight";
  let { r, c } = from.anchor;
  let { w, h } = from.px;
  if (!size && across) c = nextLine(cols, c, by);
  else if (!size) r = nextLine(rows, r, by);
  else if (across) w = nextSize(cols, c, w, by, zoom, MIN_PX.w, MAX_PX.w);
  else h = nextSize(rows, r, h, by, zoom, MIN_PX.h, MAX_PX.h);
  return r === from.anchor.r && c === from.anchor.c && w === from.px.w && h === from.px.h ? null : { anchor: { r, c }, px: { w, h } };
}

/** The charts over the cells of a sheet as they are read: from the top, then from the left. What lies on top of what plays no part. */
export function chartsInOrder(objects: readonly SheetObject[]): ChartObjectDoc[] {
  return objects.filter((o): o is ChartObjectDoc => o.type === "chart" && o.fill_sheet !== true).sort((a, b) => a.anchor.r - b.anchor.r || a.anchor.c - b.anchor.c);
}

/** The frame of a chart that is on the page now: what takes the focus. */
export const chartFrame = (id: string): HTMLElement | null => document.querySelector(`[data-object-id="${CSS.escape(id)}"] [data-name="chart-object"]`);

/** "Revenue by month, bar chart, at G20, 2 of 5". */
export function chartLabel(chart: ChartObjectDoc, objects: readonly SheetObject[]): string {
  const type = CHART_TYPES.find(t => t.key === chart.viz.viz_type)?.name.toLowerCase();
  const said = [chart.name, type === undefined ? "chart" : `${type} chart`];
  if (chart.fill_sheet === true) return [...said, "fills this sheet"].join(", ");
  const order = chartsInOrder(objects);
  const at = order.findIndex(c => c.id === chart.id);
  return [...said, `at ${formatAddress(chart.anchor.r, chart.anchor.c)}`, ...(at < 0 ? [] : [`${at + 1} of ${order.length}`])].join(", ");
}

interface Span {
  lo: number;
  hi: number;
}

/** How far to scroll so that a chart is seen. One larger than the view shows its start; `end`: the side that is being sized. */
export function revealBy(object: Span, view: Span, end: boolean): number {
  if (object.hi - object.lo > view.hi - view.lo) return end ? object.hi - view.hi : object.lo - view.lo;
  return object.lo < view.lo ? object.lo - view.lo : Math.max(0, object.hi - view.hi);
}

/** Scrolls the sheet until this object is seen, by no more than it takes. */
export function revealObject(object: Element | null | undefined, scroller: HTMLElement | null, end: { x: boolean; y: boolean } = { x: false, y: false }): void {
  const pane = object?.parentElement;
  if (object == null || pane == null || scroller === null) return;
  const view = pane.getBoundingClientRect();
  const box = object.getBoundingClientRect();
  // What lies in the frozen columns does not scroll sideways.
  const dx = pane.dataset.pinned === "true" ? 0 : revealBy({ lo: box.left, hi: box.right }, { lo: view.left, hi: view.right }, end.x);
  const dy = revealBy({ lo: box.top, hi: box.bottom }, { lo: view.top, hi: view.bottom }, end.y);
  if (dx !== 0 || dy !== 0) scroller.scrollBy(dx, dy);
}
