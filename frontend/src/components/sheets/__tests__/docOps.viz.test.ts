import { describe, expect, it } from "vitest";
import type { SheetTab, WorkbookDoc } from "@/api/generated/model";
import { addDrillTab, dataTabsOf, dependentsOf, removeTabWithDependents, sessionTabsOf } from "../doc/docOps";

const viz = (source: object): SheetTab["viz"] => ({ source, viz_type: "bar", params: { version: 2, spec: {}, settings: {} }, filters: [] }) as SheetTab["viz"];
const data = (key: string, name = key): SheetTab => ({ key, name, kind: "data" });
const pivot = (key: string, name: string, tab: string): SheetTab => ({ key, name, kind: "pivot", viz: viz({ tab }) });
const chart = (key: string, name: string, source: object): SheetTab => ({ key, name, kind: "chart", viz: viz(source) });
const docOf = (tabs: SheetTab[], active = tabs[0]!.key): WorkbookDoc => ({ tabs, active_tab: active }) as WorkbookDoc;

const SALES = data("t1", "Sales");
const REGION = pivot("p1", "Revenue by region", "t1");
const REV_CHART = chart("c1", "Revenue chart", { tab: "t1" });
const ON_PIVOT = chart("c2", "Region chart", { pivot: "p1" });
const OTHER = data("t2", "Costs");
const OTHER_PIVOT = pivot("p2", "Costs pivot", "t2");

describe("dependentsOf", () => {
  const doc = docOf([SALES, REGION, REV_CHART, ON_PIVOT, OTHER, OTHER_PIVOT]);

  it("lists pivots and charts reading the tab, and charts on those pivots, in tab order", () => {
    expect(dependentsOf(doc, "t1").map(t => t.key)).toEqual(["p1", "c1", "c2"]);
  });
  it("a pivot's dependents are the charts on it only", () => {
    expect(dependentsOf(doc, "p1").map(t => t.key)).toEqual(["c2"]);
  });
  it("a tab nothing reads has none, and another data tab's pivots are not dependents", () => {
    expect(dependentsOf(doc, "c1")).toEqual([]);
    expect(dependentsOf(doc, "t2").map(t => t.key)).toEqual(["p2"]);
  });
  it("reaches a chart on a pivot that sits EARLIER in the strip than its pivot (data → pivot → chart, any order)", () => {
    const early = docOf([SALES, ON_PIVOT, REGION]);
    expect(dependentsOf(early, "t1").map(t => t.key)).toEqual(["c2", "p1"]);
    expect(removeTabWithDependents(docOf([SALES, ON_PIVOT, REGION, OTHER], "c2"), "t1").tabs!.map(t => t.key)).toEqual(["t2"]);
  });
  it("a range chart depends on its sheet tab", () => {
    const sheet: SheetTab = { key: "s1", name: "Plan", kind: "sheet" };
    const ranged = chart("c3", "Plan chart", { range: { tab: "s1", range: { r0: 0, c0: 0, r1: 3, c1: 1 }, headers: true } });
    expect(dependentsOf(docOf([SALES, sheet, ranged]), "s1").map(t => t.key)).toEqual(["c3"]);
  });
  it("a chart whose pivot is missing does not loop or throw", () => {
    expect(dependentsOf(docOf([SALES, chart("c9", "Orphan", { pivot: "gone" })]), "t1")).toEqual([]);
  });
});

describe("removeTabWithDependents", () => {
  it("removes the tab and everything that reads it in one change, and moves the active tab to a survivor", () => {
    const doc = docOf([SALES, REGION, REV_CHART, ON_PIVOT, OTHER], "c2");
    const next = removeTabWithDependents(doc, "t1");
    expect(next.tabs!.map(t => t.key)).toEqual(["t2"]);
    expect(next.active_tab).toBe("t2");
  });
  it("leaves the active tab alone when it survives", () => {
    const doc = docOf([SALES, REGION, OTHER], "t2");
    expect(removeTabWithDependents(doc, "t1").active_tab).toBe("t2");
  });
  it("without dependents it is the plain removal", () => {
    const doc = docOf([SALES, OTHER], "t1");
    expect(removeTabWithDependents(doc, "t1").tabs!.map(t => t.key)).toEqual(["t2"]);
  });
  it("never empties the workbook: deleting the only data tab with its pivot is refused", () => {
    const doc = docOf([SALES, REGION]);
    expect(removeTabWithDependents(doc, "t1")).toBe(doc);
  });
  it("an unknown key changes nothing", () => {
    const doc = docOf([SALES, OTHER]);
    expect(removeTabWithDependents(doc, "nope")).toBe(doc);
  });
});

describe("addDrillTab", () => {
  const drilled: SheetTab = { key: "", name: "Sales – North, Mar 2026", kind: "data", source: { dataset: "d" } as never, filters: [{ column: "region", op: "eq", values: ["North"] }] };

  it("appends the server's tab under a free key and a free name, and makes it active", () => {
    const doc = docOf([SALES, REGION]);
    const next = addDrillTab(doc, drilled);
    const added = next.tabs!.at(-1)!;
    expect(added.key).not.toBe("");
    expect(doc.tabs!.some(t => t.key === added.key)).toBe(false);
    expect(added).toMatchObject({ kind: "data", name: "Sales – North, Mar 2026", filters: drilled.filters });
    expect(next.active_tab).toBe(added.key);
  });
  it("de-duplicates the name against existing tabs (drilling the same cell twice)", () => {
    const once = addDrillTab(docOf([SALES]), drilled);
    const twice = addDrillTab(once, drilled);
    expect(twice.tabs!.at(-1)!.name).toBe("Sales – North, Mar 2026 (2)");
  });
  it("keeps the 31-letter limit when de-duplicating a long name", () => {
    const long = { ...drilled, name: "Sales – Region North, Mar 2026!" };
    const twice = addDrillTab(addDrillTab(docOf([SALES]), long), long);
    expect([...twice.tabs!.at(-1)!.name].length).toBeLessThanOrEqual(31);
  });
});

describe("dataTabsOf", () => {
  const doc = docOf([SALES, OTHER, REGION, ON_PIVOT, OTHER_PIVOT, REV_CHART]);
  it("a pivot reads its data tab; a chart on a pivot reads the pivot's data tab; a chart on a tab reads that tab", () => {
    expect(dataTabsOf(doc, "p1")).toEqual(["t1"]);
    expect(dataTabsOf(doc, "c2")).toEqual(["t1"]);
    expect(dataTabsOf(doc, "c1")).toEqual(["t1"]);
  });
  it("a tab that is not a pivot or a chart reads nothing, and a missing pivot does not loop", () => {
    expect(dataTabsOf(doc, "t1")).toEqual([]);
    expect(dataTabsOf(docOf([SALES, chart("c9", "Orphan", { pivot: "gone" })]), "c9")).toEqual([]);
  });
});

describe("sessionTabsOf", () => {
  const doc = docOf([SALES, REGION, ON_PIVOT, REV_CHART, chart("c3", "Plan chart", { range: { tab: "s1", range: { r0: 0, c0: 0, r1: 4, c1: 1 } } })]);
  it("names the sheet tab a range chart reads, which dataTabsOf leaves out", () => {
    expect(sessionTabsOf(doc, "c3")).toEqual(["s1"]);
    expect(dataTabsOf(doc, "c3")).toEqual([]);
  });
  it("is dataTabsOf for everything else", () => {
    for (const key of ["t1", "p1", "c1", "c2", "gone"]) expect(sessionTabsOf(doc, key)).toEqual(dataTabsOf(doc, key));
  });
});
