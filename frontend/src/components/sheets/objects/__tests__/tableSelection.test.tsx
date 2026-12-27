import { act, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SheetObject } from "@/api/generated/model";
import type { CellOp } from "../../grid/sheet/types";
import { FUNCTIONS } from "../../formula/fixtures";
import { SheetTabPane } from "../../grid/sheet/SheetTabPane";
import type { SheetGridApi } from "../../shell/gridApi";

/** One thing is selected at a time: cells of the sheet, or a table over them. The toolbar and the keys act on that one. */
const api = vi.hoisted(() => ({ open: vi.fn(), window: vi.fn(), post: vi.fn() }));
vi.mock("@/api/generated/sheets/sheets", async load => ({ ...(await load<object>()), sheetsOpenTab: api.open, sheetsReadWindow: api.window }));
vi.mock("@/api/client", async load => ({ ...(await load<object>()), apiFetch: api.post }));

const TABLE: SheetObject = { type: "table", id: "o1", name: "Orders", anchor: { r: 2, c: 1 }, size: { rows: 5, cols: 2 }, source: { type: "sql", database_id: "db1", sql: "SELECT 1" } };
const snapshot = { rows: 100, cols: 26, cells: [], styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, merges: [], truncated: false };

let sent: CellOp[][] = [];
let grid: SheetGridApi | null = null;
let rev = 3;
beforeEach(() => {
  sent = [];
  grid = null;
  rev = 3;
  window.sessionStorage.clear();
  // The table's own open is left waiting: its caption and frame are what is pressed here.
  api.open.mockReset().mockImplementation((_ws: string, _id: string, tab: string) => (tab === "t1" ? Promise.resolve({ status: 200, data: { session: "s1", warnings: [], sheet: snapshot, objects: [] } }) : new Promise(() => {})));
  api.post.mockReset().mockImplementation(async (_path: string, init: { body: string }) => {
    const { ops } = JSON.parse(init.body) as { ops: CellOp[] };
    sent.push(ops);
    rev += 1;
    return { json: async () => ({ rev, version: rev, changed: [], styles: [], inverse: [{ op: "set", r: 0, c: 0, input: "" }], rows: 100, cols: 26, reload: false }) };
  });
  vi.stubGlobal("ResizeObserver", class {
    constructor(private readonly cb: ResizeObserverCallback) {}
    observe(target: Element) {
      this.cb([{ target, contentRect: { width: 900, height: 400 } } as ResizeObserverEntry], this as unknown as ResizeObserver);
    }
    unobserve() {}
    disconnect() {}
  });
  HTMLElement.prototype.getBoundingClientRect = () => ({ x: 0, y: 0, left: 0, top: 0, right: 900, bottom: 400, width: 900, height: 400, toJSON: () => ({}) }) as DOMRect;
  Object.defineProperties(HTMLElement.prototype, { clientWidth: { configurable: true, value: 900 }, clientHeight: { configurable: true, value: 400 } });
  Element.prototype.scrollTo = vi.fn() as unknown as typeof Element.prototype.scrollTo;
});
afterEach(async () => {
  await act(async () => void (await new Promise(r => setTimeout(r, 20))));
  vi.unstubAllGlobals();
  for (const side of ["clientWidth", "clientHeight"]) Reflect.deleteProperty(HTMLElement.prototype, side);
});

const settle = () => act(async () => void (await new Promise(r => setTimeout(r, 40))));
const table = () => document.querySelector<HTMLElement>("[data-object-id='o1'] [data-name='table-object']")!;
const canvas = () => document.querySelector<HTMLElement>("canvas[data-testid='data-grid-canvas']")!;
async function mount() {
  render(
    <MemoryRouter>
      <SheetTabPane ws="ws" workbookId="wb1" tab="t1" mode="light" canWrite functions={FUNCTIONS} user="u1" initialCell={{ row: 20, col: 1 }} objects={[TABLE]} currentRev={() => rev} onRev={r => { rev = r; }} onApi={a => { grid = a; }} />
    </MemoryRouter>,
  );
  await vi.waitFor(() => expect(table()).not.toBeNull());
}
const pressTable = async () => {
  fireEvent.pointerDown(table());
  act(() => table().focus());
  await settle();
};

describe("a table is selected over the sheet's cells", () => {
  it("no write of the toolbar or the menus reaches the cells hidden under it, and they are told what is selected", async () => {
    await mount();
    expect(grid!.object ?? null).toBeNull();
    await pressTable();
    expect(grid!.object).toEqual({ type: "table", id: "o1", name: "Orders" });
    act(() => {
      grid!.format({ b: true });
      grid!.clear("all");
      grid!.borders("all", { style: "thin", color: "#000000" });
      grid!.merge("all");
      grid!.unmerge();
      grid!.armPaint(false);
    });
    await settle();
    expect(sent).toEqual([]);
    expect(grid!.paint).toBe("off");
  });

  it("the sheet takes the focus: its cells are the selection again, and Bold formats them", async () => {
    await mount();
    await pressTable();
    act(() => canvas().focus());
    await settle();
    expect(grid!.object ?? null).toBeNull();
    act(() => grid!.format({ b: true }));
    await settle();
    expect(sent).toEqual([[{ op: "format", range: { r0: 20, c0: 1, r1: 20, c1: 1 }, style: { b: true } }]]);
  });

  it("a jump with the name box selects the cell, not the table", async () => {
    await mount();
    await pressTable();
    await userEvent.type(screen.getByRole("textbox", { name: "Name box" }), "{Control>}a{/Control}H9{Enter}");
    await settle();
    expect(grid!.object ?? null).toBeNull();
    act(() => grid!.format({ b: true }));
    await settle();
    expect(sent).toEqual([[{ op: "format", range: { r0: 8, c0: 7, r1: 8, c1: 7 }, style: { b: true } }]]);
  });

  it.each([["Ctrl+Z", { key: "z" }, 2], ["Ctrl+Shift+Z after it", { key: "Z", shiftKey: true }, 3], ["Ctrl+Y after it", { key: "y" }, 3]])("%s in the table undoes or redoes the workbook's last change", async (_name, key, times) => {
    await mount();
    act(() => grid!.format({ b: true }));
    await settle();
    await pressTable();
    const press = (k: object) => fireEvent.keyDown(table(), { ctrlKey: true, ...k });
    press({ key: "z" });
    await settle();
    if (times === 3) press(key);
    await settle();
    expect(sent).toHaveLength(times);
    expect(sent[1]).toEqual([{ op: "set", r: 0, c: 0, input: "" }]);
  });
});
