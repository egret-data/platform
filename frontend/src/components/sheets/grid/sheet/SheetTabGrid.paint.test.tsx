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

describe("SheetTabGrid: comment markers at a zoom", () => {
  it.each([[1, 7], [2, 14]])("at %s the row's and the cell's marker are that many times as large", (zoom, size) => {
    const source = new SheetCellSource(snapshot, { tab: "Sheet 1" });
    const marks = { has: () => true, hasRow: () => true, count: 2 };
    render(<SheetTabGrid ws="ws" workbookId="wb1" source={source} ops={{ problem: null, unsavedCopy: null, pending: 0, canUndo: false, canRedo: false } as unknown as SheetOps} tab="Sheet 1" mode="light" canWrite functions={FUNCTIONS} commentMarks={marks} zoom={zoom} />);
    const moveTo = vi.fn();
    const ctx = { measureText: () => ({ width: 30 }), beginPath: vi.fn(), moveTo, lineTo: vi.fn(), closePath: vi.fn(), fill: vi.fn(), stroke: vi.fn(), save: vi.fn(), restore: vi.fn(), strokeStyle: "", lineWidth: 0, fillStyle: "" };
    const rect = { x: 0, y: 0, width: 100 * zoom, height: 21 * zoom };
    captured.drawCell!({ row: 3, col: -1, ctx, rect, theme: { textDark: "#111" }, cell: { kind: "marker" } }, vi.fn());
    captured.drawCell!({ row: 0, col: 1, ctx, rect, theme: { textDark: "#111" }, cell: { kind: GridCellKind.Text, displayData: "plain", contentAlign: "left" } }, vi.fn());
    expect(moveTo.mock.calls).toEqual([[100 * zoom - size, 0], [100 * zoom - size, 0]]);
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

describe("SheetTabGrid: a cell shows its format and its comment mark together", () => {
  const OPS = { problem: null, unsavedCopy: null, pending: 0, canUndo: false, canRedo: false } as unknown as SheetOps;
  const styled: SheetSnapshot = {
    ...snapshot,
    merges: [{ r0: 2, c0: 0, r1: 3, c1: 1 }],
    cells: [
      { r: 0, c: 0, i: "under", v: { t: "s", v: "under" }, f: null, s: 1 },
      { r: 2, c: 0, i: "banner", v: { t: "s", v: "banner" }, f: null, s: 1 },
    ],
  };
  const marks = { has: (r: number, c: number) => (r === 0 && c === 0) || (r === 2 && c === 0), hasRow: () => false, count: 2 };
  // A canvas that records what is drawn: every method is a spy, the polygon of the comment marker is the only `fill`.
  const canvas = () => {
    const fills: { x: number; y: number }[][] = [];
    let path: { x: number; y: number }[] = [];
    const base: Record<string, unknown> = {
      measureText: () => ({ width: 30 }),
      beginPath: () => (path = []),
      moveTo: (x: number, y: number) => path.push({ x, y }),
      lineTo: (x: number, y: number) => path.push({ x, y }),
      fill: () => fills.push(path),
    };
    const ctx = new Proxy(base, { get: (t, k) => (k in t ? t[k as string] : (t[k as string] = vi.fn())), set: (t, k, v) => ((t[k as string] = v), true) }) as unknown as CanvasRenderingContext2D;
    return { ctx, fills };
  };
  const mount = () => {
    const source = new SheetCellSource(styled, { tab: "Sheet 1" });
    render(<SheetTabGrid ws="ws" workbookId="wb1" source={source} ops={OPS} tab="Sheet 1" mode="light" canWrite functions={FUNCTIONS} commentMarks={marks} />);
    return source;
  };
  const args = (ctx: CanvasRenderingContext2D, row: number, col: number, x: number, y: number, text: string) => ({
    row,
    col,
    ctx,
    rect: { x, y, width: 100, height: 21 },
    theme: { textDark: "#111", bgCell: "#fff" },
    cell: { kind: GridCellKind.Text, displayData: text, contentAlign: "left" },
  });

  it("a formatted cell is drawn, underlined, and then gets its marker", () => {
    mount();
    const { ctx, fills } = canvas();
    const draw = vi.fn();
    captured.drawCell!(args(ctx, 0, 0, 0, 0, "under"), draw);
    expect(draw).toHaveBeenCalledTimes(1);
    expect(fills).toHaveLength(1);
    expect(fills[0]![1]).toEqual({ x: 100, y: 0 });
    expect(ctx.stroke).toHaveBeenCalledTimes(1);
  });

  it("a merged area is painted by the overlay and its marker goes on top, in the area's own corner", () => {
    const source = mount();
    const { ctx, fills } = canvas();
    const draw = vi.fn();
    const afterGrid = (captured.drawCell as unknown as { afterGrid: (ctx: CanvasRenderingContext2D) => void }).afterGrid;
    const order: string[] = [];
    (ctx as unknown as { fillRect: () => void }).fillRect = () => order.push("fill-area");
    const mark = fills.push.bind(fills);
    fills.push = (...items) => (order.push("marker"), mark(...items));
    // The grid hands the area's four cells; the anchor first.
    const widths = [source.size("col", 0), source.size("col", 1)];
    captured.drawCell!(args(ctx, 2, 0, 0, 42, "banner"), draw);
    captured.drawCell!(args(ctx, 2, 1, widths[0]!, 42, ""), draw);
    captured.drawCell!(args(ctx, 3, 0, 0, 63, ""), draw);
    captured.drawCell!(args(ctx, 3, 1, widths[0]!, 63, ""), draw);
    expect(draw).not.toHaveBeenCalled();
    expect(fills).toHaveLength(0);
    afterGrid(ctx);
    expect(fills).toHaveLength(1);
    expect(fills[0]![1]).toEqual({ x: widths[0]! + widths[1]!, y: 42 });
    expect(order.indexOf("marker")).toBeGreaterThan(order.lastIndexOf("fill-area"));
  });

  it("a merged area without a comment gets no marker", () => {
    mount();
    const { ctx, fills } = canvas();
    const afterGrid = (captured.drawCell as unknown as { afterGrid: (ctx: CanvasRenderingContext2D) => void }).afterGrid;
    captured.drawCell!(args(ctx, 3, 1, 0, 63, ""), vi.fn());
    afterGrid(ctx);
    expect(fills).toHaveLength(0);
  });
});
