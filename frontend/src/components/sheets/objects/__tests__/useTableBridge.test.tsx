import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SheetObject } from "@/api/generated/model";
import { FUNCTIONS } from "../../formula/fixtures";
import { COLUMNS, FakeSheetsServer, WORKBOOK, WS } from "../../grid/__tests__/fakeSheetsServer";
import { SheetTabPane, type SheetTabPaneProps } from "../../grid/sheet/SheetTabPane";
import type { CellOp } from "../../grid/sheet/types";
import type { SheetGridApi } from "../../shell/gridApi";
import { hostCanvas } from "../hostCanvas";

/** The keys, the clipboard and a formula's references through a sheet and the table over it: the real sheet, the real grids. */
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
interface Grid {
  gridSelection: { current?: { cell: [number, number]; range: { x: number; y: number; width: number; height: number } } };
  onGridSelectionChange: (s: object) => void;
}
const grid = (which: "sheet" | "table") => h.grids.get(which) as unknown as Grid;
/** `row,col` of the selected cell. */
const cellOf = (which: "sheet" | "table") => {
  const c = grid(which)?.gridSelection.current?.cell;
  return c === undefined ? null : `${c[1]},${c[0]}`;
};
const rangeOf = () => {
  const { x, y, width, height } = grid("sheet").gridSelection.current!.range;
  return [y, x, y + height - 1, x + width - 1];
};

const source = { type: "table" as const, database_id: "db1", catalog: "iceberg", schema: "sales", table: "orders" };
/** At B3: caption row 2, header row 3, data rows 4 to 8, columns 1 to 3. */
const ORDERS: SheetObject = { type: "table", id: "o1", name: "Orders", anchor: { r: 2, c: 1 }, size: { rows: 5, cols: 3 }, source };
const EMPTY = { rows: 100, cols: 26, cells: [], styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, truncated: false, merges: [] };

let server: FakeSheetsServer;
let api: SheetGridApi | null = null;
let show: (objects: SheetObject[], tab?: string) => void;
beforeEach(() => {
  h.grids.clear();
  api = null;
  window.sessionStorage.clear();
  window.localStorage.clear();
  server = new FakeSheetsServer();
  // As many columns as the table has on the sheet.
  server.columns = COLUMNS.slice(0, 3);
  server.installFetch(vi.stubGlobal);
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
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  for (const side of ["clientWidth", "clientHeight"]) Reflect.deleteProperty(HTMLElement.prototype, side);
});

const settle = (ms = 30) => act(async () => void (await new Promise(r => setTimeout(r, ms))));
const box = (id = "o1") => document.querySelector<HTMLElement>(`[data-object-id='${id}']`)!;
const table = (id = "o1") => box(id).querySelector<HTMLElement>("[data-name='table-object']")!;
const sheetCanvas = () => hostCanvas(document.querySelector("[data-name='sheet-tab-grid']"))!;
const notice = () => document.querySelector("[data-name='pivot-notice']")!.textContent;
const copyNote = () => document.querySelector("[data-name='sheet-clipboard-notice']")?.textContent ?? "";
const ops = () => server.sheetOps.flatMap(o => (o.body as { ops: CellOp[] }).ops);
const CODES: Record<string, number> = { ArrowLeft: 37, ArrowUp: 38, ArrowRight: 39, ArrowDown: 40, Enter: 13, Escape: 27, Tab: 9, Delete: 46, Backspace: 8, F2: 113 };
/** A key on whatever has the focus, as the browser sends it. */
const press = async (key: string, more: object = {}) => {
  const event = { key, keyCode: CODES[key] ?? key.toUpperCase().charCodeAt(0), ...more };
  fireEvent.keyDown(document.activeElement!, event);
  await settle(5);
};
const inTable = (id = "o1") => box(id).contains(document.activeElement);

async function mount(at: [number, number], objects: SheetObject[] = [ORDERS], more: Partial<SheetTabPaneProps> = {}) {
  server.workbook = { ...server.workbook, doc: { schema: 2, active_tab: "s1", tabs: [{ key: "s1", name: "Plan", kind: "sheet", objects }] } };
  server.sheetSnapshot ??= EMPTY;
  const element = (now: SheetObject[], tab = "s1") => (
    <MemoryRouter>
      <SheetTabPane key={tab} ws={WS} workbookId={WORKBOOK} tab={tab} mode="light" canWrite functions={FUNCTIONS} user="u1" initialCell={{ row: at[0], col: at[1] }} objects={now} currentRev={() => server.rev} onRev={() => {}} onApi={a => { api = a; }} {...more} />
    </MemoryRouter>
  );
  const view = render(element(objects));
  show = (now, tab) => view.rerender(element(now, tab));
  await waitFor(() => expect(sheetCanvas()).not.toBeNull());
  for (const o of objects) await waitFor(() => expect(box(o.id).querySelector("[data-name='table-row-count']")?.textContent).toMatch(/rows/));
  await waitFor(() => expect(h.grids.has("table")).toBe(true));
  act(() => sheetCanvas().focus());
  await settle();
}

describe("the keys walk through the sheet and the table", () => {
  it.each([
    ["ArrowDown", [1, 2], "0,1", "ArrowUp", "1,2"],
    ["ArrowRight", [6, 0], "2,0", "ArrowLeft", "6,0"],
    ["ArrowLeft", [6, 4], "2,2", "ArrowRight", "6,4"],
  ] as const)("%s from beside it goes in at the nearest cell, and the way back leads out again", async (into, at, cell, out, back) => {
    await mount([...at]);
    await press(into);
    expect(inTable()).toBe(true);
    expect(cellOf("table")).toBe(cell);
    expect(api!.object).toEqual({ type: "table", id: "o1", name: "Orders" });
    await press(out);
    expect(document.activeElement).toBe(sheetCanvas());
    expect(cellOf("sheet")).toBe(back);
    expect(cellOf("table")).toBeNull();
    expect(api!.object ?? null).toBeNull();
  });

  it("↑ from below goes in at the last row on screen", async () => {
    await mount([9, 3]);
    await press("ArrowUp");
    expect(cellOf("table")).toBe("4,2");
    await press("ArrowUp");
    expect(cellOf("table")).toBe("3,2");
  });

  it("Enter moves down and stops at the source's last row; Tab and Shift+Tab leave to the sides", async () => {
    server.total = 3;
    await mount([1, 1]);
    await press("ArrowDown");
    for (const at of ["1,0", "2,0", "2,0"]) {
      await press("Enter");
      expect(cellOf("table")).toBe(at);
    }
    await press("ArrowDown");
    expect([inTable(), cellOf("table")]).toEqual([true, "2,0"]);
    await press("Tab");
    expect([inTable(), cellOf("sheet")]).toEqual([false, "6,4"]);
    await press("ArrowLeft");
    await press("Tab", { shiftKey: true });
    expect(cellOf("sheet")).toBe("6,0");
  });

  it("the next key belongs to where the cursor went, with no pause between them", async () => {
    await mount([1, 1]);
    act(() => {
      fireEvent.keyDown(document.activeElement!, { key: "ArrowDown", keyCode: 40 });
      fireEvent.keyDown(document.activeElement!, { key: "x", keyCode: 88 });
    });
    await settle();
    expect(screen.queryByRole("textbox", { name: "Formula" })).toBeNull();
    expect(notice()).toBe("Table cells are read-only.");
  });

  it("typing after Escape edits the cell below the table", async () => {
    await mount([1, 1]);
    await press("ArrowDown");
    const heard: string[] = [];
    const listen = (e: KeyboardEvent) => void (table().contains(e.target as Node) && heard.push(e.key));
    window.addEventListener("keydown", listen, true);
    await press("Escape");
    expect(heard).toEqual(["Escape"]);
    await userEvent.keyboard("abc{Enter}");
    await waitFor(() => expect(ops()).toEqual([{ op: "set", r: 9, c: 1, input: "abc" }]));
    window.removeEventListener("keydown", listen, true);
    expect(heard).toEqual(["Escape"]);
  });

  it("Enter after typing above the table saves the text and goes in", async () => {
    await mount([1, 1]);
    await userEvent.keyboard("abc{Enter}");
    await waitFor(() => expect(ops()).toEqual([{ op: "set", r: 1, c: 1, input: "abc" }]));
    expect([inTable(), cellOf("table")]).toEqual([true, "0,0"]);
  });

  it("the keys work the same from the cell inside the canvas that a browser gives the focus to", async () => {
    await mount([1, 1]);
    await press("ArrowDown");
    const cell = document.createElement("td");
    cell.tabIndex = -1;
    table().querySelector("canvas")!.append(cell);
    act(() => cell.focus());
    await press("Escape");
    expect([inTable(), cellOf("sheet")]).toEqual([false, "9,1"]);
  });

  it("two tables side by side: → goes from one into the other, on the same line", async () => {
    await mount([5, 0], [ORDERS, { ...ORDERS, id: "o2", name: "Items", anchor: { r: 2, c: 4 } }]);
    await press("ArrowRight");
    for (let i = 0; i < 3; i++) await press("ArrowRight");
    expect([inTable("o1"), inTable("o2")]).toEqual([false, true]);
    expect(api!.object).toEqual({ type: "table", id: "o2", name: "Items" });
  });

  it("a merged cell beside the table is reached and left as one cell", async () => {
    server.sheetSnapshot = { ...EMPTY, merges: [{ r0: 5, c0: 4, r1: 7, c1: 5 }] };
    await mount([6, 0]);
    await press("ArrowRight");
    await press("Tab");
    expect(cellOf("sheet")).toBe("5,4");
    await press("ArrowLeft");
    expect(cellOf("table")).toBe("1,2");
  });

  it("a cell under the table named in the name box is selected; Enter then goes into the table", async () => {
    await mount([0, 0]);
    await userEvent.type(screen.getByRole("textbox", { name: "Name box" }), "{Control>}a{/Control}C6{Enter}");
    await settle();
    expect([inTable(), cellOf("sheet")]).toEqual([false, "5,2"]);
    await press("Enter");
    expect([inTable(), cellOf("table")]).toEqual([true, "1,1"]);
  });

  it("the menu of a row number beside a table that begins in column A stays open, and the keys stay in the sheet", async () => {
    await mount([0, 5], [{ ...ORDERS, anchor: { r: 2, c: 0 } } as SheetObject]);
    const g = h.grids.get("sheet") as unknown as Grid & { onCellContextMenu: (at: [number, number], e: object) => void };
    act(() => {
      g.onCellContextMenu([-1, 4], { preventDefault: () => {}, bounds: { x: 0, y: 100, width: 40, height: 20 } });
      // What the grid does next by itself.
      g.onGridSelectionChange({ ...g.gridSelection, current: { cell: [0, 4], range: { x: 0, y: 4, width: 1, height: 1 }, rangeStack: [] } } as never);
    });
    await settle();
    expect(screen.getByRole("menuitem", { name: "Insert 1 row above" })).toBeInTheDocument();
    expect([inTable(), cellOf("sheet"), api!.object ?? null]).toEqual([false, "0,5", null]);
    await userEvent.click(screen.getByRole("menuitem", { name: "Insert 1 row above" }));
    await waitFor(() => expect(ops()).toEqual([{ op: "insert_rows", at: 4, count: 1 }]));
    // The next step of the cursor is one again.
    act(() => g.onGridSelectionChange({ ...g.gridSelection, current: { cell: [5, 1], range: { x: 5, y: 1, width: 1, height: 1 }, rangeStack: [] } } as never));
    expect(cellOf("sheet")).toBe("1,5");
  });

  it("a reader walks the same way", async () => {
    await mount([1, 1], [ORDERS], { canWrite: false });
    await press("ArrowDown");
    expect(inTable()).toBe(true);
    await press("Escape");
    expect(cellOf("sheet")).toBe("9,1");
  });

  it("Ctrl+↓ in the sheet stops before the table; in the table it asks the server for the last row, Ctrl+↑ for the first", async () => {
    await mount([0, 1]);
    await press("ArrowDown", { ctrlKey: true });
    expect([inTable(), cellOf("sheet")]).toEqual([false, "1,1"]);
    await press("ArrowDown");
    await press("ArrowDown", { ctrlKey: true });
    await waitFor(() => expect(cellOf("table")).toBe("999,0"));
    expect(server.edges).toMatchObject([{ column: "order_id", from_row: 0, dir: "down" }]);
    await press("ArrowUp", { ctrlKey: true });
    await waitFor(() => expect(cellOf("table")).toBe("0,0"));
  });

  it("an answer of Ctrl+↓ that comes after the person left does not take the focus back", async () => {
    await mount([1, 1]);
    await press("ArrowDown");
    fireEvent.keyDown(document.activeElement!, { key: "ArrowDown", keyCode: 40, ctrlKey: true });
    // a press on the sheet, which no key of the table's tells of
    act(() => sheetCanvas().focus());
    await waitFor(() => expect(server.edges).toHaveLength(1));
    await settle(80);
    expect([inTable(), api!.object ?? null]).toEqual([false, null]);
  });

  it("a refused Ctrl+↓ says why and stays", async () => {
    server.onEdge = () => ({ status: 400, body: { error: "x", code: "unsupported_engine" } });
    await mount([1, 1]);
    await press("ArrowDown");
    await press("ArrowDown", { ctrlKey: true });
    await waitFor(() => expect(notice()).toMatch(/works on Trino sources only/));
    expect(cellOf("table")).toBe("0,0");
  });

  it("a drag and Shift+arrow that begin outside stop at its edge; the whole sheet may cross it", async () => {
    await mount([0, 1]);
    const { CompactSelection } = await import("@glide-grid");
    const drag = (x: number, y: number, width: number, height: number, cell: [number, number] = [1, 0]) =>
      act(() => grid("sheet").onGridSelectionChange({ columns: CompactSelection.empty(), rows: CompactSelection.empty(), current: { cell, range: { x, y, width, height }, rangeStack: [] } }));
    drag(1, 0, 1, 12);
    expect(rangeOf()).toEqual([0, 1, 1, 1]);
    await press("ArrowDown", { ctrlKey: true, shiftKey: true });
    expect(rangeOf()).toEqual([0, 1, 1, 1]);
    drag(0, 0, 26, 100, [0, 0]);
    expect(rangeOf()).toEqual([0, 0, 99, 25]);
  });
});

describe("the table's cells are not written", () => {
  it.each(["x", "=", "Delete", "Backspace", "F2"])("%s writes nothing and says why", async key => {
    await mount([1, 1]);
    await press("ArrowDown");
    await press(key);
    expect(notice()).toBe("Table cells are read-only.");
    await settle();
    expect(ops()).toEqual([]);
    expect(screen.queryByRole("textbox", { name: "Formula" })).toBeNull();
    // the line goes with the next step
    await press("ArrowDown");
    expect(notice()).toBe("");
  });

  it.each([["fill down", "d"], ["fill right", "r"]])("%s too, and the browser does not take the key", async (_n, key) => {
    await mount([1, 1]);
    await press("ArrowDown");
    expect(fireEvent.keyDown(document.activeElement!, { key, ctrlKey: true })).toBe(false);
    await settle();
    expect(notice()).toBe("Table cells are read-only.");
    expect(ops()).toEqual([]);
  });

  it.each(["paste", "cut"])("a %s too; in the sheet it is the sheet's", async kind => {
    await mount([1, 1]);
    await press("ArrowDown");
    const clip = () => Object.assign(new Event(kind, { bubbles: true, cancelable: true }), { clipboardData: { getData: () => "z", setData: () => {} } });
    act(() => void document.activeElement!.dispatchEvent(clip()));
    await settle();
    expect(notice()).toBe("Table cells are read-only.");
    expect(ops()).toEqual([]);
    await press("Escape");
    act(() => void document.activeElement!.dispatchEvent(clip()));
    await settle();
    expect(notice()).toBe("");
    if (kind === "paste") await waitFor(() => expect(ops()).toMatchObject([{ op: "set_range", r: 9, c: 1 }]));
  });

  describe("an edit of the sheet that would reach under the table", () => {
    const WHY = 'That would overlap the table "Orders" (B3:D9). Move the table or pick another place.';
    const named = async (address: string) => {
      await userEvent.type(screen.getByRole("textbox", { name: "Name box" }), `{Control>}a{/Control}${address}{Enter}`);
      await settle();
    };
    const clip = (kind: "copy" | "cut" | "paste", data: Record<string, string>) =>
      act(() => void document.activeElement!.dispatchEvent(Object.assign(new Event(kind, { bubbles: true, cancelable: true }), { clipboardData: { getData: (t: string) => data[t] ?? "", setData: (t: string, v: string) => (data[t] = v) } })));
    /** The next edit, clear of the table, is saved: nothing stands in its way. */
    const goesOn = async () => {
      await named("A20");
      await press("Delete");
      await waitFor(() => expect(ops()).toEqual([{ op: "clear", range: { r0: 19, c0: 0, r1: 19, c1: 0 }, what: "contents" }]));
      expect(screen.queryByText(/changed by someone else/)).toBeNull();
    };

    it("a value typed on a cell under it: no editor opens, the bar names the table, and it says why", async () => {
      await mount([0, 0]);
      await named("C6");
      expect(document.querySelector("[data-name='sheet-formula-bar']")).toHaveTextContent('Under the table "Orders"');
      await press("x");
      expect(notice()).toBe(WHY);
      expect(screen.queryByRole("textbox", { name: "Formula" })).toBeNull();
      await goesOn();
    });

    it("a paste beside it that runs into it; one with a gap over it goes", async () => {
      await mount([4, 0]);
      clip("paste", { "text/plain": "a\tb\tc" });
      await settle();
      expect(notice()).toBe(WHY);
      expect(ops()).toEqual([]);
      clip("paste", { "text/plain": "a\t\t\t\te" });
      await waitFor(() => expect(ops()).toMatchObject([{ op: "set_range", r: 4, c: 0 }]));
    });

    it("a paste on another sheet, at an address the table has on this one, goes", async () => {
      await mount([0, 0]);
      const doc = server.workbook.doc as unknown as { tabs: object[] };
      doc.tabs.push({ key: "s2", name: "Notes", kind: "sheet" });
      h.grids.delete("sheet");
      show([], "s2");
      await waitFor(() => expect(h.grids.has("sheet")).toBe(true));
      act(() => sheetCanvas().focus());
      await named("C6");
      clip("paste", { "text/plain": "a" });
      await waitFor(() => expect(ops()).toMatchObject([{ op: "set_range", r: 5, c: 2 }]));
      expect(notice()).toBe("");
      expect(server.sheetOps.at(-1)!.tab).toBe("s2");
    });

    it("cut and paste onto it: the cut stays to be pasted elsewhere", async () => {
      await mount([0, 0]);
      const data: Record<string, string> = {};
      clip("cut", data);
      await named("C6");
      clip("paste", data);
      await settle();
      expect(notice()).toBe(WHY);
      expect(ops()).toEqual([]);
      await named("F1");
      clip("paste", data);
      await waitFor(() => expect(ops()).toMatchObject([{ op: "move", dst: { r: 0, c: 5 } }]));
    });

    it("a fill dragged into it: said although the grid takes in the new cells, and nothing is filled", async () => {
      await mount([1, 1]);
      const at = (y: number, height: number) => ({ x: 1, y, width: 1, height });
      act(() => {
        const g = h.grids.get("sheet") as unknown as { onFillPattern: (e: object) => void } & Grid;
        g.onFillPattern({ patternSource: at(1, 1), fillDestination: at(1, 5), preventDefault: () => {} });
        g.onGridSelectionChange({ ...g.gridSelection, current: { ...g.gridSelection.current, range: at(0, 2) } });
      });
      await settle();
      expect(notice()).toBe(WHY);
      expect(ops()).toEqual([]);
    });

    it("the reason goes with the next step, also when that key comes at once", async () => {
      await mount([4, 0]);
      // Both in one turn of the page, as on a busy machine.
      const data = { getData: (t: string) => (t === "text/plain" ? "a\tb" : ""), setData: () => {} };
      act(() => void document.activeElement!.dispatchEvent(Object.assign(new Event("paste", { bubbles: true, cancelable: true }), { clipboardData: data })));
      expect(notice()).toBe(WHY);
      fireEvent.keyDown(document.activeElement!, { key: "ArrowUp", keyCode: 38 });
      await settle();
      expect(cellOf("sheet")).toBe("3,0");
      expect(notice()).toBe("");
    });

    it("Bold and Delete on a cell nobody can see are not sent; over more than the table they are", async () => {
      await mount([0, 0]);
      await named("C6");
      act(() => api!.format({ b: true }));
      expect(notice()).toBe(WHY);
      await press("Delete");
      expect(ops()).toEqual([]);
      await named("A1:F12");
      act(() => api!.format({ b: true }));
      await waitFor(() => expect(ops()).toMatchObject([{ op: "format", range: { r0: 0, c0: 0, r1: 11, c1: 5 } }]));
    });
  });

  it("a word being composed is left to the input method", async () => {
    await mount([1, 1]);
    await press("ArrowDown");
    await press("Enter", { isComposing: true });
    fireEvent.keyDown(document.activeElement!, { key: "a", keyCode: 229 });
    await settle();
    expect([cellOf("table"), notice()]).toEqual(["0,0", ""]);
  });

  it("Ctrl+Z and Ctrl+Y in the table are the sheet's", async () => {
    server.sheetOpsInverse = [{ op: "set", r: 1, c: 1, input: "" }];
    await mount([1, 1]);
    await userEvent.keyboard("abc{Enter}");
    await waitFor(() => expect(ops()).toHaveLength(1));
    await settle();
    expect(inTable()).toBe(true);
    await press("z", { ctrlKey: true });
    await waitFor(() => expect(ops()).toHaveLength(2));
    await settle();
    await press("y", { ctrlKey: true });
    await waitFor(() => expect(ops()).toHaveLength(3));
    expect(inTable()).toBe(true);
  });
});

describe("a table that goes away, and what is heard", () => {
  it("deleted while it has the focus: the keys go on at the cell it began on", async () => {
    await mount([1, 1]);
    await press("ArrowDown");
    act(() => show([]));
    await settle();
    expect(document.activeElement).toBe(sheetCanvas());
    expect(cellOf("sheet")).toBe("2,1");
  });

  it("deleted while the focus is in a field elsewhere: the field keeps it", async () => {
    await mount([1, 1]);
    await press("ArrowDown");
    const field = screen.getByRole("textbox", { name: "Name box" });
    act(() => field.focus());
    act(() => show([]));
    await settle();
    expect(document.activeElement).toBe(field);
  });

  it("a screen reader hears which table and which cell", async () => {
    await mount([1, 1]);
    await press("ArrowDown");
    await settle(200);
    expect(box().querySelector("[data-name='table-cell-live']")).toHaveTextContent(/^Table Orders, order_id, row 1, 1234567890/);
    await press("Escape");
    await settle(200);
    expect(box().querySelector("[data-name='table-cell-live']")).toHaveTextContent("");
  });

  it("after a jump to a row that is not read yet, its value is heard once it is there", async () => {
    await mount([1, 1]);
    await press("ArrowDown");
    await press("ArrowDown", { ctrlKey: true });
    const heard = () => box().querySelector("[data-name='table-cell-live']")!.textContent;
    await waitFor(() => expect(heard()).toMatch(/^Table Orders, order_id, row 1,000, \d/));
  });

  it("a table may stand before the sheet's canvas in the page: the sheet's is still the sheet's", () => {
    const area = document.createElement("div");
    area.innerHTML = `<div data-object-id="o1"><canvas tabindex="0"></canvas></div><canvas tabindex="0" id="host"></canvas>`;
    expect(hostCanvas(area)?.id).toBe("host");
  });

  it("the sheet can be told to go into a table by its id; one that is not here is not", async () => {
    await mount([1, 1]);
    act(() => void expect(api!.enterTable!("o1", { row: 3, col: 2 })).toBe(true));
    await settle();
    expect([inTable(), cellOf("table")]).toEqual([true, "3,2"]);
    expect(api!.enterTable!("gone")).toBe(false);
  });
});

describe("copy", () => {
  function copy() {
    const out: Record<string, string> = {};
    const event = Object.assign(new Event("copy", { bubbles: true, cancelable: true }), { clipboardData: { setData: (type: string, text: string) => (out[type] = text), getData: () => "" } });
    act(() => void document.activeElement!.dispatchEvent(event));
    return out;
  }
  const select = async (which: "sheet" | "table", x: number, y: number, width: number, height: number) => {
    const { CompactSelection } = await import("@glide-grid");
    act(() => grid(which).onGridSelectionChange({ columns: CompactSelection.empty(), rows: CompactSelection.empty(), current: { cell: [x, y], range: { x, y, width, height }, rangeStack: [] } }));
  };

  it("in the table: its cells as they are shown, marked as data of that table", async () => {
    server.columns = server.columns.map(c => (c.id === "status" ? { ...c, masked: true } : c));
    await mount([1, 1], [{ ...ORDERS, columns: [{ id: "status", label: "State" }] } as SheetObject]);
    await press("ArrowDown");
    await select("table", 0, 0, 2, 2);
    const out = copy();
    const shown = (h.grids.get("table")!.getCellContent as (at: [number, number]) => { displayData: string });
    expect(out["text/plain"]!.trimEnd().split(/\r?\n/)[0]!.split("\t")[1]).toBe(shown([1, 0]).displayData);
    expect(out["text/plain"]!.trimEnd().split(/\r?\n/)).toHaveLength(2);
    expect(out["text/html"]).toMatch(/o1/);
    expect(copyNote()).toBe("");
  });

  it("Cut and Copy of the Edit menu do nothing for the cells under a selected table, and work again after it", async () => {
    const run = vi.fn(() => true);
    Object.defineProperty(document, "execCommand", { configurable: true, value: run });
    try {
      await mount([1, 1]);
      await press("ArrowDown");
      expect(api!.object).toEqual({ type: "table", id: "o1", name: "Orders" });
      act(() => {
        api!.exec("cut");
        api!.exec("copy");
      });
      expect(run).not.toHaveBeenCalled();
      expect(inTable()).toBe(true);
      await press("Escape");
      act(() => api!.exec("copy"));
      expect(run.mock.calls).toEqual([["copy"]]);
      expect(ops()).toEqual([]);
    } finally {
      Reflect.deleteProperty(document, "execCommand");
    }
  });

  it("a table that is not selected answers no Ctrl+C, wherever its own selection stands", async () => {
    await mount([1, 1]);
    await press("ArrowDown");
    await select("table", 0, 0, 2, 2);
    await press("Escape");
    // The focus alone comes back to the table; the sheet's cells are still what is selected.
    act(() => document.querySelector<HTMLElement>("[data-object-id='o1'] canvas")!.focus());
    expect(api!.object).toBeNull();
    expect(copy()).toEqual({});
  });

  it("in the table, over the limit: nothing is read or copied, and it says so", async () => {
    server.total = 200_000;
    await mount([1, 1]);
    await press("ArrowDown");
    const before = server.requests.filter(r => r.path.endsWith("/window")).length;
    await select("table", 0, 0, 1, 100_001);
    expect(copy()).toEqual({});
    expect(notice()).toBe("This selection has 100,001 cells. Copy takes up to 100,000: select fewer cells.");
    expect(server.requests.filter(r => r.path.endsWith("/window")).length).toBe(before);
  });

  it("across the table: the cells around it, nothing in its place, and a line that names it", async () => {
    const cell = (r: number, c: number, v: string) => ({ r, c, i: v, v: { t: "s", v }, f: null, s: 0 });
    server.sheetSnapshot = { ...EMPTY, rows: 12, cols: 5, cells: [cell(1, 0, "a"), cell(2, 0, "b"), cell(3, 2, "under"), cell(9, 4, "z")] };
    await mount([0, 0]);
    await select("sheet", 0, 0, 5, 12);
    const out = copy();
    expect(out["text/plain"]).toContain("a");
    expect(out["text/plain"]).toContain("z");
    expect(out["text/plain"]).not.toContain("under");
    expect(copyNote()).toContain('Table "Orders" was not copied. Select inside it to copy its rows.');
  });
});

describe("a formula points at a table", () => {
  /** A press at this place of the window, as the browser sends it. */
  const click = (el: Element, x: number, y: number) =>
    act(() => {
      const at = { clientX: x, clientY: y, button: 0, bubbles: true, cancelable: true };
      const kept: boolean[] = [];
      for (const type of ["pointerdown", "mousedown", "pointerup", "mouseup", "click"]) kept.push(!fireEvent(el, new MouseEvent(type, at)));
      // Not prevented, a press takes the focus.
      if (!kept[1]) (el.closest<HTMLElement>("[tabindex]") ?? document.body).focus();
    });
  const canvas = () => table().querySelector("canvas")!;
  const editor = () => screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Formula" });
  const HEADER = 10;
  const DATA = 60;

  it("clicking a table header while editing a cell inserts Orders[…]; a second one replaces it; the label is not the name", async () => {
    await mount([0, 0], [{ ...ORDERS, columns: [{ id: "status", label: "State" }] } as SheetObject]);
    await userEvent.keyboard("=SUM(");
    click(canvas(), 10, HEADER);
    await waitFor(() => expect(editor()).toHaveValue("=SUM(Orders[order_id]"));
    expect(document.activeElement).toBe(editor());
    click(canvas(), 130, HEADER);
    await waitFor(() => expect(editor()).toHaveValue("=SUM(Orders[status]"));
    expect(document.activeElement).toBe(editor());
    expect(api!.object ?? null).toBeNull();
    await userEvent.keyboard("){Enter}");
    await waitFor(() => expect(ops()).toEqual([{ op: "set", r: 0, c: 0, input: "=SUM(Orders[status])" }]));
  });

  it("a click on a data cell inserts nothing and does not end the edit", async () => {
    await mount([0, 0]);
    await userEvent.keyboard("=SUM(");
    click(canvas(), 10, DATA);
    await settle();
    expect(editor()).toHaveValue("=SUM(");
    expect(document.activeElement).toBe(editor());
    expect(ops()).toEqual([]);
    await userEvent.keyboard("A2)");
    expect(editor()).toHaveValue("=SUM(A2)");
  });

  it("a header where no reference may go leaves the text; a name with a quote or a bracket is escaped", async () => {
    server.columns = server.columns.map(c => (c.id === "order_id" ? { ...c, title: "it's [net]" } : c));
    await mount([0, 0], [{ ...ORDERS, name: "Open orders" }]);
    await userEvent.keyboard("=12");
    click(canvas(), 10, HEADER);
    await settle();
    expect(editor()).toHaveValue("=12");
    await userEvent.keyboard("+");
    click(canvas(), 10, HEADER);
    await waitFor(() => expect(editor()).toHaveValue("=12+'Open orders'[it''s '[net']]"));
  });

  it("the formula bar takes the reference too", async () => {
    await mount([0, 0]);
    const bar = screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Formula bar" });
    await userEvent.click(bar);
    await userEvent.keyboard("=SUM(");
    click(canvas(), 10, HEADER);
    await waitFor(() => expect(screen.getByRole("textbox", { name: "Formula bar" })).toHaveValue("=SUM(Orders[order_id]"));
    expect(ops()).toEqual([]);
  });

  it("with nothing being typed a click is the table's own", async () => {
    await mount([0, 0]);
    click(canvas(), 10, DATA);
    await settle();
    expect(inTable()).toBe(true);
    expect(api!.object).toEqual({ type: "table", id: "o1", name: "Orders" });
  });
});
