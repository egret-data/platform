import { act, fireEvent, render, waitFor } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ObjectHeader, SheetCell, SheetObject } from "@/api/generated/model";
import { link } from "../../extract/__tests__/fixtures";
import { FUNCTIONS } from "../../formula/fixtures";
import type { SheetCellSource } from "../../grid/sheet/SheetCellSource";
import { SheetTabPane, type SheetTabPaneProps } from "../../grid/sheet/SheetTabPane";
import type { ApplyOpsResponse, CellOp, ExtractOp } from "../../grid/sheet/types";
import type { SheetOps } from "../../grid/sheet/useSheetOps";
import type { SheetGridApi } from "../../shell/gridApi";
import { applied, header, num, PENDING, PIVOT, placedCells, snap } from "../pivot/__tests__/pivotFixtures";

/** A table, a pivot and a block that was extracted, on one sheet: what each of them must know of the others. */
const api = vi.hoisted(() => ({ open: vi.fn(), read: vi.fn(), run: vi.fn(), post: vi.fn() }));
vi.mock("@/api/generated/sheets/sheets", async load => ({ ...(await load<object>()), sheetsOpenTab: api.open, sheetsReadCells: api.read, sheetsRunPivots: api.run }));
vi.mock("@/api/client", async load => ({ ...(await load<object>()), apiFetch: api.post }));

const TABLE: SheetObject = { type: "table", id: "o1", name: "Orders", anchor: { r: 6, c: 1 }, size: { rows: 5, cols: 2 }, source: { type: "sql", database_id: "db1", sql: "SELECT 1" } };
const BOTH = [TABLE, PIVOT];
const EXTRACT: ExtractOp = { op: "extract", object: "o1", source_session: "s", review: "rv1", at: { r: 9, c: 5 }, header: true, link: true, skip_columns: [], accept_unknown: [] };

let grid: SheetGridApi | null = null;
let ops: SheetOps | null = null;
let source: SheetCellSource | null = null;
let rev = 3;
let sent: CellOp[][] = [];
let reply: Partial<ApplyOpsResponse> = {};
let runs: ((cells: SheetCell[]) => void)[] = [];
beforeEach(() => {
  grid = null;
  ops = null;
  source = null;
  rev = 3;
  sent = [];
  reply = {};
  runs = [];
  window.sessionStorage.clear();
  api.read.mockReset().mockResolvedValue({ data: { cells: [] } });
  api.run.mockReset().mockImplementation(() => new Promise(answer => runs.push(cells => answer({ status: 200, data: { sheet: snap(cells), objects: [header()] } }))));
  api.post.mockReset().mockImplementation(async (_path: string, init: { body: string }) => {
    sent.push((JSON.parse(init.body) as { ops: CellOp[] }).ops);
    rev += 1;
    return { json: async () => applied(rev, reply) };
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
const box = (id: string) => document.querySelector<HTMLElement>(`[data-object-id='${id}']`)!;
const canvas = () => document.querySelector<HTMLElement>("canvas[data-testid='data-grid-canvas']")!;
const selected = () => grid!.object?.type ?? "cells";

async function mount({ pivot = header(), pending = false }: { pivot?: ObjectHeader; pending?: boolean } = {}, more: Partial<SheetTabPaneProps> = {}) {
  // The table's own open is left waiting: its caption and frame are what is pressed here.
  api.open.mockReset().mockImplementation((_ws: string, _id: string, tab: string) => (tab === "t1" ? Promise.resolve({ status: 200, data: { session: "s1", warnings: [], sheet: { ...snap(pending ? [] : placedCells()), extracts: [link({ range: { r0: 0, c0: 5, r1: 3, c1: 6 } }), link({ id: "x2", range: { r0: 6, c0: 1, r1: 6, c1: 1 } })] }, objects: [pivot], ...(pending ? { pivots_pending: true } : {}) } }) : new Promise(() => {})));
  const element = (props: Partial<SheetTabPaneProps>) => (
    <MemoryRouter>
      <SheetTabPane ws="ws" workbookId="wb1" tab="t1" mode="light" canWrite canExport functions={FUNCTIONS} user="u1" initialCell={{ row: 1, col: 5 }} objects={BOTH} workbookPivots currentRev={() => rev} onRev={r => { rev = r; }} onApi={a => { grid = a; }} onOps={o => { ops = o; }} onSource={s => { source = s; }} {...more} {...props} />
    </MemoryRouter>
  );
  const view = render(element({}));
  await waitFor(() => expect(box("o1")).not.toBeNull());
  await settle();
  return (props: Partial<SheetTabPaneProps>) => act(async () => view.rerender(element(props)));
}
const press = async (id: "o1" | "p1") => {
  const at = id === "o1" ? box(id).querySelector<HTMLElement>("[data-name='table-object']")! : box(id).querySelector<HTMLElement>("[data-edge]")!;
  fireEvent.pointerDown(at);
  if (id === "o1") act(() => at.focus());
  await settle();
};

describe("one selection for cells, table and pivot", () => {
  it("a press on one takes it from the other, and the toolbar writes to cells only", async () => {
    await mount();
    expect(selected()).toBe("cells");
    await press("p1");
    expect(selected()).toBe("pivot");
    await press("o1");
    expect(selected()).toBe("table");
    act(() => grid!.format({ b: true }));
    expect(sent).toEqual([]);
    act(() => canvas().focus());
    await settle();
    expect(selected()).toBe("cells");
    act(() => grid!.format({ b: true }));
    await settle();
    expect(sent).toHaveLength(1);
  });

  it.each(["o1", "p1"] as const)("a jump to a cell, such as a comment's, takes it from %s", async id => {
    const update = await mount();
    await press(id);
    expect(selected()).not.toBe("cells");
    await update({ jumpRequest: { seq: 1, r0: 4, c0: 6, r1: 4, c1: 6 } });
    await settle();
    expect(selected()).toBe("cells");
    act(() => grid!.format({ b: true }));
    await settle();
    expect(sent.flat()).toMatchObject([{ op: "format", range: { r0: 4, c0: 6 } }]);
  });

  it("a jump that shows a table leaves the table selected", async () => {
    const update = await mount();
    await press("o1");
    await update({ jumpRequest: { seq: 1, r0: 6, c0: 1, r1: 6, c1: 1, object: "o1" } });
    await settle();
    expect(selected()).toBe("table");
  });

  it("a table that was exploded is not selected any more: the cursor is where it began and a linked block there can be updated, also after an undo", async () => {
    const update = await mount();
    await press("o1");
    expect(grid!.extract!.onLink()).toBe(false);
    await update({ objects: [PIVOT] });
    expect(selected()).toBe("cells");
    expect(grid!.extract!.onLink()).toBe(true);
    await update({ objects: BOTH });
    expect(selected()).toBe("cells");
  });
});

describe("an extract beside a pivot", () => {
  it("a pivot run that was on its way does not put back the cells of before the extract", async () => {
    await mount({ pivot: header(PENDING), pending: true });
    expect(runs).toHaveLength(1);
    reply = { changed: [num(9, 5, "77")] };
    await act(async () => void (await ops!.once(EXTRACT)));
    expect(source!.display(9, 5)).toBe("77");
    await act(async () => runs[0]!(placedCells()));
    await settle();
    expect(source!.display(9, 5)).toBe("77");
    expect(runs).toHaveLength(2);
    await act(async () => runs[1]!([...placedCells(), num(9, 5, "77")]));
    await settle();
    expect(source!.display(9, 5)).toBe("77");
    expect(source!.display(2, 2)).toBe("111");
  });

  it("a pivot that reads the extracted cells is calculated again", async () => {
    await mount();
    expect(runs).toHaveLength(0);
    reply = { headers: [header(PENDING)], pivots_pending: true };
    await act(async () => void (await ops!.once(EXTRACT)));
    await settle();
    expect(runs).toHaveLength(1);
  });

  it("only the table has the menu with Extract and Explode", async () => {
    await mount();
    expect(box("o1").querySelector("[aria-label='Actions for Orders']")).not.toBeNull();
    expect(box("p1").querySelector("[aria-haspopup='menu']")).toBeNull();
  });
});
