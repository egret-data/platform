import { describe, expect, it } from "vitest";
import type { SheetObject, SheetTab, WorkbookDoc } from "@/api/generated/model";
import type { ChartObjectDoc } from "../chartOps";
import { backPlaces, homeOf, moveBack, moveToOwnSheet, ownSheetChart } from "../ownSheet";

const chart = (id: string, over: Partial<ChartObjectDoc> = {}): ChartObjectDoc =>
  ({ type: "chart", id, name: `Chart ${id}`, anchor: { r: 9, c: 5 }, px: { w: 360, h: 200 }, viz: { source: { tab: "o1" }, viz_type: "bar", params: {}, filters: [] }, ...over }) as ChartObjectDoc;
const table = { type: "table", id: "o1", name: "Orders", anchor: { r: 0, c: 0 }, size: { rows: 5, cols: 3 }, source: { type: "sql" } } as unknown as SheetObject;
const sheet = (key: string, name: string, objects?: SheetObject[]): SheetTab => ({ key, name, kind: "sheet", ...(objects === undefined ? {} : { objects }) });
const doc = (...tabs: SheetTab[]): WorkbookDoc => ({ schema: 2, active_tab: tabs[0]!.key, tabs });
const full = Array.from({ length: 50 }, (_, i) => chart(`f${i}`));

describe("a chart gets a sheet of its own", () => {
  const before = doc(sheet("s1", "Plan", [table, chart("a"), chart("b")]));

  it("a new sheet named after it, opened, with the same chart on it; its size and its way back are kept", () => {
    const made = moveToOwnSheet(before, "a")!;
    expect(made.doc.active_tab).toBe(made.key);
    expect(made.doc.tabs!.map(t => t.objects!.map(o => o.id))).toEqual([["o1", "b"], ["a"]]);
    expect(made.doc.tabs![1]).toEqual({ key: made.key, name: "Chart a", kind: "sheet", objects: [{ ...chart("a"), anchor: { r: 0, c: 0 }, fill_sheet: true, home: { tab: "s1", anchor: { r: 9, c: 5 } } }] });
    expect(ownSheetChart(made.doc.tabs![1])?.id).toBe("a");
    expect(ownSheetChart(made.doc.tabs![0])).toBeNull();
    expect(before.tabs![0]!.objects).toHaveLength(3);
  });

  it("the sheet's name is free, short and allowed, also next to a table of that name", () => {
    const name = (chartName: string) => moveToOwnSheet(doc(sheet("s1", "Plan", [table, chart("a", { name: chartName })])), "a")!.doc.tabs![1]!.name;
    expect(name("Orders")).toBe("Orders (2)");
    expect(name("Sales: 2026/Q1 [draft]")).toBe("Sales 2026 Q1 draft");
    expect([...name("x".repeat(80))]).toHaveLength(31);
  });

  it("not one that has its own sheet already, a table, or an unknown id", () => {
    const made = moveToOwnSheet(before, "a")!;
    expect(moveToOwnSheet(made.doc, "a")).toBeNull();
    expect(moveToOwnSheet(before, "o1")).toBeNull();
    expect(moveToOwnSheet(before, "zz")).toBeNull();
  });
});

describe("and goes back", () => {
  const start = doc(sheet("s1", "Plan", [table, chart("a"), chart("b")]), sheet("s2", "Notes"));
  const own = moveToOwnSheet(start, "a")!;

  it("to its old cell and size, on top; the empty sheet goes and the old one opens", () => {
    expect(homeOf(own.doc, "a")?.name).toBe("Plan");
    const back = moveBack(own.doc, "a")!;
    expect(back.active_tab).toBe("s1");
    expect(back.tabs!.map(t => t.key)).toEqual(["s1", "s2"]);
    expect(back.tabs![0]!.objects).toEqual([table, chart("b"), chart("a")]);
  });

  it("move_back_without_a_home: a sheet is chosen, and it lands at B2", () => {
    const gone = { ...own.doc, tabs: own.doc.tabs!.filter(t => t.key !== "s1") };
    expect(homeOf(gone, "a")).toBeNull();
    expect(moveBack(gone, "a")).toBeNull();
    const back = moveBack(gone, "a", "s2")!;
    expect(back.tabs).toEqual([{ ...sheet("s2", "Notes"), objects: [chart("a", { anchor: { r: 1, c: 1 } })] }]);
    expect(back.active_tab).toBe("s2");
  });

  it("a sheet that is full or filled says so and takes nothing; its own sheet always can", () => {
    const filled = { ...table, id: "o9", name: "Costs", fill_sheet: true } as SheetObject;
    const busy: WorkbookDoc = { ...own.doc, tabs: [sheet("s1", "Plan", full), sheet("s3", "Costs", [filled]), ...own.doc.tabs!.slice(1)] };
    expect(homeOf(busy, "a")).toBeNull();
    expect(backPlaces(busy, "a").map(p => [p.key, p.why])).toEqual([
      ["s1", "This sheet already has the most tables, pivots and charts allowed (50)."],
      ["s3", "“Costs” fills this sheet."],
      ["s2", null],
      [own.key, null],
    ]);
    expect(moveBack(busy, "a", "s1")).toBeNull();
    expect(moveBack(busy, "a", "s3")).toBeNull();
    const here = moveBack(busy, "a", own.key)!;
    expect(here.tabs).toHaveLength(4);
    expect(here.tabs!.find(t => t.key === own.key)!.objects).toEqual([chart("a", { anchor: { r: 1, c: 1 } })]);
  });

  it("a chart that floats does not move back", () => {
    expect(moveBack(start, "a")).toBeNull();
    expect(backPlaces(start, "a")).toEqual([]);
  });
});
