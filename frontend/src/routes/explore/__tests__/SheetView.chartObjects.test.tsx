import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SheetObject, WorkbookDoc } from "@/api/generated/model";
import type { ChartObjectDoc } from "@/components/sheets/objects/chart/chartOps";
import { FakeObjectsServer, pivot, sheetDoc, table } from "@/components/sheets/grid/__tests__/fakeObjectsServer";
import { menuItem } from "./shellMenu";
import { pass, pick, renderWorkbook, stubLayout, unstubLayout, user } from "./objectsHarness";

/** G5 T7 on the workbook screen: insert a chart from the selection, edit it in the side panel, and run it again when its source changed. */
const h = vi.hoisted(() => ({ perms: new Set<string>() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) => p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some(x => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));
vi.mock("@/components/chart/ChartRenderer", () => ({ ChartRenderer: ({ rows }: { rows: unknown[][] }) => <div data-testid="drawing">{JSON.stringify(rows)}</div> }));

type User = ReturnType<typeof user>;
const ORDERS = table({ anchor: { r: 0, c: 1 }, size: { rows: 5, cols: 3 } });
const ITEMS = table({ id: "o2", name: "Items", anchor: { r: 30, c: 1 }, size: { rows: 4, cols: 3 } });
const params = (dimension: string | null, metric: string | null) => ({
  version: 2,
  spec: { metrics: metric === null ? [] : [metric], dimensions: dimension === null ? [] : [dimension], columns: [], filters: [], orderby: [], row_limit: 10000, rollup_groups: [], temporal_units: {} },
  settings: { ...(dimension === null ? {} : { "cartesian.xAxis": dimension }), ...(metric === null ? {} : { "cartesian.yMetrics": [metric] }) },
});
const chart = (id: string, over: Partial<ChartObjectDoc> = {}, viz: object = {}): ChartObjectDoc =>
  ({ type: "chart", id, name: `Chart ${id}`, anchor: { r: 9, c: 5 }, px: { w: 360, h: 200 }, viz: { source: { tab: "o1" }, viz_type: "bar", filters: [], params: params("status", "sum:order_id"), ...viz }, ...over }) as unknown as ChartObjectDoc;
const RANGE = { range: { tab: "s1", range: { r0: 20, c0: 0, r1: 22, c1: 1 }, headers: true } };

interface Run {
  id: string;
  session: string;
  draft: { viz_type: string; source: object; params: { spec: { dimensions: string[]; metrics: string[]; row_limit: number } } };
}
let server: FakeObjectsServer;
let runs: Run[];
/** Each run waits for the test: how many are out, the most there were, and the way to let one go. */
let held: { out: number; most: number; go: (() => void)[] } | null;
beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  sessionStorage.clear();
  stubLayout();
  runs = [];
  held = null;
  h.perms = new Set(["sheet:read", "sheet:write", "sheet:manage"]);
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  unstubLayout();
});

async function open(doc: WorkbookDoc, cells: object[] = []) {
  server = new FakeObjectsServer(doc);
  if (cells.length > 0) server.sheetSnapshot = { rows: 100, cols: 26, cells, styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, truncated: false, merges: [] } as never;
  const install = server.installFetch.bind(server);
  server.installFetch = stub => {
    install(stub);
    const base = globalThis.fetch;
    stub("fetch", async (input: string, init?: RequestInit) => {
      const run = /\/tabs\/([^/]+)\/viz\/run$/.exec(String(input));
      if (run === null) return base(input, init);
      const body = JSON.parse(init!.body as string) as Omit<Run, "id">;
      runs.push({ id: run[1]!, ...body });
      if (held !== null) {
        const h2 = held;
        h2.most = Math.max(h2.most, ++h2.out);
        await new Promise<void>(r => h2.go.push(r));
        h2.out -= 1;
      }
      const { dimensions, metrics } = body.draft.params.spec;
      const names = dimensions.length + metrics.length > 0 ? [...dimensions, ...metrics] : ["Month", "Total"];
      const answer = { columns: names.map((name, i) => ({ name, type: i === 0 ? "varchar" : "double" })), rows: [[run[1], runs.length]], truncated: false, warnings: [], masked_fields: [], data_as_of: "2026-12-27T00:00:00Z" };
      return new Response(JSON.stringify(answer), { status: 200, headers: { "content-type": "application/json" } });
    });
  };
  renderWorkbook(server);
  await waitFor(() => expect(document.querySelector("[data-name='sheet-tab-grid'] canvas")).not.toBeNull());
  await pass(600);
}
const objects = () => server.workbook.doc.tabs!.flatMap(t => t.objects ?? []);
const now = (id: string) => objects().find(o => o.id === id) as ChartObjectDoc;
const go = async (u: User, address: string) => {
  await u.click(screen.getByRole("textbox", { name: "Name box" }));
  await u.keyboard("{Control>}a{/Control}");
  await u.keyboard(`${address}{Enter}`);
  await pass(100);
};
const press = async (el: Element) => {
  act(() => void fireEvent(el, Object.assign(new MouseEvent("pointerdown", { bubbles: true, cancelable: true, button: 0, buttons: 1 }), { pointerId: 1, pointerType: "mouse" })));
  act(() => void fireEvent(window, Object.assign(new MouseEvent("pointerup", { bubbles: true, button: 0 }), { pointerId: 1, pointerType: "mouse" })));
  await pass(100);
};
const frame = (id: string) => document.querySelector<HTMLElement>(`[data-object-id='${id}'] [data-name='chart-object']`)!;
const selected = (id: string) => frame(id)?.dataset.selected === "true";
const panel = () => screen.queryByRole("complementary", { name: "Chart" });
const title = () => within(panel()!).getByRole("textbox", { name: "Title" });
const updates = () => server.objectOps.filter(o => o.op.op === "object_update").map(o => (o.op as unknown as { object: ChartObjectDoc }).object);
const inserts = () => server.objectOps.flatMap(o => (o.op.op === "object_insert" ? [o.op.object as ChartObjectDoc] : []));
const edit = async (u: User, id: string) => {
  await u.click(screen.getByRole("button", { name: `Actions for Chart ${id}` }));
  await u.click(await screen.findByRole("menuitem", { name: "Edit chart" }));
  await pass(300);
  await waitFor(() => expect(panel()).toBeInTheDocument());
};
const undo = async (u: User) => {
  await u.click(screen.getByRole("button", { name: "Undo" }));
  await pass(1700);
};
const offWhy = async (u: User) => {
  await u.click(screen.getByRole("menuitem", { name: "Insert" }));
  const item = await screen.findByRole("menuitem", { name: /^Chart/ });
  expect(item).toHaveAttribute("aria-disabled", "true");
  const text = document.getElementById(item.getAttribute("aria-describedby")!)!.textContent;
  await u.keyboard("{Escape}");
  return text;
};

describe("Insert > Chart", () => {
  it("from selected cells: their range with headers, right of them, 480 by 300, selected, with its editor open; one Undo takes it away", async () => {
    const u = user();
    await open(sheetDoc([ORDERS]));
    await go(u, "A21:B23");
    await menuItem(u, "Insert", "Chart");
    await pass(300);
    await waitFor(() => expect(inserts()).toHaveLength(1));
    expect(inserts()[0]).toMatchObject({ type: "chart", name: "Chart 1", anchor: { r: 20, c: 2 }, px: { w: 480, h: 300 }, viz: { source: RANGE, viz_type: "bar" } });
    const { id } = inserts()[0]!;
    await waitFor(() => expect(panel()).toBeInTheDocument());
    expect(selected(id)).toBe(true);
    expect(title()).toHaveValue("Chart 1");
    // Without a field there is nothing to draw: it says what to do and asks the engine for nothing but the names of the columns.
    expect(within(frame(id)).getByText("Pick fields in the editor to draw this chart.")).toBeInTheDocument();
    expect(runs.map(r => r.draft.params.spec.row_limit)).toEqual([1]);
    await undo(u);
    await waitFor(() => expect(objects().map(o => o.id)).toEqual(["o1"]));
    await waitFor(() => expect(panel()).not.toBeInTheDocument());
  });

  it("from a selected table: the table; from a cell of a pivot: that pivot", async () => {
    const u = user();
    await open(sheetDoc([ORDERS, pivot()]));
    await pass(600);
    await go(u, "Orders");
    await menuItem(u, "Insert", "Chart");
    await waitFor(() => expect(inserts()).toHaveLength(1));
    expect(inserts()[0]).toMatchObject({ anchor: { r: 0, c: 4 }, viz: { source: { tab: "o1" } } });
    await go(u, "C12");
    await menuItem(u, "Insert", "Chart");
    await waitFor(() => expect(inserts()).toHaveLength(2));
    // The pivot stands on B11:C14.
    expect(inserts()[1]).toMatchObject({ name: "Chart 2", anchor: { r: 10, c: 3 }, viz: { source: { pivot: "p1" } } });
    await waitFor(() => expect(panel()).toBeInTheDocument());
    await waitFor(() => expect(selected(inserts()[1]!.id)).toBe(true));
  });

  it("with nothing to chart it is off and says why: one cell, a selected chart", async () => {
    const u = user();
    await open(sheetDoc([ORDERS, chart("a")]));
    await go(u, "F25");
    expect(await offWhy(u)).toBe("Select a table, a pivot or at least two cells to chart them.");
    await press(frame("a"));
    expect(await offWhy(u)).toBe("Select a table, a pivot or at least two cells to chart them.");
  });

  it("a full sheet says so", async () => {
    const u = user();
    await open(sheetDoc([ORDERS, ...Array.from({ length: 49 }, (_, i) => chart(`x${i}`, { anchor: { r: 9 + i, c: 5 } }))]));
    await go(u, "A21:B23");
    expect(await offWhy(u)).toBe("This sheet already has the most tables, pivots and charts allowed (50).");
  });

  it("on a sheet one table fills it goes to a new sheet: one save, one Undo", async () => {
    const u = user();
    server = new FakeObjectsServer(sheetDoc([table({ anchor: { r: 0, c: 0 }, fill_sheet: true })]));
    renderWorkbook(server);
    await screen.findByText(/rows$/);
    await pass(600);
    await menuItem(u, "Insert", "Chart");
    await pass(1700);
    await waitFor(() => expect(server.puts).toHaveLength(1));
    expect(server.workbook.doc.tabs![1]).toMatchObject({ name: "Chart 1", kind: "sheet", objects: [{ type: "chart", name: "Chart 1", anchor: { r: 1, c: 1 }, px: { w: 480, h: 300 }, viz: { source: { tab: "o1" } } }] });
    await waitFor(() => expect(panel()).toBeInTheDocument());
    await undo(u);
    await waitFor(() => expect(server.workbook.doc.tabs).toHaveLength(1));
  });

  it("is not there for a reader", async () => {
    h.perms = new Set(["sheet:read"]);
    await open(sheetDoc([ORDERS, chart("a")]));
    await press(frame("a"));
    fireEvent.keyDown(frame("a"), { key: "F10", shiftKey: true });
    expect((await screen.findAllByRole("menuitem")).map(i => i.textContent)).toEqual(["Show data"]);
    fireEvent.keyDown(screen.getByRole("menu"), { key: "Escape" });
    await pass(100);
    fireEvent.keyDown(frame("a"), { key: "Enter" });
    fireEvent.doubleClick(frame("a"));
    await pass(200);
    expect(panel()).not.toBeInTheDocument();
  });

  const phoneScreen = () =>
    vi.stubGlobal("matchMedia", (query: string) => {
      const max = Number(/max-width: (\d+)px/.exec(query)?.[1] ?? 0);
      return { matches: max >= 390, media: query, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {} };
    });

  it("on a phone a writer has the editor, from the chart's menu, and nothing to drag it by", async () => {
    phoneScreen();
    const u = user();
    await open(sheetDoc([ORDERS, chart("a")]));
    await press(frame("a"));
    await pass(200);
    expect(document.querySelector("[data-grip]")).toBeNull();
    fireEvent.keyDown(frame("a"), { key: "F10", shiftKey: true });
    await u.click(await screen.findByRole("menuitem", { name: "Edit chart" }));
    await waitFor(() => expect(panel()).toBeInTheDocument());
  });

  it("on a phone a writer inserts a chart, and its editor opens", async () => {
    phoneScreen();
    const u = user();
    await open(sheetDoc([ORDERS]));
    await go(u, "A21:B23");
    await menuItem(u, "Insert", "Chart");
    await pass(1700);
    await waitFor(() => expect(panel()).toBeInTheDocument());
  });

  it("a refused insert says why and opens nothing", async () => {
    const u = user();
    await open(sheetDoc([ORDERS]));
    await go(u, "A21:B23");
    server.onOps = () => ({ status: 409, body: { error: "The chart needs a free cell.", code: "object_overlap", details: { index: 0, reason: "The chart needs a free cell." } } });
    await menuItem(u, "Insert", "Chart");
    expect(await screen.findByText("The chart needs a free cell.")).toBeInTheDocument();
    expect(panel()).not.toBeInTheDocument();
  });
});

describe("the runs of the open workbook", () => {
  it("are at most three at once, also with the editor of a range chart reading its columns, which goes first", async () => {
    const u = user();
    const own = Array.from({ length: 6 }, (_, i) => chart(`r${i}`, { anchor: { r: i, c: i } }, { source: RANGE, params: params("Month", null) }));
    held = { out: 0, most: 0, go: [] };
    await open(sheetDoc(own));
    await waitFor(() => expect(runs).toHaveLength(3));
    await edit(u, "r5");
    await pass(300);
    expect(held.out).toBe(3);
    const headers = () => runs.filter(r => r.draft.params.spec.row_limit === 1).length;
    expect(headers()).toBe(0);
    for (let i = 0; i < 2; i++) await act(async () => held!.go.shift()!());
    await pass(100);
    await waitFor(() => expect(headers()).toBe(1));
    for (let i = 0; i < 20 && held.go.length > 0; i++) {
      await act(async () => held!.go.shift()!());
      await pass(20);
    }
    expect(new Set(runs.map(r => r.id)).size).toBe(6);
    expect(held.most).toBe(3);
  });
});

describe("the Name box", () => {
  it("goes to a chart by its name, on another sheet too, with the keys on it, and has it in its list", async () => {
    const u = user();
    const doc = sheetDoc([ORDERS, chart("a")]);
    doc.tabs = [...doc.tabs!, { key: "s2", name: "Other", kind: "sheet", objects: [chart("b", { name: "Far one" })] }];
    await open(doc);
    await go(u, "chart a");
    await pass(300);
    expect(selected("a")).toBe(true);
    expect(document.activeElement).toBe(frame("a"));
    expect(screen.getByRole("textbox", { name: "Name box" })).toHaveValue("Chart a");
    await u.click(screen.getByRole("button", { name: "Go to table, chart or tab" }));
    expect(within(await screen.findByRole("group", { name: "Charts" })).getAllByRole("menuitem").map(i => i.textContent)).toEqual(["Chart a", "Far one"]);
    await u.click(screen.getByRole("menuitem", { name: "Far one" }));
    await pass(600);
    await waitFor(() => expect(frame("b")).not.toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(frame("b")));
    expect(selected("b")).toBe(true);
  });
});

describe("the editor follows the selection", () => {
  const two = () => sheetDoc([ORDERS, chart("a"), chart("b", { anchor: { r: 9, c: 1 } })]);

  it("selecting another chart switches it, a cell closes it; selecting alone does not open it", async () => {
    const u = user();
    await open(two());
    await press(frame("a"));
    expect(panel()).not.toBeInTheDocument();
    await edit(u, "a");
    expect(title()).toHaveValue("Chart a");
    await press(frame("b"));
    expect(title()).toHaveValue("Chart b");
    await go(u, "A25");
    await waitFor(() => expect(panel()).not.toBeInTheDocument());
  });

  it("a double click opens it, and Enter on a selected chart does", async () => {
    await open(two());
    fireEvent.doubleClick(frame("a"));
    await waitFor(() => expect(title()).toHaveValue("Chart a"));
    await press(frame("b"));
    fireEvent.keyDown(frame("b"), { key: "Enter" });
    await waitFor(() => expect(title()).toHaveValue("Chart b"));
  });

  it("a title being typed when another chart is selected stays with its own chart", async () => {
    const u = user();
    await open(two());
    await edit(u, "a");
    await u.type(title(), " 2026");
    await press(frame("b"));
    expect(title()).toHaveValue("Chart b");
    // Typed in the other one before the first is saved: each has its own change.
    await u.type(title(), "!");
    await pass(1000);
    expect([now("a").name, now("b").name]).toEqual(["Chart a 2026", "Chart b!"]);
  });

  it("closes when someone else deletes the chart, and what was typed goes nowhere", async () => {
    const u = user();
    await open(two());
    await edit(u, "a");
    await u.click(title());
    const s1 = server.workbook.doc.tabs![0]!;
    server.onOps = () => {
      server.onOps = null;
      server.workbook = { ...server.workbook, doc: { ...server.workbook.doc, tabs: [{ ...s1, objects: s1.objects!.filter((o: SheetObject) => o.id !== "a") }] } };
      return { status: 409, body: { error: "The workbook changed", code: "version_conflict", details: { current_version: server.rev, applied: false } } };
    };
    await u.keyboard("!");
    await pass(3000);
    await pass(1500);
    await waitFor(() => expect(panel()).not.toBeInTheDocument());
    expect(now("a")).toBeUndefined();
    expect(now("b").name).toBe("Chart b");
  });
});

describe("changes in the editor", () => {
  it("a typed title is one save after 400 ms and one undo step; it is on the chart before that", async () => {
    const u = user();
    await open(sheetDoc([ORDERS, chart("a")]));
    await edit(u, "a");
    await u.type(title(), " 2026");
    expect(updates()).toHaveLength(0);
    expect(within(frame("a")).getByText("Chart a 2026")).toBeInTheDocument();
    await pass(500);
    expect(updates().map(o => o.name)).toEqual(["Chart a 2026"]);
    await pass(1500);
    expect(updates()).toHaveLength(1);
    await undo(u);
    await waitFor(() => expect(now("a").name).toBe("Chart a"));
    await waitFor(() => expect(title()).toHaveValue("Chart a"));
  });

  it("a blank title is not saved, says why, and the old one is back when the field is left", async () => {
    const u = user();
    await open(sheetDoc([ORDERS, chart("a")]));
    await edit(u, "a");
    await u.clear(title());
    expect(within(panel()!).getByRole("alert")).toHaveTextContent("Type a title for the chart.");
    await u.tab();
    expect(title()).toHaveValue("Chart a");
    await pass(1000);
    expect(updates()).toEqual([]);
  });

  it("the drawing uses a new chart type before it is saved, and the save does not run it again", async () => {
    const u = user();
    await open(sheetDoc([ORDERS, chart("a")]));
    await edit(u, "a");
    const before = runs.length;
    await u.click(within(panel()!).getByRole("button", { name: "Chart type: Bar" }));
    await u.click(await screen.findByRole("option", { name: /^Line/ }));
    await pass(50);
    await waitFor(() => expect(runs.length).toBe(before + 1));
    expect(runs.at(-1)!.draft.viz_type).toBe("line");
    // The editor has it too, before the document does.
    expect(within(panel()!).getByRole("button", { name: "Chart type: Line" })).toBeInTheDocument();
    expect(updates()).toEqual([]);
    await pass(1500);
    expect(updates().map(o => o.viz.viz_type)).toEqual(["line"]);
    expect(runs).toHaveLength(before + 1);
  });

  it("a refused change is taken back and says why", async () => {
    const u = user();
    await open(sheetDoc([ORDERS, chart("a")]));
    await edit(u, "a");
    server.onOps = () => ({ status: 400, body: { error: "This name is too long.", code: "invalid_input" } });
    await u.type(title(), "x");
    await pass(600);
    expect(await within(panel()!).findByRole("alert")).toBeInTheDocument();
    expect(within(frame("a")).getByText("Chart a")).toBeInTheDocument();
  });
});

describe("another source", () => {
  it("keeps the fields it still has and names those it took out", async () => {
    const u = user();
    await open(sheetDoc([ORDERS, pivot({ anchor: { r: 40, c: 1 } }), chart("a", {}, { params: params("note", "sum:order_id") }), chart("b", { anchor: { r: 9, c: 1 } })]));
    await edit(u, "a");
    await pick(u, "Chart source", "Pivot 1");
    await pass(1500);
    expect(updates()).toHaveLength(1);
    const { viz } = updates()[0]!;
    expect(viz.source).toEqual({ pivot: "p1" });
    expect(viz.params).toMatchObject({ spec: { dimensions: [], metrics: ["sum:order_id"] } });
    expect(within(panel()!).getByText(/is not in Pivot 1, so it was taken out of the chart\./)).toBeInTheDocument();
    // It is said of this chart only.
    await press(frame("b"));
    expect(title()).toHaveValue("Chart b");
    expect(within(panel()!).queryByText(/taken out/)).toBeNull();
  });

  it("with every field there nothing is lost and nothing is said", async () => {
    const u = user();
    await open(sheetDoc([ORDERS, ITEMS, chart("a")]));
    await edit(u, "a");
    await pick(u, "Chart source", "Items");
    await pass(1500);
    expect(updates().map(o => o.viz)).toEqual([{ ...chart("a").viz, source: { tab: "o2" } }]);
    expect(within(panel()!).queryByText(/taken out/)).toBeNull();
  });
});

describe("runs again when its source changed", () => {
  it("Data > Refresh: the charts of this sheet's tables, not one that reads another sheet", async () => {
    const u = user();
    const doc = sheetDoc([ORDERS, chart("a"), chart("b", { anchor: { r: 9, c: 1 } }, { source: { tab: "o9" } })]);
    doc.tabs = [...doc.tabs!, { key: "s2", name: "Other", kind: "sheet", objects: [table({ id: "o9", name: "Far" })] }];
    await open(doc);
    await waitFor(() => expect(new Set(runs.map(r => r.id))).toEqual(new Set(["a", "b"])));
    const before = runs.length;
    await menuItem(u, "Data", "Refresh");
    await pass(1500);
    expect(runs.slice(before).map(r => r.id)).toEqual(["a"]);
  });

  it("an edit inside its range, 500 ms after the last one, once; an edit outside it does not", async () => {
    const u = user();
    await open(sheetDoc([chart("a", {}, { source: RANGE, params: params("Month", null) })]));
    await waitFor(() => expect(runs.length).toBeGreaterThan(0));
    const before = runs.length;
    let n = 0;
    server.onOps = (_call, ops) => {
      const op = ops[0] as { op: string; r: number; c: number; input: string };
      if (op.op !== "set") return null;
      server.rev += 1;
      n += 1;
      return { status: 200, headers: { etag: `"${server.rev}"` }, body: { rev: server.rev, version: server.workbook.version, changed: [{ r: op.r, c: op.c, i: op.input, v: { t: "n", v: op.input }, f: null, s: 0 }], styles: [], inverse: [{ op: "set", r: op.r, c: op.c, input: "" }], rows: 100, cols: 26, reload: false } };
    };
    const type = async (address: string, text: string) => {
      await go(u, address);
      await u.keyboard(`${text}{Enter}`);
      await pass(100);
    };
    await type("H40", "7");
    await pass(1500);
    expect([n, runs.length]).toEqual([1, before]);
    await type("B22", "7");
    await type("B23", "8");
    expect(runs).toHaveLength(before);
    await pass(1500);
    expect([n, runs.length]).toEqual([3, before + 1]);
  });
});

describe("a chart over typed cells", () => {
  const typed = (rows: (string | number)[][]) => rows.flatMap((row, r) => row.map((v, c) => ({ r: 20 + r, c, i: String(v), f: null, s: 0, v: typeof v === "number" ? { t: "n" as const, v: String(v) } : { t: "s" as const, v } })));

  it("starts with the first text column and the first number column picked, and one Undo still takes it away", async () => {
    const u = user();
    await open(sheetDoc([ORDERS]), typed([["Month", "Total"], ["January", 5], ["February", 7]]));
    await go(u, "A21:B23");
    await menuItem(u, "Insert", "Chart");
    await pass(300);
    await waitFor(() => expect(inserts()).toHaveLength(1));
    const { spec } = (inserts()[0]!.viz.params as unknown as ReturnType<typeof params>);
    expect([spec.dimensions, spec.metrics, spec.orderby]).toEqual([["Month"], ["sum:Total"], []]);
    await undo(u);
    await waitFor(() => expect(objects().map(o => o.id)).toEqual(["o1"]));
  });

  it("a saved one is run without the sort the editor had added, so the cells keep their order", async () => {
    const stored = params("Month", "sum:Total");
    stored.spec.orderby = [{ field: "Month", desc: false }] as never;
    await open(sheetDoc([ORDERS, chart("c1", {}, { source: RANGE, params: stored })]));
    await waitFor(() => expect(runs.some(r => r.id === "c1" && r.draft.params.spec.row_limit === 10000)).toBe(true));
    expect((runs.find(r => r.draft.params.spec.row_limit === 10000)!.draft.params.spec as unknown as { orderby: unknown[] }).orderby).toEqual([]);
  });
});
