/** What can be done to a chart that floats on a sheet, as cell ops (plan G5 T6). Pure: whoever sends them tells the person of a refusal. */
import type { Anchor, ChartPx, SheetObject, WorkbookDoc } from "@/api/generated/model";
import { uniqueTabName } from "../../doc/docOps";
import { newObjectId } from "../../doc/objects";
import type { CellOp } from "../../grid/sheet/types";

export type ChartObjectDoc = Extract<SheetObject, { type: "chart" }>;

/** The server's limits (`ChartPx`), in pixels at 100 %. */
export const MIN_PX: ChartPx = { w: 120, h: 80 };
export const MAX_PX: ChartPx = { w: 4000, h: 4000 };

export type Restack = "front" | "back" | "forward" | "backward";

const same = (a: Anchor, b: Anchor) => a.r === b.r && a.c === b.c;

function move(chart: ChartObjectDoc, anchor: Anchor): CellOp[] {
  return same(chart.anchor, anchor) ? [] : [{ op: "object_move", id: chart.id, anchor }];
}

function resize(chart: ChartObjectDoc, px: ChartPx): CellOp[] {
  return chart.px.w === px.w && chart.px.h === px.h ? [] : [{ op: "object_resize", id: chart.id, px }];
}

/**
 * The chart's new place among the sheet's objects; the last one is on top. Charts always lie over tables and pivots, so only the other
 * charts count: one step passes one chart, not a table that happens to stand between them in the list. Nothing when it is there already.
 */
function order(objects: readonly SheetObject[], id: string, to: Restack): CellOp[] {
  const charts = objects.flatMap((o, i) => (o.type === "chart" ? [{ id: o.id, i }] : []));
  const at = charts.findIndex(c => c.id === id);
  if (at < 0) return [];
  const next = to === "front" ? charts.length - 1 : to === "back" ? 0 : to === "forward" ? Math.min(charts.length - 1, at + 1) : Math.max(0, at - 1);
  return next === at ? [] : [{ op: "object_order", id, index: charts[next]!.i }];
}

/** Only the name: the server keeps the stored size and place whatever the body says. */
function rename(chart: ChartObjectDoc, name: string): CellOp[] {
  const next = name.trim();
  return next === "" || next === chart.name ? [] : [{ op: "object_update", object: { ...chart, name: next } }];
}

function remove(chart: ChartObjectDoc): CellOp[] {
  return [{ op: "object_delete", id: chart.id }];
}

/** A copy one cell down and right, on top, under an id and a name of its own. */
function duplicate(doc: WorkbookDoc, chart: ChartObjectDoc): CellOp[] {
  const names = (doc.tabs ?? []).flatMap(t => [t, ...(t.objects ?? [])]);
  const { home: _home, fill_sheet: _fill, ...rest } = chart;
  return [{ op: "object_insert", object: { ...structuredClone(rest), id: newObjectId(doc), name: uniqueTabName(chart.name, names), anchor: { r: chart.anchor.r + 1, c: chart.anchor.c + 1 } } }];
}

export const chartOps = { move, resize, order, rename, remove, duplicate };
