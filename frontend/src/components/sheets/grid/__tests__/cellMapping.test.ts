import { GridCellKind } from "@glide-grid";
import { describe, expect, it } from "vitest";
import type { ViewColumn } from "../../doc/docOps";
import { toGridCell } from "../cellMapping";

const column = (over: Partial<ViewColumn> = {}): ViewColumn => ({
  id: "paid", title: "paid", label: null, hidden: false, width: 100, widthStored: false,
  format: undefined, type: "b", masked: false, index: 2, ...over,
});

describe("toGridCell: booleans", () => {
  it("paints true as a check mark in ink, not a (disabled-looking) checkbox control", () => {
    const cell = toGridCell({ t: "b", v: true }, column());
    expect(cell.kind).toBe(GridCellKind.Text);
    if (cell.kind !== GridCellKind.Text) return;
    expect(cell.displayData).toBe("✓");
    expect(cell.contentAlign).toBe("center");
  });

  it("paints false as empty and still copies as FALSE", () => {
    const cell = toGridCell({ t: "b", v: false }, column());
    expect(cell.kind).toBe(GridCellKind.Text);
    if (cell.kind !== GridCellKind.Text) return;
    expect(cell.displayData).toBe("");
    expect(cell.data).toBe("FALSE");
  });

  it("true copies as TRUE", () => {
    const cell = toGridCell({ t: "b", v: true }, column());
    if (cell.kind !== GridCellKind.Text) throw new Error("not text");
    expect(cell.data).toBe("TRUE");
  });

  it("is never an interactive or disabled boolean control", () => {
    expect(toGridCell({ t: "b", v: true }, column()).kind).not.toBe(GridCellKind.Boolean);
  });
});
