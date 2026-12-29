import type { Anchor, CellRange, ChartPx, SheetViz, VizSource, WorkbookDoc } from "@/api/generated/model";
import { addTab, newTabKey, takenNames } from "../../doc/docOps";
import { newObjectId } from "../../doc/objects";
import { DEFAULT_CHART_TYPE, MAX_RANGE_CELLS, emptyVizParams, nextNumberedName } from "../../viz/vizTabs";
import type { InsertOp } from "../insertTable";
import type { ChartObjectDoc } from "./chartOps";

/** The size of a new chart, at 100 %. */
export const NEW_CHART_PX: ChartPx = { w: 480, h: 300 };
/** The server's limit (`MAX_OBJECTS_PER_SHEET`). */
export const MAX_OBJECTS = 50;

export const NOTHING_TO_CHART = "Select a table, a pivot or at least two cells to chart them.";
export const SHEET_FULL = `This sheet already has the most tables, pivots and charts allowed (${MAX_OBJECTS}).`;

/** What is selected on the open sheet. */
export interface ChartSelection {
  /** The selected table or pivot, and the cells it takes. */
  object: { type: "tab" | "pivot"; id: string; at: CellRange } | null;
  /** The selected cells; null while something over them is what is selected. */
  range: CellRange | null;
}

export type ChartChoice = { why: string; source: null } | { why: null; source: VizSource; beside: CellRange };

const count = (r: CellRange) => (r.r1 - r.r0 + 1) * (r.c1 - r.c0 + 1);

/** What Insert > Chart makes of the selection: a table, a pivot, or the range with its first row as headers. */
export function chartFrom(host: string, objects: number, { object, range }: ChartSelection): ChartChoice {
  if (objects >= MAX_OBJECTS) return { why: SHEET_FULL, source: null };
  if (object !== null) return { why: null, source: object.type === "tab" ? { tab: object.id } : { pivot: object.id }, beside: object.at };
  if (range === null || count(range) < 2) return { why: NOTHING_TO_CHART, source: null };
  if (count(range) > MAX_RANGE_CELLS) return { why: `A chart can read at most ${MAX_RANGE_CELLS.toLocaleString("en-US")} cells; this selection has ${count(range).toLocaleString("en-US")}.`, source: null };
  return { why: null, source: { range: { tab: host, range, headers: true } }, beside: range };
}

/** Right of the selection, so that nothing of it is hidden; under it when it ends at the last column. */
export function chartAnchor(beside: CellRange, sheet: { rows: number; cols: number }): Anchor {
  if (beside.c1 + 1 < sheet.cols) return { r: beside.r0, c: beside.c1 + 1 };
  if (beside.r1 + 1 < sheet.rows) return { r: beside.r1 + 1, c: beside.c0 };
  return { r: beside.r0, c: beside.c0 };
}

function emptyChart(doc: WorkbookDoc, source: VizSource, anchor: Anchor, params = emptyVizParams(DEFAULT_CHART_TYPE)): ChartObjectDoc {
  const names = [...takenNames(doc), ...(doc.tabs ?? []).flatMap(t => t.objects ?? [])];
  return { type: "chart", id: newObjectId(doc), name: nextNumberedName("Chart", names), anchor, px: NEW_CHART_PX, viz: { source, viz_type: DEFAULT_CHART_TYPE, params, filters: [] } };
}

/** The op that puts a new chart on a sheet. */
export function insertChartObject(doc: WorkbookDoc, tab: string, source: VizSource, anchor: Anchor, params?: SheetViz["params"]): InsertOp {
  return { op: "object_insert", tab, object: emptyChart(doc, source, anchor, params) };
}

/** A new sheet with the chart on it, named after it and made active: one change of the document. For a source that fills its own sheet. */
export function withChartSheet(doc: WorkbookDoc, source: VizSource, params?: SheetViz["params"]): { doc: WorkbookDoc; key: string; chart: ChartObjectDoc } {
  const key = newTabKey(doc);
  const chart = emptyChart(doc, source, { r: 1, c: 1 }, params);
  return { doc: addTab(doc, { key, name: chart.name, kind: "sheet", objects: [chart] }), key, chart };
}
