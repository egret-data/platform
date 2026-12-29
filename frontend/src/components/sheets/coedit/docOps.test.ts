import { describe, expect, it } from "vitest";
import type { SheetObject, SheetTab, WorkbookDoc } from "@/api/generated/model";
import {
  addDrillTab,
  addTab,
  duplicateTab,
  moveTab,
  newSheetTab,
  removeTab,
  removeTabWithDependents,
  renameTab,
  setColumnProp,
} from "../doc/docOps";
import { moveBack, moveToOwnSheet, ownSheetChart } from "../objects/chart/ownSheet";
import type { ChartObjectDoc } from "../objects/chart/chartOps";
import { splitOpsByKind, toOps, UnmappedDocEdit } from "./docOps";

const chart = (id: string, over: Partial<ChartObjectDoc> = {}): ChartObjectDoc =>
  ({ type: "chart", id, name: `Chart ${id}`, anchor: { r: 9, c: 5 }, px: { w: 360, h: 200 }, viz: { source: { tab: "o1" }, viz_type: "bar", params: {}, filters: [] }, ...over }) as ChartObjectDoc;
const table = { type: "table", id: "o1", name: "Orders", anchor: { r: 0, c: 0 }, size: { rows: 5, cols: 3 }, source: { type: "sql" } } as unknown as SheetObject;
const sheet = (key: string, name: string, objects?: SheetObject[]): SheetTab => ({ key, name, kind: "sheet", ...(objects === undefined ? {} : { objects }) });
const doc = (...tabs: SheetTab[]): WorkbookDoc => ({ schema: 2, active_tab: tabs[0]!.key, tabs });
const base = doc(sheet("s1", "Plan", [table, chart("a"), chart("b", { anchor: { r: 12, c: 1 } })]), sheet("s2", "Notes"));

describe("toOps: edits of docOps and ownSheet map to ops", () => {
  it("a new empty sheet tab", () => {
    const before = doc(sheet("s1", "Plan"), sheet("s2", "Notes"));
    const made = newSheetTab(before);
    expect(toOps(before, addTab(before, made))).toEqual([{ op: "tab_insert", key: made.key, name: made.name, index: 2 }]);
  });

  it("a sheet imported with its stored content", () => {
    const before = doc(sheet("s1", "Plan"));
    const imported: SheetTab = { key: "t9", name: "Imported", kind: "sheet", content: "sha256:abc" };
    expect(toOps(before, addTab(before, imported))).toEqual([{ op: "tab_insert", key: "t9", name: "Imported", index: 1, content: "sha256:abc" }]);
  });

  it("duplicating a sheet gives the new id of every object", () => {
    const after = duplicateTab(base, "s1");
    const copy = after.tabs!.find(t => t.key !== "s1" && t.key !== "s2")!;
    const ids = Object.fromEntries(base.tabs![0]!.objects!.map((o, i) => [o.id, copy.objects![i]!.id]));
    expect(toOps(base, after)).toEqual([{ op: "tab_duplicate", from: "s1", key: copy.key, name: copy.name, ids }]);
  });

  it("renaming a sheet", () => {
    expect(toOps(base, renameTab(base, "s1", "Sales"))).toEqual([{ op: "tab_rename", key: "s1", name: "Sales" }]);
  });

  it("moving a sheet to a new place", () => {
    const three = doc(sheet("s1", "One"), sheet("s2", "Two"), sheet("s3", "Three"));
    expect(toOps(three, moveTab(three, "s1", 2))).toEqual([{ op: "tab_move", key: "s1", index: 2 }]);
  });

  it("deleting a sheet, and deleting it with the objects that read it", () => {
    expect(toOps(base, removeTab(base, "s2"))).toEqual([{ op: "tab_delete", key: "s2" }]);
    // The objects on the deleted sheet go with it; no op of theirs is sent.
    const withOwnObjects = doc(sheet("s1", "Plan", [chart("a")]), sheet("s2", "Notes"));
    expect(toOps(withOwnObjects, removeTabWithDependents(withOwnObjects, "s1"))).toEqual([{ op: "tab_delete", key: "s1" }]);
    // A chart on another sheet that reads the deleted sheet is deleted first, in its own request.
    const reading = chart("a", { viz: { source: { range: { tab: "s1", range: { r0: 0, c0: 0, r1: 1, c1: 1 }, headers: true } }, viz_type: "bar", params: {}, filters: [] } as ChartObjectDoc["viz"] });
    const withReader = doc(sheet("s1", "Plan"), sheet("s2", "Notes", [reading]));
    const ops = toOps(withReader, removeTabWithDependents(withReader, "s1"));
    expect(ops).toEqual([{ op: "object_delete", tab: "s2", id: "a" }, { op: "tab_delete", key: "s1" }]);
    expect(splitOpsByKind(ops).map(run => run.map(op => op.op))).toEqual([["object_delete"], ["tab_delete"]]);
  });

  it("a drill-through sheet: the new sheet and the table that fills it", () => {
    const filling = { ...table, anchor: { r: 0, c: 0 }, fill_sheet: true } as SheetObject;
    const before = doc(sheet("s1", "Plan", [table]));
    const drilled = addDrillTab(before, { key: "x", name: "By status", kind: "sheet", objects: [filling] });
    const added = drilled.tabs![drilled.tabs!.length - 1]!;
    const object = added.objects![0]!;
    const ops = toOps(before, drilled);
    expect(ops).toEqual([
      { op: "tab_insert", key: added.key, name: added.name, index: 1 },
      { op: "object_insert", tab: added.key, object: { ...object, id: object.id, anchor: { r: 0, c: 0 }, fill_sheet: true, name: added.name } },
    ]);
    // A sheet op travels alone in its request; the new table follows after the sheet exists.
    expect(splitOpsByKind(ops).map(run => run.map(op => op.op))).toEqual([["tab_insert"], ["object_insert"]]);
  });

  it("a chart moved to a sheet of its own", () => {
    const made = moveToOwnSheet(base, "a")!;
    const own = ownSheetChart(made.doc.tabs![made.doc.tabs!.length - 1])!;
    expect(toOps(base, made.doc)).toEqual([{ op: "chart_own_sheet", id: "a", key: made.key, name: own.name }]);
  });

  it("a chart moved back to its home sheet, and to a chosen sheet at B2", () => {
    const own = moveToOwnSheet(base, "a")!.doc;
    expect(toOps(own, moveBack(own, "a")!)).toEqual([{ op: "chart_move_back", id: "a", to_tab: "s1", anchor: { r: 9, c: 5 } }]);
    const gone = { ...own, tabs: own.tabs!.filter(t => t.key !== "s1") };
    expect(toOps(gone, moveBack(gone, "a", "s2")!)).toEqual([{ op: "chart_move_back", id: "a", to_tab: "s2", anchor: { r: 1, c: 1 } }]);
  });

  it("a chart put back on the sheet it already fills: the chart object itself changes", () => {
    const own = moveToOwnSheet(base, "a")!.doc;
    const ownKey = own.tabs![own.tabs!.length - 1]!.key;
    const after = moveBack(own, "a", ownKey)!;
    expect(ownSheetChart(after.tabs!.find(t => t.key === ownKey))).toBeNull();
    expect(toOps(own, after)).toEqual([{ op: "object_update", tab: ownKey, object: after.tabs!.find(t => t.key === ownKey)!.objects![0] }]);
  });

  it("switching sheets changes active_tab only: no ops", () => {
    const switched = { ...base, active_tab: "s2" };
    expect(toOps(base, switched)).toEqual([]);
  });
});

describe("toOps: a change it cannot map throws", () => {
  it("a column setting on a tab is not an op (never a silent PUT)", () => {
    const tab = base.tabs![0]!;
    const after = { ...base, tabs: base.tabs!.map(t => (t.key === tab.key ? setColumnProp(t, "x", { hidden: true }) : t)) };
    expect(() => toOps(base, after)).toThrow(UnmappedDocEdit);
  });

  it("a change of the document schema is not an op", () => {
    expect(() => toOps(base, { ...base, schema: 1 })).toThrow(UnmappedDocEdit);
  });
});
