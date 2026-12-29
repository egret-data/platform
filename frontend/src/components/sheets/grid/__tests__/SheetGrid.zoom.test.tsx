import { act, render } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ViewColumn } from "../../doc/docOps";
import { ServerWindowSource } from "../source/ServerWindowSource";
import { COLUMNS, FakeSheetsServer, TAB, WORKBOOK, WS } from "./fakeSheetsServer";

// Zoom on a data tab: the grid is handed every fixed size times the zoom (no change to Glide), the header is drawn
// on a scaled canvas, and a column dragged while zoomed reports its width at 100 %.

interface Props {
  columns: { id?: string; width: number }[];
  rowHeight: number;
  headerHeight: number;
  rowMarkers: { width: number };
  theme: Record<string, unknown>;
  drawHeader: (args: unknown, draw: () => void) => void;
  minColumnWidth: number;
  maxColumnWidth: number;
  onColumnResizeStart: (c: { id?: string }, width: number, index: number) => void;
  onColumnResize: (c: { id?: string }, width: number, index: number) => void;
  onColumnResizeEnd: (c: { id?: string }, width: number, index: number) => void;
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

import { SheetGrid } from "../SheetGrid";

const view: ViewColumn[] = COLUMNS.map((c, index) => ({
  id: c.id,
  title: c.title,
  label: null,
  hidden: false,
  width: 120,
  widthStored: true,
  format: undefined,
  type: c.type,
  masked: false,
  calc: false,
  formula: null,
  error: null,
  index,
}));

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
  HTMLElement.prototype.getBoundingClientRect = () => ({ x: 0, y: 0, left: 0, top: 0, right: 900, bottom: 400, width: 900, height: 400, toJSON: () => ({}) }) as DOMRect;
});

function mount(zoom: number | undefined) {
  const server = new FakeSheetsServer();
  server.installFetch(vi.stubGlobal);
  const onColumnWidth = vi.fn();
  const source = new ServerWindowSource({ ws: WS, workbookId: WORKBOOK, tab: TAB });
  render(<SheetGrid source={source} columns={view} frozen={0} sort={[]} filters={[]} mode="light" zoom={zoom} onColumnWidth={onColumnWidth} onColumnMove={() => {}} onHeaderMenu={() => {}} onLoadError={() => {}} />);
  return { onColumnWidth, source };
}

describe("SheetGrid (data tab) at a zoom", () => {
  it("at 200 % hands the grid column widths, row and header heights, the gutter and the fonts times two", () => {
    mount(2);
    const p = captured.props!;
    expect(p.columns[0]!.width).toBe(240);
    expect(p.rowHeight).toBe(42);
    expect(p.headerHeight).toBe(88);
    expect(p.rowMarkers.width).toBe(112);
    expect(p.theme.baseFontStyle).toBe("26px");
  });

  it("without a zoom, sizes are as before", () => {
    mount(undefined);
    const p = captured.props!;
    expect(p.columns[0]!.width).toBe(120);
    expect(p.rowHeight).toBe(21);
    expect(p.headerHeight).toBe(44);
    expect(p.rowMarkers.width).toBe(56);
  });

  it.each([
    [2, 300, 150],
    [0.5, 100, 200],
  ])("at %s × a column dragged to %s px on screen reports %s", (zoom, onScreen, saved) => {
    const { onColumnWidth } = mount(zoom);
    const column = { id: view[0]!.id };
    act(() => captured.props!.onColumnResizeStart(column, 1, 0));
    act(() => captured.props!.onColumnResize(column, onScreen, 0));
    expect(captured.props!.columns[0]!.width).toBe(onScreen);
    act(() => captured.props!.onColumnResizeEnd(column, onScreen, 0));
    expect(onColumnWidth).toHaveBeenCalledWith(view[0]!.id, saved);
  });

  it("a press that never moved saves nothing, and the drag limits scale with the zoom", () => {
    const { onColumnWidth } = mount(2);
    const column = { id: view[0]!.id };
    act(() => captured.props!.onColumnResizeStart(column, 240, 0));
    act(() => captured.props!.onColumnResizeEnd(column, 100, 0));
    expect(onColumnWidth).not.toHaveBeenCalled();
    expect([captured.props!.minColumnWidth, captured.props!.maxColumnWidth]).toEqual([100, 1000]);
  });

  it("a double-click fits the column to its data, not to the width Glide measured", async () => {
    const { onColumnWidth, source } = mount(1);
    await vi.waitFor(() => expect(source.peek(0, 0)).toBeDefined());
    const column = { id: view[0]!.id };
    act(() => captured.props!.onColumnResizeStart(column, 120, 0));
    act(() => captured.props!.onColumnResizeEnd(column, 120, 0));
    act(() => captured.props!.onColumnResize(column, 420, 0));
    expect(onColumnWidth).toHaveBeenCalledTimes(1);
    const width = onColumnWidth.mock.calls[0]![1] as number;
    expect(width).toBeGreaterThanOrEqual(80);
    expect(width).toBeLessThan(200);
  });

  it("draws the header on a canvas scaled by the zoom, at the header's own place", () => {
    mount(2);
    const ctx = new Proxy({ measureText: () => ({ width: 10 }) } as Record<string, unknown>, {
      get: (t, k) => (k in t ? t[k as string] : typeof k === "string" && /^[a-z]/.test(k) ? (t[k] = vi.fn()) : undefined),
      set: (t, k, v) => ((t[k as string] = v), true),
    }) as unknown as { translate: ReturnType<typeof vi.fn>; scale: ReturnType<typeof vi.fn>; fillRect: ReturnType<typeof vi.fn> };
    const theme = { fontFamily: "x", bgHeader: "#eee", textLight: "#999", textMedium: "#666", textHeader: "#222", accentColor: "#00f", bgHeaderHasFocus: "#ddf", bgHeaderHovered: "#eef", textHeaderSelected: "#fff" };
    captured.props!.drawHeader({ ctx, column: { id: view[0]!.id }, columnIndex: 0, rect: { x: 100, y: 0, width: 240, height: 88 }, theme, isSelected: false, hasSelectedCell: false, isHovered: false }, () => {});
    expect(ctx.translate).toHaveBeenCalledWith(100, 0);
    expect(ctx.scale).toHaveBeenCalledWith(2, 2);
    expect(ctx.fillRect).toHaveBeenCalledWith(0, 0, 120, 44);
  });
});
