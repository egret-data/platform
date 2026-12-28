import { CompactSelection } from "@glide-grid";
import { act, fireEvent, render, renderHook, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ViewColumn } from "../../doc/docOps";
import { rowGutterOptions, ROW_GUTTER_WIDTH } from "../RowGutter";
import { createRef } from "react";
import { SheetGrid, useGridRows, type SheetGridHandle } from "../SheetGrid";
import { ServerWindowSource } from "../source/ServerWindowSource";
import { sheetTheme } from "../theme/sheetTheme";
import { COLUMNS, FakeSheetsServer, TAB, WORKBOOK, WS } from "./fakeSheetsServer";

const view: ViewColumn[] = COLUMNS.map((c, index) => ({
  id: c.id,
  title: c.title,
  label: null,
  hidden: false,
  width: 120,
  widthStored: true,
  format: undefined,
  type: c.type,
  masked: false, calc: false, formula: null, error: null,
  index,
}));

let restoreRect: (() => void) | undefined;
beforeEach(() => {
  // jsdom has no layout: report a fixed box to every observer so Glide sizes its canvas.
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
  const original = HTMLElement.prototype.getBoundingClientRect;
  HTMLElement.prototype.getBoundingClientRect = function rect() {
    return { x: 0, y: 0, left: 0, top: 0, right: 900, bottom: 400, width: 900, height: 400, toJSON: () => ({}) } as DOMRect;
  };
  restoreRect = () => { HTMLElement.prototype.getBoundingClientRect = original; };
});
afterEach(() => {
  restoreRect?.();
  vi.unstubAllGlobals();
});

function mount(server: FakeSheetsServer, extra: Partial<React.ComponentProps<typeof SheetGrid>> = {}) {
  server.installFetch(vi.stubGlobal);
  const source = new ServerWindowSource({ ws: WS, workbookId: WORKBOOK, tab: TAB });
  const utils = render(
    <div>
      <button type="button">outside</button>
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
        {...extra}
      />
    </div>,
  );
  return { source, ...utils };
}

describe("SheetGrid with the real Glide grid", () => {
  it("mounts the screen-reader list of masked columns (the canvas mask icon has no DOM)", () => {
    const columns = view.map((c, i) => (i === 1 ? { ...c, masked: true } : c));
    mount(new FakeSheetsServer(), { columns });
    const list = screen.getByRole("list", { name: /masked columns/i });
    expect(within(list).getByText(new RegExp(columns[1].title))).toBeInTheDocument();
  });

  it("mounts, opens the session, and a server cell reaches the grid's cell source", async () => {
    const server = new FakeSheetsServer();
    const { source } = mount(server);
    const peek = vi.spyOn(source, "peek");

    await vi.waitFor(() => expect(server.windows.length).toBeGreaterThan(0));
    await vi.waitFor(() => expect(source.peek(0, 1)).toEqual(server.cellAt(0, 1)));
    expect(source.rowCount()).toBe(1000);
    // The grid asked the source for cells (jsdom has no canvas, so painting itself is checked in the browser, FE-TEST-2).
    await vi.waitFor(() => expect(peek).toHaveBeenCalled());
    // The accessibility tree Glide renders for assistive tech carries the painted text of the visible rows.
    await vi.waitFor(() => expect(document.querySelector("canvas")).not.toBeNull());
  });

  it("on the demo stack's first-screen windows (total: null) still reads rows, then takes the count from the count route", async () => {
    const server = new FakeSheetsServer();
    server.total = null;
    server.trueTotal = 1000;
    const { source } = mount(server);
    await vi.waitFor(() => expect(server.windows.length).toBeGreaterThan(0));
    await vi.waitFor(() => expect(source.peek(0, 1)).toEqual(server.cellAt(0, 1)));
    await vi.waitFor(() => expect(source.rowCount()).toBe(1000));
    expect(server.counts).toHaveLength(1);
  });

  it("sizes the grid by the provisional row count while the count is pending, then by the total", async () => {
    const server = new FakeSheetsServer();
    server.total = null;
    server.trueTotal = 1000;
    let release: () => void = () => {};
    server.countReplyDelay = () => new Promise<void>(resolve => { release = resolve; });
    server.installFetch(vi.stubGlobal);
    const source = new ServerWindowSource({ ws: WS, workbookId: WORKBOOK, tab: TAB });
    const { result } = renderHook(() => useGridRows(source));
    expect(result.current).toBeGreaterThan(0);
    await act(async () => { await source.ensure(0, 500); });
    expect(source.rowCount()).toBeNull();
    expect(result.current).toBeGreaterThan(500);
    await act(async () => { release(); });
    await vi.waitFor(() => expect(result.current).toBe(1000));
  });

  it("gives the gutter the header surface in both modes", () => {
    for (const mode of ["light", "dark"] as const) {
      const theme = sheetTheme(mode);
      const gutter = rowGutterOptions(theme);
      expect(gutter).toMatchObject({ kind: "number", width: ROW_GUTTER_WIDTH, startIndex: 1 });
      expect(gutter.theme?.bgCell).toBe(theme.bgHeader);
    }
    expect(rowGutterOptions(sheetTheme("dark")).theme?.bgCell).not.toBe(rowGutterOptions(sheetTheme("light")).theme?.bgCell);
  });

  it("takes focus when its frame is clicked while focus sits on the body", async () => {
    const server = new FakeSheetsServer();
    mount(server);
    const frame = document.querySelector('[data-name="sheet-grid"]') as HTMLElement;
    (document.activeElement as HTMLElement | null)?.blur();
    expect(document.activeElement).toBe(document.body);

    await act(async () => { await userEvent.click(frame); });

    expect(document.activeElement).not.toBe(document.body);
    expect(frame.contains(document.activeElement)).toBe(true);
  });

  it("does not steal focus from a control outside the grid", async () => {
    const server = new FakeSheetsServer();
    mount(server);
    const outside = screen.getByRole("button", { name: "outside" });
    outside.focus();
    expect(document.activeElement).toBe(outside);
    expect(document.querySelector('[data-name="sheet-grid"]')!.contains(outside)).toBe(false);
  });

  it("opens the header menu of the active column from Shift+F10 and from the context-menu key", async () => {
    const server = new FakeSheetsServer();
    const onHeaderMenu = vi.fn();
    mount(server, { onHeaderMenu });
    const canvas = await vi.waitFor(() => {
      const found = document.querySelector('[data-testid="data-grid-canvas"]');
      expect(found).not.toBeNull();
      return found as HTMLElement;
    });
    fireEvent.keyDown(canvas, { key: "F10", keyCode: 121, shiftKey: true });
    expect(onHeaderMenu).toHaveBeenCalledTimes(1);
    expect(onHeaderMenu.mock.calls[0]![0]).toBe("order_id");
    fireEvent.keyDown(canvas, { key: "ContextMenu", keyCode: 93 });
    expect(onHeaderMenu).toHaveBeenCalledTimes(2);
    // Plain F10 and Shift+other keys are not the menu.
    fireEvent.keyDown(canvas, { key: "F10", keyCode: 121 });
    fireEvent.keyDown(canvas, { key: "a", keyCode: 65, shiftKey: true });
    expect(onHeaderMenu).toHaveBeenCalledTimes(2);
  });

  it("hands focus back to the grid through its ref", async () => {
    const server = new FakeSheetsServer();
    const handle = createRef<SheetGridHandle>();
    mount(server, { handleRef: handle });
    screen.getByRole("button", { name: "outside" }).focus();
    await vi.waitFor(() => expect(handle.current).not.toBeNull());
    act(() => handle.current!.focus());
    const frame = document.querySelector('[data-name="sheet-grid"]') as HTMLElement;
    expect(frame.contains(document.activeElement)).toBe(true);
  });

  it("unsets the page's letter-spacing for its canvas text, which dark mode would otherwise widen", () => {
    const { container } = mount(new FakeSheetsServer());
    expect(container.querySelector<HTMLElement>('[data-name="sheet-grid"]')!.style.letterSpacing).toBe("0px");
  });

  it("draws the freeze boundary as a solid 3 px line after the gutter and the frozen columns, only when columns are frozen", async () => {
    const server = new FakeSheetsServer();
    const { unmount } = mount(server, { frozen: 0 });
    expect(document.querySelector('[data-name="frozen-divider"]')).toBeNull();
    unmount();
    mount(server, { frozen: 2 });
    const line = document.querySelector('[data-name="frozen-divider"]') as HTMLElement;
    expect(line).not.toBeNull();
    expect(line.style.width).toBe("3px");
    expect(line.style.left).toBe(`${ROW_GUTTER_WIDTH + 240 - 1}px`);
    expect(line.style.background).not.toContain("gradient");
  });
});

describe("SheetGrid: go to row and Ctrl+Arrow", () => {
  // jsdom has no element scrolling; the grid's scroller may call it on a jump.
  const scrollTo = vi.fn();
  beforeEach(() => {
    scrollTo.mockReset();
    Element.prototype.scrollTo = scrollTo as unknown as typeof Element.prototype.scrollTo;
  });
  afterEach(() => {
    delete (Element.prototype as { scrollTo?: unknown }).scrollTo;
  });
  const at = (col: number, row: number) => ({
    current: { cell: [col, row] as [number, number], range: { x: col, y: row, width: 1, height: 1 }, rangeStack: [] },
    columns: CompactSelection.empty(),
    rows: CompactSelection.empty(),
  });

  async function ready(extra: Partial<React.ComponentProps<typeof SheetGrid>>) {
    const server = new FakeSheetsServer();
    const utils = mount(server, extra);
    await vi.waitFor(() => expect(utils.source.rowCount()).toBe(1000));
    const canvas = utils.container.querySelector<HTMLCanvasElement>("canvas[data-testid='data-grid-canvas']")!;
    return { server, canvas, ...utils };
  }

  it.each([
    ["ArrowDown", { ctrlKey: true }, "down"],
    ["ArrowUp", { ctrlKey: true }, "up"],
    ["ArrowDown", { metaKey: true }, "down"],
  ] as const)("%s with %j asks for the edge from the active cell and stops the grid's own jump", async (key, mods, dir) => {
    const onEdgeKey = vi.fn();
    const onSelectionChange = vi.fn();
    const { canvas } = await ready({ selection: at(1, 40), onSelectionChange, onEdgeKey });
    onSelectionChange.mockClear();

    fireEvent.keyDown(canvas, { key, ...mods });

    expect(onEdgeKey).toHaveBeenCalledWith(1, 40, dir);
    expect(onSelectionChange).not.toHaveBeenCalled();
  });

  it("leaves Ctrl+Shift+Arrow, plain arrows and Ctrl+Left to the grid", async () => {
    const onEdgeKey = vi.fn();
    const { canvas } = await ready({ selection: at(1, 40), onSelectionChange: () => {}, onEdgeKey });

    fireEvent.keyDown(canvas, { key: "ArrowDown", ctrlKey: true, shiftKey: true });
    fireEvent.keyDown(canvas, { key: "ArrowDown" });
    fireEvent.keyDown(canvas, { key: "ArrowLeft", ctrlKey: true });

    expect(onEdgeKey).not.toHaveBeenCalled();
  });

  it("Ctrl+Shift+Down over a million rows hands the whole range to the screen (no span expansion over every cell)", async () => {
    // Glide's span expansion reads every cell of the range and spreads them into one push(): past ~120k rows the
    // call stack overflows and the selection change never fires. Sheets have no spans, so the grid must skip it.
    const server = new FakeSheetsServer();
    server.total = 1_000_000;
    const onSelectionChange = vi.fn();
    const utils = mount(server, { selection: at(1, 0), onSelectionChange });
    await vi.waitFor(() => expect(utils.source.rowCount()).toBe(1_000_000));
    const canvas = utils.container.querySelector<HTMLCanvasElement>("canvas[data-testid='data-grid-canvas']")!;
    onSelectionChange.mockClear();

    fireEvent.keyDown(canvas, { key: "ArrowDown", ctrlKey: true, shiftKey: true });

    expect(onSelectionChange).toHaveBeenCalledTimes(1);
    expect(onSelectionChange.mock.calls[0]![0].current.range).toEqual({ x: 1, y: 0, width: 1, height: 1_000_000 });
  });

  /** A copy event as the browser fires it on Ctrl+C, at the focused element, with a clipboard to write into. */
  function copyEvent() {
    const setData = vi.fn();
    const event = new Event("copy", { bubbles: true, cancelable: true });
    Object.defineProperty(event, "clipboardData", { value: { setData } });
    (document.activeElement ?? document.body).dispatchEvent(event);
    return { event, setData };
  }

  async function focusGrid(handle: React.RefObject<SheetGridHandle | null>) {
    await vi.waitFor(() => {
      handle.current?.focus();
      expect(document.activeElement?.closest("[data-name='sheet-grid']")).not.toBeNull();
    });
  }

  it("Ctrl+C on a million-row selection refuses at once with the cap, without reading the cells", async () => {
    const server = new FakeSheetsServer();
    server.total = 1_000_000;
    const onCopy = vi.fn();
    const handle = createRef<SheetGridHandle>();
    const utils = mount(server, { selection: { ...at(1, 0), current: { cell: [1, 0], range: { x: 1, y: 0, width: 2, height: 1_000_000 }, rangeStack: [] } }, onSelectionChange: () => {}, onCopy, handleRef: handle });
    await vi.waitFor(() => expect(utils.source.rowCount()).toBe(1_000_000));
    await focusGrid(handle);
    const peek = vi.spyOn(utils.source, "peek");
    const windowsBefore = server.windows.length;

    const started = performance.now();
    const { event, setData } = copyEvent();
    const elapsed = performance.now() - started;

    expect(onCopy).toHaveBeenCalledWith({ kind: "too_large", cells: 2_000_000, max: 100_000 });
    expect(event.defaultPrevented).toBe(true);
    expect(setData).not.toHaveBeenCalled();
    expect(peek).not.toHaveBeenCalled();
    expect(server.windows.length).toBe(windowsBefore);
    expect(elapsed).toBeLessThan(200);
  });

  it("Ctrl+C on loaded cells writes TSV and Excel HTML straight into the clipboard", async () => {
    const onCopy = vi.fn();
    const handle = createRef<SheetGridHandle>();
    const { server, source } = await ready({ selection: { ...at(0, 0), current: { cell: [0, 0], range: { x: 0, y: 0, width: 2, height: 2 }, rangeStack: [] } }, onSelectionChange: () => {}, onCopy, handleRef: handle });
    await vi.waitFor(() => expect(source.peek(1, 1)).toBeDefined());
    await focusGrid(handle);

    const { event, setData } = copyEvent();

    expect(event.defaultPrevented).toBe(true);
    const text = setData.mock.calls.find(([type]) => type === "text/plain")?.[1];
    const expected = [0, 1].map(row => [server.cellAt(row, 0), server.cellAt(row, 1)].map(c => ("v" in c ? String(c.v) : "")).join("\t")).join("\r\n");
    expect(text).toBe(expected);
    expect(setData).toHaveBeenCalledWith("text/html", expect.stringContaining("<table"));
    expect(onCopy).toHaveBeenCalledWith({ kind: "copied", cells: 4 });
  });

  it("Ctrl+C on rows not loaded yet fetches them, then writes through the async clipboard", async () => {
    const writeText = vi.fn(async () => {});
    vi.stubGlobal("navigator", { ...navigator, clipboard: { writeText } });
    const onCopy = vi.fn();
    const handle = createRef<SheetGridHandle>();
    const { server, source } = await ready({ selection: { ...at(0, 900), current: { cell: [0, 900], range: { x: 0, y: 900, width: 1, height: 3 }, rangeStack: [] } }, onSelectionChange: () => {}, onCopy, handleRef: handle });
    await focusGrid(handle);
    expect(source.peek(900, 0)).toBeUndefined();

    const { event } = copyEvent();

    expect(event.defaultPrevented).toBe(true);
    await vi.waitFor(() => expect(onCopy).toHaveBeenCalledWith({ kind: "copied", cells: 3 }));
    expect(writeText).toHaveBeenCalledWith([900, 901, 902].map(row => String((server.cellAt(row, 0) as { v: string }).v)).join("\r\n"));
  });

  it("Ctrl+C with focus outside the grid leaves the page's copy alone", async () => {
    const onCopy = vi.fn();
    await ready({ selection: at(0, 0), onSelectionChange: () => {}, onCopy });
    screen.getByRole("button", { name: "outside" }).focus();

    const { event, setData } = copyEvent();

    expect(event.defaultPrevented).toBe(false);
    expect(setData).not.toHaveBeenCalled();
    expect(onCopy).not.toHaveBeenCalled();
  });

  /** A `ClipboardItem` that keeps what it was given; `promises: false` throws on Promise values as older engines do. */
  function stubClipboard(opts: { promises?: boolean; write?: (items: { data: Record<string, unknown> }[]) => Promise<void> } = {}) {
    const items: { data: Record<string, unknown> }[] = [];
    class FakeClipboardItem {
      constructor(public data: Record<string, unknown>) {
        if (opts.promises === false && Object.values(data).some(v => v instanceof Promise)) throw new TypeError("Promise values are not supported");
        items.push(this);
      }
    }
    const write = vi.fn(opts.write ?? (async (written: { data: Record<string, unknown> }[]) => {
      // As a browser does: the write settles once every Promise value has.
      await Promise.all(written.flatMap(item => Object.values(item.data)));
    }));
    const writeText = vi.fn(async () => {});
    vi.stubGlobal("ClipboardItem", FakeClipboardItem);
    vi.stubGlobal("navigator", { ...navigator, clipboard: { write, writeText } });
    return { items, write, writeText };
  }
  const blobText = async (value: unknown) => (await (value as Promise<Blob> | Blob) as Blob).text();
  const rowsText = (server: FakeSheetsServer, rows: number[]) => rows.map(row => String((server.cellAt(row, 0) as { v: string }).v)).join("\r\n");
  const range900 = (height: number) => ({ ...at(0, 900), current: { cell: [0, 900] as [number, number], range: { x: 0, y: 900, width: 1, height }, rangeStack: [] } });

  it("Ctrl+C on rows not loaded yet calls clipboard.write inside the copy event, with Promise values, and says Copying… first", async () => {
    const clip = stubClipboard();
    const onCopy = vi.fn();
    const handle = createRef<SheetGridHandle>();
    const { server, source } = await ready({ selection: range900(3), onSelectionChange: () => {}, onCopy, handleRef: handle });
    await focusGrid(handle);
    expect(source.peek(900, 0)).toBeUndefined();

    copyEvent();

    // Still inside the user's gesture: no await happened before the write.
    expect(clip.write).toHaveBeenCalledTimes(1);
    expect(clip.items).toHaveLength(1);
    expect(clip.items[0]!.data["text/plain"]).toBeInstanceOf(Promise);
    expect(clip.items[0]!.data["text/html"]).toBeInstanceOf(Promise);
    expect(onCopy).toHaveBeenCalledWith({ kind: "copying", cells: 3 });
    expect(onCopy).not.toHaveBeenCalledWith(expect.objectContaining({ kind: "copied" }));

    expect(await blobText(clip.items[0]!.data["text/plain"])).toBe(rowsText(server, [900, 901, 902]));
    expect(await blobText(clip.items[0]!.data["text/html"])).toContain("<table");
    await vi.waitFor(() => expect(onCopy).toHaveBeenLastCalledWith({ kind: "copied", cells: 3 }));
    expect(clip.writeText).not.toHaveBeenCalled();
  });

  it("where ClipboardItem takes no Promise values, the rows are loaded first and written as Blobs", async () => {
    const clip = stubClipboard({ promises: false });
    const onCopy = vi.fn();
    const handle = createRef<SheetGridHandle>();
    const { server } = await ready({ selection: range900(2), onSelectionChange: () => {}, onCopy, handleRef: handle });
    await focusGrid(handle);

    copyEvent();

    await vi.waitFor(() => expect(onCopy).toHaveBeenLastCalledWith({ kind: "copied", cells: 2 }));
    expect(clip.items).toHaveLength(1);
    expect(clip.items[0]!.data["text/plain"]).toBeInstanceOf(Blob);
    expect(await blobText(clip.items[0]!.data["text/plain"])).toBe(rowsText(server, [900, 901]));
  });

  it("a refused async write says the copy failed", async () => {
    stubClipboard({ write: async () => { throw new DOMException("Document is not focused.", "NotAllowedError"); } });
    const onCopy = vi.fn();
    const handle = createRef<SheetGridHandle>();
    await ready({ selection: range900(2), onSelectionChange: () => {}, onCopy, handleRef: handle });
    await focusGrid(handle);

    copyEvent();

    await vi.waitFor(() => expect(onCopy).toHaveBeenLastCalledWith(expect.objectContaining({ kind: "failed" })));
  });

  it("Ctrl+C before the row count is known says so instead of doing nothing", async () => {
    const server = new FakeSheetsServer();
    server.total = null;
    server.countReplyDelay = () => new Promise(() => {});
    const onCopy = vi.fn();
    const handle = createRef<SheetGridHandle>();
    const utils = mount(server, { selection: at(0, 0), onSelectionChange: () => {}, onCopy, handleRef: handle });
    await vi.waitFor(() => expect(server.windows.length).toBeGreaterThan(0));
    expect(utils.source.rowCount()).toBeNull();
    await focusGrid(handle);

    const { event, setData } = copyEvent();

    expect(event.defaultPrevented).toBe(true);
    expect(setData).not.toHaveBeenCalled();
    expect(onCopy).toHaveBeenCalledWith({ kind: "no_row_count" });
  });

  it("a second Ctrl+C aborts the first copy's loading, and only the second reports", async () => {
    const clip = stubClipboard();
    const onCopy = vi.fn();
    const handle = createRef<SheetGridHandle>();
    let release: () => void = () => {};
    const { source } = await ready({ selection: range900(2), onSelectionChange: () => {}, onCopy, handleRef: handle });
    await focusGrid(handle);
    const signals: (AbortSignal | undefined)[] = [];
    const ensure = source.ensure.bind(source);
    vi.spyOn(source, "ensure").mockImplementation((offset, limit, signal) => {
      signals.push(signal);
      if (signals.length === 1) {
        return new Promise<void>((resolve, reject) => {
          release = resolve;
          signal?.addEventListener("abort", () => reject(new DOMException("aborted", "AbortError")));
        });
      }
      return ensure(offset, limit, signal);
    });

    copyEvent();
    await vi.waitFor(() => expect(signals).toHaveLength(1));
    copyEvent();

    expect(signals[0]!.aborted).toBe(true);
    release();
    await vi.waitFor(() => expect(onCopy).toHaveBeenLastCalledWith({ kind: "copied", cells: 2 }));
    expect(clip.write).toHaveBeenCalledTimes(2);
    expect(onCopy.mock.calls.filter(([o]) => o.kind === "copied")).toHaveLength(1);
    expect(onCopy.mock.calls.filter(([o]) => o.kind === "failed")).toHaveLength(0);
  });

  it("unmounting aborts a copy that is still loading and reports nothing", async () => {
    stubClipboard();
    const onCopy = vi.fn();
    const handle = createRef<SheetGridHandle>();
    const { source, unmount } = await ready({ selection: range900(2), onSelectionChange: () => {}, onCopy, handleRef: handle });
    await focusGrid(handle);
    let seen: AbortSignal | undefined;
    vi.spyOn(source, "ensure").mockImplementation((_o, _l, signal) => {
      seen = signal;
      return new Promise<void>((_resolve, reject) => signal?.addEventListener("abort", () => reject(new DOMException("aborted", "AbortError"))));
    });

    copyEvent();
    await vi.waitFor(() => expect(seen).toBeDefined());
    unmount();

    expect(seen!.aborted).toBe(true);
    await new Promise(r => setTimeout(r, 0));
    expect(onCopy.mock.calls.map(([o]) => o.kind)).toEqual(["copying"]);
  });

  it("a payload over 10 MB is refused with its size and nothing is written", async () => {
    const onCopy = vi.fn();
    const handle = createRef<SheetGridHandle>();
    const server = new FakeSheetsServer();
    const big = "x".repeat(60_000);
    server.cellAt = () => ({ t: "s", v: big });
    const utils = mount(server, { selection: { ...at(0, 0), current: { cell: [0, 0], range: { x: 0, y: 0, width: 2, height: 100 }, rangeStack: [] } }, onSelectionChange: () => {}, onCopy, handleRef: handle });
    await vi.waitFor(() => expect(utils.source.peek(99, 1)).toBeDefined());
    await focusGrid(handle);

    const { event, setData } = copyEvent();

    expect(event.defaultPrevented).toBe(true);
    expect(setData).not.toHaveBeenCalled();
    expect(onCopy).toHaveBeenCalledWith(expect.objectContaining({ kind: "too_many_bytes", max: 10_000_000 }));
    const outcome = onCopy.mock.calls[0]![0] as { bytes: number };
    expect(outcome.bytes).toBeGreaterThan(10_000_000);
  });

  it("Ctrl+G opens Go to row", async () => {
    const onGoToRowKey = vi.fn();
    const { canvas } = await ready({ selection: at(0, 0), onSelectionChange: () => {}, onGoToRowKey });

    fireEvent.keyDown(canvas, { key: "g", ctrlKey: true });

    expect(onGoToRowKey).toHaveBeenCalledTimes(1);
  });

  it("a jump loads the rows around the target row (the scroll itself needs layout: e2e)", async () => {
    const { server, rerender, source } = await ready({ selection: at(0, 0), onSelectionChange: () => {} });
    const before = server.windows.length;

    rerender(
      <div>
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
          selection={at(0, 731)}
          onSelectionChange={() => {}}
          jump={{ row: 731, col: 0, seq: 1 }}
        />
      </div>,
    );

    await vi.waitFor(() => expect(source.peek(731, 0)).toEqual(server.cellAt(731, 0)));
    const later = server.windows.slice(before);
    expect(later.some(w => w.offset <= 731 && w.offset + w.limit > 731)).toBe(true);
  });
  it("says the active error cell's message in a status line, so the keyboard reaches what the hover tip shows", async () => {
    const real = ServerWindowSource.prototype.peek;
    vi.spyOn(ServerWindowSource.prototype, "peek").mockImplementation(function (this: ServerWindowSource, row: number, col: number) {
      return row === 3 && col === 1 ? { t: "e", v: "#DIV/0!", m: "Division by zero: Cost is 0" } : real.call(this, row, col);
    });
    const { container } = await ready({ selection: at(1, 3), onSelectionChange: () => {} });
    const line = await screen.findByRole("status", { name: /active cell error/i });
    expect(line).toHaveTextContent("Division by zero: Cost is 0 in row 4");
    const frame = container.querySelector('[data-name="sheet-grid"]')!;
    expect(frame.getAttribute("aria-describedby")).toBe(line.id);
    vi.restoreAllMocks();
  });

  it("shows no error line when the active cell is not an error", async () => {
    await ready({ selection: at(1, 3), onSelectionChange: () => {} });
    expect(screen.queryByRole("status", { name: /active cell error/i })).toBeNull();
  });
});

describe("SheetGrid: what screen readers read of the cells", () => {
  // Only a grid that has a size writes them.
  beforeEach(() => void Object.defineProperties(HTMLElement.prototype, { clientWidth: { configurable: true, value: 900 }, clientHeight: { configurable: true, value: 400 } }));
  afterEach(() => ["clientWidth", "clientHeight"].forEach(side => Reflect.deleteProperty(HTMLElement.prototype, side)));

  it("rows that come after the grid was drawn are in its cells", async () => {
    const server = new FakeSheetsServer();
    let answer!: () => void;
    server.windowReplyDelay = () => new Promise<void>(resolve => (answer = resolve));
    mount(server);
    const cell = () => document.querySelector('[role="gridcell"][aria-colindex="1"]')?.textContent;
    await vi.waitFor(() => expect(answer).toBeDefined());
    await act(async () => void (await new Promise(resolve => setTimeout(resolve, 300))));
    expect(cell() ?? "").toBe("");
    await act(async () => answer());
    await vi.waitFor(() => expect(cell()).toMatch(/\d/));
  });
});
