import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useLayoutEffect, useState } from "react";
import { MemoryRouter } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SheetObject } from "@/api/generated/model";
import { withObjects } from "../../doc/objects";
import { FUNCTIONS } from "../../formula/fixtures";
import { FakeSheetsServer, WB_URL, WORKBOOK, WS } from "../../grid/__tests__/fakeSheetsServer";
import { SheetTabPane, type SheetTabPaneProps } from "../../grid/sheet/SheetTabPane";
import type { CellOp } from "../../grid/sheet/types";
import type { SheetOps } from "../../grid/sheet/useSheetOps";
import type { SheetGridApi } from "../../shell/gridApi";

/** Moving and resizing a table with the mouse and with the dialog, over the real sheet: columns are 120 wide, rows 21 high. */
const source = { type: "table" as const, database_id: "db1", catalog: "iceberg", schema: "sales", table: "orders" };
const ORDERS: Extract<SheetObject, { type: "table" }> = { type: "table", id: "o1", name: "Orders", anchor: { r: 2, c: 1 }, size: { rows: 5, cols: 3 }, source };
const ITEMS: SheetObject = { ...ORDERS, id: "o2", name: "Items", anchor: { r: 20, c: 0 } };
const EMPTY = { rows: 100, cols: 26, cells: [], styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, truncated: false, merges: [] };

let server: FakeSheetsServer;
let ops: SheetOps | null = null;
let api: SheetGridApi | null = null;
/** The sheet's objects on screen, and a way to change them from outside, as a live reply does. */
const live: { now: readonly SheetObject[]; set: (objects: SheetObject[]) => void } = { now: [], set: () => {} };
/** Answers of `POST …/cells` in order; then the change is made. */
let answers: ({ status: number; body: object } | "lost")[] = [];
let holdReply: Promise<void> | null = null;
beforeEach(() => {
  ops = null;
  api = null;
  answers = [];
  holdReply = null;
  window.sessionStorage.clear();
  server = new FakeSheetsServer();
  server.installFetch(vi.stubGlobal);
  const inner = globalThis.fetch;
  vi.stubGlobal("fetch", async (input: string, init?: RequestInit) => {
    const reply = await inner(input, init);
    if (String(input) !== `${WB_URL}/tabs/s1/cells`) return reply;
    if (holdReply !== null) await holdReply;
    const own = answers.shift();
    if (own === "lost") throw new TypeError("Failed to fetch");
    if (own !== undefined) return new Response(JSON.stringify(own.body), { status: own.status, headers: { "content-type": "application/json" } });
    // As the server: the whole list of the sheet's objects, each in its new place.
    const { ops: sent } = JSON.parse(init!.body as string) as { ops: CellOp[] };
    const body = (await reply.json()) as object;
    const next = live.now.map(o => sent.reduce((x, op) => ("id" in op && op.id === x.id ? (op.op === "object_move" ? { ...x, anchor: op.anchor } : op.op === "object_resize" ? { ...x, size: op.size! } : x) : x) as SheetObject, o));
    return new Response(JSON.stringify({ ...body, objects: [{ tab: "s1", objects: next }] }), { status: 200, headers: { "content-type": "application/json" } });
  });
  vi.stubGlobal("ResizeObserver", class {
    constructor(private readonly cb: ResizeObserverCallback) {}
    observe(target: Element) {
      this.cb([{ target, contentRect: { width: 900, height: 400 } } as ResizeObserverEntry], this as unknown as ResizeObserver);
    }
    unobserve() {}
    disconnect() {}
  });
  Element.prototype.scrollTo = vi.fn() as never;
  Element.prototype.scrollBy = vi.fn(function (this: Element, x: number, y: number) {
    this.scrollLeft = Math.max(0, this.scrollLeft + x);
    this.scrollTop = Math.max(0, this.scrollTop + y);
  }) as never;
  Object.defineProperties(HTMLElement.prototype, { clientWidth: { configurable: true, value: 900 }, clientHeight: { configurable: true, value: 400 } });
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(() => ({ x: 0, y: 0, left: 0, top: 0, right: 900, bottom: 400, width: 900, height: 400, toJSON: () => ({}) }) as DOMRect);
});
afterEach(async () => {
  await act(async () => void (await new Promise(r => setTimeout(r, 20))));
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  for (const side of ["clientWidth", "clientHeight"]) Reflect.deleteProperty(HTMLElement.prototype, side);
});

function Screen({ first, more }: { first: SheetObject[]; more: Partial<SheetTabPaneProps> }) {
  const [objects, setObjects] = useState<readonly SheetObject[]>(first);
  useLayoutEffect(() => {
    live.now = objects;
    live.set = setObjects;
  });
  const take: SheetTabPaneProps["onObjects"] = (_rev, changed) => setObjects(before => withObjects({ schema: 2, active_tab: "s1", tabs: [{ key: "s1", name: "Plan", kind: "sheet", objects: [...before] }] }, changed).tabs![0]!.objects ?? []);
  return <SheetTabPane ws={WS} workbookId={WORKBOOK} tab="s1" mode="light" canWrite canExport functions={FUNCTIONS} user="u1" initialCell={{ row: 0, col: 0 }} objects={objects} currentRev={() => server.rev} onRev={() => {}} onObjects={take} onOps={o => { ops = o; }} onApi={a => { api = a; }} {...more} />;
}
async function mount(objects: SheetObject[] = [ORDERS], more: Partial<SheetTabPaneProps> = {}) {
  server.workbook = { ...server.workbook, doc: { schema: 2, active_tab: "s1", tabs: [{ key: "s1", name: "Plan", kind: "sheet", objects }] } };
  server.sheetSnapshot ??= EMPTY;
  render(<MemoryRouter><Screen first={objects} more={more} /></MemoryRouter>);
  await waitFor(() => expect(box().querySelector("[data-name='table-row-count']")?.textContent).toMatch(/rows/));
}
const settle = (ms = 30) => act(async () => void (await new Promise(r => setTimeout(r, ms))));
const box = (id = "o1") => document.querySelector<HTMLElement>(`[data-object-id='${id}']`)!;
const scroller = () => document.querySelector<HTMLElement>("[data-name='sheet-tab-grid'] .dvn-scroller")!;
const caption = () => box().querySelector("[data-name='table-caption']")!;
const grip = (name: string) => box().querySelector(`[data-grip='${name}']`)!;
const ghost = () => document.querySelector("[data-name='object-ghost']")?.textContent ?? null;
const sent = () => server.sheetOps.map(o => (o.body as { ops: CellOp[] }).ops);
const refusal = () => document.querySelector("[data-name='object-refusal']")?.textContent ?? null;
const pointer = (type: string, el: Element | Window, x: number, y: number, more: object = {}) =>
  act(() => void fireEvent(el, Object.assign(new MouseEvent(type, { clientX: x, clientY: y, button: 0, buttons: type === "pointerup" ? 0 : 1, bubbles: true, cancelable: true, ...more }), { pointerId: 1, pointerType: "mouse", ...("pointerType" in more ? { pointerType: more.pointerType } : {}) })));
const down = (el: Element, x = 200, y = 75, more: object = {}) => pointer("pointerdown", el, x, y, more);
const move = (x: number, y: number, more: object = {}) => pointer("pointermove", window, x, y, more);
const up = async (x: number, y: number) => {
  pointer("pointerup", window, x, y);
  await settle();
};

describe("dragging the caption", () => {
  it("snaps to whole cells and sends one op, on release", async () => {
    await mount();
    down(caption());
    for (let x = 205; x <= 450; x += 7) move(x, 75);
    move(450, 121);
    expect(ghost()).toBe("D5 · 5 × 3");
    expect(sent()).toEqual([]);
    await up(450, 121);
    expect(sent()).toEqual([[{ op: "object_move", id: "o1", anchor: { r: 4, c: 3 } }]]);
    expect(ghost()).toBeNull();
    expect(box().style.transform).toBe("translate3d(360px, 84px, 0)");
    expect(refusal()).toBeNull();
    // one undo step
    expect(ops!.canUndo).toBe(true);
  });

  it("the grabbed point stays under the pointer, also when the sheet has scrolled meanwhile", async () => {
    await mount();
    down(caption(), 400);
    move(410, 75);
    scroller().scrollTop = 210;
    scroller().scrollLeft = 240;
    move(411, 76);
    expect(ghost()).toBe("D13 · 5 × 3");
    await up(411, 76);
    expect(sent()).toEqual([[{ op: "object_move", id: "o1", anchor: { r: 12, c: 3 } }]]);
  });

  it("a click, and a drag that comes back to where it began, send nothing", async () => {
    await mount();
    down(caption());
    move(202, 76);
    await up(202, 76);
    down(caption());
    move(500, 200);
    move(210, 78);
    await up(210, 78);
    expect(sent()).toEqual([]);
    expect(ghost()).toBeNull();
  });

  it.each([
    ["Escape", () => void fireEvent.keyDown(document.activeElement!, { key: "Escape", keyCode: 27 })],
    ["a lost pointer", () => void fireEvent(window, Object.assign(new Event("pointercancel"), { pointerId: 1 }))],
    ["a release the page did not hear", () => move(500, 200, { buttons: 0 })],
    ["the window losing the focus", () => void fireEvent.blur(window)],
  ])("%s ends it with no change", async (_name, stop) => {
    await mount();
    down(caption());
    move(500, 200);
    expect(ghost()).not.toBeNull();
    act(() => {
      stop();
    });
    expect(ghost()).toBeNull();
    // Escape was the drag's: the focus is still in the table
    expect(box().contains(document.activeElement)).toBe(true);
    await up(500, 200);
    expect(sent()).toEqual([]);
  });

  it("a row put in above it by a reply while it is dragged ends the drag", async () => {
    await mount();
    down(caption());
    move(500, 200);
    act(() => live.set([{ ...ORDERS, anchor: { r: 3, c: 1 } }]));
    expect(ghost()).toBeNull();
    await up(500, 200);
    expect(sent()).toEqual([]);
  });

  it("a finger scrolls: it does not drag", async () => {
    await mount();
    down(caption(), 200, 75, { pointerType: "touch" });
    move(500, 200, { pointerType: "touch" });
    await up(500, 200);
    down(grip("corner"), 526, 171, { pointerType: "touch" });
    move(700, 300, { pointerType: "touch" });
    await up(700, 300);
    expect(sent()).toEqual([]);
  });

  it("a press on the caption's menu button does not drag", async () => {
    await mount();
    down(screen.getByRole("button", { name: "Actions for Orders" }));
    move(500, 200);
    expect(ghost()).toBeNull();
    await up(500, 200);
    expect(sent()).toEqual([]);
  });

  it("near the edge of the view the sheet scrolls along, to cells far outside what was on screen", async () => {
    await mount();
    down(caption());
    move(300, 395);
    await settle(200);
    expect(scroller().scrollTop).toBeGreaterThan(40);
    const row = () => Number(/^[A-Z]+(\d+)/.exec(ghost()!)![1]);
    expect(row()).toBeGreaterThan(18 + Math.floor(40 / 21));
    await up(300, 395);
    const [[op]] = sent() as [[Extract<CellOp, { op: "object_move" }>]];
    // the view ends at row 17: the drop is not held back to it
    expect(op.anchor.r).toBeGreaterThan(18);
  });

  it("with frozen columns: grabbed there and dropped past them, the scrolled cells are the ones it lands on", async () => {
    server.sheetSnapshot = { ...EMPTY, frozen: { rows: 0, columns: 2 } };
    await mount([{ ...ORDERS, anchor: { r: 2, c: 0 }, size: { rows: 5, cols: 1 } }]);
    scroller().scrollLeft = 240;
    down(caption(), 60);
    move(60 + 360, 75);
    expect(ghost()).toBe("F3 · 5 × 1");
    move(60 + 120, 75);
    expect(ghost()).toBe("B3 · 5 × 1");
  });
});

describe("dragging an edge", () => {
  it("resizes by whole rows and columns, one op", async () => {
    await mount();
    down(grip("corner"), 526, 213);
    move(526 + 130, 213 + 40);
    expect(ghost()).toBe("B3 · 7 × 4");
    await up(526 + 130, 213 + 40);
    expect(sent()).toEqual([[{ op: "object_resize", id: "o1", size: { rows: 7, cols: 4 } }]]);
  });
  it("each edge changes its own side", async () => {
    await mount();
    down(grip("right"), 526, 100);
    move(526 - 120, 300);
    expect(ghost()).toBe("B3 · 5 × 2");
    act(() => void fireEvent.keyDown(document.activeElement!, { key: "Escape" }));
    down(grip("bottom"), 300, 213);
    move(700, 213 - 9999);
    expect(ghost()).toBe("B3 · 1 × 3");
  });
  it("only a person who may edit has grips; a filled sheet has none", async () => {
    await mount([ORDERS], { canWrite: false });
    expect(document.querySelector("[data-grip]")).toBeNull();
    down(caption());
    move(500, 200);
    expect(ghost()).toBeNull();
  });
});

describe("a refused drop", () => {
  const overlap = { status: 409, body: { error: "x", code: "object_overlap", details: { index: 0, object: "o2", reason: "Orders would cover Items" } } };
  const drop = async () => {
    down(caption());
    move(500, 200);
    await up(500, 200);
  };
  it("the table is back where it stood, the server's sentence shows, and nothing is kept or sent again", async () => {
    await mount();
    answers = [overlap];
    await drop();
    expect(refusal()).toContain("Orders would cover Items.");
    expect(ghost()).toBeNull();
    expect(box().style.transform).toBe("translate3d(120px, 42px, 0)");
    expect(sent()).toHaveLength(1);
    expect([ops!.canUndo, ops!.settled()]).toEqual([false, true]);
    expect(window.sessionStorage.length).toBe(0);
    // the sheet goes on: the next drop is sent, and takes the message away
    await drop();
    expect(sent()).toHaveLength(2);
    expect(refusal()).toBeNull();
  });
  it("someone else has the edit control: their name, from the control's own sentence, and nothing is sent twice", async () => {
    const refused = vi.fn();
    const gate = { ensure: async () => true, refusal: () => "Lan is editing. Ask to edit first.", blocked: () => false, headers: () => ({}), settle: () => {}, refused } as unknown as SheetTabPaneProps["gate"];
    await mount([ORDERS], { gate });
    answers = [{ status: 409, body: { error: "x", code: "edit_locked", details: { state: {} } } }];
    await drop();
    expect(refusal()).toContain("Lan is editing. Ask to edit first.");
    expect(refused).toHaveBeenCalledWith("edit_locked", expect.anything());
    expect(sent()).toHaveLength(1);
    expect(ops!.canUndo).toBe(false);
  });
  it("control that cannot be had: nothing is sent at all", async () => {
    const gate = { ensure: async () => false, refusal: () => "Lan is editing. Ask to edit first.", blocked: () => false, headers: () => ({}), settle: () => {}, refused: () => {} } as unknown as SheetTabPaneProps["gate"];
    await mount([ORDERS], { gate });
    await drop();
    expect(refusal()).toContain("Lan is editing. Ask to edit first.");
    expect(sent()).toEqual([]);
  });
  it("no answer: it says so and does not send again", async () => {
    await mount();
    answers = ["lost"];
    await drop();
    expect(refusal()).toContain("No answer came back");
    expect(sent()).toHaveLength(1);
  });
  it("the place stays drawn until the answer, and a second drag waits for it", async () => {
    let answer!: () => void;
    holdReply = new Promise(r => (answer = r));
    await mount();
    await drop();
    expect(ghost()).toBe("D9 · 5 × 3");
    down(caption());
    move(700, 300);
    expect(ghost()).toBe("D9 · 5 × 3");
    answer();
    await settle();
    expect(ghost()).toBeNull();
    expect(sent()).toHaveLength(1);
  });
});

describe("Move or resize…", () => {
  const open = async (table = "Orders") => {
    await userEvent.click(screen.getByRole("button", { name: `Actions for ${table}` }));
    await userEvent.click(await screen.findByRole("menuitem", { name: "Move or resize…" }));
    return screen.findByRole("dialog", { name: `Move or resize ${table}` });
  };
  const field = (dialog: HTMLElement, name: string) => within(dialog).getByRole("textbox", { name });
  const type = async (at: HTMLElement, text: string) => {
    await userEvent.clear(at);
    await userEvent.type(at, text);
  };

  it("the cell typed character by character sends the same op as the drag; the focus is in the table after", async () => {
    await mount();
    const dialog = await open();
    expect([field(dialog, "First cell"), field(dialog, "Rows shown"), field(dialog, "Columns shown")].map(x => (x as HTMLInputElement).value)).toEqual(["B3", "5", "3"]);
    await type(field(dialog, "First cell"), "D5");
    await userEvent.keyboard("{Enter}");
    await waitFor(() => expect(sent()).toEqual([[{ op: "object_move", id: "o1", anchor: { r: 4, c: 3 } }]]));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    await waitFor(() => expect(box().contains(document.activeElement)).toBe(true));
  });

  it("C12 and a size go as one change", async () => {
    await mount();
    const dialog = await open();
    await type(field(dialog, "First cell"), "C12");
    await type(field(dialog, "Rows shown"), "12");
    await userEvent.click(within(dialog).getByRole("button", { name: "Apply" }));
    await waitFor(() => expect(sent()).toEqual([[{ op: "object_move", id: "o1", anchor: { r: 11, c: 2 } }, { op: "object_resize", id: "o1", size: { rows: 12, cols: 3 } }]]));
  });

  it.each([["First cell", "C"], ["First cell", "B3:C4"], ["Rows shown", "0"], ["Rows shown", "501"], ["Columns shown", "1.5"], ["Columns shown", ""]])("%s %j cannot be sent, and says what to type", async (name, text) => {
    await mount();
    const dialog = await open();
    await userEvent.clear(field(dialog, name));
    if (text !== "") await userEvent.type(field(dialog, name), text);
    expect(within(dialog).getByRole("button", { name: "Apply" })).toBeDisabled();
    expect(field(dialog, name)).toHaveAccessibleDescription(name === "First cell" ? /Type one cell/ : /from 1 to 500/);
    await userEvent.type(field(dialog, name), "{Enter}");
    expect(sent()).toEqual([]);
  });

  it("nothing changed: it closes and sends nothing", async () => {
    await mount();
    const dialog = await open();
    await userEvent.click(within(dialog).getByRole("button", { name: "Apply" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(sent()).toEqual([]);
  });

  it("a refusal stands in the dialog with what was typed, not over the sheet", async () => {
    await mount();
    answers = [{ status: 400, body: { error: "x", code: "invalid_op", details: { index: 0, reason: "the table does not fit on this sheet" } } }];
    const dialog = await open();
    await type(field(dialog, "First cell"), "Z99");
    await userEvent.keyboard("{Enter}");
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("the table does not fit on this sheet.");
    expect(field(dialog, "First cell")).toHaveValue("Z99");
    expect(refusal()).toBeNull();
    expect(sent()).toHaveLength(1);
  });

  it("from the Data menu: the selected table, or a choice among them", async () => {
    await mount([ORDERS, ITEMS]);
    expect(api!.moveTable!.why()).toBeNull();
    down(caption());
    await up(200, 75);
    act(() => api!.moveTable!.open());
    const dialog = await screen.findByRole("dialog", { name: "Move or resize Orders" });
    expect(within(dialog).getByRole("combobox", { name: "Table" })).toHaveTextContent("Orders");
    await userEvent.keyboard("{Escape}");
    act(() => live.set([]));
    expect(api!.moveTable!.why()).toBe("This sheet has no connected table");
  });

  it("undo takes the move back and redo makes it again", async () => {
    server.sheetOpsInverse = [{ op: "object_move", id: "o1", anchor: { r: 2, c: 1 } }];
    await mount();
    const dialog = await open();
    await type(field(dialog, "First cell"), "D5");
    await userEvent.keyboard("{Enter}");
    await waitFor(() => expect(box().style.transform).toBe("translate3d(360px, 84px, 0)"));
    server.sheetOpsInverse = [{ op: "object_move", id: "o1", anchor: { r: 4, c: 3 } }];
    await act(async () => ops!.undo());
    expect(box().style.transform).toBe("translate3d(120px, 42px, 0)");
    await act(async () => ops!.redo());
    expect(sent().map(o => o[0])).toEqual([{ op: "object_move", id: "o1", anchor: { r: 4, c: 3 } }, { op: "object_move", id: "o1", anchor: { r: 2, c: 1 } }, { op: "object_move", id: "o1", anchor: { r: 4, c: 3 } }]);
  });

  it("redo makes the move again also when the answer to its undo was lost", async () => {
    server.sheetOpsInverse = [{ op: "object_move", id: "o1", anchor: { r: 2, c: 1 } }];
    await mount();
    const dialog = await open();
    await type(field(dialog, "First cell"), "D5");
    await userEvent.keyboard("{Enter}");
    await waitFor(() => expect(sent()).toHaveLength(1));
    await settle();
    // the server had it already: it says so, and not what undoes it
    answers = [{ status: 409, body: { error: "x", code: "version_conflict", details: { current_version: 101, applied: true } } }];
    await act(async () => ops!.undo());
    await settle(100);
    await act(async () => ops!.redo());
    await waitFor(() => expect(sent()).toHaveLength(3));
    expect(sent()[2]).toEqual([{ op: "object_move", id: "o1", anchor: { r: 4, c: 3 } }]);
  });
});
