import { describe, expect, it } from "vitest";
import type { SheetTab, WorkbookDoc } from "@/api/generated/model";
import { addDrillTab, dataTabsOf, dependentsOf, leavingWith, removeTabWithDependents, sessionTabsOf } from "../doc/docOps";
import { migrated, table } from "../grid/__tests__/fakeObjectsServer";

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

describe("a data tab of a schema-2 workbook: a sheet its table fills, read by objects on other sheets", () => {
  const source = (t: SheetTab): SheetTab => ({ ...t, source: { type: "dataset", dataset_id: "d" } });
  const doc = migrated(docOf([source(SALES), REGION, REV_CHART, ON_PIVOT, source(OTHER), OTHER_PIVOT], "t2"));
  const left = (d: WorkbookDoc) => d.tabs!.map(t => [t.name, (t.objects ?? []).map(o => o.id)]);

  it("names the pivots and charts that read its table, and the chart on such a pivot, wherever they stand", () => {
    expect(dependentsOf(doc, "s1").map(r => [r.key, r.name, r.kind])).toEqual([["p1", "Revenue by region", "pivot"], ["c1", "Revenue chart", "chart"], ["c2", "Region chart", "chart"]]);
    expect(dependentsOf(doc, "s2").map(r => r.key)).toEqual(["c2"]);
    expect(dependentsOf(doc, "s5").map(r => r.key)).toEqual(["p2"]);
  });
  it("takes them out of their sheets in the same change, and leaves everything else as it is", () => {
    const next = removeTabWithDependents(doc, "s1");
    expect(left(next)).toEqual([["Revenue by region", []], ["Revenue chart", []], ["Region chart", []], ["Costs", ["t2"]], ["Costs pivot", ["p2"]]]);
    expect(next.tabs!.at(-1)).toBe(doc.tabs!.at(-1));
    expect(next.active_tab).toBe("s5");
  });
  it("what stands on the deleted sheet goes with it and is not asked about; a chart of its cells elsewhere is", () => {
    const own = { type: "pivot" as const, id: "p7", name: "Own", anchor: { r: 9, c: 9 }, viz: REGION.viz! };
    const cells = { type: "chart" as const, id: "c7", name: "Of cells", anchor: { r: 0, c: 0 }, px: { w: 1, h: 1 }, viz: viz({ range: { tab: "s1", range: { r0: 0, c0: 0, r1: 1, c1: 1 }, headers: true } })! };
    const two: WorkbookDoc = { schema: 2, active_tab: "s1", tabs: [{ key: "s1", name: "Plan", kind: "sheet", objects: [table({ id: "t1" }), own] }, { key: "s2", name: "Board", kind: "sheet", objects: [cells] }] };
    expect(dependentsOf(two, "s1").map(r => r.key)).toEqual(["c7"]);
    expect(leavingWith(two, "s1").map(r => [r.key, r.kind])).toEqual([["s1", "sheet"], ["p7", "pivot"], ["c7", "chart"]]);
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

describe("what a drill returns, at schema 2", () => {
  const rows = (over: Partial<SheetTab> = {}): SheetTab => ({ key: "", name: "Orders – done", kind: "sheet", objects: [{ type: "table", id: "t1", name: "Orders – done", anchor: { r: 3, c: 3 }, size: { rows: 15, cols: 2 }, source: { type: "table", database_id: "d", catalog: "c", schema: "s", table: "t" } }], ...over });
  it("is a sheet one table fills, both under ids and one name nothing else has; twice makes two", () => {
    const doc: WorkbookDoc = { schema: 2, active_tab: "s1", tabs: [{ key: "s1", name: "Plan", kind: "sheet" }] };
    const once = addDrillTab(doc, rows());
    const twice = addDrillTab(once, rows());
    const [, a, b] = twice.tabs!;
    expect([a!.name, b!.name]).toEqual(["Orders – done", "Orders – done (2)"]);
    expect([a!.objects![0]!.name, b!.objects![0]!.name]).toEqual([a!.name, b!.name]);
    expect(new Set(["s1", a!.key, a!.objects![0]!.id, b!.key, b!.objects![0]!.id]).size).toBe(5);
    expect(a!.objects![0]).toMatchObject({ fill_sheet: true, anchor: { r: 0, c: 0 } });
    expect(twice.active_tab).toBe(b!.key);
  });
});
