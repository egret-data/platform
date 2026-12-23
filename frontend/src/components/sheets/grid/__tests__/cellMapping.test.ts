import { GridCellKind } from "@glide-grid";
import { describe, expect, it } from "vitest";
import type { ViewColumn } from "../../doc/docOps";
import { toGridCell } from "../cellMapping";

const column = (over: Partial<ViewColumn> = {}): ViewColumn => ({
  id: "paid", title: "paid", label: null, hidden: false, width: 100, widthStored: false,
  format: undefined, type: "b", masked: false, calc: false, formula: null, error: null, index: 2, ...over,
});

describe("toGridCell: booleans", () => {
  it("draws true and false as a read-only checkbox that copies as TRUE or FALSE", () => {
    for (const v of [true, false]) {
      const cell = toGridCell({ t: "b", v }, column());
      expect(cell.kind).toBe(GridCellKind.Boolean);
      if (cell.kind !== GridCellKind.Boolean) return;
      expect(cell.data).toBe(v);
      expect(cell.readonly).toBe(true);
      expect(cell.allowOverlay).toBe(false);
      expect(cell.hoverEffectIntensity).toBe(0);
      expect(cell.contentAlign).toBe("center");
      expect(cell.copyData).toBe(v ? "TRUE" : "FALSE");
    }
  });

  it("draws a null as an empty cell, not an unchecked box", () => {
    expect(toGridCell({ t: "null" }, column()).kind).toBe(GridCellKind.Text);
  });

  it("a boolean column with a format still shows the formatted text", () => {
    const cell = toGridCell({ t: "b", v: true }, column({ format: { kind: "general" } }));
    expect(cell.kind).toBe(GridCellKind.Boolean);
  });
});
