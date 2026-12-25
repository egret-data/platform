import { describe, expect, it } from "vitest";
import { SheetCellSource } from "./SheetCellSource";
import type { ApplyOpsResponse, CellRange, SheetSnapshot } from "./types";

const B2D4: CellRange = { r0: 1, c0: 1, r1: 3, c1: 3 };

const snapshot = (merges: CellRange[]): SheetSnapshot => ({
  rows: 500,
  cols: 10,
  cells: [],
  styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }],
  col_widths: {},
  row_heights: {},
  frozen: { rows: 0, columns: 0 },
  truncated: false,
  merges,
});

const response = (over: Partial<ApplyOpsResponse> = {}): ApplyOpsResponse => ({ rev: 2, version: 2, changed: [], styles: [], inverse: [], rows: 500, cols: 10, reload: false, ...over });

describe("SheetCellSource: merged areas", () => {
  it("finds the merge of its top-left cell and of every hidden cell, and none outside", () => {
    const source = new SheetCellSource(snapshot([B2D4, { r0: 300, c0: 0, r1: 301, c1: 1 }]), { tab: "Sheet 1" });
    expect(source.mergeAt(1, 1)).toEqual(B2D4);
    expect(source.mergeAt(2, 2)).toEqual(B2D4);
    expect(source.mergeAt(3, 3)).toEqual(B2D4);
    expect(source.mergeAt(4, 3)).toBeUndefined();
    expect(source.mergeAt(1, 4)).toBeUndefined();
    expect(source.mergeAt(301, 1)).toEqual({ r0: 300, c0: 0, r1: 301, c1: 1 });
    expect(source.mergeAt(0, 0)).toBeUndefined();
  });

  it("replaces its list with the response's list for its own tab, and keeps it when the response says nothing", () => {
    const source = new SheetCellSource(snapshot([B2D4]), { tab: "Sheet 1" });
    source.merge(response());
    expect(source.mergeAt(2, 2)).toEqual(B2D4);
    source.merge(response({ merges: [{ tab: "Other", ranges: [] }] }));
    expect(source.mergeAt(2, 2)).toEqual(B2D4);
    source.merge(response({ merges: [{ tab: "Sheet 1", ranges: [{ r0: 5, c0: 5, r1: 6, c1: 5 }] }] }));
    expect(source.mergeAt(2, 2)).toBeUndefined();
    expect(source.mergeAt(6, 5)).toEqual({ r0: 5, c0: 5, r1: 6, c1: 5 });
    source.merge(response({ merges: [{ tab: "Sheet 1", ranges: [] }] }));
    expect(source.merges()).toEqual([]);
  });

  it("tells the grid to redraw when the merges change", () => {
    const source = new SheetCellSource(snapshot([]), { tab: "Sheet 1" });
    const seen: number[] = [];
    source.subscribe(rows => seen.push(rows.to));
    source.merge(response({ merges: [{ tab: "Sheet 1", ranges: [B2D4] }] }));
    expect(seen.length).toBeGreaterThan(0);
  });

  it("swaps its merges with a re-opened snapshot", () => {
    const source = new SheetCellSource(snapshot([B2D4]), { tab: "Sheet 1" });
    source.replace(snapshot([]));
    expect(source.mergeAt(2, 2)).toBeUndefined();
  });
});
