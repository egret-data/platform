import type { AnyChartParams, VizType } from "@/api/charts";
import type { Cell, SheetViz, VizSource } from "@/api/generated/model";
import { authoredOrderby, honoursOrderby } from "@/components/chart/viz/orderby";
import { getDescriptor } from "@/components/chart/viz/registry";
import { DEFAULT_CHART_TYPE, VIZ_ROW_LIMIT, emptyVizParams } from "./vizTabs";

/** A chart setting: the drawing leaves categories and series in the order the rows come, whatever their type. */
export const KEEP_ROW_ORDER = "sheet.keep_row_order";

type Stored = { version: 2; spec?: { orderby?: unknown[] }; settings?: Record<string, unknown> };

/**
 * A chart over typed cells shows them in the order they are in, unless a sort was asked for. The chart types add a sort
 * of their own to what they build (by name, or by number for a row chart); it is taken out again here. A trend keeps its
 * own, as it finds the period before by date order. Returns `viz` itself when there is nothing to change.
 */
export function inRowOrder(viz: SheetViz): SheetViz {
  const params = viz.params as unknown as Stored;
  if (params?.spec === undefined) return viz;
  const marked = params.settings?.[KEEP_ROW_ORDER] === true;
  let orderby = params.spec.orderby ?? [];
  let keep = false;
  const descriptor = "range" in viz.source ? getDescriptor(viz.viz_type as VizType) : undefined;
  if (descriptor !== undefined) {
    const full = viz.params as unknown as AnyChartParams;
    if (honoursOrderby(descriptor, descriptor.fromParams(full)) && authoredOrderby(full, descriptor).length === 0) {
      orderby = [];
      keep = true;
    }
  }
  if (keep === marked && orderby.length === (params.spec.orderby?.length ?? 0)) return viz;
  const { [KEEP_ROW_ORDER]: _, ...settings } = params.settings ?? {};
  return { ...viz, params: { ...params, spec: { ...params.spec, orderby }, settings: keep ? { ...settings, [KEEP_ROW_ORDER]: true } : settings } as unknown as SheetViz["params"] };
}

const letters = (column: number) => {
  let out = "";
  for (let n = column + 1; n > 0; n = Math.floor((n - 1) / 26)) out = String.fromCharCode(65 + ((n - 1) % 26)) + out;
  return out;
};

/** The names the server gives a range's columns (`table_from_cells` in `viz/range.rs`). */
function headerNames(cells: readonly (Cell | undefined)[], firstColumn: number, headers: boolean): string[] {
  const names: string[] = [];
  cells.forEach((cell, i) => {
    let name = `Column ${letters(firstColumn + i)}`;
    if (headers && cell !== undefined && cell.t !== "null" && cell.t !== "e") {
      const text = cell.t === "b" ? (cell.v ? "TRUE" : "FALSE") : cell.t === "n" ? String(Number(cell.v)) : cell.v;
      if (text.trim() !== "") name = text;
    }
    let unique = name;
    for (let n = 2; names.includes(unique); n++) unique = `${name} (${n})`;
    names.push(unique);
  });
  return names;
}

/**
 * What a new chart of a range starts with: its first column of text or dates as X and its first column of numbers as Y,
 * read from the cells on screen. Undefined when the source is not a range, or its cells show neither.
 */
export function rangeStartParams(source: VizSource, peek: (row: number, col: number) => Cell | undefined): SheetViz["params"] | undefined {
  if (!("range" in source)) return undefined;
  const { range, headers = true } = source.range;
  const columns = Array.from({ length: range.c1 - range.c0 + 1 }, (_, i) => range.c0 + i);
  const names = headerNames(columns.map(c => (headers ? peek(range.r0, c) : undefined)), range.c0, headers);
  const kinds = columns.map(c => {
    let kind: "text" | "number" | null = null;
    for (let r = range.r0 + (headers ? 1 : 0); r <= range.r1; r++) {
      const t = peek(r, c)?.t;
      // One text makes the whole column text, as on the server.
      if (t === "s" || t === "d" || t === "ts" || t === "b") return "text";
      if (t === "n") kind = "number";
    }
    return kind;
  });
  const x = names[kinds.indexOf("text")];
  const y = names[kinds.indexOf("number")];
  if (x === undefined && y === undefined) return undefined;
  const descriptor = getDescriptor(DEFAULT_CHART_TYPE)!;
  const config = { ...(descriptor.defaultConfig as object), ...(x === undefined ? {} : { xAxis: x }), yMetrics: y === undefined ? [] : [`sum:${y}`] } as typeof descriptor.defaultConfig;
  const spec = descriptor.buildSpec(config, { filters: [], rowLimit: VIZ_ROW_LIMIT, temporalUnits: {}, orderby: [] });
  const params = { ...(emptyVizParams(DEFAULT_CHART_TYPE) as object), spec: { ...spec, filters: [] }, settings: descriptor.toSettings(config) } as unknown as SheetViz["params"];
  return inRowOrder({ source, viz_type: DEFAULT_CHART_TYPE, params, filters: [] }).params;
}
