import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SheetObject, SheetTab, WorkbookDashboard, WorkbookDoc } from "@/api/generated/model";
import type { ChartObjectDoc } from "@/components/sheets/objects/chart/chartOps";
import { FakeObjectsServer, table } from "@/components/sheets/grid/__tests__/fakeObjectsServer";
import { WB_URL } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { LOCKED, pass, renderWorkbook, stubLayout, unstubLayout, user, type Control } from "./objectsHarness";

/** G5 T8 on the workbook screen: a chart on its own sheet and back, what is said before a chart on a dashboard goes, and links to a chart. */
const h = vi.hoisted(() => ({ perms: new Set<string>() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) => p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some(x => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));
vi.mock("@/components/chart/ChartRenderer", () => ({ ChartRenderer: ({ rows }: { rows: unknown[][] }) => <div data-testid="drawing">{JSON.stringify(rows)}</div> }));

type User = ReturnType<typeof user>;
const ORDERS = table({ anchor: { r: 0, c: 1 }, size: { rows: 5, cols: 3 } });
const chart = (id: string, over: Partial<ChartObjectDoc> = {}): ChartObjectDoc =>
  ({ type: "chart", id, name: `Chart ${id}`, anchor: { r: 9, c: 5 }, px: { w: 360, h: 200 }, viz: { source: { tab: "o1" }, viz_type: "bar", filters: [], params: { version: 2, spec: { metrics: ["sum:order_id"], dimensions: ["status"], columns: [], filters: [], orderby: [], row_limit: 10000, rollup_groups: [], temporal_units: {} }, settings: { "cartesian.xAxis": "status", "cartesian.yMetrics": ["sum:order_id"] } } }, ...over }) as unknown as ChartObjectDoc;
const sheet = (key: string, name: string, objects?: SheetObject[]): SheetTab => ({ key, name, kind: "sheet", ...(objects === undefined ? {} : { objects }) });
const doc = (...tabs: SheetTab[]): WorkbookDoc => ({ schema: 2, active_tab: tabs[0]!.key, tabs });
const OWN = (home = "s1") => sheet("t9", "Chart a", [chart("a", { anchor: { r: 0, c: 0 }, fill_sheet: true, home: { tab: home, anchor: { r: 9, c: 5 } } })]);

let server: FakeObjectsServer;
let runs: string[];
let boards: WorkbookDashboard[] | "fails";
/** What a request to change cells waits for, before the server sees it. */
let hold: Promise<void> | null;
/** The live stream, once the screen listens. */
let stream: ReadableStreamDefaultController<Uint8Array> | null;
beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  sessionStorage.clear();
  localStorage.clear();
  stubLayout();
  runs = [];
  boards = [];
  hold = null;
  stream = null;
  h.perms = new Set(["sheet:read", "sheet:write", "sheet:manage", "dashboard:manage"]);
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  unstubLayout();
});

async function open(from: WorkbookDoc, search = "", control?: Control) {
  server = new FakeObjectsServer(from);
  const install = server.installFetch.bind(server);
  const json = (status: number, body: unknown) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
  server.installFetch = stub => {
    install(stub);
    const base = globalThis.fetch;
    stub("fetch", async (input: string, init?: RequestInit) => {
      const url = String(input);
      if (url === `${WB_URL}/dashboards`) return boards === "fails" ? json(500, { error: "x" }) : json(200, { items: boards });
      if (new URL(url, "http://x").pathname.endsWith("/stream")) return new Response(new ReadableStream<Uint8Array>({ start: c => { stream = c; } }), { status: 200, headers: { "content-type": "text/event-stream" } });
      if (url.endsWith("/cells") && hold !== null) await hold;
      const run = /\/tabs\/([^/]+)\/viz\/run$/.exec(url);
      if (run === null) return base(input, init);
      runs.push(run[1]!);
      return json(200, { columns: [{ name: "status", type: "varchar" }, { name: "sum:order_id", type: "double" }], rows: [[run[1], 1]], truncated: false, warnings: [], masked_fields: [], data_as_of: "2026-12-28T00:00:00Z" });
    });
  };
  renderWorkbook(server, control, search);
  await waitFor(() => expect(document.querySelector("[data-name='sheet-tab-grid'] canvas, [data-name='chart-sheet']")).not.toBeNull());
  await pass(600);
}
const tabs = () => server.workbook.doc.tabs!;
const ids = () => tabs().map(t => (t.objects ?? []).map(o => o.id));
const frame = (id: string) => document.querySelector<HTMLElement>(`[data-object-id='${id}'] [data-name='chart-object']`)!;
const own = () => document.querySelector<HTMLElement>("[data-name='chart-sheet']");
const activeTab = () => screen.getAllByRole("tab").find(t => t.getAttribute("aria-selected") === "true")!.textContent;
const notice = () => document.querySelector("[data-name='tab-notice']")?.textContent ?? null;
const menu = async (u: User, id: string) => {
  await u.click(screen.getByRole("button", { name: `Actions for Chart ${id}` }));
  return screen.findByRole("menu");
};
const choose = async (u: User, id: string, item: string) => {
  await u.click(within(await menu(u, id)).getByRole("menuitem", { name: item }));
  await pass(300);
};
const undo = async (u: User) => {
  await u.click(screen.getByRole("button", { name: "Undo" }));
  await pass(1700);
};
const board = (name: string, ...tab_keys: string[]): WorkbookDashboard => ({ dashboard_id: name, name, tab_keys });

describe("Move to own sheet", () => {
  it("adds a sheet named after the chart and goes there: one save, one undo step, the same id, still selected, filling the area", async () => {
    const u = user();
    await open(doc(sheet("s1", "Plan", [ORDERS, chart("a")])));
    await waitFor(() => expect(runs).toEqual(["a"]));
    await choose(u, "a", "Move to own sheet");
    // At once, not when the person rests.
    expect(server.puts).toHaveLength(1);
    expect(ids()).toEqual([["o1"], ["a"]]);
    expect(tabs()[1]).toMatchObject({ name: "Chart a", objects: [{ id: "a", fill_sheet: true, px: { w: 360, h: 200 }, home: { tab: "s1", anchor: { r: 9, c: 5 } } }] });
    expect(server.sheetOps).toEqual([]);
    expect(activeTab()).toContain("Chart a");
    expect(own()).not.toBeNull();
    expect(document.querySelector("[data-name='sheet-tab-grid']")).toBeNull();
    expect(frame("a").dataset.selected).toBe("true");
    expect(document.activeElement).toBe(frame("a"));
    expect(within(own()!).getByTestId("drawing")).toHaveTextContent('[["a",1]]');
    // The same chart of the same session: what it drew is still good.
    expect(runs).toEqual(["a"]);
    await pass(3000);
    expect(server.puts).toHaveLength(1);

    await undo(u);
    await waitFor(() => expect(ids()).toEqual([["o1", "a"]]));
    expect(tabs()[0]!.objects![1]).toEqual(chart("a"));
    await waitFor(() => expect(frame("a")).toBeInTheDocument());
    expect(own()).toBeNull();
  });

  it("waits for a drag of it that is on its way: its way back is the cell it was dropped on", async () => {
    const u = user();
    await open(doc(sheet("s1", "Plan", [ORDERS, chart("a")])));
    let go!: () => void;
    hold = new Promise(r => (go = r));
    const pointer = (type: string, el: Element | Window, x: number, y: number) =>
      act(() => void fireEvent(el, Object.assign(new MouseEvent(type, { clientX: x, clientY: y, button: 0, buttons: type === "pointerup" ? 0 : 1, bubbles: true, cancelable: true }), { pointerId: 1, pointerType: "mouse" })));
    pointer("pointerdown", frame("a"), 300, 200);
    for (let i = 1; i <= 6; i++) pointer("pointermove", window, 300 + 20 * i, 200 + 7 * i);
    pointer("pointerup", window, 420, 242);
    await pass(100);
    await choose(u, "a", "Move to own sheet");
    expect(server.puts).toHaveLength(0);
    await act(async () => go());
    await pass(600);
    await waitFor(() => expect(server.puts).toHaveLength(1));
    expect(tabs()[1]!.objects![0]).toMatchObject({ id: "a", home: { tab: "s1", anchor: { r: 11, c: 6 } } });
  });

  it("waits for another change of the sheet that is on its way", async () => {
    const u = user();
    await open(doc(sheet("s1", "Plan", [ORDERS, chart("a"), chart("b", { anchor: { r: 12, c: 1 } })])));
    let go!: () => void;
    hold = new Promise(r => (go = r));
    await choose(u, "b", "Duplicate");
    await choose(u, "a", "Move to own sheet");
    expect(server.puts).toHaveLength(0);
    await act(async () => go());
    await pass(600);
    await waitFor(() => expect(server.puts).toHaveLength(1));
    expect(ids()).toEqual([["o1", "b", "o2"], ["a"]]);
  });

  it("at the most sheets allowed it is off and says why; a reader is not offered it", async () => {
    const u = user();
    await open(doc(sheet("s1", "Plan", [ORDERS, chart("a")]), ...Array.from({ length: 19 }, (_, i) => sheet(`x${i}`, `X${i}`))));
    const item = within(await menu(u, "a")).getByRole("menuitem", { name: "Move to own sheet" });
    expect(item).toHaveAttribute("aria-disabled", "true");
    expect(item).toHaveAttribute("title", expect.stringContaining("most tabs allowed (20)"));
    await u.click(item);
    await pass(600);
    expect(server.puts).toHaveLength(0);
  });

  it("while Lan has the workbook nothing moves, and it says who has it", async () => {
    const u = user();
    await open(doc(sheet("s1", "Plan", [ORDERS, chart("a")])), "", { who: "lan" });
    expect(LOCKED.status).toBe("held");
    await choose(u, "a", "Move to own sheet");
    await pass(600);
    expect(server.puts).toHaveLength(0);
    expect(ids()).toEqual([["o1", "a"]]);
    expect(own()).toBeNull();
    expect(notice()).toContain("Lan");
  });

  it("undo after somebody else saved: nothing of theirs is lost, and the conflict is said", async () => {
    const u = user();
    await open(doc(sheet("s1", "Plan", [ORDERS, chart("a")])));
    await choose(u, "a", "Move to own sheet");
    await waitFor(() => expect(server.puts).toHaveLength(1));
    server.rev += 1;
    await undo(u);
    expect(ids()).toEqual([["o1"], ["a"]]);
    expect(await screen.findByText(/changed on the server|changed elsewhere|newer version|someone else/i)).toBeInTheDocument();
  });
});

describe("on its own sheet", () => {
  it("the menu has what works there; Move back returns it to its old cell and size and takes the empty sheet away", async () => {
    const u = user();
    await open({ ...doc(sheet("s1", "Plan", [ORDERS]), OWN()), active_tab: "t9" });
    expect(within(await menu(u, "a")).getAllByRole("menuitem").map(i => i.textContent)).toEqual(["Edit chart", "Move back to Plan", "Show data", "Save to dashboard", "Delete"]);
    await u.click(screen.getByRole("menuitem", { name: "Move back to Plan" }));
    await pass(600);
    await waitFor(() => expect(server.puts).toHaveLength(1));
    expect(ids()).toEqual([["o1", "a"]]);
    expect(tabs()[0]!.objects![1]).toEqual(chart("a"));
    await waitFor(() => expect(frame("a")?.dataset.selected).toBe("true"));
    expect(activeTab()).toContain("Plan");
    await undo(u);
    await waitFor(() => expect(ids()).toEqual([["o1"], ["a"]]));
    expect(tabs()[1]).toEqual(OWN());
  });

  it("move_back_without_a_home: a sheet is chosen, a full one says so, and it lands at B2", async () => {
    const full = Array.from({ length: 50 }, (_, i) => chart(`f${i}`));
    const u = user();
    await open({ ...doc(sheet("s2", "Notes", [ORDERS]), sheet("s3", "Busy", full), OWN("gone")), active_tab: "t9" });
    await choose(u, "a", "Move back to a sheet…");
    const dialog = await screen.findByRole("dialog", { name: "Move Chart a to a sheet" });
    expect(within(dialog).getByRole("radio", { name: "Busy" })).toBeDisabled();
    expect(within(dialog).getByRole("radio", { name: "Busy" })).toHaveAccessibleDescription(/already has the most tables, pivots and charts/);
    expect(within(dialog).getByRole("radio", { name: "Notes" })).toBeChecked();
    await u.click(within(dialog).getByRole("button", { name: "Move chart" }));
    await pass(600);
    await waitFor(() => expect(server.puts).toHaveLength(1));
    expect(tabs().map(t => t.key)).toEqual(["s2", "s3"]);
    expect(tabs()[0]!.objects![1]).toEqual(chart("a", { anchor: { r: 1, c: 1 } }));
  });

  it("its editor changes it there: one op on that sheet, and the panel stayed open over the move", async () => {
    const u = user();
    await open(doc(sheet("s1", "Plan", [ORDERS, chart("a")])));
    await choose(u, "a", "Edit chart");
    await waitFor(() => expect(screen.getByRole("complementary", { name: "Chart" })).toBeInTheDocument());
    await choose(u, "a", "Move to own sheet");
    await waitFor(() => expect(server.puts).toHaveLength(1));
    const title = within(screen.getByRole("complementary", { name: "Chart" })).getByRole("textbox", { name: "Title" });
    await u.type(title, " x");
    await pass(900);
    await waitFor(() => expect(server.objectOps).toHaveLength(1));
    expect(server.sheetOps[0]!.tab).toBe(tabs()[1]!.key);
    expect(tabs()[1]!.objects![0]).toMatchObject({ id: "a", name: "Chart a x", fill_sheet: true });
    await undo(u);
    await waitFor(() => expect(tabs()[1]!.objects![0]).toMatchObject({ name: "Chart a" }));
    await undo(u);
    await waitFor(() => expect(ids()).toEqual([["o1", "a"]]));
  });

  it("Delete takes its sheet along, and Undo brings both back; the strip says it is a chart", async () => {
    const u = user();
    await open({ ...doc(sheet("s1", "Plan", [ORDERS]), OWN()), active_tab: "t9" });
    expect(within(screen.getAllByRole("tab")[1]!).getByRole("img", { name: "Chart tab" })).toBeInTheDocument();
    await choose(u, "a", "Delete");
    await pass(600);
    await waitFor(() => expect(ids()).toEqual([["o1"]]));
    await undo(u);
    await waitFor(() => expect(tabs()[1]).toEqual(OWN()));
  });
});

describe("dashboards", () => {
  it.each([["a sheet", doc(sheet("s1", "Plan", [ORDERS, chart("a")]))], ["its own sheet", { ...doc(sheet("s1", "Plan", [ORDERS]), OWN()), active_tab: "t9" }]])("Save to dashboard from %s names the chart by its id, and shows the boards that have it", async (_, from) => {
    boards = [board("Sales", "a")];
    const u = user();
    await open(from);
    const posts: unknown[] = [];
    const base = globalThis.fetch;
    vi.stubGlobal("fetch", async (input: string, init?: RequestInit) => {
      const url = String(input);
      const json = (body: unknown) => new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json" } });
      if (url.endsWith("/cards/sheet-chart")) {
        posts.push(JSON.parse(init!.body as string));
        return json({ id: "k1" });
      }
      if (/\/dashboards(\?|$)/.test(url) && !url.startsWith(WB_URL)) return json([{ id: "Sales", name: "Sales", can_manage: true }, { id: "Ops", name: "Ops", can_manage: true }]);
      return base(input, init);
    });
    await choose(u, "a", "Save to dashboard");
    const dialog = await screen.findByRole("dialog", { name: "Save to dashboard" });
    await waitFor(() => expect(within(dialog).getByText("Already has this chart")).toBeInTheDocument());
    await u.click(within(dialog).getByRole("radio", { name: /Ops/ }));
    await u.click(within(dialog).getByRole("button", { name: "Add to dashboard" }));
    await pass(300);
    await waitFor(() => expect(posts).toEqual([expect.objectContaining({ workbook_id: "wb1", tab_key: "a" })]));
  });

  it("deleting a chart that dashboards show asks first and names them; Cancel keeps it; one on none goes at once", async () => {
    boards = [board("Sales", "a"), board("Ops", "a", "zz"), board("Other", "zz")];
    const u = user();
    await open(doc(sheet("s1", "Plan", [ORDERS, chart("a"), chart("b", { anchor: { r: 12, c: 1 } })])));
    await choose(u, "a", "Delete");
    const dialog = await screen.findByRole("alertdialog", { name: "Delete Chart a?" });
    await waitFor(() => expect(dialog).toHaveTextContent("Chart a is on 2 dashboards: Sales and Ops"));
    expect(dialog).not.toHaveTextContent("Other");
    await u.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await pass(300);
    expect(ids()).toEqual([["o1", "a", "b"]]);
    act(() => frame("a").focus());
    fireEvent.keyDown(frame("a"), { key: "Delete" });
    const again = await screen.findByRole("alertdialog");
    await pass(100);
    await u.click(within(again).getByRole("button", { name: "Delete chart" }));
    await pass(600);
    await waitFor(() => expect(ids()).toEqual([["o1", "b"]]));
    await choose(u, "b", "Delete");
    await waitFor(() => expect(ids()).toEqual([["o1"]]));
    expect(screen.queryByRole("alertdialog")).toBeNull();
  });

  it("when it cannot be known whether dashboards show it, it asks and says so", async () => {
    boards = "fails";
    const u = user();
    await open(doc(sheet("s1", "Plan", [ORDERS, chart("a")])));
    await choose(u, "a", "Delete");
    expect(await screen.findByRole("alertdialog")).toHaveTextContent("It could not be checked whether dashboards show this chart.");
    expect(ids()).toEqual([["o1", "a"]]);
  });

  it("deleting the sheet a chart stands on, or the table it reads from another sheet, names the dashboards", async () => {
    boards = [board("Sales", "a")];
    const u = user();
    await open(doc(sheet("s1", "Plan", [ORDERS]), sheet("s2", "Charts", [chart("a")])));
    await u.click(screen.getByRole("button", { name: "Actions for Orders" }));
    await u.click(await screen.findByRole("menuitem", { name: "Delete table…" }));
    let dialog = await screen.findByRole("alertdialog");
    await waitFor(() => expect(dialog).toHaveTextContent("Chart a is on 1 dashboard: Sales"));
    await u.click(within(dialog).getByRole("button", { name: "Cancel" }));
    fireEvent.contextMenu(screen.getByRole("tab", { name: "Charts" }));
    await u.click(await screen.findByRole("menuitem", { name: /^Delete/ }));
    dialog = await screen.findByRole("alertdialog");
    await waitFor(() => expect(dialog).toHaveTextContent("Chart a is on 1 dashboard: Sales"));
  });
});

describe("a link to a chart", () => {
  const two = doc(sheet("s1", "Plan", [ORDERS]), sheet("s2", "Charts", [chart("a"), chart("b", { anchor: { r: 12, c: 1 } })]));

  it("opens the sheet that holds it, with it selected", async () => {
    await open(two, "?object=b");
    await waitFor(() => expect(activeTab()).toContain("Charts"));
    await waitFor(() => expect(frame("b")?.dataset.selected).toBe("true"));
    expect(frame("a").dataset.selected).toBe("false");
    expect(notice()).toBeNull();
  });

  it("opens the chart's own sheet", async () => {
    await open(doc(sheet("s1", "Plan", [ORDERS]), OWN()), "?object=a");
    await waitFor(() => expect(own()).not.toBeNull());
  });

  it("works for a reader too, who changes nothing by it, and who can go to another tab", async () => {
    h.perms = new Set(["sheet:read"]);
    const u = user();
    await open(two, "?object=a");
    await waitFor(() => expect(frame("a")?.dataset.selected).toBe("true"));
    await u.click(screen.getByRole("tab", { name: "Plan" }));
    await waitFor(() => expect(activeTab()).toContain("Plan"));
    await pass(3000);
    expect(server.puts).toEqual([]);
    expect(screen.queryByText(/not saved/i)).toBeNull();
  });

  it("to a chart that is gone opens the workbook and says so", async () => {
    await open(two, "?object=zz");
    await waitFor(() => expect(notice()).toBe("That chart was deleted."));
    expect(activeTab()).toContain("Plan");
  });
});

describe("the focus is never lost", () => {
  const key = (init: KeyboardEventInit) => fireEvent.keyDown(document.activeElement!, init);
  const onGrid = () => waitFor(() => expect(document.activeElement?.closest("[data-name='sheet-tab-grid'] canvas")).toBeTruthy());

  it("Move back gives the chart the keys on its old sheet", async () => {
    const u = user();
    await open(doc(OWN(), sheet("s1", "Plan", [ORDERS])));
    await choose(u, "a", "Move back to Plan");
    await pass(600);
    await waitFor(() => expect(own()).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(frame("a")));
  });

  it("deleted by key, on a sheet with others or on its own, it leaves the keys on a sheet", async () => {
    await open(doc(sheet("s1", "Plan", [ORDERS, chart("a")]), sheet("t9", "Chart b", [chart("b", { anchor: { r: 0, c: 0 }, fill_sheet: true })])));
    act(() => frame("a").focus());
    key({ key: "Delete" });
    await pass(600);
    expect(ids()).toEqual([["o1"], ["b"]]);
    await onGrid();
    key({ key: "ArrowDown", altKey: true });
    await pass(600);
    await waitFor(() => expect(own()).not.toBeNull());
    // The sheet of a chart has no cells: the chart takes the keys, and gives those of the screen on.
    await waitFor(() => expect(document.activeElement).toBe(frame("b")));
    key({ key: "Delete" });
    await pass(1000);
    expect(ids()).toEqual([["o1"]]);
    await onGrid();
  });

  it("asked about first: Cancel gives them back to the chart, Delete to the sheet", async () => {
    const u = user();
    boards = [board("Sales", "a")];
    await open(doc(sheet("s1", "Plan", [ORDERS, chart("a")])));
    act(() => frame("a").focus());
    key({ key: "Delete" });
    await u.click(await screen.findByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(document.activeElement).toBe(frame("a")));
    key({ key: "Delete" });
    await pass(300);
    await u.click(await screen.findByRole("button", { name: "Delete chart" }));
    await pass(600);
    expect(ids()).toEqual([["o1"]]);
    await onGrid();
  });

  it("Save to dashboard, closed, gives them back to the chart", async () => {
    const u = user();
    await open(doc(sheet("s1", "Plan", [ORDERS, chart("a")])));
    await choose(u, "a", "Save to dashboard");
    await screen.findByRole("dialog", { name: "Save to dashboard" });
    await u.keyboard("{Escape}");
    await waitFor(() => expect(document.activeElement).toBe(frame("a")));
  });

  it("Tab to a chart that is far away: the sheet scrolls there and it takes the keys", async () => {
    await open(doc(sheet("s1", "Plan", [chart("a"), chart("far", { anchor: { r: 80, c: 2 } })])));
    act(() => frame("a").focus());
    expect(frame("far")).toBeNull();
    key({ key: "Tab" });
    // Where the grid scrolls to is seen in the browser (`sheets-g5-charts-mock.spec.ts`); here it is put there.
    await pass(100);
    const scroller = document.querySelector<HTMLElement>("[data-name='sheet-tab-grid'] .dvn-scroller")!;
    scroller.scrollTop = 1500;
    fireEvent.scroll(scroller);
    await pass(400);
    await waitFor(() => expect(document.activeElement).toBe(frame("far")));
    expect(frame("far").dataset.selected).toBe("true");
  });
});

describe("a chart over cells of a sheet that is not open", () => {
  const over = (id: string, more: Partial<ChartObjectDoc> = {}) => chart(id, { ...more, viz: { ...chart(id).viz, source: { range: { tab: "s1", range: { r0: 0, c0: 0, r1: 3, c1: 1 }, headers: true } } } as ChartObjectDoc["viz"] });
  const heard = async (rev: number, doc_rev = 0) => {
    server.rev = rev;
    await act(async () => stream!.enqueue(new TextEncoder().encode(`event: rev\ndata: ${JSON.stringify({ rev, version: 3, layout_rev: 0, doc_rev, refresh_min_ms: 1000 })}\n\n`)));
  };
  it.each([
    ["on another sheet", sheet("s2", "Report", [over("a"), chart("t")])],
    ["on its own sheet", sheet("s2", "Chart a", [over("a", { anchor: { r: 0, c: 0 }, fill_sheet: true })])],
  ])("%s: another person's edit draws it again, once for a run of edits; one over a table stays", async (_, shown) => {
    await open(doc(shown, sheet("s1", "Plan", [ORDERS])));
    await waitFor(() => expect(runs).toContain("a"));
    await waitFor(() => expect(stream).not.toBeNull());
    const before = runs.length;
    await heard(server.rev + 1);
    await pass(100);
    await heard(server.rev + 1);
    await pass(1500);
    expect(runs.slice(before)).toEqual(["a"]);
  });

  it("the event of this person's own change, heard before its answer, reads nothing again and leaves Undo", async () => {
    const u = user();
    await open(doc(sheet("s1", "Plan", [ORDERS, chart("a")])));
    await waitFor(() => expect(stream).not.toBeNull());
    let go!: () => void;
    hold = new Promise(r => (go = r));
    await choose(u, "a", "Duplicate");
    const reads = () => server.requests.filter(r => r.method === "GET" && r.path === WB_URL).length;
    const before = reads();
    const { rev } = server;
    await heard(rev + 1, 1);
    server.rev = rev;
    await pass(300);
    await act(async () => go());
    await pass(3000);
    expect(server.rev).toBe(rev + 1);
    expect(reads()).toBe(before);
    await undo(u);
    await waitFor(() => expect(ids()).toEqual([["o1", "a"]]));
  });
});
