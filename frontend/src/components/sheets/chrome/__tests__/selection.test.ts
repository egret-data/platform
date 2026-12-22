import { CompactSelection, type GridSelection, type Rectangle } from "@glide-grid";
import { describe, expect, it } from "vitest";
import { planSummary, selectionFromGrid, SUMMARY_MAX_ROWS } from "../selection";

const ids = ["order_id", "status", "paid"];
const none = CompactSelection.empty();

function cells(x: number, y: number, width: number, height: number, stack: readonly Rectangle[] = []): GridSelection {
  return { current: { cell: [x, y], range: { x, y, width, height }, rangeStack: stack }, columns: none, rows: none };
}

describe("selectionFromGrid", () => {
  it("reads a one-column range as half-open rows of that column", () => {
    expect(selectionFromGrid(cells(1, 10, 1, 15), ids)).toEqual({ kind: "cells", column: "status", from: 10, to: 25 });
  });

  it("reads a selected column header as the whole column", () => {
    const gs: GridSelection = { columns: CompactSelection.fromSingleSelection(2), rows: none };
    expect(selectionFromGrid(gs, ids)).toEqual({ kind: "column", column: "paid" });
  });

  it("calls several columns, whole rows or a stacked range multi", () => {
    expect(selectionFromGrid(cells(0, 0, 2, 5), ids)).toEqual({ kind: "multi" });
    expect(selectionFromGrid({ columns: CompactSelection.fromSingleSelection([0, 2]), rows: none }, ids)).toEqual({ kind: "multi" });
    expect(selectionFromGrid({ columns: none, rows: CompactSelection.fromSingleSelection(4) }, ids)).toEqual({ kind: "multi" });
    expect(selectionFromGrid(cells(0, 0, 1, 5, [{ x: 0, y: 9, width: 1, height: 2 }]), ids)).toEqual({ kind: "multi" });
  });

  it("is null with nothing selected or a column the view no longer has", () => {
    expect(selectionFromGrid({ columns: none, rows: none }, ids)).toBeNull();
    expect(selectionFromGrid(cells(7, 0, 1, 3), ids)).toBeNull();
  });
});

describe("planSummary", () => {
  it("asks for a range of at least two cells", () => {
    expect(planSummary({ kind: "cells", column: "status", from: 10, to: 25 }, 1000)).toEqual({
      kind: "request",
      column: "status",
      rows: { from: 10, to: 25 },
    });
  });

  it("asks for `all` for a whole column", () => {
    expect(planSummary({ kind: "column", column: "paid" }, 2_000_000)).toEqual({ kind: "request", column: "paid", rows: "all" });
  });

  it("asks for `all` when the range covers every row, even past the range cap", () => {
    expect(planSummary({ kind: "cells", column: "status", from: 0, to: 2_000_000 }, 2_000_000)).toEqual({
      kind: "request",
      column: "status",
      rows: "all",
    });
  });

  it("allows exactly the cap and refuses one row more", () => {
    expect(planSummary({ kind: "cells", column: "status", from: 5, to: 5 + SUMMARY_MAX_ROWS }, 1_000_000)).toMatchObject({
      kind: "request",
      rows: { from: 5, to: 5 + SUMMARY_MAX_ROWS },
    });
    expect(planSummary({ kind: "cells", column: "status", from: 5, to: 6 + SUMMARY_MAX_ROWS }, 1_000_000)).toEqual({ kind: "too_large" });
  });

  it("refuses a large range while the total is unknown instead of guessing it is the whole column", () => {
    expect(planSummary({ kind: "cells", column: "status", from: 0, to: 200_000 }, null)).toEqual({ kind: "too_large" });
  });

  it("shows nothing for one cell or no selection, and a hint for several columns", () => {
    expect(planSummary({ kind: "cells", column: "status", from: 3, to: 4 }, 10)).toEqual({ kind: "none" });
    expect(planSummary(null, 10)).toEqual({ kind: "none" });
    expect(planSummary({ kind: "multi" }, 10)).toEqual({ kind: "multi" });
  });
});
