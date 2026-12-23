import { render } from "@testing-library/react";
import { forwardRef, useEffect, useImperativeHandle, type MutableRefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ViewColumn } from "../../doc/docOps";
import type { CellSource } from "../source/CellSource";
import { SHEET_HEADER_HEIGHT, SHEET_ROW_HEIGHT } from "../theme/sheetTheme";

// The fork's exact go-to-row handle is filled in by its scroller, which needs layout jsdom lacks. A stand-in
// DataEditor fills the same `virtualScrollRef` with a spy, so the jump's vertical scroll is checked here; the real
// scroll is checked in the e2e.
const scrollToVirtualPx = vi.fn();
const scrollTo = vi.fn();
vi.mock("@glide-grid", async importOriginal => {
  const actual = await importOriginal<typeof import("@glide-grid")>();
  const DataEditor = forwardRef(function FakeDataEditor(props: { virtualScrollRef?: MutableRefObject<unknown> }, ref) {
    useImperativeHandle(ref, () => ({ scrollTo, focus: () => {}, getBounds: () => undefined, updateCells: () => {} }));
    useEffect(() => {
      if (props.virtualScrollRef !== undefined) props.virtualScrollRef.current = { scrollToVirtualPx };
    }, [props.virtualScrollRef]);
    return <div data-testid="fake-editor" />;
  });
  return { ...actual, DataEditor };
});

const { SheetGrid } = await import("../SheetGrid");

const HEIGHT = 400;

const view: ViewColumn[] = ["a", "b", "c"].map((id, index) => ({
  id,
  title: id,
  label: null,
  hidden: false,
  width: 100,
  widthStored: true,
  format: undefined,
  type: "s",
  masked: false, calc: false, formula: null, error: null,
  index,
}));

function fakeSource(): CellSource {
  return {
    columns: view.map(c => ({ id: c.id, title: c.title, width: 100 })),
    rowCount: () => 1_000_000,
    peek: () => undefined,
    ensure: vi.fn(async () => {}),
    subscribe: () => () => {},
  };
}

beforeEach(() => {
  scrollToVirtualPx.mockReset();
  scrollTo.mockReset();
  vi.stubGlobal(
    "ResizeObserver",
    class {
      constructor(private readonly cb: ResizeObserverCallback) {}
      observe(target: Element) {
        this.cb([{ target, contentRect: { width: 900, height: HEIGHT } } as ResizeObserverEntry], this as unknown as ResizeObserver);
      }
      unobserve() {}
      disconnect() {}
    },
  );
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue({
    x: 0, y: 0, left: 0, top: 0, right: 900, bottom: HEIGHT, width: 900, height: HEIGHT, toJSON: () => ({}),
  } as DOMRect);
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("SheetGrid jump through the virtual scroller", () => {
  it("scrolls the virtual scroller to centre the row each time the jump's seq changes, and only then", async () => {
    const source = fakeSource();
    const grid = (jump: { row: number; col: number; seq: number } | null) => (
      <SheetGrid
        source={source}
        columns={view}
        frozen={0}
        sort={[]}
        filters={[]}
        mode="light"
        onColumnWidth={() => {}}
        onColumnMove={() => {}}
        onHeaderMenu={() => {}}
        onLoadError={() => {}}
        jump={jump}
      />
    );
    const utils = render(grid(null));
    await vi.waitFor(() => expect(utils.getByTestId("fake-editor")).toBeTruthy());
    expect(scrollToVirtualPx).not.toHaveBeenCalled();

    utils.rerender(grid({ row: 500_000, col: 2, seq: 1 }));
    const body = HEIGHT - SHEET_HEADER_HEIGHT;
    expect(scrollToVirtualPx).toHaveBeenCalledTimes(1);
    expect(scrollToVirtualPx).toHaveBeenLastCalledWith(500_000 * SHEET_ROW_HEIGHT + SHEET_ROW_HEIGHT / 2 - body / 2);
    expect(scrollTo).toHaveBeenLastCalledWith(2, 0, "horizontal");

    // The same jump re-rendered does not scroll again; a new seq to the same row does.
    utils.rerender(grid({ row: 500_000, col: 2, seq: 1 }));
    expect(scrollToVirtualPx).toHaveBeenCalledTimes(1);
    utils.rerender(grid({ row: 500_000, col: 2, seq: 2 }));
    expect(scrollToVirtualPx).toHaveBeenCalledTimes(2);

    utils.rerender(grid({ row: 7, col: 0, seq: 3 }));
    expect(scrollToVirtualPx).toHaveBeenLastCalledWith(7 * SHEET_ROW_HEIGHT + SHEET_ROW_HEIGHT / 2 - body / 2);
  });
});
