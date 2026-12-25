import { render } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { FUNCTIONS } from "../../formula/fixtures";
import { SheetCellSource } from "./SheetCellSource";
import type { SheetOps } from "./useSheetOps";
import type { SheetSnapshot } from "./types";

type DrawCell = (args: unknown, draw: () => void) => void;
const captured: { drawCell?: DrawCell; getCellContent?: (cell: readonly [number, number]) => { displayData: string } } = {};

vi.mock("@glide-grid", async importOriginal => {
  const real = await importOriginal<typeof import("@glide-grid")>();
  return {
    ...real,
    DataEditor: (props: { drawCell?: DrawCell; getCellContent?: (cell: readonly [number, number]) => { displayData: string } }) => {
      captured.drawCell = props.drawCell;
      captured.getCellContent = props.getCellContent;
      return null;
    },
  };
});

import { GridCellKind } from "@glide-grid";
import { SheetTabGrid } from "./SheetTabGrid";

const snapshot: SheetSnapshot = {
  rows: 10,
  cols: 5,
  cells: [
    { r: 0, c: 0, i: "under", v: { t: "s", v: "under" }, f: null, s: 1 },
    { r: 0, c: 1, i: "plain", v: { t: "s", v: "plain" }, f: null, s: 0 },
  ],
  styles: [
    { id: 0, num_fmt: null, b: false, i: false, u: false, h: null },
    { id: 1, num_fmt: null, b: false, i: false, u: true, h: null },
  ],
  col_widths: {},
  row_heights: {},
  frozen: { rows: 0, columns: 0 },
  truncated: false, merges: [],
};

beforeEach(() => {
  captured.drawCell = undefined;
  captured.getCellContent = undefined;
  vi.stubGlobal(
    "ResizeObserver",
    class {
      constructor(private readonly cb: ResizeObserverCallback) {}
      observe(target: Element) {
        this.cb([{ target, contentRect: { width: 900, height: 400 } } as ResizeObserverEntry], this as unknown as ResizeObserver);
      }
      unobserve() {}
      disconnect() {}
    },
  );
});

function paint(row: number, col: number) {
  const ctx = { measureText: () => ({ width: 30 }), beginPath: vi.fn(), moveTo: vi.fn(), lineTo: vi.fn(), stroke: vi.fn(), save: vi.fn(), restore: vi.fn(), strokeStyle: "", lineWidth: 0 };
  const draw = vi.fn();
  const text = row === 0 && col === 0 ? "under" : "plain";
  captured.drawCell!({ row, col, ctx, rect: { x: 0, y: 0, width: 100, height: 21 }, theme: { textDark: "#111" }, cell: { kind: GridCellKind.Text, displayData: text, contentAlign: "left" } }, draw);
  return { ctx, draw };
}

describe("SheetTabGrid: drawCell", () => {
  it("draws the cell, then a stroked underline for an underlined cell only", () => {
    const source = new SheetCellSource(snapshot, { tab: "Sheet 1" });
    render(<SheetTabGrid ws="ws" workbookId="wb1" source={source} ops={{ problem: null, unsavedCopy: null, pending: 0, canUndo: false, canRedo: false } as unknown as SheetOps} tab="Sheet 1" mode="light" canWrite functions={FUNCTIONS} />);
    expect(captured.drawCell).toBeDefined();
    const underlined = paint(0, 0);
    expect(underlined.draw).toHaveBeenCalledTimes(1);
    expect(underlined.ctx.stroke).toHaveBeenCalledTimes(1);
    expect(underlined.ctx.strokeStyle).toBe("#111");
    const plain = paint(0, 1);
    expect(plain.draw).toHaveBeenCalledTimes(1);
    expect(plain.ctx.stroke).not.toHaveBeenCalled();
  });

  it("the row header (column -1) gets the row's comment marker and nothing else; a cell gets its own", () => {
    const source = new SheetCellSource(snapshot, { tab: "Sheet 1" });
    const style = vi.spyOn(source, "style");
    const marks = { has: (r: number, c: number) => r === 0 && c === 1, hasRow: (r: number) => r === 3, count: 2 };
    render(<SheetTabGrid ws="ws" workbookId="wb1" source={source} ops={{ problem: null, unsavedCopy: null, pending: 0, canUndo: false, canRedo: false } as unknown as SheetOps} tab="Sheet 1" mode="light" canWrite functions={FUNCTIONS} commentMarks={marks} />);
    const fill = vi.fn();
    const ctx = { measureText: () => ({ width: 30 }), beginPath: vi.fn(), moveTo: vi.fn(), lineTo: vi.fn(), closePath: vi.fn(), fill, stroke: vi.fn(), save: vi.fn(), restore: vi.fn(), strokeStyle: "", lineWidth: 0, fillStyle: "" };
    const draw = vi.fn();
    style.mockClear();
    captured.drawCell!({ row: 3, col: -1, ctx, rect: { x: 0, y: 0, width: 46, height: 21 }, theme: { textDark: "#111" }, cell: { kind: "marker" } }, draw);
    expect(draw).toHaveBeenCalledTimes(1);
    expect(fill).toHaveBeenCalledTimes(1);
    expect(style).not.toHaveBeenCalled();
    captured.drawCell!({ row: 2, col: -1, ctx, rect: { x: 0, y: 0, width: 46, height: 21 }, theme: { textDark: "#111" }, cell: { kind: "marker" } }, draw);
    expect(fill).toHaveBeenCalledTimes(1);
    captured.drawCell!({ row: 0, col: 1, ctx, rect: { x: 0, y: 0, width: 100, height: 21 }, theme: { textDark: "#111" }, cell: { kind: GridCellKind.Text, displayData: "plain", contentAlign: "left" } }, draw);
    expect(fill).toHaveBeenCalledTimes(2);
  });
});

describe("SheetTabGrid: merged cells are drawn once, by the overlay", () => {
  const merged: SheetSnapshot = {
    ...snapshot,
    merges: [{ r0: 0, c0: 0, r1: 1, c1: 1 }],
    cells: [
      { r: 0, c: 0, i: "banner", v: { t: "s", v: "banner" }, f: null, s: 1 },
      { r: 0, c: 1, i: "hidden", v: { t: "s", v: "hidden" }, f: null, s: 1 },
      { r: 1, c: 1, i: "hidden too", v: { t: "s", v: "hidden too" }, f: null, s: 1 },
      { r: 3, c: 3, i: "outside", v: { t: "s", v: "outside" }, f: null, s: 1 },
    ],
  };
  const mount = () => {
    const source = new SheetCellSource(merged, { tab: "Sheet 1" });
    render(<SheetTabGrid ws="ws" workbookId="wb1" source={source} ops={{ problem: null, unsavedCopy: null, pending: 0, canUndo: false, canRedo: false } as unknown as SheetOps} tab="Sheet 1" mode="light" canWrite functions={FUNCTIONS} />);
  };

  it("gives a covered cell, and the anchor, no text of their own for the grid to paint", () => {
    mount();
    expect(captured.getCellContent!([1, 0]).displayData).toBe("");
    expect(captured.getCellContent!([1, 1]).displayData).toBe("");
    expect(captured.getCellContent!([0, 0]).displayData).toBe("");
    // A cell outside is planned too (unset v sits at the bottom), so the overlay paints its text and the grid gets none.
    expect(captured.getCellContent!([3, 3]).displayData).toBe("");
  });

  it("does not draw a covered cell or the anchor, nor underline them, but draws a cell outside", () => {
    mount();
    for (const [row, col] of [[0, 0], [0, 1], [1, 1]] as const) {
      const hidden = paint(row, col);
      expect(hidden.draw).not.toHaveBeenCalled();
      expect(hidden.ctx.stroke).not.toHaveBeenCalled();
    }
    const outside = paint(3, 3);
    expect(outside.draw).toHaveBeenCalledTimes(1);
    expect(outside.ctx.stroke).toHaveBeenCalledTimes(1);
  });
});
