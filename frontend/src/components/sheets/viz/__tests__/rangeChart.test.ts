import { describe, expect, it } from "vitest";
import type { Cell, SheetViz, VizSource } from "@/api/generated/model";
import { inRowOrder, rangeStartParams } from "../rangeChart";
import { emptyVizParams } from "../vizTabs";

const RANGE: VizSource = { range: { tab: "s1", range: { r0: 0, c0: 0, r1: 2, c1: 2 }, headers: true } };
const TABLE: VizSource = { tab: "t1" };

type Stored = { spec: { dimensions: string[]; metrics: string[]; orderby: { field: string; desc: boolean }[] }; settings: Record<string, unknown> };
const viz = (source: VizSource, viz_type: string, orderby: { field: string; desc: boolean }[], settings: Record<string, unknown> = {}) =>
  ({
    source, viz_type, filters: [],
    params: { version: 2, spec: { metrics: ["sum:Total"], dimensions: ["Month"], columns: [], filters: [], orderby, row_limit: 10000, rollup_groups: [] }, settings: { "cartesian.xAxis": "Month", "cartesian.yMetrics": ["sum:Total"], ...settings } },
  }) as unknown as SheetViz;
const read = (v: SheetViz) => v.params as unknown as Stored;

describe("inRowOrder", () => {
  it("takes the sort the editor added out of a range chart and marks it to keep the order of the cells", () => {
    const out = read(inRowOrder(viz(RANGE, "bar", [{ field: "Month", desc: false }])));
    expect(out.spec.orderby).toEqual([]);
    expect(out.settings["sheet.keep_row_order"]).toBe(true);
  });

  it("does the same to a row chart, which would sort by its number", () => {
    const out = read(inRowOrder(viz(RANGE, "row", [{ field: "sum:Total", desc: true }, { field: "Month", desc: false }])));
    expect(out.spec.orderby).toEqual([]);
    expect(out.settings["sheet.keep_row_order"]).toBe(true);
  });

  it("keeps a sort somebody asked for", () => {
    const sorted = viz(RANGE, "bar", [{ field: "Month", desc: true }]);
    expect(read(inRowOrder(sorted)).spec.orderby[0]).toEqual({ field: "Month", desc: true });
    expect(read(inRowOrder(sorted)).settings["sheet.keep_row_order"]).toBeUndefined();
  });

  it("leaves a trend its date order: it finds the period before by it", () => {
    const trend = viz(RANGE, "smartscalar", [{ field: "Month", desc: false }]);
    expect(inRowOrder(trend)).toBe(trend);
  });

  it("leaves a chart of a table as it is, and drops the mark when the source stops being a range", () => {
    const table = viz(TABLE, "bar", [{ field: "Month", desc: false }]);
    expect(inRowOrder(table)).toBe(table);
    const moved = read(inRowOrder(viz(TABLE, "bar", [], { "sheet.keep_row_order": true })));
    expect(moved.settings["sheet.keep_row_order"]).toBeUndefined();
  });

  it("changes nothing the second time", () => {
    const once = inRowOrder(viz(RANGE, "bar", [{ field: "Month", desc: false }]));
    expect(inRowOrder(once)).toBe(once);
  });
});

describe("rangeStartParams", () => {
  const grid = (rows: (string | number | { d: string } | null)[][]) => (r: number, c: number): Cell | undefined => {
    const v = rows[r]?.[c];
    if (v === null || v === undefined) return { t: "null" };
    if (typeof v === "number") return { t: "n", v: String(v) };
    return typeof v === "string" ? { t: "s", v } : { t: "d", v: v.d };
  };
  const source = (c1: number, r1 = 2, headers = true): VizSource => ({ range: { tab: "s1", range: { r0: 0, c0: 0, r1, c1 }, headers } });
  const picked = (params: SheetViz["params"]) => {
    const s = (params as unknown as Stored).spec;
    return { x: s.dimensions, y: s.metrics };
  };

  it("takes the first text column as X and the first number column as Y, by their headers", () => {
    const params = rangeStartParams(source(2), grid([["Year", "Month", "Total"], [2026, "Jan", 5], [2026, "Feb", 7]]))!;
    expect(picked(params)).toEqual({ x: ["Month"], y: ["sum:Year"] });
    expect((params as unknown as Stored).spec.orderby).toEqual([]);
    expect((params as unknown as Stored).settings).toMatchObject({ "cartesian.xAxis": "Month", "sheet.keep_row_order": true });
  });

  it("a date column serves as X", () => {
    const params = rangeStartParams(source(1), grid([["Day", "Total"], [{ d: "2026-01-02" }, 5], [{ d: "2026-01-01" }, 7]]))!;
    expect(picked(params)).toEqual({ x: ["Day"], y: ["sum:Total"] });
  });

  it("names columns as the server does: a blank header, a repeated one, and no header row", () => {
    expect(picked(rangeStartParams(source(1), grid([["", 2025], ["Jan", 5], ["Feb", 7]]))!)).toEqual({ x: ["Column A"], y: ["sum:2025"] });
    expect(picked(rangeStartParams(source(1), grid([["a", "a"], ["Jan", 5], ["Feb", 7]]))!)).toEqual({ x: ["a"], y: ["sum:a (2)"] });
    expect(picked(rangeStartParams(source(1, 1, false), grid([["Jan", 5], ["Feb", 7]]))!)).toEqual({ x: ["Column A"], y: ["sum:Column B"] });
  });

  it("one text among numbers makes the column text, as on the server", () => {
    expect(picked(rangeStartParams(source(1), grid([["Code", "Total"], ["A7", 1], [5, 2]]))!)).toEqual({ x: ["Code"], y: ["sum:Total"] });
  });

  it("picks only what is there", () => {
    expect(picked(rangeStartParams(source(0), grid([["Total"], [5], [7]]))!)).toEqual({ x: [], y: ["sum:Total"] });
    expect(picked(rangeStartParams(source(0), grid([["Name"], ["x"], ["y"]]))!)).toEqual({ x: ["Name"], y: [] });
  });

  it("suggests nothing for empty cells, cells not read yet, or a table", () => {
    expect(rangeStartParams(source(1), grid([]))).toBeUndefined();
    expect(rangeStartParams(source(1), () => undefined)).toBeUndefined();
    expect(rangeStartParams({ tab: "t1" }, grid([["a"]]))).toBeUndefined();
    expect(emptyVizParams("bar")).not.toHaveProperty("spec.dimensions.0");
  });
});
