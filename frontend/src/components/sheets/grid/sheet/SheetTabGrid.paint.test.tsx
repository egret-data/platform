import { render } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { FUNCTIONS } from "../../formula/fixtures";
import { SheetCellSource } from "./SheetCellSource";
import type { SheetOps } from "./useSheetOps";
import type { SheetSnapshot } from "./types";

type DrawCell = (args: unknown, draw: () => void) => void;
const captured: { drawCell?: DrawCell } = {};

vi.mock("@glide-grid", async importOriginal => {
  const real = await importOriginal<typeof import("@glide-grid")>();
  return {
    ...real,
    DataEditor: (props: { drawCell?: DrawCell }) => {
      captured.drawCell = props.drawCell;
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
});
