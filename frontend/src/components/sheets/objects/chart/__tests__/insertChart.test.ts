import { describe, expect, it } from "vitest";
import type { WorkbookDoc } from "@/api/generated/model";
import { chartAnchor, chartFrom, insertChartObject, NOTHING_TO_CHART, withChartSheet } from "../insertChart";

const SHEET = { rows: 1000, cols: 26 };
const range = (r0: number, c0: number, r1: number, c1: number) => ({ r0, c0, r1, c1 });
const doc = (over: Partial<WorkbookDoc> = {}): WorkbookDoc => ({ schema: 2, active_tab: "s1", tabs: [{ key: "s1", name: "Plan", kind: "sheet" }], ...over });

describe("what Insert > Chart reads", () => {
  it("a table, a pivot, or the cells with their first row as headers", () => {
    const at = range(0, 1, 6, 3);
    expect(chartFrom("s1", 1, { object: { type: "tab", id: "o1", at }, range: null })).toEqual({ why: null, source: { tab: "o1" }, beside: at });
    expect(chartFrom("s1", 1, { object: { type: "pivot", id: "p1", at }, range: at })).toEqual({ why: null, source: { pivot: "p1" }, beside: at });
    expect(chartFrom("s1", 1, { object: null, range: at })).toEqual({ why: null, source: { range: { tab: "s1", range: at, headers: true } }, beside: at });
  });

  it("nothing, one cell, more than 10,000 cells, or a full sheet: why not", () => {
    expect(chartFrom("s1", 0, { object: null, range: null }).why).toBe(NOTHING_TO_CHART);
    expect(chartFrom("s1", 0, { object: null, range: range(3, 3, 3, 3) }).why).toBe(NOTHING_TO_CHART);
    expect(chartFrom("s1", 0, { object: null, range: range(0, 0, 4999, 1) }).why).toBeNull();
    expect(chartFrom("s1", 0, { object: null, range: range(0, 0, 5000, 1) }).why).toBe("A chart can read at most 10,000 cells; this selection has 10,002.");
    expect(chartFrom("s1", 49, { object: null, range: range(0, 0, 1, 1) }).why).toBeNull();
    expect(chartFrom("s1", 50, { object: null, range: range(0, 0, 1, 1) }).why).toMatch(/most tables, pivots and charts allowed \(50\)/);
  });
});

describe("where it goes", () => {
  it("right of the selection; under it at the last column; on it only when it is the whole sheet", () => {
    expect(chartAnchor(range(4, 1, 9, 3), SHEET)).toEqual({ r: 4, c: 4 });
    expect(chartAnchor(range(4, 20, 9, 25), SHEET)).toEqual({ r: 10, c: 20 });
    expect(chartAnchor(range(0, 0, 999, 25), SHEET)).toEqual({ r: 0, c: 0 });
  });

  it("has an id and a number that nothing in the workbook has, on whatever sheet", () => {
    const busy = doc({ tabs: [{ key: "s1", name: "Chart 1", kind: "sheet" }, { key: "o1", name: "Plan", kind: "sheet", objects: [{ type: "chart", id: "o2", name: "chart 2" } as never] }] });
    expect(insertChartObject(busy, "s1", { tab: "x" }, { r: 1, c: 1 })).toMatchObject({ op: "object_insert", tab: "s1", object: { id: "o3", name: "Chart 3", px: { w: 480, h: 300 } } });
  });

  it("on a sheet of its own the sheet is named after it and opened", () => {
    const made = withChartSheet(doc(), { tab: "o1" });
    expect(made.doc.active_tab).toBe(made.key);
    expect(made.doc.tabs!.at(-1)).toEqual({ key: made.key, name: "Chart 1", kind: "sheet", objects: [made.chart] });
    expect(made.chart.anchor).toEqual({ r: 1, c: 1 });
  });
});
