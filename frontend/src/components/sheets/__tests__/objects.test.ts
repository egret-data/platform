import { describe, expect, it } from "vitest";
import type { SheetObject, SheetTab, WorkbookDoc } from "@/api/generated/model";
import { dependentsOf, duplicateTab, newSheetTab, newTabKey, removeTabWithDependents, uniqueTabName } from "../doc/docOps";
import { findObject, footprintOf, newObjectId, sourceTabs, tableObjects, toSchema2, uniqueTableName, withObjects } from "../doc/objects";

const SQL = { type: "sql" as const, database_id: "db1", sql: "SELECT 1" };
type Table = Extract<SheetObject, { type: "table" }>;
const table = (id: string, name: string, r = 0, c = 0, rows = 15, cols = 6, more: Partial<Table> = {}): Table => ({ type: "table", id, name, anchor: { r, c }, size: { rows, cols }, source: SQL, ...more });
const viz = { source: { tab: "o1" }, viz_type: "pivot_table", params: {}, filters: [] } as unknown as Extract<SheetObject, { type: "pivot" }>["viz"];
const pivot = (id: string, r: number, c: number, more: object = {}): SheetObject => ({ type: "pivot", id, name: `Pivot ${id}`, anchor: { r, c }, viz, ...more }) as SheetObject;
const chart = (id: string, r: number, c: number): SheetObject => ({ type: "chart", id, name: `Chart ${id}`, anchor: { r, c }, px: { w: 640, h: 360 }, viz }) as SheetObject;
const sheet = (key: string, name: string, objects?: SheetObject[]): SheetTab => ({ key, name, kind: "sheet", ...(objects === undefined ? {} : { objects }) });
const doc = (...tabs: SheetTab[]): WorkbookDoc => ({ schema: 2, active_tab: tabs[0]?.key ?? "", tabs });

describe("footprintOf (the cases of tests/g2_doc_validate.rs)", () => {
  const rect = (r0: number, c0: number, r1: number, c1: number) => ({ r0, c0, r1, c1 });
  it("a table is a caption row, a header row and its data rows", () => {
    expect(footprintOf(table("o1", "Orders"))).toEqual(rect(0, 0, 16, 5));
    expect(footprintOf(table("o1", "Orders", 4, 2, 1, 1))).toEqual(rect(4, 2, 6, 2));
  });
  it("fill_sheet takes the whole sheet, wherever the anchor is", () => {
    expect(footprintOf(table("o1", "Orders", 4, 2, 1, 1, { fill_sheet: true }))).toEqual(rect(0, 0, 99_999, 701));
  });
  it("a pivot is one cell until it has an extent, a chart covers no cell", () => {
    expect(footprintOf(pivot("o2", 3, 4))).toEqual(rect(3, 4, 3, 4));
    expect(footprintOf(pivot("o2", 3, 4), null)).toEqual(rect(3, 4, 3, 4));
    expect(footprintOf(pivot("o2", 3, 4), { rows: 5, cols: 3 })).toEqual(rect(3, 4, 7, 6));
    expect(footprintOf(pivot("o2", 3, 4), { rows: 0, cols: 0 })).toEqual(rect(3, 4, 3, 4));
    // a size left in an old document is somebody else's
    expect(footprintOf(pivot("o2", 3, 4, { extent: { rows: 5, cols: 3 } }))).toEqual(rect(3, 4, 3, 4));
    expect(footprintOf(chart("o3", 3, 4))).toBeNull();
  });
});

describe("finding objects", () => {
  const d = doc(sheet("s1", "One", [table("o1", "Orders"), chart("c1", 0, 8)]), sheet("s2", "Two"), sheet("s3", "Three", [table("o2", "Items"), pivot("p1", 30, 0)]));
  it("tableObjects: tables only, in document order, each with its host", () => {
    expect(tableObjects(d).map(x => [x.host.key, x.table.id])).toEqual([["s1", "o1"], ["s3", "o2"]]);
    expect(tableObjects({ schema: 1, tabs: [], active_tab: "" })).toEqual([]);
  });
  it("findObject: any type by id; a host's own key is not an object", () => {
    expect(findObject(d, "p1")).toMatchObject({ host: { key: "s3" }, object: { type: "pivot" } });
    expect(findObject(d, "s1")).toBeNull();
    expect(findObject(d, "nope")).toBeNull();
  });
  it("a tab key equal to an object id: the object is found, not the tab", () => {
    const same = doc(sheet("t1", "One"), sheet("s1", "Orders", [table("t1", "Orders")]));
    expect(findObject(same, "t1")?.host.key).toBe("s1");
  });
  it("sourceTabs: schema-1 data tabs as they are; tables shaped as data tabs keyed by their id", () => {
    const data: SheetTab = { key: "t1", name: "Orders", kind: "data", source: SQL };
    expect(sourceTabs({ schema: 1, active_tab: "t1", tabs: [data, sheet("t2", "Sheet1")] })).toEqual([data]);
    const full = table("o1", "Orders", 3, 3, 15, 6, { columns: [{ id: "a", width: 90 }], order: ["a"], sort: [{ column: "a", dir: "asc" }], calculated: [{ id: "c_x", name: "X", formula: "=1" }], frozen: { columns: 1 } });
    expect(sourceTabs(doc(sheet("s1", "One", [full, chart("c1", 0, 9)])))).toEqual([
      { key: "o1", name: "Orders", kind: "data", source: SQL, columns: full.columns, order: ["a"], sort: full.sort, calculated: full.calculated, frozen: { columns: 1 } },
    ]);
  });
});

describe("free ids and names", () => {
  it("newObjectId avoids tab keys and object ids", () => {
    expect(newObjectId(doc(sheet("s1", "One")))).toBe("o1");
    expect(newObjectId(doc(sheet("o1", "One", [table("o2", "Orders")]), sheet("o3", "Two")))).toBe("o4");
    expect(newObjectId(doc(sheet("s1", "One", [table("o1", "Orders")])))).toMatch(/^[a-z0-9]{1,16}$/);
  });
  it("newTabKey avoids object ids too (an upgraded table keeps its old tab key as its id)", () => {
    expect(newTabKey(doc(sheet("s1", "One", [table("t2", "Orders")])))).toBe("t3");
  });
  it("uniqueTableName: free among sheets and tables in any case, fit for a sheet name", () => {
    const d = doc(sheet("s1", "Orders", [table("o1", "Items")]));
    expect(uniqueTableName(d, "orders")).toBe("orders (2)");
    expect(uniqueTableName(d, "ITEMS")).toBe("ITEMS (2)");
    expect(uniqueTableName(d, "sales/2026")).toBe("sales 2026");
    expect(uniqueTableName(d, "x".repeat(40))).toHaveLength(31);
    expect(uniqueTableName(d, "  ")).toBe("Data");
  });
  it("a pivot's or chart's name is not in that name space", () => {
    expect(uniqueTableName(doc(sheet("s1", "One", [chart("c1", 0, 0)])), "Chart c1")).toBe("Chart c1");
  });
  it("a new sheet does not take a table's name", () => {
    expect(newSheetTab(doc(sheet("s1", "One", [table("o1", "Sheet1")]))).name).toBe("Sheet2");
    expect(uniqueTabName("Sheet1", [{ name: "One" }])).toBe("Sheet1");
  });
});

describe("withObjects", () => {
  const d = doc(sheet("s1", "One", [table("o1", "Orders")]), sheet("s2", "Two"));
  it("replaces the objects of the sheets named, and only those", () => {
    const next = withObjects(d, [{ tab: "s2", objects: [table("o1", "Orders", 5)] }, { tab: "s1", objects: [] }]);
    expect(next.tabs![1]!.objects).toHaveLength(1);
    // absent, not []: the server leaves the field out when there are none
    expect("objects" in next.tabs![0]!).toBe(false);
  });
  it("the same document when nothing changes: no field added, no new identity", () => {
    expect(withObjects(d, [])).toBe(d);
    expect(withObjects(d, [{ tab: "gone", objects: [table("o9", "X")] }])).toBe(d);
    expect(withObjects(d, [{ tab: "s2", objects: [] }])).toBe(d);
    expect(withObjects(d, [{ tab: "s1", objects: d.tabs![0]!.objects! }])).toBe(d);
  });
  it("a schema-1 document holds no objects", () => {
    const one: WorkbookDoc = { schema: 1, active_tab: "s1", tabs: [sheet("s1", "One")] };
    expect(withObjects(one, [{ tab: "s1", objects: [table("o1", "Orders")] }])).toBe(one);
  });
});

describe("toSchema2: a document made before the server moved the workbook to schema 2", () => {
  const before: WorkbookDoc = {
    schema: 1,
    active_tab: "t1",
    tabs: [
      { key: "t1", name: "Orders/All", kind: "data", source: SQL },
      { key: "t2", name: "Notes", kind: "sheet", content: "sha256:a" },
      { key: "p1", name: "By region", kind: "pivot", viz },
    ],
  };
  const after: WorkbookDoc = {
    schema: 2,
    active_tab: "s1",
    tabs: [
      { key: "s1", name: "Orders_All", kind: "sheet", content: "sha256:0", objects: [table("t1", "Orders_All", 0, 0, 15, 1, { fill_sheet: true })] },
      { key: "t2", name: "Notes", kind: "sheet", content: "sha256:a" },
      { key: "s2", name: "By region", kind: "sheet", objects: [pivot("p1", 0, 0, { name: "By region" })] },
    ],
  };
  const move = () => ({ before, after, hosts: new Map<string, string>() });

  it("the sent document becomes the server's: same hosts, names, ids and active tab", () => {
    const made = toSchema2(before, move());
    expect(made.schema).toBe(2);
    expect(made.active_tab).toBe("s1");
    expect(made.tabs!.map(t => [t.key, t.name, t.kind, t.objects?.map(o => o.id)])).toEqual([
      ["s1", "Orders_All", "sheet", ["t1"]],
      ["t2", "Notes", "sheet", undefined],
      ["s2", "By region", "sheet", ["p1"]],
    ]);
    expect(made.tabs!.some(t => t.source != null || t.viz != null)).toBe(false);
  });
  it("keeps what that document says that the sent one did not: a rename, a sort, the active tab", () => {
    const later: WorkbookDoc = { ...before, active_tab: "p1", tabs: before.tabs!.map(t => (t.key === "t1" ? { ...t, name: "Sales", sort: [{ column: "a", dir: "desc" as const }] } : t)) };
    const made = toSchema2(later, move());
    expect(made.active_tab).toBe("s2");
    expect(made.tabs![0]).toMatchObject({ key: "s1", name: "Sales", objects: [{ id: "t1", name: "Sales", sort: [{ column: "a", dir: "desc" }], fill_sheet: true }] });
  });
  it("a tab the server did not have gets a free host key, the same one in every document", () => {
    const m = move();
    const extra: SheetTab = { key: "t9", name: "Extra", kind: "data", source: SQL };
    const a = toSchema2({ ...before, tabs: [...before.tabs!, extra] }, m);
    const b = toSchema2({ ...before, tabs: [extra, ...before.tabs!] }, m);
    const key = a.tabs!.find(t => t.objects?.[0]?.id === "t9")!.key;
    expect(["s1", "s2", "t1", "t2", "p1", "t9"]).not.toContain(key);
    expect(b.tabs![0]!.key).toBe(key);
  });
  it("a schema-2 document is returned as it is", () => {
    expect(toSchema2(after, move())).toBe(after);
  });
});

describe("charts over the cells of a sheet", () => {
  const over = (id: string, tab: string, more: object = {}): SheetObject =>
    ({ ...chart(id, 1, 1), viz: { source: { range: { tab, range: { r0: 0, c0: 0, r1: 4, c1: 1 }, headers: true, ...more } }, viz_type: "bar", params: {}, filters: [] } }) as SheetObject;
  const reads = (o: SheetObject) => (o as unknown as { viz: { source: { range: { tab: string } } } }).viz.source.range.tab;

  it("the copy of a sheet has charts over the copy's own cells, and keeps those over other sheets", () => {
    const base = doc(sheet("s1", "Plan", [over("o1", "s1"), over("o2", "s2")]), sheet("s2", "Notes", [over("o3", "s1")]));
    const next = duplicateTab(base, "s1");
    const copy = next.tabs![1]!;
    expect(copy.objects!.map(reads)).toEqual([copy.key, "s2"]);
    expect(next.tabs![0]).toEqual(base.tabs![0]);
    expect(next.tabs![2]).toEqual(base.tabs![1]);
  });

  it("a chart whose cells are gone does not go with the sheet they were on", () => {
    const base = doc(sheet("s1", "Plan"), sheet("s2", "Charts", [over("o1", "s1"), over("o2", "s1", { gone: true })]));
    expect(dependentsOf(base, "s1").map(n => n.key)).toEqual(["o1"]);
    expect(removeTabWithDependents(base, "s1").tabs!.map(t => t.objects?.map(o => o.id))).toEqual([["o2"]]);
  });
});
