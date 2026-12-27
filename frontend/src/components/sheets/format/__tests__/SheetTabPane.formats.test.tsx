import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CondRule, SheetObject } from "@/api/generated/model";
import { FUNCTIONS } from "../../formula/fixtures";
import { COLUMNS, FakeSheetsServer, WORKBOOK, WS } from "../../grid/__tests__/fakeSheetsServer";
import { SheetTabPane, type SheetTabPaneProps } from "../../grid/sheet/SheetTabPane";
import type { SheetCellSource } from "../../grid/sheet/SheetCellSource";
import type { SheetOps } from "../../grid/sheet/useSheetOps";
import { makeCtx, makeGrid } from "../../shell/__tests__/ctx";
import type { SheetGridApi } from "../../shell/gridApi";
import { availability } from "../../shell/menuModel";
import { alternatingAction } from "../condActions";
import { besideArea, rulesInReply } from "../useSheetFormats";
import { announceSignOut, noteSignedIn } from "../../collab/signOutSync";
import { withRules, type FakeRules } from "./fakeRules";

/** The rules' colours in the real sheet and its tables, and the panel over them: what the canvas is given for each cell. */
const h = vi.hoisted(() => ({ grids: new Map<string, Record<string, unknown>>() }));
vi.mock("@glide-grid", async load => {
  const real = await load<typeof import("@glide-grid")>();
  const { createElement, forwardRef } = await import("react");
  return {
    ...real,
    DataEditor: forwardRef((props: Record<string, unknown>, ref) => {
      h.grids.set(props.rowMarkers === "none" ? "table" : "sheet", props);
      return createElement(real.DataEditor as never, { ...props, ref } as never);
    }),
  };
});
const cell = (which: "sheet" | "table", row: number, col: number) => (h.grids.get(which)!.getCellContent as (at: [number, number]) => { themeOverride?: Record<string, string>; data?: string })([col, row]);
const fill = (row: number, col: number, which: "sheet" | "table" = "sheet") => cell(which, row, col).themeOverride?.bgCell;
const scroll = (x: number, y: number, width = 8, height = 18) => act(async () => (h.grids.get("sheet")!.onVisibleRegionChanged as (r: object) => void)({ x, y, width, height }));

const RED = "#ff0000";
const rule = (id: string, more: Partial<CondRule> = {}): CondRule => ({ id, target: { kind: "cells", ranges: [{ r0: 0, c0: 0, r1: 4, c1: 0 }] }, when: { kind: "number", op: "gt", a: "1" }, style: { fill: RED }, ...more });
const source = { type: "table" as const, database_id: "db1", catalog: "iceberg", schema: "sales", table: "orders" };
const ORDERS: SheetObject = { type: "table", id: "o1", name: "Orders", anchor: { r: 6, c: 1 }, size: { rows: 5, cols: 3 }, source };

let server: FakeSheetsServer;
let fake: FakeRules;
let ops: SheetOps | null;
let cells: SheetCellSource | null;
let host: HTMLElement;
let rerender: (more?: Partial<SheetTabPaneProps>) => void;
beforeEach(() => {
  h.grids.clear();
  window.sessionStorage.clear();
  server = new FakeSheetsServer();
  server.columns = COLUMNS.slice(0, 3);
  server.installFetch(vi.stubGlobal);
  ops = null;
  host = document.body.appendChild(document.createElement("div"));
  vi.stubGlobal("ResizeObserver", class {
    constructor(private readonly cb: ResizeObserverCallback) {}
    observe(target: Element) {
      this.cb([{ target, contentRect: { width: 900, height: 400 } } as ResizeObserverEntry], this as unknown as ResizeObserver);
    }
    unobserve() {}
    disconnect() {}
  });
  Element.prototype.scrollTo = vi.fn() as never;
  Object.defineProperties(HTMLElement.prototype, { clientWidth: { configurable: true, value: 900 }, clientHeight: { configurable: true, value: 400 } });
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(() => ({ x: 0, y: 0, left: 0, top: 0, right: 900, bottom: 400, width: 900, height: 400, toJSON: () => ({}) }) as DOMRect);
});
afterEach(async () => {
  await act(async () => void (await new Promise(r => setTimeout(r, 20))));
  host.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  for (const side of ["clientWidth", "clientHeight"]) Reflect.deleteProperty(HTMLElement.prototype, side);
});
const pause = (ms = 200) => act(async () => void (await new Promise(r => setTimeout(r, ms))));

async function mount(objects: SheetObject[] = [], more: Partial<SheetTabPaneProps> = {}) {
  server.workbook = { ...server.workbook, doc: { schema: 2, active_tab: "s1", tabs: [{ key: "s1", name: "Plan", kind: "sheet", objects }] } };
  const element = (now: Partial<SheetTabPaneProps> = {}) => (
    <MemoryRouter>
      <SheetTabPane ws={WS} workbookId={WORKBOOK} tab="s1" mode="light" canWrite functions={FUNCTIONS} user="u1" initialCell={{ row: 1, col: 1 }} objects={objects} currentRev={() => server.rev} onRev={() => {}} onOps={o => { ops = o; }} onSource={s => { cells = s; }} condHost={host} {...more} {...now} />
    </MemoryRouter>
  );
  const view = render(element());
  rerender = now => view.rerender(element(now));
  await waitFor(() => expect(h.grids.has("sheet")).toBe(true));
  await scroll(0, 0);
  return view;
}

describe("the rules' colours on a sheet", () => {
  it("are asked for the cells on screen and painted; text without a colour of its own reads on them", async () => {
    fake = withRules(server, { rules: [rule("cf_1", { style: { fill: "#7f1d1d", b: true } })] });
    await mount();
    await waitFor(() => expect(fill(0, 0)).toBe("#7f1d1d"));
    expect(cell("sheet", 0, 0).themeOverride).toMatchObject({ textDark: "#ffffff", baseFontStyle: expect.stringContaining("bold") });
    expect(fill(5, 0)).toBeUndefined();
    expect(fake.views).toEqual([{ session: "s1", range: { r0: 0, c0: 0, r1: 17, c1: 7 } }]);
  });

  it("a sheet without rules asks for nothing; its alternating colours need no answer", async () => {
    fake = withRules(server);
    server.sheetSnapshot = { banding: [{ id: "bd_1", range: { r0: 0, c0: 0, r1: 3, c1: 1 }, header: "#333333", first: "#eeeeee", second: "#dddddd" }] };
    await mount();
    await waitFor(() => expect([0, 1, 2, 3, 4].map(r => fill(r, 1))).toEqual(["#333333", "#eeeeee", "#dddddd", "#eeeeee", undefined]));
    await pause();
    expect(fake.views).toEqual([]);
    // Nor does an edit make the sheet think its colours changed.
    const before = cells!.formats;
    await act(async () => ops!.submit([{ op: "set", r: 0, c: 0, input: "5" }]));
    expect(cells!.formats).toBe(before);
  });

  it("an answer of an older revision is dropped, and no colour stays with it", async () => {
    fake = withRules(server, { rules: [rule("cf_1")] });
    await mount();
    await waitFor(() => expect(fill(0, 0)).toBe(RED));
    fake.onView = () => ({ status: 200, body: { rev: server.rev - 1, styles: [{ fill: "#00ff00" }], cells: [[0, 0, 0]], skipped: [] } });
    await act(async () => ops!.submit([{ op: "set", r: 0, c: 0, input: "5" }]));
    await waitFor(() => expect(fake.views.length).toBeGreaterThan(1));
    await waitFor(() => expect(fill(0, 0)).toBeUndefined());
  });

  it("an edit asks again and brings the new colours; a document save that moves only the revision keeps them", async () => {
    fake = withRules(server, { rules: [rule("cf_1")] });
    let rev = server.rev;
    await mount([], { currentRev: () => rev });
    await waitFor(() => expect(fill(0, 0)).toBe(RED));
    fake.colour = r => (r === 1 ? { fill: "#0000ff" } : undefined);
    await act(async () => ops!.submit([{ op: "set", r: 0, c: 0, input: "5" }]));
    await waitFor(() => expect([fill(0, 0), fill(1, 0)]).toEqual([undefined, "#0000ff"]));
    server.rev += 1;
    rev = server.rev;
    rerender();
    await pause();
    expect(fill(1, 0)).toBe("#0000ff");
  });

  it("another editor's change: the rows are read again, their colours too, at whatever revision they are now", async () => {
    fake = withRules(server, { rules: [rule("cf_1")] });
    server.sheetSnapshot = { rows: 100, cols: 26 };
    await mount([], { currentRev: () => 3 });
    await waitFor(() => expect(fill(0, 0)).toBe(RED));
    server.rev += 5;
    fake.colour = () => ({ fill: "#0000ff" });
    const real = server.handle.bind(server);
    server.handle = (m, u, b, hd) => (u.endsWith("/cells/read") ? { status: 200, body: { cells: [] } } : real(m, u, b, hd));
    await act(async () => void (await cells!.refreshVisible()));
    await waitFor(() => expect(fill(0, 0)).toBe("#0000ff"));
  });

  it("an error takes the colours away and leaves the values; the panel says so, and Retry brings them back", async () => {
    server.sheetSnapshot = { cells: [{ r: 0, c: 0, i: "5", v: { t: "n", v: "5" }, f: null, s: 0 }] };
    fake = withRules(server, { rules: [rule("cf_1")] });
    await mount();
    await waitFor(() => expect(fill(0, 0)).toBe(RED));
    fake.onView = () => ({ status: 501, body: { error: "not built", code: "not_implemented" } });
    await scroll(0, 0, 8, 20);
    expect(await screen.findByText("The colours could not be read. The values are not affected.")).toBeVisible();
    expect(fill(0, 0)).toBeUndefined();
    expect(cell("sheet", 0, 0).data).toBe("5");
    fake.onView = null;
    await userEvent.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(fill(0, 0)).toBe(RED));
  });

  it.each([403, 404])("access lost (%i): no colour stays", async status => {
    fake = withRules(server, { rules: [rule("cf_1")] });
    await mount();
    await waitFor(() => expect(fill(0, 0)).toBe(RED));
    fake.onView = () => ({ status, body: { error: "no", code: "forbidden" } });
    await act(async () => ops!.submit([{ op: "set", r: 9, c: 9, input: "5" }]));
    await waitFor(() => expect(fill(0, 0)).toBeUndefined());
  });

  it("an expired session is opened again once and the colours come with the new one; one that stays expired is not a loop", async () => {
    fake = withRules(server, { rules: [rule("cf_1")] });
    fake.onView = (_n, body) => (body.session === "s1" ? { status: 410, body: { error: "gone", code: "session_expired" } } : null);
    await mount();
    await waitFor(() => expect(fill(0, 0)).toBe(RED));
    expect(server.opens).toBe(2);
    fake.onView = () => ({ status: 410, body: { error: "gone", code: "session_expired" } });
    await act(async () => ops!.submit([{ op: "set", r: 9, c: 9, input: "5" }]));
    // Several rounds of asking, being refused and opening again would fit; each needs a step of its own for React to go on.
    for (let i = 0; i < 6; i++) await pause(150);
    expect(server.opens).toBe(3);
    expect(fill(0, 0)).toBeUndefined();
  });

  it("frozen columns and the first cell of a merged area above the screen are asked for beside the cells on screen", async () => {
    const merge = { r0: 10, c0: 5, r1: 40, c1: 6 };
    server.sheetSnapshot = { merges: [merge], frozen: { rows: 0, columns: 2 } };
    fake = withRules(server, { rules: [rule("cf_1")], colour: (r, c) => (c === 0 || (r === 10 && c === 5) ? { fill: RED } : undefined) });
    await mount();
    await scroll(4, 20);
    await waitFor(() => expect(fill(25, 0)).toBe(RED));
    expect(fill(30, 5)).toBe(RED);
  });

  it("besideArea: nothing beside a sheet that is not scrolled; a crowd of merged areas is cut short", () => {
    const area = { r0: 0, c0: 0, r1: 9, c1: 9 };
    expect(besideArea(area, 3, [{ r0: 1, c0: 1, r1: 2, c1: 2 }])).toEqual([]);
    const many = Array.from({ length: 50 }, (_, c) => ({ r0: 0, c0: c, r1: 90, c1: c }));
    expect(besideArea({ r0: 50, c0: 0, r1: 59, c1: 49 }, 0, many)).toHaveLength(20);
  });
});

describe("the panel over the sheet", () => {
  it("a rule added in it colours the sheet, Undo takes both away, Redo brings them back", async () => {
    fake = withRules(server);
    await mount();
    await userEvent.click(await screen.findByRole("button", { name: "Add rule" }));
    expect(screen.getByRole("textbox", { name: "Cells" })).toHaveValue("B2");
    await userEvent.type(screen.getByRole("textbox", { name: "Value" }), "5");
    await userEvent.click(screen.getByRole("button", { name: "Save rule" }));
    await waitFor(() => expect(fill(1, 1)).toBe("#fde2e1"));
    await act(async () => ops!.undo());
    await waitFor(() => expect(fill(1, 1)).toBeUndefined());
    expect(screen.getByText("The cells of this sheet have no rules.")).toBeVisible();
    await act(async () => ops!.redo());
    await waitFor(() => expect(fill(1, 1)).toBe("#fde2e1"));
  });

  it("what is typed outlives the panel, and leaving the page with it warns", async () => {
    fake = withRules(server);
    await mount();
    const leaves = () => !window.dispatchEvent(new Event("beforeunload", { cancelable: true }));
    await userEvent.click(await screen.findByRole("button", { name: "Add rule" }));
    expect(leaves()).toBe(false);
    await userEvent.type(screen.getByRole("textbox", { name: "Value" }), "77");
    expect(leaves()).toBe(true);
    rerender({ condHost: null });
    expect(screen.queryByRole("textbox", { name: "Value" })).toBeNull();
    expect(leaves()).toBe(true);
    rerender();
    expect(screen.getByRole("textbox", { name: "Value" })).toHaveValue("77");
    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await userEvent.click(await screen.findByRole("button", { name: "Discard" }));
    expect(leaves()).toBe(false);
  });

  it("signing out forgets the rule being written: the next person at this browser does not read it", async () => {
    fake = withRules(server);
    await mount();
    await userEvent.click(await screen.findByRole("button", { name: "Add rule" }));
    await userEvent.type(screen.getByRole("textbox", { name: "Value" }), "50000");
    act(() => announceSignOut());
    expect(screen.queryByRole("textbox", { name: "Value" })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Add rule" }));
    expect(screen.getByRole("textbox", { name: "Value" })).toHaveValue("");
    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
    noteSignedIn();
  });

  it("a skipped rule says why and has no colour", async () => {
    fake = withRules(server, { rules: [rule("cf_1")], colour: () => undefined, skipped: [{ rule: "cf_1", reason: "too_slow" }] });
    await mount();
    expect(await screen.findByText(/^Not shown: this rule takes too long/)).toBeVisible();
    expect(fill(0, 0)).toBeUndefined();
  });

  it("a reader is told why nothing can be changed", async () => {
    fake = withRules(server, { rules: [rule("cf_1")] });
    await mount([], { canWrite: false });
    expect(await screen.findByText("You can view this workbook but not edit it")).toBeVisible();
    expect(screen.queryByRole("button", { name: "Add rule" })).toBeNull();
  });
});

describe("alternating colours over the sheet", () => {
  const BAND = { id: "band_1", range: { r0: 0, c0: 0, r1: 3, c1: 1 }, first: "#ffffff", second: "#aabbcc" };
  const withApi = async (objects: SheetObject[] = [], more: Partial<SheetTabPaneProps> = {}) => {
    const api: { now: SheetGridApi | null } = { now: null };
    await mount(objects, { condHost: null, onApi: next => { api.now = next; }, ...more });
    await waitFor(() => expect(api.now?.alternating).toBeDefined());
    return api;
  };

  it("the selected cells get colours, one Undo takes them away, Redo brings them back; the sheet has the focus again", async () => {
    fake = withRules(server);
    const api = await withApi();
    act(() => api.now!.alternating!.open());
    const range = await screen.findByRole("textbox", { name: "Cells" });
    expect(range).toHaveValue("B2");
    await userEvent.type(range, ":C5");
    await userEvent.click(screen.getByRole("button", { name: "Green" }));
    await userEvent.click(screen.getByRole("button", { name: "Apply" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect([1, 2, 3, 4, 5].map(r => fill(r, 1))).toEqual(["#63d297", "#ffffff", "#e7f9ef", "#ffffff", undefined]);
    expect(document.activeElement).not.toBe(document.body);
    await act(async () => ops!.undo());
    await waitFor(() => expect(fill(1, 1)).toBeUndefined());
    await act(async () => ops!.redo());
    await waitFor(() => expect(fill(1, 1)).toBe("#63d297"));
    // Alternating colours need nothing calculated.
    expect(fake.views).toEqual([]);
  });

  it("opens on the colours under the cursor and removes them; cells of others are refused beside the range", async () => {
    fake = withRules(server, { bands: [BAND, { ...BAND, id: "band_2", range: { r0: 10, c0: 0, r1: 12, c1: 0 } }] });
    const api = await withApi();
    expect(fill(1, 1)).toBe("#aabbcc");
    act(() => api.now!.alternating!.open());
    const range = await screen.findByRole("textbox", { name: "Cells" });
    expect(range).toHaveValue("A1:B4");
    await userEvent.type(range, "0");
    await userEvent.click(screen.getByRole("button", { name: "Apply" }));
    await waitFor(() => expect(range).toHaveAccessibleDescription("Cells in A11:A13 already have alternating colours. Change those or pick other cells."));
    await userEvent.click(screen.getByRole("button", { name: "Remove" }));
    await waitFor(() => expect(fill(1, 1)).toBeUndefined());
    expect(fake.bands.map(b => b.id)).toEqual(["band_2"]);
  });

  it("a reader has no dialog", async () => {
    fake = withRules(server, { bands: [BAND] });
    const api = await withApi([], { canWrite: false });
    act(() => api.now!.alternating!.open());
    await pause();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(fill(1, 1)).toBe("#aabbcc");
  });

  it("the menu item is off on a table, on a small screen and for a reader, and says why", () => {
    const grid = (more: Partial<SheetGridApi> = {}) => makeCtx({ sheetGrid: { ...makeGrid(), alternating: { open: () => undefined, narrow: false }, ...more } });
    expect(availability(alternatingAction, grid())).toBeNull();
    expect(availability(alternatingAction, grid({ object: { type: "table", id: "o1", name: "Orders" } }))).toBe('"Orders" is a table: alternating colours are for cells. Select cells of the sheet first.');
    expect(availability(alternatingAction, grid({ object: { type: "chart", id: "c1", name: "Sales" } }))).toBe('"Sales" is selected. Select cells of the sheet first.');
    expect(availability(alternatingAction, grid({ alternating: { open: () => undefined, narrow: true } }))).toBe("Open this workbook on a wider screen to do this");
    expect(availability(alternatingAction, makeCtx({ sheetGrid: null }))).toBe("Open a sheet to use this");
    expect(availability(alternatingAction, { ...grid(), writable: false })).toBe("You can view this workbook but not edit it");
  });
});

describe("the rules of a table", () => {
  const amount = rule("cf_t", { target: { kind: "columns", columns: ["order_id"] } });

  it("colours come with the rows; the panel lists the table's rules by column name and why one is not shown", async () => {
    fake = withRules(server, { tables: new Map([["o1", [amount]]]), tableColour: (_id, r, c) => (c === 0 && r === 1 ? { fill: RED, i: true } : undefined), tableSkipped: [{ rule: "cf_t", reason: "masked" }] });
    await mount([ORDERS]);
    await waitFor(() => expect(fill(1, 0, "table")).toBe(RED));
    expect(cell("table", 1, 0).themeOverride?.baseFontStyle).toContain("italic");
    expect(fill(0, 0, "table")).toBeUndefined();
    await userEvent.click(await screen.findByRole("combobox", { name: "Rules for" }));
    await userEvent.click(await screen.findByRole("option", { name: "Orders" }));
    expect(screen.getByRole("list", { name: "Rules, first one wins" })).toHaveTextContent("order_id is greater than 1");
    expect(screen.getByText("Not shown: this column is masked for you.")).toBeVisible();
    // The sheet itself has none, so it asks for none.
    expect(fake.views).toEqual([]);
  });

  it("deleting a table's last rule empties the list and reads the rows again without its colour", async () => {
    fake = withRules(server, { tables: new Map([["o1", [amount]]]) });
    fake.tableColour = (_id, r, c) => (c === 0 && r === 1 && fake.tables.get("o1")!.length > 0 ? { fill: RED } : undefined);
    await mount([ORDERS]);
    await waitFor(() => expect(fill(1, 0, "table")).toBe(RED));
    await userEvent.click(await screen.findByRole("combobox", { name: "Rules for" }));
    await userEvent.click(await screen.findByRole("option", { name: "Orders" }));
    await userEvent.click(screen.getByRole("button", { name: /^Delete rule/ }));
    expect(await screen.findByText("This table has no rules.")).toBeVisible();
    await waitFor(() => expect(fill(1, 0, "table")).toBeUndefined());
  });

  it("a reply that leaves a table's rules out does not take them away: the server did not check who asks", () => {
    const told = (more: object, inverse: object[] = []) => rulesInReply({ objects: [{ tab: "s1", objects: [{ ...ORDERS, ...more } as SheetObject] }], inverse: inverse as never }, "s1");
    expect(told({}).size).toBe(0);
    expect(told({ cond_formats: [amount] }).get("o1")).toEqual([amount]);
    expect(told({}, [{ op: "cond_insert", object: "o1", rule: amount, at: 0 }]).get("o1")).toEqual([]);
    expect(told({}, [{ op: "cond_insert", rule: amount, at: 0 }]).size).toBe(0);
  });

  it("a table this viewer may not read says so, and none of its rules", async () => {
    fake = withRules(server, { tables: new Map([["o1", [amount]]]), forbidden: new Set(["o1"]) });
    await mount([ORDERS]);
    await userEvent.click(await screen.findByRole("combobox", { name: "Rules for" }));
    await userEvent.click(await screen.findByRole("option", { name: "Orders" }));
    expect(screen.getByText("You do not have access to this table's source, so its rules are not shown.")).toBeVisible();
    expect(document.body).not.toHaveTextContent("is greater than");
  });
});
