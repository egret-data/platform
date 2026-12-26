import { describe, expect, it } from "vitest";
import { duplicateTab } from "../../doc/docOps";
import { editTable, fillTable, unfilled } from "../../doc/objects";
import { sheetDoc, table } from "../../grid/__tests__/fakeObjectsServer";

describe("a table between its whole sheet and its cells", () => {
  it.each([
    ["a migrated one, which never had a width, is as wide as what it shows", 1, 5, 5],
    ["a width somebody gave stays", 3, 5, 3],
    ["never wider than its columns", 9, 5, 5],
    ["never without a column", 1, 0, 1],
    ["at most what a table may show", 1, 800, 500],
  ])("%s", (_what, cols, shown, made) => {
    expect(unfilled(table({ fill_sheet: true, size: { rows: 15, cols } }), shown)).toEqual(table({ fill_sheet: false, size: { rows: 15, cols: made } }));
  });

  it("an edit of the data tab it reads like leaves its place, size and looks", () => {
    const before = table({ fill_sheet: true, styles: { header: { b: true } } });
    expect(editTable(before, t => ({ ...t, sort: [{ column: "a", dir: "asc" }] }))).toEqual({ ...before, sort: [{ column: "a", dir: "asc" }] });
    expect(editTable(before, t => t)).toBe(before);
  });
});

describe("a copy of a sheet with objects", () => {
  it("gives every object an id and every table a name of its own", () => {
    const doc = sheetDoc([table(), table({ id: "o2", name: "Items", anchor: { r: 20, c: 0 } })]);
    const copy = duplicateTab(doc, "s1").tabs![1]!;
    expect(copy.objects!.map(o => [o.id, o.name])).toEqual([["o3", "Orders (2)"], ["o4", "Items (2)"]]);
    expect(doc.tabs![0]!.objects!.map(o => o.id)).toEqual(["o1", "o2"]);
  });
  it("a filled sheet's table keeps the name of its sheet", () => {
    const doc = { ...sheetDoc([table({ fill_sheet: true })]), tabs: [{ key: "s1", name: "Orders", kind: "sheet" as const, objects: [table({ fill_sheet: true })] }] };
    const copy = duplicateTab(doc, "s1").tabs![1]!;
    expect(copy.name).toBe("Orders (2)");
    expect(fillTable(copy)).toMatchObject({ id: "o2", name: "Orders (2)" });
  });
});
