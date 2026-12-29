import { act, render } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { FUNCTIONS } from "../../formula/fixtures";
import { resizeOp } from "./headerOps";
import { SheetCellSource } from "./SheetCellSource";
import type { SheetOps } from "./useSheetOps";
import type { SheetSnapshot } from "./types";

// Zoom on the sheet tab: the grid is handed every fixed size times the zoom, without a change to Glide, and a resize
// made while zoomed saves the size at 100 %.

interface Props {
  columns: { width: number }[];
  rowHeight: (row: number) => number;
  headerHeight: number;
  rowMarkers: { width: number };
  theme: Record<string, unknown>;
  minColumnWidth: number;
  maxColumnWidth: number;
  onColumnResizeStart: (c: unknown, width: number, index: number) => void;
  onColumnResize: (c: unknown, width: number, index: number) => void;
  onColumnResizeEnd: (c: unknown, width: number, index: number) => void;
}
const captured: { props?: Props } = {};

vi.mock("@glide-grid", async importOriginal => {
  const real = await importOriginal<typeof import("@glide-grid")>();
  return {
    ...real,
    DataEditor: (props: Props) => {
      captured.props = props;
      return null;
    },
  };
});

import { SheetTabGrid } from "./SheetTabGrid";

const snapshot: SheetSnapshot = {
  rows: 10,
  cols: 5,
  cells: [{ r: 0, c: 0, i: "a", v: { t: "s", v: "a" }, f: null, s: 0 }],
  styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }],
  col_widths: { "1": 200 },
  row_heights: { "2": 40 },
  frozen: { rows: 0, columns: 0 },
  truncated: false,
  merges: [],
};

beforeEach(() => {
  captured.props = undefined;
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

function mount(zoom: number | undefined, extra: { initialEdit?: { row: number; col: number; value: string; mode: "enter" | "edit" } } = {}, shot = snapshot, canWrite = true) {
  const submit = vi.fn();
  const ops = { problem: null, unsavedCopy: null, pending: 0, canUndo: false, canRedo: false, submit } as unknown as SheetOps;
  const source = new SheetCellSource(shot, { tab: "Sheet 1" });
  const view = render(<SheetTabGrid ws="ws" workbookId="wb1" source={source} ops={ops} tab="Sheet 1" mode="light" canWrite={canWrite} functions={FUNCTIONS} zoom={zoom} {...extra} />);
  return { submit, ...view };
}

describe("SheetTabGrid at a zoom", () => {
  it("at 200 % hands the grid widths, heights, header, gutter, fonts and padding times two", () => {
    mount(2);
    const p = captured.props!;
    expect(p.columns[0]!.width).toBe(240);
    expect(p.columns[1]!.width).toBe(400);
    expect(p.rowHeight(0)).toBe(42);
    expect(p.rowHeight(2)).toBe(80);
    expect(p.headerHeight).toBe(48);
    expect(p.rowMarkers.width).toBe(92);
    expect(p.theme.baseFontStyle).toBe("26px");
    expect(p.theme.editorFontSize).toBe("26px");
    expect(p.theme.headerFontStyle).toBe("600 26px");
    expect(p.theme.markerFontStyle).toBe("24px");
    expect(p.theme.cellHorizontalPadding).toBe(16);
  });

  it("without a zoom, sizes are as before", () => {
    mount(undefined);
    const p = captured.props!;
    expect(p.columns[0]!.width).toBe(120);
    expect(p.rowHeight(0)).toBe(21);
    expect(p.headerHeight).toBe(24);
    expect(p.rowMarkers.width).toBe(46);
    expect(p.theme.baseFontStyle).toBe("13px");
  });

  it.each([
    [2, 300, 150],
    [0.5, 100, 200],
  ])("a column dragged to %s × zoom saves its size at 100 % (%s px on screen → %s)", (zoom, onScreen, saved) => {
    const { submit } = mount(zoom);
    act(() => captured.props!.onColumnResizeStart(undefined, 1, 0));
    act(() => captured.props!.onColumnResize(undefined, onScreen, 0));
    // While dragging the column shows the width under the pointer.
    expect(captured.props!.columns[0]!.width).toBe(onScreen);
    act(() => captured.props!.onColumnResizeEnd(undefined, onScreen, 0));
    expect(submit).toHaveBeenCalledWith([resizeOp("col", { "0": saved })]);
  });

  it.each([0.5, 0.75, 1, 1.25])("the line under 10 frozen rows sits on the grid's own row edge at %s", zoom => {
    const { container } = mount(zoom, {}, { ...snapshot, rows: 20, frozen: { rows: 10, columns: 0 } });
    const p = captured.props!;
    const rows = Array.from({ length: 10 }, (_, r) => p.rowHeight(r)).reduce((a, b) => a + b, 0);
    const line = container.querySelector<HTMLElement>("[data-name='frozen-rows-divider']")!;
    // The line is 2 px thick, centred on the edge.
    expect(parseFloat(line.style.top)).toBe(p.headerHeight + rows - 1);
  });

  it("a press that never moved saves nothing; Glide's lone resize after a double-click saves the fit", () => {
    const { submit } = mount(2);
    act(() => captured.props!.onColumnResizeStart(undefined, 240, 0));
    act(() => captured.props!.onColumnResizeEnd(undefined, 100, 0));
    expect(submit).not.toHaveBeenCalled();
    act(() => captured.props!.onColumnResize(undefined, 180, 0));
    expect(submit).toHaveBeenCalledTimes(1);
    // One character: the narrowest fit, not Glide's 90.
    expect(submit).toHaveBeenCalledWith([resizeOp("col", { "0": 40 })]);
    expect(captured.props!.columns[0]!.width).not.toBe(180);
  });

  it("a drag followed at once by a click on the same edge keeps the dragged width, not a fit", () => {
    const { submit } = mount(1);
    act(() => captured.props!.onColumnResizeStart(undefined, 120, 0));
    act(() => captured.props!.onColumnResize(undefined, 200, 0));
    act(() => captured.props!.onColumnResizeEnd(undefined, 200, 0));
    // The click: start, end, then Glide's double-click resize asking for a fit.
    act(() => captured.props!.onColumnResizeStart(undefined, 200, 0));
    act(() => captured.props!.onColumnResizeEnd(undefined, 200, 0));
    act(() => captured.props!.onColumnResize(undefined, 140, 0));
    const sent = submit.mock.calls.map((call) => call[0] as { op: string }[]);
    expect(sent).toEqual([[resizeOp("col", { "0": 200 })]]);
  });

  it("passes no column-resize handlers for a viewer, so a drag or double-click sends nothing", () => {
    const { submit } = mount(1, {}, snapshot, false);
    const props = captured.props as unknown as Record<string, unknown>;
    expect(props.onColumnResizeStart).toBeUndefined();
    expect(props.onColumnResize).toBeUndefined();
    expect(props.onColumnResizeEnd).toBeUndefined();
    expect(submit).not.toHaveBeenCalled();
  });

  it("the drag limits scale with the zoom", () => {
    mount(2);
    expect([captured.props!.minColumnWidth, captured.props!.maxColumnWidth]).toEqual([100, 1000]);
  });

  it("the cell editor is scaled with the grid", () => {
    const { container } = mount(2, { initialEdit: { row: 0, col: 0, value: "a", mode: "edit" } });
    const box = container.querySelector<HTMLElement>("[data-name='cell-editor'] > [data-name='cell-editor-zoom']");
    expect(box).not.toBeNull();
    expect(box!.style.transform).toBe("scale(2)");
    expect(box!.style.transformOrigin).toBe("top left");
  });
});
