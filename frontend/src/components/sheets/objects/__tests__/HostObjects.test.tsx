import { act, render, within } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ObjectHeader, SheetObject } from "@/api/generated/model";
import { FakeSheetsServer, WORKBOOK, WS } from "../../grid/__tests__/fakeSheetsServer";
import { HostObjects, type HostGeometry } from "../HostObjects";
import { SheetTables } from "../SheetTables";

const SQL = { type: "sql" as const, database_id: "db1", sql: "SELECT 1" };
const table = (id: string, r: number, over: object = {}): SheetObject => ({ type: "table", id, name: id, anchor: { r, c: 1 }, size: { rows: 4, cols: 2 }, source: SQL, ...over });
const chart: SheetObject = { type: "chart", id: "c1", name: "c1", anchor: { r: 1, c: 0 }, px: { w: 301, h: 200 }, viz: {} as never };

let frame: HTMLElement;
let server: FakeSheetsServer;
beforeEach(() => {
  server = new FakeSheetsServer();
  server.installFetch(vi.stubGlobal);
  frame = document.createElement("div");
  const scroller = document.createElement("div");
  scroller.className = "dvn-scroller";
  Object.defineProperties(scroller, { clientWidth: { value: 800 }, clientHeight: { value: 400 }, scrollLeft: { value: 0, writable: true }, scrollTop: { value: 0, writable: true } });
  frame.append(scroller);
  document.body.append(frame);
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
});
afterEach(() => {
  frame.remove();
  vi.unstubAllGlobals();
});

/** The host as the grid draws it at a zoom: columns and `rowHeight` scaled, the rest at 100 %. */
const host = (zoom: number): HostGeometry => ({
  frame: { current: frame },
  columns: [100, 71, 90, 80].map(w => ({ width: Math.round(w * zoom) })),
  rowCount: 1000,
  defaultRowHeight: 21,
  sizedRows: { "1": 33 },
  rowHeight: r => Math.round((r === 1 ? 33 : 21) * zoom),
  frozenCols: 0,
  marker: 46,
  header: 24,
  zoom,
});
const node = (id: string) => document.querySelector<HTMLElement>(`[data-object-id="${id}"]`);

describe("HostObjects at the viewer's zoom", () => {
  it.each([0.5, 1, 2])("%s: a box lies on the cells the grid draws, and a chart's pixels are scaled", zoom => {
    render(<HostObjects {...host(zoom)} objects={[table("o1", 3), chart]} selectedId={null} onSelect={() => {}} renderObject={() => null} />);
    const px = (n: number) => Math.round(n * zoom);
    const rows = (n: number) => n * px(21);
    expect(node("o1")!.style.transform).toBe(`translate3d(${px(100)}px, ${rows(2) + px(33)}px, 0)`);
    expect([node("o1")!.style.width, node("o1")!.style.height]).toEqual([`${px(71) + px(90)}px`, `${rows(6)}px`]);
    expect([node("c1")!.style.width, node("c1")!.style.height]).toEqual([`${px(301)}px`, `${px(200)}px`]);
    const pane = node("o1")!.parentElement!;
    expect([pane.style.left, pane.style.top]).toEqual([`${px(46)}px`, `${px(24)}px`]);
  });
});

describe("SheetTables", () => {
  const show = (objects: SheetObject[], headers: ObjectHeader[] = []) => render(<MemoryRouter><SheetTables host={host(1)} ws={WS} workbookId={WORKBOOK} objects={objects} headers={headers} mode="light" canWrite selectedId={null} onSelect={() => {}} /></MemoryRouter>);
  const opened = () => server.requests.filter(r => r.path.endsWith("/open")).map(r => r.path.split("/").at(-2));
  const settle = () => act(async () => void (await new Promise(r => setTimeout(r, 20))));

  it("a source is opened only once its table comes near the view", async () => {
    show([table("near", 3), table("far", 600)]);
    await settle();
    expect(opened()).toEqual(["near"]);
    const scroller = frame.querySelector<HTMLElement>(".dvn-scroller")!;
    scroller.scrollTop = 600 * 21;
    act(() => void scroller.dispatchEvent(new Event("scroll")));
    await settle();
    expect(opened()).toEqual(["near", "far"]);
  });

  it("each table gets what the sheet's open said of it: a refused one is not opened and says so, the other is read", async () => {
    const said = (id: string, over: Partial<ObjectHeader> = {}): ObjectHeader => ({ id, type: "table", name: id, anchor: { r: 3, c: 1 }, footprint: null, columns: [], data_as_of: null, pinned: false, px: null, fill_sheet: false, viz_type: null, ...over });
    show([table("ok", 3), table("refused", 9)], [said("ok"), said("refused", { error: "source_forbidden" })]);
    await settle();
    expect(within(node("refused")!).getByRole("alert")).toHaveTextContent("You do not have access to");
    expect(within(node("ok")!).queryByRole("alert")).toBeNull();
    expect(opened()).toEqual(["ok"]);
  });

  it("draws tables only: not one that fills its sheet, not a chart", async () => {
    show([table("o1", 3), table("o2", 0, { fill_sheet: true }), chart]);
    await settle();
    expect([node("o1") !== null, node("o2"), node("c1")]).toEqual([true, null, null]);
    expect(opened()).toEqual(["o1"]);
  });
});
