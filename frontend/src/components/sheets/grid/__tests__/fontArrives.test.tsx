import { act, render, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ViewColumn } from "../../doc/docOps";
import { FUNCTIONS } from "../../formula/fixtures";
import { SheetCellSource } from "../sheet/SheetCellSource";
import type { SheetOps } from "../sheet/useSheetOps";
import { ServerWindowSource } from "../source/ServerWindowSource";
import { COLUMNS, FakeSheetsServer, TAB, WORKBOOK, WS } from "./fakeSheetsServer";

// The app's font can arrive after the grid's first paint (`font-display: swap`). A canvas is not repainted for it, so the
// grid gets a new theme (which repaints) and the widths fitted in the fallback font are fitted again.

interface Props {
  columns: { id?: string; width: number }[];
  theme: Record<string, unknown>;
}
const captured: { props?: Props } = {};
vi.mock("@glide-grid", async importOriginal => ({
  ...(await importOriginal<typeof import("@glide-grid")>()),
  DataEditor: (props: Props) => {
    captured.props = props;
    return null;
  },
}));

import { SheetGrid } from "../SheetGrid";
import { SheetTabGrid } from "../sheet/SheetTabGrid";
import { onFontsLoaded } from "../theme/textCanvas";

/** Pixels per character: the fallback font's until the app's font is there. */
let perChar = 7;
let fonts: EventTarget;
const arrive = () =>
  act(() => {
    perChar = 9;
    fonts.dispatchEvent(new Event("loadingdone"));
  });

beforeEach(() => {
  perChar = 7;
  captured.props = undefined;
  fonts = new EventTarget();
  Object.defineProperty(document, "fonts", { configurable: true, value: fonts });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockImplementation((() => ({ font: "", measureText: (t: string) => ({ width: t.length * perChar }) })) as never);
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
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue({ x: 0, y: 0, left: 0, top: 0, right: 900, bottom: 400, width: 900, height: 400 } as DOMRect);
});
afterEach(() => {
  Reflect.deleteProperty(document, "fonts");
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("the app's font arrives after the first paint", () => {
  it("a data tab fits its columns again, keeps a stored width, and repaints", async () => {
    new FakeSheetsServer().installFetch(vi.stubGlobal);
    const source = new ServerWindowSource({ ws: WS, workbookId: WORKBOOK, tab: TAB });
    const view = COLUMNS.map((c, index) => ({ id: c.id, title: c.title, label: null, hidden: false, width: 120, widthStored: c.id === "status", format: undefined, type: c.type, masked: false, calc: false, formula: null, error: null, index })) as ViewColumn[];
    render(<SheetGrid source={source} columns={view} frozen={0} sort={[]} filters={[]} mode="light" onColumnWidth={() => {}} onColumnMove={() => {}} onHeaderMenu={() => {}} onLoadError={() => {}} />);
    const width = (id: string) => captured.props!.columns.find(c => c.id === id)!.width;
    // "paid" in the header's font (4 characters) and the 64 px its icon and arrows take; its values are narrower.
    await waitFor(() => expect(width("paid")).toBe(4 * 7 + 64));
    const before = captured.props!.theme;
    arrive();
    expect(width("paid")).toBe(4 * 9 + 64);
    expect(width("status")).toBe(120);
    expect(captured.props!.theme).not.toBe(before);
  });

  it("Safari, which fires no loadingdone: the end of each load is seen through `ready`, until stopped", async () => {
    const target = Object.assign(new EventTarget(), { ready: Promise.resolve(), status: "loading" });
    const loaded = vi.fn();
    const stop = onFontsLoaded(target, loaded);
    // A load already under way, then a later one.
    await vi.waitFor(() => expect(loaded).toHaveBeenCalledTimes(1));
    let finish = () => {};
    target.ready = new Promise<void>(r => (finish = r));
    target.dispatchEvent(new Event("loading"));
    await Promise.resolve();
    expect(loaded).toHaveBeenCalledTimes(1);
    finish();
    await vi.waitFor(() => expect(loaded).toHaveBeenCalledTimes(2));
    target.dispatchEvent(new Event("loading"));
    stop();
    await Promise.resolve();
    await Promise.resolve();
    expect(loaded).toHaveBeenCalledTimes(2);
  });

  it("a sheet tab repaints, and stops listening when it is closed", () => {
    const source = new SheetCellSource({ rows: 5, cols: 3, cells: [], styles: [], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, truncated: false, merges: [] }, { tab: "t" });
    const ops = { problem: null, unsavedCopy: null, pending: 0, canUndo: false, canRedo: false, submit: vi.fn() } as unknown as SheetOps;
    const { unmount } = render(<SheetTabGrid ws="ws" workbookId="wb1" source={source} ops={ops} tab="t" mode="light" canWrite functions={FUNCTIONS} />);
    const before = captured.props!.theme;
    arrive();
    const after = captured.props!.theme;
    expect(after).not.toBe(before);
    unmount();
    arrive();
    expect(captured.props!.theme).toBe(after);
  });
});
