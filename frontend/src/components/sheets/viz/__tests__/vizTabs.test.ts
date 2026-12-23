import { describe, expect, it } from "vitest";
import type { SheetColumnMeta, SheetTab, WorkbookDoc } from "@/api/generated/model";
import {
  SHEET_CHART_TYPES,
  chartEditorFields,
  formatA1Range,
  insertChartTab,
  insertPivotTab,
  missingFieldText,
  parseA1Range,
  rangeColumns,
  removeFieldsFromParams,
  vizSourceOf,
} from "../vizTabs";

function col(over: Partial<SheetColumnMeta> & Pick<SheetColumnMeta, "id" | "type">): SheetColumnMeta {
  return { title: over.id, key: false, masked: false, calc: false, formula: null, error: null, ...over };
}
const data = (key: string, name: string): SheetTab => ({ key, name, kind: "data" }) as SheetTab;
const sheet = (key: string, name: string): SheetTab => ({ key, name, kind: "sheet" });
function pivot(key: string, name: string, source: string, settings: Record<string, unknown> = {}): SheetTab {
  return {
    key, name, kind: "pivot",
    viz: { source: { tab: source }, viz_type: "pivot_table", params: { version: 2, spec: {}, settings }, filters: [] },
  } as SheetTab;
}
const doc = (tabs: SheetTab[], active = tabs[0]!.key): WorkbookDoc => ({ schema: 1, tabs, active_tab: active });

describe("SHEET_CHART_TYPES", () => {
  it("is exactly the spec §6.1 list", () => {
    expect([...SHEET_CHART_TYPES]).toEqual([
      "bar", "row", "line", "area", "scatter", "combo", "pie", "scalar", "smartscalar", "progress", "gauge", "funnel",
      "waterfall", "boxplot", "sankey",
    ]);
    for (const no of ["table", "pivot_table", "object", "map"]) expect(SHEET_CHART_TYPES).not.toContain(no);
  });
});

describe("insertPivotTab", () => {
  it("adds 'Pivot 1' on the data tab with an empty v2 pivot and switches to it", () => {
    const next = insertPivotTab(doc([data("t1", "Sales")]), "t1");
    const added = next.tabs!.at(-1)!;
    expect(next.active_tab).toBe(added.key);
    expect(added).toMatchObject({ name: "Pivot 1", kind: "pivot" });
    expect(added.viz!.source).toEqual({ tab: "t1" });
    expect(added.viz!.viz_type).toBe("pivot_table");
    expect(added.viz!.filters).toEqual([]);
    const params = added.viz!.params as { version: number; spec: Record<string, unknown>; settings: Record<string, unknown> };
    expect(params.version).toBe(2);
    expect(params.spec).toMatchObject({ metrics: [], dimensions: [], columns: [], filters: [], row_limit: 10000 });
    expect(params.settings).toMatchObject({ "pivot.rows": [], "pivot.cols": [], "pivot.metrics": [] });
  });

  it("takes the next free number, case-insensitively", () => {
    const next = insertPivotTab(doc([data("t1", "Sales"), pivot("t2", "pivot 1", "t1"), pivot("t3", "Pivot 3", "t1")]), "t1");
    expect(next.tabs!.at(-1)!.name).toBe("Pivot 2");
    expect(next.tabs!.at(-1)!.key).toBe("t4");
  });

  it("refuses a source that is not a data tab", () => {
    const before = doc([data("t1", "Sales"), sheet("t2", "Sheet1")]);
    expect(insertPivotTab(before, "t2")).toBe(before);
    expect(insertPivotTab(before, "nope")).toBe(before);
  });
});

describe("insertChartTab", () => {
  const tabs = [data("t1", "Sales"), pivot("t2", "Revenue by region", "t1"), sheet("t3", "Sheet1")];

  it("from a data tab reads the tab", () => {
    const added = insertChartTab(doc(tabs), { tab: "t1" }).tabs!.at(-1)!;
    expect(added).toMatchObject({ name: "Chart 1", kind: "chart" });
    expect(added.viz).toMatchObject({ source: { tab: "t1" }, viz_type: "bar", filters: [] });
    expect((added.viz!.params as { version: number }).version).toBe(2);
  });

  it("from a pivot reads the pivot", () => {
    const added = insertChartTab(doc(tabs, "t2"), { pivot: "t2" }).tabs!.at(-1)!;
    expect(added.viz!.source).toEqual({ pivot: "t2" });
  });

  it("from a selected range keeps the range with headers on", () => {
    const range = { r0: 0, c0: 0, r1: 12, c1: 3 };
    const next = insertChartTab(doc(tabs, "t3"), { range: { tab: "t3", range, headers: true } });
    expect(next.tabs!.at(-1)!.viz!.source).toEqual({ range: { tab: "t3", range, headers: true } });
    expect(next.active_tab).toBe(next.tabs!.at(-1)!.key);
  });

  it("refuses a source of the wrong kind", () => {
    const before = doc(tabs);
    expect(insertChartTab(before, { tab: "t2" })).toBe(before);
    expect(insertChartTab(before, { pivot: "t1" })).toBe(before);
    expect(insertChartTab(before, { range: { tab: "t1", range: { r0: 0, c0: 0, r1: 1, c1: 1 }, headers: true } })).toBe(before);
  });
});

describe("vizSourceOf", () => {
  it("names the tab each source form reads", () => {
    expect(vizSourceOf({ tab: "t1" })).toEqual({ kind: "tab", key: "t1" });
    expect(vizSourceOf({ pivot: "t2" })).toEqual({ kind: "pivot", key: "t2" });
    expect(vizSourceOf({ range: { tab: "t3", range: { r0: 0, c0: 0, r1: 1, c1: 1 } } })).toEqual({ kind: "range", key: "t3" });
  });
});

describe("A1 ranges", () => {
  it("parses and formats both ways", () => {
    expect(parseA1Range("A1:D13")).toEqual({ r0: 0, c0: 0, r1: 12, c1: 3 });
    expect(parseA1Range(" d13:a1 ")).toEqual({ r0: 0, c0: 0, r1: 12, c1: 3 });
    expect(parseA1Range("AA2:AB3")).toEqual({ r0: 1, c0: 26, r1: 2, c1: 27 });
    expect(formatA1Range({ r0: 1, c0: 26, r1: 2, c1: 27 })).toBe("AA2:AB3");
  });

  it("refuses text that is not a range", () => {
    for (const bad of ["", "A1", "A0:B2", "1A:B2", "A1:B", "A1;B2"]) expect(parseA1Range(bad)).toBeNull();
  });
});

describe("chartEditorFields", () => {
  const columns = [col({ id: "region", title: "Region", type: "s" }), col({ id: "revenue", title: "Revenue", type: "n" }), col({ id: "day", type: "d" })];

  it("offers every field of a data tab", () => {
    const { columns: out, metrics } = chartEditorFields({ kind: "tab", columns, sourceTab: data("t1", "Sales") });
    expect(out.map(c => c.column_name)).toEqual(["region", "revenue", "day"]);
    expect(metrics.map(m => m.metric_name)).toContain("avg:revenue");
  });

  it("offers only the pivot's rows, columns and values for a pivot source", () => {
    const p = pivot("t2", "Revenue by region", "t1", { "pivot.rows": ["region"], "pivot.cols": [], "pivot.metrics": ["sum:revenue"] });
    const { columns: out, metrics } = chartEditorFields({ kind: "pivot", columns, sourceTab: data("t1", "Sales"), pivotTab: p });
    expect(out.map(c => c.column_name)).toEqual(["region"]);
    expect(metrics.map(m => m.metric_name)).toEqual(["sum:revenue"]);
  });

  it("offers a range's headers, typed from the first run", () => {
    const out = chartEditorFields({ kind: "range", columns: rangeColumns([{ name: "Month", type: "varchar" }, { name: "Units", type: "double" }]), sourceTab: sheet("t3", "Sheet1") });
    expect(out.columns.map(c => [c.column_name, c.type_generic])).toEqual([["Month", "string"], ["Units", "numeric"]]);
    expect(out.metrics.map(m => m.metric_name)).toEqual(["count:Month", "count_distinct:Month", "sum:Units", "avg:Units", "min:Units", "max:Units", "count:Units", "count_distinct:Units", "count:*"]);
  });
});

describe("missingFieldText", () => {
  const columns = [col({ id: "region", title: "Region", type: "s" })];
  it("names the field and the pivot a chart reads", () => {
    expect(missingFieldText(["region"], columns, "Revenue by region")).toBe("This chart uses Region, which is no longer in Revenue by region.");
  });
  it("lists several and falls back to the id when the column is gone", () => {
    expect(missingFieldText(["region", "c_9"], columns, "Sales")).toBe("This chart uses Region and c_9, which are no longer in Sales.");
  });
});

describe("removeFieldsFromParams", () => {
  it("drops the field from the spec and the settings, including its metrics", () => {
    const params = {
      version: 2,
      spec: { metrics: ["sum:revenue", "count:region"], dimensions: ["region", "day"], columns: ["region"], filters: [], orderby: [["region", true]], row_limit: 10000, rollup_groups: [["region"]], temporal_units: { day: "month", region: "x" } },
      settings: { "cartesian.dimensions": ["region", "day"], "cartesian.metrics": ["sum:revenue", "count:region"], "cartesian.series": "region", "graph.title": "Region" },
    };
    const out = removeFieldsFromParams(params, ["region"]) as typeof params;
    expect(out.spec.metrics).toEqual(["sum:revenue"]);
    expect(out.spec.dimensions).toEqual(["day"]);
    expect(out.spec.columns).toEqual([]);
    expect(out.spec.orderby).toEqual([]);
    expect(out.spec.rollup_groups).toEqual([]);
    expect(out.spec.temporal_units).toEqual({ day: "month" });
    expect(out.settings).toEqual({ "cartesian.dimensions": ["day"], "cartesian.metrics": ["sum:revenue"], "graph.title": "Region" });
    expect(params.spec.dimensions).toEqual(["region", "day"]);
  });
});
