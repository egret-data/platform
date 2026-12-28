import type { ReactNode } from "react";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createRef } from "react";
import { MemoryRouter } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ObjectHeader } from "@/api/generated/model";
import { COLUMNS, FakeSheetsServer, WB_URL, WORKBOOK, WS } from "../../grid/__tests__/fakeSheetsServer";
import type { TableObject as TableObjectDoc } from "../../doc/objects";
import { withRules } from "../../format/__tests__/fakeRules";
import { sheetDoc } from "../../grid/__tests__/fakeObjectsServer";
import { TableObject, type TableHandle, type TableObjectProps } from "../TableObject";

/** The grid's props as the table hands them over; the grid itself is the real one. */
const grids = vi.hoisted(() => ({ last: new Map<string, Record<string, unknown>>(), visible: [] as number[] }));
vi.mock("@glide-grid", async load => {
  const real = await load<typeof import("@glide-grid")>();
  const { createElement, forwardRef } = await import("react");
  return {
    ...real,
    DataEditor: forwardRef((props: Record<string, unknown>, ref) => {
      grids.last.set((props.columns as { id: string }[]).map(c => c.id).join(), props);
      grids.last.set("last", props);
      const heard = props.onVisibleRegionChanged as ((range: { y: number }, ...rest: unknown[]) => void) | undefined;
      const onVisibleRegionChanged = (range: { y: number }, ...rest: unknown[]) => {
        grids.visible.push(range.y);
        heard?.(range, ...rest);
      };
      return createElement(real.DataEditor as never, { ...props, onVisibleRegionChanged, ref } as never);
    }),
  };
});
const grid = () => grids.last.get("last") as { columns: { id: string; title: string; width: number; hasMenu: boolean }[]; rows: number; rowHeight: number; headerHeight: number; width: number; height: number; theme: Record<string, unknown>; gridSelection: { current?: { cell: [number, number] } }; getCellContent: (at: [number, number]) => { displayData?: string; themeOverride?: Record<string, string>; kind: string }; onGridSelectionChange: (s: unknown) => void; onVisibleRegionChanged: (r: object) => void; onHeaderMenuClick: (col: number, r: object) => void; freezeColumns: number };

const table = (over: Partial<TableObjectDoc> = {}): TableObjectDoc => ({
  type: "table",
  id: "o1",
  name: "Orders",
  anchor: { r: 2, c: 1 },
  size: { rows: 10, cols: 3 },
  source: { type: "table", database_id: "db1", catalog: "iceberg", schema: "sales", table: "orders" },
  ...over,
});
const header = (over: Partial<ObjectHeader> = {}): ObjectHeader => ({ id: "o1", type: "table", name: "Orders", anchor: { r: 2, c: 1 }, footprint: null, columns: [...COLUMNS], data_as_of: null, pinned: false, px: null, fill_sheet: false, viz_type: null, ...over });

let server: FakeSheetsServer;
let restore: () => void;
beforeEach(() => {
  server = new FakeSheetsServer();
  server.installFetch(vi.stubGlobal);
  grids.last.clear();
  grids.visible.length = 0;
  vi.stubGlobal("ResizeObserver", class {
    constructor(private readonly cb: ResizeObserverCallback) {}
    observe(target: Element) {
      this.cb([{ target, contentRect: { width: 300, height: 230 } } as ResizeObserverEntry], this as unknown as ResizeObserver);
    }
    unobserve() {}
    disconnect() {}
  });
  const rect = HTMLElement.prototype.getBoundingClientRect;
  HTMLElement.prototype.getBoundingClientRect = () => ({ x: 0, y: 0, left: 0, top: 0, right: 300, bottom: 230, width: 300, height: 230, toJSON: () => ({}) }) as DOMRect;
  Element.prototype.scrollTo = vi.fn() as never;
  restore = () => { HTMLElement.prototype.getBoundingClientRect = rect; };
});
afterEach(() => {
  restore();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const base: TableObjectProps = { ws: WS, workbookId: WORKBOOK, table: table(), header: header(), box: { x: 0, y: 0, w: 300, h: 252 }, captionHeight: 21, headerHeight: 21, colWidths: [100, 90, 110], mode: "light", canWrite: true, active: false };
const wrap = (ui: ReactNode) => <MemoryRouter>{ui}</MemoryRouter>;
function mount(over: Partial<TableObjectProps> = {}) {
  const view = render(wrap(<TableObject {...base} {...over} />));
  return { ...view, update: (next: Partial<TableObjectProps>) => view.rerender(wrap(<TableObject {...base} {...over} {...next} />)) };
}
const sent = (what: string, id = "o1") => server.requests.filter(r => r.path === `${WB_URL}/tabs/${id}/${what}`);
const loaded = (id = "o1") => waitFor(() => expect(sent("window", id).length).toBeGreaterThan(0));
const count = () => document.querySelector("[data-name='table-row-count']")?.textContent;
const text = (col: number, row: number) => grid().getCellContent([col, row]).displayData;
const reply409 = { status: 409, body: { error: "moved on", code: "version_conflict" } };

describe("TableObject: the caption", () => {
  it("shows the name, the source and counting… until the server counted, then the rows", async () => {
    let counted!: () => void;
    server.total = null;
    server.trueTotal = 12_000_000;
    server.countReplyDelay = () => new Promise<void>(r => (counted = r));
    mount();
    const caption = document.querySelector("[data-name='table-caption']")!;
    expect(caption).toHaveTextContent("Orders");
    expect(caption).toHaveTextContent("iceberg.sales.orders");
    expect(count()).toBe("counting…");
    await loaded();
    await waitFor(() => expect(text(0, 0), "the rows do not wait for the count").toMatch(/\d/));
    expect(count()).toBe("counting…");
    await act(async () => counted());
    await waitFor(() => expect(count()).toBe("12,000,000 rows"));
  });

  it("says when there is no row count, and one row is one row", async () => {
    server.total = null;
    server.trueTotal = 5_000;
    server.onCount = () => ({ status: 500, body: { error: "no", code: "x" } });
    const view = mount();
    await waitFor(() => expect(count()).toBe("row count unavailable"));
    view.unmount();
    server.total = 1;
    server.onCount = null;
    mount();
    await waitFor(() => expect(count()).toBe("1 row"));
  });

  it.each([
    [{ type: "sql", database_id: "d", sql: "select secret" } as const, "SQL query"],
    [{ type: "dataset", dataset_id: "x" } as const, "Dataset"],
    [{ type: "saved_query", query_id: "x" } as const, "Saved query"],
  ])("names a %o source", (source, label) => {
    mount({ table: table({ source }) });
    expect(document.querySelector("[data-name='table-caption']")).toHaveTextContent(label);
  });
});

describe("TableObject: columns", () => {
  it("headers use the document's labels, order and hidden columns, before and after the open", async () => {
    mount({ table: table({ columns: [{ id: "status", width: 80, label: "State" }, { id: "paid", width: 80, hidden: true }], order: ["status", "order_id"] }) });
    expect(grid().columns.map(c => c.title)).toEqual(["State", "order_id", "day", "created"]);
    await loaded();
    expect(grid().columns.map(c => c.title)).toEqual(["State", "order_id", "day", "created"]);
    await waitFor(() => expect(text(1, 0)).toMatch(/\d/));
  });

  it("the first columns are as wide as the sheet's under them; the ones past the box keep their own width", async () => {
    mount({ table: table({ columns: [{ id: "day", width: 222 }] }) });
    expect(grid().columns.map(c => c.width).slice(0, 4)).toEqual([100, 90, 110, 222]);
    await loaded();
  });

  it("a masked column keeps its mark", async () => {
    server.columns = COLUMNS.map(c => ({ ...c, masked: c.id === "status" }));
    mount({ header: null });
    expect(await screen.findByRole("list", { name: "Masked columns" })).toHaveTextContent("status");
  });

  it("500 columns, and a footprint of one row and one column", async () => {
    server.columns = Array.from({ length: 500 }, (_, i) => ({ ...COLUMNS[0]!, id: `c${i}`, title: `c${i}` }));
    mount({ header: null, table: table({ size: { rows: 1, cols: 1 } }), box: { x: 0, y: 0, w: 100, h: 63 }, colWidths: [100] });
    await loaded();
    expect(grid().columns).toHaveLength(500);
    expect([grid().width, grid().height, grid().headerHeight]).toEqual([100, 42, 21]);
  });
});

describe("TableObject: its session", () => {
  it("opens once per mount with the object's id, reads its windows there, and lets go on unmount", async () => {
    server.countReplyDelay = () => new Promise(() => {});
    const view = mount();
    await loaded();
    view.update({ active: true });
    view.update({ mode: "dark" });
    view.update({ table: table({ name: "Renamed", columns: [{ id: "status", width: 80, label: "x", format: { kind: "text" } as never }], anchor: { r: 9, c: 9 } }) });
    expect(sent("open")).toHaveLength(1);
    expect(server.requests.every(r => !r.path.includes("/tabs/") || r.path.includes("/tabs/o1/"))).toBe(true);
    await waitFor(() => expect(sent("count")).toHaveLength(1));
    const { signal } = sent("count")[0]!;
    expect(signal!.aborted).toBe(false);
    view.unmount();
    expect(signal!.aborted).toBe(true);
    const before = server.requests.length;
    await act(async () => void (await new Promise(r => setTimeout(r, 30))));
    expect(server.requests).toHaveLength(before);
  });

  it("unmounted while it is being opened, the open request is aborted and nothing follows", async () => {
    server.delay = (_m, path) => (path.endsWith("/open") ? new Promise(() => {}) : null);
    const view = mount();
    await waitFor(() => expect(sent("open")).toHaveLength(1));
    const { signal } = sent("open")[0]!;
    expect(signal?.aborted).toBe(false);
    view.unmount();
    expect(signal!.aborted).toBe(true);
    await act(async () => void (await new Promise(r => setTimeout(r, 30))));
    expect([sent("window"), sent("count")]).toEqual([[], []]);
  });

  it("two tables on one source have their own sessions and scroll apart", async () => {
    render(wrap(<><TableObject {...base} /><TableObject {...base} table={table({ id: "o2", name: "Again" })} header={header({ id: "o2" })} /></>));
    await loaded("o1");
    await loaded("o2");
    const session = (id: string) => (sent("window", id)[0]!.body as { session: string }).session;
    expect(session("o1")).not.toBe(session("o2"));
    // the last grid rendered is one table's; its scroll asks only that table
    const [a, b] = [sent("window", "o1").length, sent("window", "o2").length];
    await act(async () => grid().onVisibleRegionChanged({ x: 0, y: 700, width: 3, height: 10 }));
    await waitFor(() => expect(sent("window", "o1").length + sent("window", "o2").length).toBeGreaterThan(a + b));
    expect([sent("window", "o1").length > a, sent("window", "o2").length > b].filter(Boolean)).toHaveLength(1);
  });

  it("a sort change opens a new session, and a late reply of the old one is dropped", async () => {
    let late!: () => void;
    server.windowReplyDelay = () => new Promise<void>(r => (late = r));
    const view = mount();
    await waitFor(() => expect(sent("window")).toHaveLength(1));
    const old = late;
    server.windowReplyDelay = null;
    server.total = 7;
    view.update({ table: table({ sort: [{ column: "order_id", dir: "desc" }] }) });
    await waitFor(() => expect(count()).toBe("7 rows"));
    await waitFor(() => expect(text(0, 0)).toMatch(/\d/));
    const shown = text(0, 0);
    expect(sent("open")).toHaveLength(2);
    await act(async () => old());
    expect([text(0, 0), count()]).toEqual([shown, "7 rows"]);
  });

  it("an expired session (410) is opened again once, without a word", async () => {
    server.onWindow = call => (call === 1 ? { status: 410, body: { error: "gone", code: "session_expired" } } : null);
    mount();
    await waitFor(() => expect(text(0, 0)).toMatch(/\d/));
    expect(sent("open")).toHaveLength(2);
    expect(screen.queryByRole("alert")).toBeNull();
  });

  /** The session ends on the next window read; `change` is what the table's columns became meanwhile. */
  const expireOnce = (change: () => void) => {
    let gone = false;
    server.onWindow = () => {
      if (gone) return null;
      gone = true;
      change();
      return { status: 410, body: { error: "gone", code: "session_expired" } };
    };
  };
  const scrollDown = () => act(async () => grid().onVisibleRegionChanged({ x: 0, y: 700, width: 3, height: 10 }));

  it("opened again after a column was dropped, each value stands under its own header, rows read before included", async () => {
    const cell = (r: number, c: number) => (c === 1 ? ({ t: "s", v: `status-${r}` } as const) : FakeSheetsServer.prototype.cellAt.call(server, r, c));
    server.cellAt = cell;
    mount();
    await waitFor(() => expect(text(1, 0)).toBe("status-0"));
    expireOnce(() => {
      server.columns = COLUMNS.slice(1);
      server.cellAt = (r, c) => cell(r, c + 1);
    });
    await scrollDown();
    await waitFor(() => expect(text(0, 700)).toBe("status-700"));
    expect(grid().columns.map(c => c.title)).toEqual(COLUMNS.slice(1).map(c => c.title));
    expect(text(0, 0) ?? "").not.toMatch(/^\d/);
  });

  it("the rows on screen are read again when it was the count that found the session expired", async () => {
    let expired = false;
    const real = server.handle.bind(server);
    let answer!: () => void;
    server.countReplyDelay = () => new Promise<void>(r => (answer = r));
    const cell = server.cellAt.bind(server);
    server.handle = (method, path, body, headers) => {
      if (!path.endsWith("/count") || expired) return real(method, path, body, headers);
      expired = true;
      return { status: 410, body: { error: "gone", code: "session_expired" } };
    };
    mount();
    await waitFor(() => expect(text(1, 0)).toBe("status-0"));
    server.columns = COLUMNS.slice(1);
    server.cellAt = (r, c) => cell(r, c + 1);
    server.countReplyDelay = null;
    await act(async () => answer());
    await waitFor(() => expect(sent("open")).toHaveLength(2));
    await waitFor(() => expect(text(0, 0)).toBe("status-0"));
  });

  it("opened again after a column was masked, the column gets its mark", async () => {
    mount();
    await waitFor(() => expect(text(1, 0)).toBe("status-0"));
    expect(screen.queryByRole("list", { name: "Masked columns" })).toBeNull();
    expireOnce(() => {
      server.columns = COLUMNS.map(c => ({ ...c, masked: c.id === "status" }));
    });
    await scrollDown();
    expect(await screen.findByRole("list", { name: "Masked columns" })).toHaveTextContent("status");
  });

  it.each([
    ["masked", (c: (typeof COLUMNS)[number]) => ({ ...c, masked: true })],
    ["given another type", (c: (typeof COLUMNS)[number]) => ({ ...c, type: "d" as const })],
  ])("a column %s since then: its rows read before go, and are read again", async (_what, change) => {
    const cell = server.cellAt.bind(server);
    server.cellAt = (row, col) => (col === 1 ? { t: "s", v: `status-${row}` } : cell(row, col));
    mount();
    await waitFor(() => expect(text(1, 0)).toBe("status-0"));
    expireOnce(() => {
      server.columns = COLUMNS.map(c => (c.id === "status" ? change(c) : c));
      server.cellAt = (row, col) => (col === 1 ? { t: "s", v: `now-${row}` } : { t: "s", v: "x" });
    });
    await scrollDown();
    await waitFor(() => expect(text(1, 700)).toBe("now-700"));
    expect(text(1, 0) ?? "").not.toContain("status");
    await act(async () => grid().onVisibleRegionChanged({ x: 0, y: 0, width: 3, height: 10 }));
    await waitFor(() => expect(text(1, 0)).toBe("now-0"));
  });

  it("a refresh that pinned newer data reads the table again; a new describe time of an unpinned one does not", async () => {
    const view = mount({ header: header({ pinned: true, data_as_of: "2026-12-26T01:00:00Z" }) });
    await loaded();
    view.update({ header: header({ pinned: true, data_as_of: "2026-12-26T02:00:00Z" }) });
    await waitFor(() => expect(sent("open")).toHaveLength(2));
    view.update({ header: header({ pinned: false, data_as_of: "2026-12-26T03:00:00Z" }) });
    await waitFor(() => expect(sent("open")).toHaveLength(3));
    view.update({ header: header({ pinned: false, data_as_of: "2026-12-26T04:00:00Z" }) });
    await act(async () => void (await new Promise(r => setTimeout(r, 20))));
    expect(sent("open")).toHaveLength(3);
  });
});

describe("TableObject: when the source cannot be read", () => {
  it("a refused source (403 on open) shows the access message in the box and asks nothing more", async () => {
    server.onOpen = () => ({ status: 403, body: { error: "no", code: "source_forbidden", object: "iceberg.sales.orders" } });
    mount({ header: null });
    expect(await screen.findByRole("alert")).toHaveTextContent("You do not have access to iceberg.sales.orders");
    expect(sent("window")).toHaveLength(0);
    expect(count()).toBeUndefined();
  });

  it("access lost while reading (403 on a window): the rows and the count go, and the access message shows", async () => {
    server.columns = COLUMNS.map(c => ({ ...c, masked: c.id === "status" }));
    const view = mount({ header: null });
    await waitFor(() => expect(text(0, 0)).toMatch(/\d/));
    expect(await screen.findByRole("list", { name: "Masked columns" })).toBeInTheDocument();
    server.onWindow = () => ({ status: 403, body: { error: "no", code: "source_forbidden", object: "iceberg.sales.orders" } });
    await act(async () => grid().onVisibleRegionChanged({ x: 0, y: 700, width: 3, height: 10 }));
    expect(await screen.findByRole("alert")).toHaveTextContent("You do not have access to iceberg.sales.orders");
    expect(view.container.querySelector("canvas")).toBeNull();
    expect(count()).toBeUndefined();
    expect(screen.queryByRole("list", { name: "Masked columns" })).toBeNull();
  });

  it("access lost before a new session opened (403 on open): no masked column of the session before is named", async () => {
    server.columns = COLUMNS.map(c => ({ ...c, masked: c.id === "status" }));
    const view = mount({ header: null });
    await screen.findByRole("list", { name: "Masked columns" });
    server.onOpen = () => ({ status: 403, body: { error: "no", code: "source_forbidden", object: "iceberg.sales.orders" } });
    view.update({ table: table({ sort: [{ column: "status", dir: "asc" }] }) });
    expect(await screen.findByRole("alert")).toHaveTextContent("You do not have access to iceberg.sales.orders");
    expect(screen.queryByRole("list", { name: "Masked columns" })).toBeNull();
  });

  it("the sheet's open already said source_forbidden: the same message, and the source is not opened", async () => {
    mount({ header: header({ columns: [], error: "source_forbidden" }) });
    expect(screen.getByRole("alert")).toHaveTextContent("You do not have access to iceberg.sales.orders");
    await act(async () => void (await new Promise(r => setTimeout(r, 20))));
    expect(sent("open")).toHaveLength(0);
  });

  it("a source changed after the sheet's open said source_forbidden is read", async () => {
    const view = mount({ header: header({ columns: [], error: "source_forbidden" }) });
    expect(screen.getByRole("alert")).toBeInTheDocument();
    view.update({ table: table({ source: { type: "table", database_id: "db1", catalog: "iceberg", schema: "sales", table: "public_orders" } }) });
    await waitFor(() => expect(text(0, 0)).toMatch(/\d/));
    expect(sent("open")).toHaveLength(1);
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("source_error shows its sentence, never an empty table; Retry reads it", async () => {
    mount({ header: header({ columns: [], error: "source_error" }) });
    expect(screen.getByRole("alert")).toHaveTextContent("This table could not be read from its source.");
    expect(screen.queryByText("No rows")).toBeNull();
    expect(sent("open")).toHaveLength(0);
    await userEvent.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(text(0, 0)).toMatch(/\d/));
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("version_conflict in the header is read again by the table's own open", async () => {
    mount({ header: header({ columns: [], error: "version_conflict" }) });
    await waitFor(() => expect(text(0, 0)).toMatch(/\d/));
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("a 409 on open is asked again quietly; when it goes on, the sentence with Try again, and that brings the rows", async () => {
    vi.useFakeTimers();
    server.onOpen = call => (call <= 4 ? reply409 : null);
    mount();
    await act(async () => void (await vi.advanceTimersByTimeAsync(1_100)));
    expect(sent("open")).toHaveLength(3);
    expect(screen.queryByRole("alert")).toBeNull();
    await act(async () => void (await vi.advanceTimersByTimeAsync(1_600)));
    expect(sent("open")).toHaveLength(4);
    expect(screen.getByRole("alert")).toHaveTextContent("The workbook changed while it was being read");
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await act(async () => void (await vi.advanceTimersByTimeAsync(50)));
    expect(screen.queryByRole("alert")).toBeNull();
    expect(text(0, 0)).toMatch(/\d/);
  });

  it("a 409 on a window that goes on: the grid, its rows and the selection stay, and Try again reads the window", async () => {
    vi.useFakeTimers();
    mount({ active: true });
    await act(async () => void (await vi.advanceTimersByTimeAsync(20)));
    const first = text(0, 0);
    act(() => grid().onGridSelectionChange({ columns: grid().gridSelection, rows: grid().gridSelection, current: { cell: [1, 3], range: { x: 1, y: 3, width: 1, height: 1 }, rangeStack: [] } }));
    server.onWindow = () => reply409;
    const before = sent("window").length;
    await act(async () => {
      grid().onVisibleRegionChanged({ x: 0, y: 600, width: 3, height: 10 });
      await vi.advanceTimersByTimeAsync(2_700);
    });
    expect(sent("window").length - before).toBe(4);
    expect(screen.getByRole("alert")).toHaveTextContent("The workbook changed while it was being read");
    expect(text(0, 0)).toBe(first);
    expect(grid().gridSelection.current?.cell).toEqual([1, 3]);
    server.onWindow = null;
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await act(async () => void (await vi.advanceTimersByTimeAsync(50)));
    expect(screen.queryByRole("alert")).toBeNull();
    expect(text(0, 600)).toMatch(/\d/);
    expect(grid().gridSelection.current?.cell).toEqual([1, 3]);
  });

  it("another failed window shows Retry under the rows that are there", async () => {
    server.onWindow = call => (call === 1 ? { status: 503, body: { error: "x", code: "window_build_unavailable" } } : null);
    mount();
    expect(await screen.findByRole("alert")).toHaveTextContent("The rows could not be prepared right now");
    await userEvent.click(within(screen.getByRole("alert")).getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
    expect(text(0, 0)).toMatch(/\d/);
  });

  it("a table with no rows says so", async () => {
    server.total = 0;
    mount();
    expect(await screen.findByText("No rows")).toBeInTheDocument();
    expect(count()).toBe("0 rows");
  });
});

describe("TableObject: control, focus and zoom", () => {
  it("while someone else edits, the table still reads; its headers offer no menu and it says nothing of its own about control", async () => {
    const onHeaderMenu = vi.fn();
    const view = mount({ canWrite: false, onHeaderMenu });
    await waitFor(() => expect(text(0, 0)).toMatch(/\d/));
    expect(grid().columns.every(c => !c.hasMenu)).toBe(true);
    act(() => grid().onHeaderMenuClick(0, {}));
    expect(onHeaderMenu).not.toHaveBeenCalled();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(server.requests.some(r => r.method === "PUT" || r.path.endsWith("/cells"))).toBe(false);
    view.update({ canWrite: true });
    act(() => grid().onHeaderMenuClick(1, { x: 1 }));
    expect(onHeaderMenu).toHaveBeenCalledWith("status", { x: 1 });
    expect(sent("open")).toHaveLength(1);
  });

  it("keys pressed in the table do not reach the sheet, except undo and redo, F6, the menus' letters and Alt+↓", async () => {
    const onKey = vi.fn();
    render(wrap(<div onKeyDown={e => onKey(e.key)}><TableObject {...base} /></div>));
    await loaded();
    const inside = document.querySelector("[data-name='table-object']")!;
    for (const init of [{ key: "Delete" }, { key: "x" }, { key: "b", ctrlKey: true }, { key: "z", ctrlKey: true }, { key: "y", metaKey: true }, { key: "F6" }, { key: "I", altKey: true, shiftKey: true }, { key: "ArrowDown", altKey: true }]) fireEvent.keyDown(inside, init);
    expect(onKey.mock.calls.flat()).toEqual(["z", "y", "F6", "I", "ArrowDown"]);
  });

  it("a press anywhere on the table takes the focus at once, so the next key is not the sheet's", async () => {
    mount();
    await loaded();
    fireEvent.pointerDown(document.querySelector("[data-name='table-caption']")!);
    expect(document.querySelector("[data-name='table-object']")!.contains(document.activeElement)).toBe(true);
  });

  it("the selection shows only while the table is the selected object, and is kept meanwhile", async () => {
    const onSelection = vi.fn();
    const ref = createRef<TableHandle>();
    const view = mount({ active: true, onSelection, handleRef: ref });
    await loaded();
    act(() => ref.current!.enter({ row: 4, col: 2 }));
    expect(grid().gridSelection.current?.cell).toEqual([2, 4]);
    expect(onSelection).toHaveBeenLastCalledWith(expect.objectContaining({ current: expect.objectContaining({ cell: [2, 4] }) }));
    view.update({ active: false });
    expect(grid().gridSelection.current).toBeUndefined();
    expect(onSelection).toHaveBeenLastCalledWith(null);
    view.update({ active: true });
    expect(grid().gridSelection.current?.cell).toEqual([2, 4]);
  });

  it("scrollToRow asks for the rows there at once", async () => {
    server.total = 12_000_000;
    const ref = createRef<TableHandle>();
    mount({ handleRef: ref });
    await loaded();
    act(() => ref.current!.scrollToRow(5_000_000));
    await waitFor(() => expect(sent("window").some(r => { const b = r.body as { offset: number; limit: number }; return b.offset <= 5_000_000 && b.offset + b.limit > 5_000_000; })).toBe(true));
  });

  it("a jump to a row before the first answer is kept, and the grid goes there once the rows are known", async () => {
    server.total = 12_000_000;
    const ref = createRef<TableHandle>();
    const windows: (() => void)[] = [];
    const counts: (() => void)[] = [];
    server.windowReplyDelay = () => new Promise<void>(resolve => windows.push(resolve));
    server.countReplyDelay = () => new Promise<void>(resolve => counts.push(resolve));
    mount({ handleRef: ref });
    await loaded();
    act(() => ref.current!.scrollToRow(5_000_000));
    const covers = (row: number) => sent("window").some(r => { const b = r.body as { offset: number; limit: number }; return b.offset <= row && b.offset + b.limit > row; });
    await waitFor(() => expect(covers(5_000_000)).toBe(true));
    expect(ref.current!.view().firstRow).toBeGreaterThan(4_990_000);
    expect(grids.visible.some(y => y > 4_990_000)).toBe(false);
    // Once the replies name the total, the grid can scroll that far; the jump is not taken away.
    server.windowReplyDelay = null;
    server.countReplyDelay = null;
    await act(async () => { counts.splice(0).forEach(resolve => resolve()); windows.splice(0).forEach(resolve => resolve()); });
    await waitFor(() => expect(grid().rows).toBe(12_000_000));
    await waitFor(() => expect(grids.visible.some(y => y > 4_990_000)).toBe(true));
    expect(covers(5_000_000)).toBe(true);
  });

  it("a jump past the total goes to the last row when the count answers, and the table stays readable", async () => {
    server.total = 100;
    const ref = createRef<TableHandle>();
    const windows: (() => void)[] = [];
    const counts: (() => void)[] = [];
    server.windowReplyDelay = () => new Promise<void>(resolve => windows.push(resolve));
    server.countReplyDelay = () => new Promise<void>(resolve => counts.push(resolve));
    mount({ handleRef: ref });
    await loaded();
    act(() => ref.current!.scrollToRow(5_000_000));
    const covers = (row: number) => sent("window").some(r => { const b = r.body as { offset: number; limit: number }; return b.offset <= row && b.offset + b.limit > row; });
    await waitFor(() => expect(covers(5_000_000)).toBe(true));
    server.windowReplyDelay = null;
    server.countReplyDelay = null;
    await act(async () => { counts.splice(0).forEach(resolve => resolve()); windows.splice(0).forEach(resolve => resolve()); });
    await waitFor(() => expect(grid().rows).toBe(100));
    // The grid is sent to the last row, and the table is no longer locked: the next visible region is heard.
    await waitFor(() => expect(grids.visible.some(y => y >= 90 && y <= 99)).toBe(true));
    await act(async () => grid().onVisibleRegionChanged({ x: 0, y: 40, width: 3, height: 10 }));
    expect(ref.current!.view().firstRow).toBe(40);
  });

  it("a jump on a table whose count is 0 is released and does not lock the table", async () => {
    server.total = 0;
    const ref = createRef<TableHandle>();
    const windows: (() => void)[] = [];
    const counts: (() => void)[] = [];
    server.windowReplyDelay = () => new Promise<void>(resolve => windows.push(resolve));
    server.countReplyDelay = () => new Promise<void>(resolve => counts.push(resolve));
    mount({ handleRef: ref });
    await loaded();
    act(() => ref.current!.scrollToRow(5_000_000));
    server.windowReplyDelay = null;
    server.countReplyDelay = null;
    await act(async () => { counts.splice(0).forEach(resolve => resolve()); windows.splice(0).forEach(resolve => resolve()); });
    await waitFor(() => expect(grid().rows).toBe(0));
    await act(async () => grid().onVisibleRegionChanged({ x: 0, y: 0, width: 3, height: 10 }));
    expect(ref.current!.view().firstRow).toBe(0);
    expect(grids.visible.some(y => y > 0)).toBe(false);
  });

  it("a jump is released when the row count fails", async () => {
    server.total = null;
    server.trueTotal = 5_000;
    server.onCount = () => ({ status: 500, body: { error: "no", code: "x" } });
    server.windowReplyDelay = () => new Promise(() => {});
    const counts: (() => void)[] = [];
    server.countReplyDelay = () => new Promise<void>(resolve => counts.push(resolve));
    const ref = createRef<TableHandle>();
    mount({ handleRef: ref });
    await loaded();
    act(() => ref.current!.scrollToRow(5_000_000));
    expect(ref.current!.view().firstRow).toBeGreaterThan(4_990_000);
    server.countReplyDelay = null;
    await act(async () => counts.splice(0).forEach(resolve => resolve()));
    await waitFor(() => expect(count()).toBe("row count unavailable"));
    await act(async () => grid().onVisibleRegionChanged({ x: 0, y: 700, width: 3, height: 10 }));
    expect(ref.current!.view().firstRow).toBe(700);
    expect(grids.visible.some(y => y > 4_990_000)).toBe(false);
  });

  it("a jump asked after the row count already failed is not kept either", async () => {
    server.total = null;
    server.trueTotal = 5_000;
    server.onCount = () => ({ status: 500, body: { error: "no", code: "x" } });
    server.windowReplyDelay = () => new Promise(() => {});
    const ref = createRef<TableHandle>();
    mount({ handleRef: ref });
    await waitFor(() => expect(count()).toBe("row count unavailable"));
    await loaded();
    act(() => ref.current!.scrollToRow(5_000_000));
    await act(async () => grid().onVisibleRegionChanged({ x: 0, y: 700, width: 3, height: 10 }));
    expect(ref.current!.view().firstRow).toBe(700);
    expect(grids.visible.some(y => y > 4_990_000)).toBe(false);
  });

  /** A table whose count failed, with `rows` rows that only the windows can tell of. */
  async function uncounted(rows: number) {
    server.total = null;
    server.trueTotal = rows;
    server.onCount = () => ({ status: 500, body: { error: "no", code: "x" } });
    const ref = createRef<TableHandle>();
    const bridge = { register: vi.fn(), leave: vi.fn(), hold: vi.fn(), sheet: () => ({ rows: 100, cols: 10 }), say: vi.fn() };
    mount({ handleRef: ref, bridge });
    await waitFor(() => expect(count()).toBe("row count unavailable"));
    await waitFor(() => expect(text(0, 0)).toMatch(/\d/));
    return { ref, said: () => bridge.say.mock.calls.map(c => c[0]).filter(Boolean) };
  }
  const asked = (row: number) => sent("window").some(r => { const b = r.body as { offset: number; limit: number }; return b.offset <= row && b.offset + b.limit > row; });
  /** Holds the replies of the windows that have `row`; the others answer at once. */
  const holdWindows = (row: number) => {
    const held: (() => void)[] = [];
    server.windowReplyDelay = async () => {
      const b = server.requests.at(-1)!.body as { offset: number; limit: number };
      if (b.offset <= row && b.offset + b.limit > row) await new Promise<void>(resolve => held.push(resolve));
    };
    return () => act(async () => {
      server.windowReplyDelay = null;
      held.splice(0).forEach(resolve => resolve());
    });
  };

  it("without a row count, a jump beyond the loaded rows goes as far as is known, asks for the row, and gets there", async () => {
    const { ref, said } = await uncounted(5_000);
    const loadedRows = grid().rows;
    const answer = holdWindows(3_000);
    act(() => ref.current!.scrollToRow(3_000));
    await waitFor(() => expect(asked(3_000)).toBe(true));
    await waitFor(() => expect(grids.visible.some(y => y > loadedRows - 100)).toBe(true));
    await answer();
    await waitFor(() => expect(grids.visible.some(y => y > 2_950 && y <= 3_000)).toBe(true));
    expect(said()).toEqual([]);
    expect(count()).toBe("row count unavailable");
  });

  it("without a row count, a row past the end is said to be out of reach, and nothing stays waiting", async () => {
    const { ref, said } = await uncounted(5_000);
    act(() => ref.current!.scrollToRow(3_000_000));
    await waitFor(() => expect(said()).toEqual(["Row 3,000,001 could not be reached."]));
    expect(grid().rows).toBeLessThan(10_000);
    expect(count()).toBe("row count unavailable");
    await act(async () => grid().onVisibleRegionChanged({ x: 0, y: 40, width: 3, height: 10 }));
    expect(ref.current!.view().firstRow).toBe(40);
  });

  it("without a row count, a jump whose window shows the end goes to the last row and says how many there are", async () => {
    const { ref, said } = await uncounted(3_000);
    act(() => ref.current!.scrollToRow(3_010));
    await waitFor(() => expect(said()).toEqual(["The table has 3,000 rows, so row 3,011 could not be reached."]));
    await waitFor(() => expect(grids.visible.some(y => y > 2_950 && y < 3_000)).toBe(true));
  });

  it("without a row count, a row that cannot be read is said to be out of reach", async () => {
    const { ref, said } = await uncounted(5_000);
    server.onWindow = () => ({ status: 503, body: { error: "x", code: "window_build_unavailable" } });
    act(() => ref.current!.scrollToRow(3_000));
    await waitFor(() => expect(said()).toEqual(["Row 3,001 could not be reached."]));
  });

  it("the row count failing under a jump past the end says so too", async () => {
    server.total = null;
    server.trueTotal = 5_000;
    server.onCount = () => ({ status: 500, body: { error: "no", code: "x" } });
    const counts: (() => void)[] = [];
    server.countReplyDelay = () => new Promise<void>(resolve => counts.push(resolve));
    const ref = createRef<TableHandle>();
    const say = vi.fn();
    mount({ handleRef: ref, bridge: { register: vi.fn(), leave: vi.fn(), hold: vi.fn(), sheet: () => ({ rows: 100, cols: 10 }), say } });
    await loaded();
    act(() => ref.current!.scrollToRow(3_000_000));
    await waitFor(() => expect(asked(3_000_000)).toBe(true));
    server.countReplyDelay = null;
    await act(async () => counts.splice(0).forEach(resolve => resolve()));
    await waitFor(() => expect(say).toHaveBeenCalledWith("Row 3,000,001 could not be reached."));
    expect(count()).toBe("row count unavailable");
  });

  it.each([
    ["wheel", () => fireEvent.wheel(document.querySelector("[data-name='table-object']")!)],
    ["drag-select", () => fireEvent.pointerDown(document.querySelector("[data-name='table-object'] canvas")!, { button: 0 })],
    ["a new jump", null],
  ])("without a row count, %s after a jump keeps it from moving the table later", async (_how, scroll) => {
    const { ref, said } = await uncounted(5_000);
    const answer = holdWindows(3_000);
    act(() => ref.current!.scrollToRow(3_000));
    await waitFor(() => expect(asked(3_000)).toBe(true));
    if (scroll === null) act(() => ref.current!.scrollToRow(10));
    else scroll();
    await answer();
    await act(async () => void (await new Promise(resolve => setTimeout(resolve, 20))));
    expect(grids.visible.some(y => y > 2_950)).toBe(false);
    expect(said()).toEqual([]);
  });

  it("a jump is released when the row count never answers", async () => {
    vi.useFakeTimers();
    server.total = null;
    server.trueTotal = 5_000;
    server.countReplyDelay = () => new Promise(() => {});
    server.windowReplyDelay = () => new Promise(() => {});
    const ref = createRef<TableHandle>();
    mount({ handleRef: ref });
    await act(async () => void (await vi.advanceTimersByTimeAsync(20)));
    act(() => ref.current!.scrollToRow(5_000_000));
    await act(async () => void (await vi.advanceTimersByTimeAsync(0)));
    expect(sent("window").some(r => { const b = r.body as { offset: number; limit: number }; return b.offset <= 5_000_000 && b.offset + b.limit > 5_000_000; })).toBe(true);
    await act(async () => void (await vi.advanceTimersByTimeAsync(30_000)));
    expect(count()).toBe("row count unavailable");
    await act(async () => grid().onVisibleRegionChanged({ x: 0, y: 700, width: 3, height: 10 }));
    expect(ref.current!.view().firstRow).toBe(700);
  });

  it.each([
    ["wheel", () => fireEvent.wheel(document.querySelector("[data-name='table-object']")!)],
    ["scrollbar", () => {
      const scroller = document.querySelector<HTMLElement>("[data-name='table-object'] .dvn-scroller");
      expect(scroller).not.toBeNull();
      fireEvent.pointerDown(scroller!);
    }],
    ["keys", () => fireEvent.keyDown(document.querySelector("[data-name='table-object']")!, { key: "ArrowDown" })],
    ["Enter", () => fireEvent.keyDown(document.querySelector("[data-name='table-object']")!, { key: "Enter" })],
    ["drag-select", () => fireEvent.pointerDown(document.querySelector("[data-name='table-object'] canvas")!, { button: 0 })],
    ["middle click", () => fireEvent.pointerDown(document.querySelector("[data-name='table-object'] canvas")!, { button: 1 })],
    ["touch", () => fireEvent.touchStart(document.querySelector("[data-name='table-object']")!)],
  ])("a person's scroll by %s drops a waiting jump", async (_how, scroll) => {
    server.total = 12_000_000;
    const ref = createRef<TableHandle>();
    const windows: (() => void)[] = [];
    const counts: (() => void)[] = [];
    server.windowReplyDelay = () => new Promise<void>(resolve => windows.push(resolve));
    server.countReplyDelay = () => new Promise<void>(resolve => counts.push(resolve));
    mount({ handleRef: ref });
    await loaded();
    act(() => ref.current!.scrollToRow(5_000_000));
    const covers = (row: number) => sent("window").some(r => { const b = r.body as { offset: number; limit: number }; return b.offset <= row && b.offset + b.limit > row; });
    await waitFor(() => expect(covers(5_000_000)).toBe(true));
    expect(ref.current!.view().firstRow).toBeGreaterThan(4_990_000);
    scroll();
    await act(async () => grid().onVisibleRegionChanged({ x: 0, y: 700, width: 3, height: 10 }));
    expect(ref.current!.view().firstRow).toBe(700);
    server.windowReplyDelay = null;
    server.countReplyDelay = null;
    await act(async () => { counts.splice(0).forEach(resolve => resolve()); windows.splice(0).forEach(resolve => resolve()); });
    await waitFor(() => expect(grid().rows).toBe(12_000_000));
    expect(ref.current!.view().firstRow).toBe(700);
    expect(grids.visible.some(y => y > 4_990_000)).toBe(false);
    expect(covers(700)).toBe(true);
  });

  it("a source change drops a waiting jump", async () => {
    server.total = 12_000_000;
    const ref = createRef<TableHandle>();
    const windows: (() => void)[] = [];
    const counts: (() => void)[] = [];
    server.windowReplyDelay = () => new Promise<void>(resolve => windows.push(resolve));
    server.countReplyDelay = () => new Promise<void>(resolve => counts.push(resolve));
    const view = mount({ handleRef: ref, table: table() });
    await loaded();
    act(() => ref.current!.scrollToRow(5_000_000));
    const covers = (row: number) => sent("window").some(r => { const b = r.body as { offset: number; limit: number }; return b.offset <= row && b.offset + b.limit > row; });
    await waitFor(() => expect(covers(5_000_000)).toBe(true));
    view.update({ table: table({ sort: [{ column: "order_id", dir: "desc" }] }) });
    await waitFor(() => expect(sent("open")).toHaveLength(2));
    const session = (r: { body?: unknown }) => (r.body as { session?: string }).session;
    await waitFor(() => expect(sent("window").some(r => session(r) === "s2")).toBe(true));
    await waitFor(() => expect(sent("count").some(r => session(r) === "s2")).toBe(true));
    server.windowReplyDelay = null;
    server.countReplyDelay = null;
    await act(async () => { counts.splice(0).forEach(resolve => resolve()); windows.splice(0).forEach(resolve => resolve()); });
    await waitFor(() => expect(grid().rows).toBe(12_000_000));
    expect(grids.visible.some(y => y > 4_990_000)).toBe(false);
    await act(async () => grid().onVisibleRegionChanged({ x: 0, y: 50, width: 3, height: 10 }));
    expect(ref.current!.view().firstRow).toBe(50);
  });

  it("a new jump asked after a source change is kept and moves the new table", async () => {
    server.total = 12_000_000;
    const ref = createRef<TableHandle>();
    const windows: (() => void)[] = [];
    const counts: (() => void)[] = [];
    server.windowReplyDelay = () => new Promise<void>(resolve => windows.push(resolve));
    server.countReplyDelay = () => new Promise<void>(resolve => counts.push(resolve));
    const view = mount({ handleRef: ref, table: table() });
    await loaded();
    act(() => ref.current!.scrollToRow(5_000_000));
    await waitFor(() => expect(sent("window").some(r => { const b = r.body as { offset: number; limit: number }; return b.offset <= 5_000_000 && b.offset + b.limit > 5_000_000; })).toBe(true));
    view.update({ table: table({ sort: [{ column: "order_id", dir: "desc" }] }) });
    await waitFor(() => expect(sent("open")).toHaveLength(2));
    const session = (r: { body?: unknown }) => (r.body as { session?: string }).session;
    await waitFor(() => expect(sent("window").some(r => session(r) === "s2")).toBe(true));
    await waitFor(() => expect(sent("count").some(r => session(r) === "s2")).toBe(true));
    act(() => ref.current!.scrollToRow(4_000_000));
    server.windowReplyDelay = null;
    server.countReplyDelay = null;
    await act(async () => { counts.splice(0).forEach(resolve => resolve()); windows.splice(0).forEach(resolve => resolve()); });
    await waitFor(() => expect(grid().rows).toBe(12_000_000));
    await waitFor(() => expect(grids.visible.some(y => y > 3_990_000 && y < 4_010_000)).toBe(true));
    expect(grids.visible.some(y => y > 4_990_000)).toBe(false);
  });

  it("scrollToRow(0) after a sort change on a table with 0 rows does not lock the table", async () => {
    server.total = 0;
    const ref = createRef<TableHandle>();
    const view = mount({ handleRef: ref, table: table() });
    await waitFor(() => expect(count()).toBe("0 rows"));
    await waitFor(() => expect(grid().rows).toBe(0));
    act(() => ref.current!.scrollToRow(0));
    view.update({ table: table({ sort: [{ column: "order_id", dir: "desc" }] }) });
    await waitFor(() => expect(sent("open")).toHaveLength(2));
    await waitFor(() => expect(grid().rows).toBe(0));
    await act(async () => grid().onVisibleRegionChanged({ x: 0, y: 0, width: 3, height: 10 }));
    expect(ref.current!.view().firstRow).toBe(0);
  });

  it.each([[0.5, 11, "6.5px", 50], [1, 21, "13px", 100], [2, 42, "26px", 200]])("at zoom %s: rows, font and widths are drawn scaled", async (zoom, row, font, width) => {
    const px = (n: number) => Math.round(n * zoom);
    mount({ zoom, table: table({ columns: [{ id: "day", width: 200 }] }), box: { x: 0, y: 0, w: px(300), h: px(252) }, captionHeight: px(21), headerHeight: px(21), colWidths: [px(100), px(90), px(110)] });
    await loaded();
    expect([grid().rowHeight, grid().headerHeight, grid().theme.baseFontStyle]).toEqual([row, px(21), font]);
    expect(grid().columns.map(c => c.width).slice(0, 4)).toEqual([width, px(90), px(110), px(200)]);
    expect(grid().height).toBe(px(252) - px(21));
    // 200 px at 100 % hold the same text at every zoom
    await waitFor(() => expect(text(0, 0)).toMatch(/\d/));
    expect(document.querySelector<HTMLElement>("[data-name='table-caption']")!.style.fontSize).toBe(font);
  });
});

describe("TableObject: what screen readers read of the cells", () => {
  // Only a grid that has a size writes them.
  beforeEach(() => void Object.defineProperties(HTMLElement.prototype, { clientWidth: { configurable: true, value: 300 }, clientHeight: { configurable: true, value: 230 } }));
  afterEach(() => ["clientWidth", "clientHeight"].forEach(side => Reflect.deleteProperty(HTMLElement.prototype, side)));

  it("rows that come after the grid was drawn are in its cells without another drawing", async () => {
    let answer!: () => void;
    server.total = 1000;
    // The total is known and drawn; only then do the rows come.
    const view = mount();
    await waitFor(() => expect(text(0, 0)).toMatch(/\d/));
    const cell = () => document.querySelector('[role="gridcell"][aria-colindex="1"]')?.textContent;
    await waitFor(() => expect(cell()).toMatch(/\d/));
    server.windowReplyDelay = () => new Promise<void>(resolve => (answer = resolve));
    view.update({ table: table({ sort: [{ column: "order_id", dir: "desc" }] }) });
    await waitFor(() => expect(answer).toBeDefined());
    await waitFor(() => expect(cell()).toBe(""));
    await act(async () => answer());
    await waitFor(() => expect(cell()).toMatch(/\d/));
  });

  it("a cell with a rule colour is still read out by the screen reader's rows", async () => {
    server.workbook = { ...server.workbook, doc: sheetDoc([table()]) };
    withRules(server, { tableColour: (_, row, col) => (row === 0 && col === 0 ? { fill: "#ff0000" } : undefined) });
    mount();
    await loaded();
    await waitFor(() => expect(text(0, 0)).toMatch(/\d/));
    await waitFor(() => expect(grid().getCellContent([0, 0]).themeOverride?.bgCell).toBe("#ff0000"));
    const said = () => document.querySelector('[role="gridcell"][aria-colindex="1"]')?.textContent;
    await waitFor(() => expect(said()).toMatch(/\d/));
    // The screen reader reads the whole value, not the clipped drawing.
    expect(said()).toBe("12345678901234567890.10");
  });
});
