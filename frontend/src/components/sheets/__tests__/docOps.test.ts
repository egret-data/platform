import { describe, expect, it } from "vitest";
import type { SheetColumnMeta, SheetTab } from "@/api/generated/model";
import {
  addFilter,
  moveColumn,
  removeFilter,
  setColumnProp,
  setFrozen,
  setSort,
  sortFilterKey,
  viewColumns,
} from "../doc/docOps";

const META: SheetColumnMeta[] = [
  { id: "a", title: "a", type: "n", key: true, masked: false, calc: false, formula: null, error: null },
  { id: "b", title: "b", type: "s", key: false, masked: false, calc: false, formula: null, error: null },
  { id: "c", title: "c", type: "d", key: false, masked: false, calc: false, formula: null, error: null },
  { id: "d", title: "d", type: "ts", key: false, masked: false, calc: false, formula: null, error: null },
];

function tab(over: Partial<SheetTab> = {}): SheetTab {
  return { key: "t1", name: "T", kind: "data", source: { type: "dataset", dataset_id: "x" }, ...over };
}

describe("viewColumns", () => {
  it("follows `order`, appends source columns it does not name, and keeps hidden ones in place", () => {
    const view = viewColumns(tab({ order: ["c", "a"], columns: [{ id: "a", hidden: true, width: 90 }] }), META);
    expect(view.map(c => c.id)).toEqual(["c", "a", "b", "d"]);
    expect(view.find(c => c.id === "a")).toMatchObject({ hidden: true, width: 90, index: 0 });
    expect(view.find(c => c.id === "b")).toMatchObject({ hidden: false, label: null, index: 1 });
  });

  it("ignores an `order` entry the source no longer has", () => {
    expect(viewColumns(tab({ order: ["zzz", "b"] }), META).map(c => c.id)).toEqual(["b", "a", "c", "d"]);
  });
});

describe("column edits", () => {
  it("sets label, hidden, width and format on one column without touching the others", () => {
    let t = tab({ columns: [{ id: "b", width: 140 }] });
    t = setColumnProp(t, "a", { label: "Order", width: 150 });
    t = setColumnProp(t, "b", { hidden: true });
    t = setColumnProp(t, "a", { format: { kind: "number", decimals: 2, thousands: true } });
    expect(t.columns).toEqual([
      { id: "b", width: 140, hidden: true },
      { id: "a", label: "Order", width: 150, format: { kind: "number", decimals: 2, thousands: true } },
    ]);
  });

  it("moves a column to a display index and records the whole order", () => {
    const moved = moveColumn(tab(), META, "d", 0);
    expect(moved.order).toEqual(["d", "a", "b", "c"]);
    expect(moveColumn(moved, META, "d", 3).order).toEqual(["a", "b", "c", "d"]);
  });

  it("freezes columns and never goes below zero", () => {
    expect(setFrozen(tab(), 2).frozen).toEqual({ columns: 2 });
    expect(setFrozen(tab(), -4).frozen).toEqual({ columns: 0 });
  });
});

describe("sort and filter edits", () => {
  it("sort replaces the previous sort and null clears it", () => {
    let t = setSort(tab(), "a", "asc");
    t = setSort(t, "b", "desc");
    expect(t.sort).toEqual([{ column: "b", dir: "desc" }]);
    expect(setSort(t, "b", null).sort).toEqual([]);
  });

  it("keeps one filter per column and removes by column", () => {
    let t = addFilter(tab(), { column: "b", op: "eq", values: ["x"] });
    t = addFilter(t, { column: "a", op: "gt", values: ["3"] });
    t = addFilter(t, { column: "b", op: "in", values: ["x", "y"] });
    expect(t.filters).toEqual([
      { column: "a", op: "gt", values: ["3"] },
      { column: "b", op: "in", values: ["x", "y"] },
    ]);
    expect(removeFilter(t, "a").filters).toEqual([{ column: "b", op: "in", values: ["x", "y"] }]);
  });

  it("sortFilterKey changes with sort or filters and not with a column width", () => {
    const base = tab();
    const k0 = sortFilterKey(base);
    expect(sortFilterKey(setColumnProp(base, "a", { width: 99 }))).toBe(k0);
    expect(sortFilterKey(setSort(base, "a", "asc"))).not.toBe(k0);
    expect(sortFilterKey(addFilter(base, { column: "a", op: "is_null" }))).not.toBe(k0);
  });
});

describe("removeTab and widthStored", () => {
  const doc = (active: string) => ({
    schema: 1,
    active_tab: active,
    tabs: [
      { key: "a", name: "A", kind: "data" as const, source: { type: "table" as const, database_id: "d", catalog: "c", schema: "s", table: "t" } },
      { key: "b", name: "B", kind: "data" as const, source: { type: "table" as const, database_id: "d", catalog: "c", schema: "s", table: "t" } },
    ],
  });

  it("removes a tab and moves the active tab to its neighbour", async () => {
    const { removeTab } = await import("../doc/docOps");
    const next = removeTab(doc("a"), "a");
    expect(next.tabs?.map(t => t.key)).toEqual(["b"]);
    expect(next.active_tab).toBe("b");
    expect(removeTab(doc("a"), "b").active_tab).toBe("a");
  });

  it("never removes the last tab or an unknown one", async () => {
    const { removeTab } = await import("../doc/docOps");
    const one = removeTab(doc("a"), "b");
    expect(removeTab(one, "a")).toBe(one);
    expect(removeTab(one, "zzz")).toBe(one);
  });
});
