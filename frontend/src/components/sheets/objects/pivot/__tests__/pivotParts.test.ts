import { describe, expect, it } from "vitest";
import type { PivotPartStyle } from "@/api/generated/model";
import { pivot } from "../../../grid/__tests__/fakeObjectsServer";
import { header, view } from "./pivotFixtures";
import { placesOf } from "../pivotPlaces";
import { partHint, pivotCellAt, withPartStyle } from "../pivotParts";

/** Rows region (with subtotals) and product, columns by year, two values: labels in B:C, 2 years of 2 values and the Total pair. */
const P = pivot({ anchor: { r: 1, c: 1 }, viz: { source: { tab: "o1" }, viz_type: "pivot_table", filters: [], params: { version: 2, spec: {}, settings: { "pivot.rows": ["region", "product"], "pivot.cols": ["year"], "pivot.metrics": ["sum:amount", "count:*"] } } } as never });
const [PLACE] = placesOf([header(view({ extent: { rows: 6, cols: 8 }, header_rows: 2, label_cols: 2 }))]);
/** Column C (the last label) by row of the pivot: headers, two leaves, the subtotal of North, a leaf, the grand totals. */
const LAST_LABEL: Record<number, string> = { 2: "Coffee", 3: "Tea", 5: "Coffee" };
const at = (r: number, c: number) => pivotCellAt(PLACE!, P, r + 1, c + 1, (row, col) => (col === 2 ? (LAST_LABEL[row - 1] ?? "") : row === 5 ? "Totals for North" : "x"));

describe("which part of a pivot a cell belongs to", () => {
  it.each([
    [0, 0, "header", null], [1, 5, "header", null],
    [2, 1, "row_labels", null], [4, 0, "subtotal", null],
    [2, 2, "values", "sum:amount"], [2, 5, "values", "count:*"],
    [4, 2, "subtotal", "sum:amount"],
    [2, 6, "grand_total", "sum:amount"],
  ] as const)("row %i, column %i is %s", (r, c, part, metric) => {
    expect(at(r, c)).toMatchObject({ part, metric, at: { r, c } });
  });
  it("the last row is the grand totals, its label too", () => {
    const last = { ...PLACE!, view: { ...PLACE!.view, extent: { rows: 6, cols: 8 } } };
    expect(pivotCellAt(last, P, 6, 1, () => "Grand totals")).toMatchObject({ part: "grand_total", value: false });
    expect(pivotCellAt(last, P, 6, 4, () => "Grand totals")).toMatchObject({ part: "grand_total", value: true });
  });
  it("a group without a value has an empty label too, and is no subtotal", () => {
    const one = pivot({ anchor: { r: 1, c: 1 }, viz: { source: { tab: "o1" }, viz_type: "pivot_table", filters: [], params: { version: 2, spec: {}, settings: { "pivot.rows": ["status"], "pivot.metrics": ["sum:amount"] } } } as never });
    const [narrow] = placesOf([header(view({ extent: { rows: 4, cols: 2 }, header_rows: 1, label_cols: 1 }))]);
    expect(pivotCellAt(narrow!, one, 2, 2, () => "")).toMatchObject({ part: "values", metric: "sum:amount" });
    expect(pivotCellAt(narrow!, one, 2, 1, () => "")).toMatchObject({ part: "row_labels" });
    // Of two fields: North without a product, whose first row has the name of its group.
    expect(pivotCellAt(PLACE!, P, 3, 3, (_r, c) => (c === 1 ? "North" : ""))).toMatchObject({ part: "values" });
    expect(pivotCellAt(PLACE!, P, 4, 3, () => "")).toMatchObject({ part: "values" });
  });
  it("a group that is closed is a subtotal, though its label is only its name", () => {
    const [closed] = placesOf([header(view({ extent: { rows: 6, cols: 8 }, header_rows: 2, label_cols: 2, toggles: [{ r: 2, c: 0, collapsed: true }, { r: 3, c: 0, collapsed: false }] }))]);
    const text = (_r: number, c: number) => (c === 1 ? "North" : "");
    expect(pivotCellAt(closed!, P, 3, 3, text)).toMatchObject({ part: "subtotal" });
    expect(pivotCellAt(closed!, P, 4, 3, text)).toMatchObject({ part: "values" });
  });
  it("only a figure has rows behind it; a cell without new values, or outside, is none of it", () => {
    expect([at(0, 3), at(2, 0), at(4, 1)].map(x => x?.value)).toEqual([false, false, false]);
    expect([at(2, 2), at(4, 3)].map(x => x?.value)).toEqual([true, true]);
    expect(pivotCellAt({ ...PLACE!, held: true }, P, 3, 3, () => "x")).toBeNull();
    expect(at(6, 0)).toBeNull();
  });
});

describe("the look of a part", () => {
  const cell = at(2, 2)!;
  it("a value's look is for its field alone; the same part again is one entry; taken away, the entry goes", () => {
    const bold = withPartStyle([], cell, { b: true });
    expect(bold).toEqual([{ part: "values", metric: "sum:amount", style: { b: true } }]);
    const both = withPartStyle(bold, cell, { fill: "#ffeeaa" });
    expect(both).toEqual([{ part: "values", metric: "sum:amount", style: { b: true, fill: "#ffeeaa" } }]);
    expect(withPartStyle(both, cell, { b: null })).toEqual([{ part: "values", metric: "sum:amount", style: { fill: "#ffeeaa" } }]);
    expect(withPartStyle(both, cell, null)).toEqual([]);
  });
  it("totals and labels carry no field (the server refuses one), and other parts are left alone", () => {
    const own: PivotPartStyle[] = [{ part: "header", metric: null, style: { i: true } }];
    expect(withPartStyle(own, at(4, 2)!, { b: true })).toEqual([...own, { part: "subtotal", metric: null, style: { b: true } }]);
  });
  it("says what it applies to", () => {
    expect(partHint(cell, "Revenue")).toBe("Applies to all Revenue values in this pivot");
    expect(partHint(at(4, 2)!, "Revenue")).toBe("Applies to all subtotals in this pivot");
    expect(partHint(at(0, 0)!, "")).toBe("Applies to all headers in this pivot");
  });
});
