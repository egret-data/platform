import { act, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SheetTab, SheetViz, WorkbookDoc } from "@/api/generated/model";
import { asDataTabs } from "@/components/sheets/grid/__tests__/dataTabServer";
import { FakeObjectsServer, migrated, SOURCE } from "@/components/sheets/grid/__tests__/fakeObjectsServer";
import { FakeSheetsServer, WB_URL } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { openColumnsPanel } from "./shellMenu";
import { pass, renderWorkbook, stubLayout, unstubLayout, user } from "./objectsHarness";

/** The same steps on a workbook of schema 1 and on what schema 2 makes of it: a person must not see which of the two it is. */
const h = vi.hoisted(() => ({ perms: new Set<string>() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) => p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some(x => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));
vi.mock("@/components/chart/ChartRenderer", () => ({ ChartRenderer: () => <div data-testid="chart" /> }));

type User = ReturnType<typeof user>;
const viz = (source: object): SheetViz => ({ source, viz_type: "bar", filters: [], params: { version: 2, spec: {}, settings: {} } }) as unknown as SheetViz;
const data = (key: string, name: string): SheetTab => ({ key, name, kind: "data", source: SOURCE });
const ORDERS = data("t1", "Orders");
const CUSTOMERS = data("t2", "Customers");
const workbook = (tabs: SheetTab[], active: string): WorkbookDoc => ({ schema: 1, active_tab: active, tabs });

let server: FakeSheetsServer;
let dashboards: { dashboard_id: string; name: string; tab_keys: string[] }[];
beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  sessionStorage.clear();
  stubLayout();
  h.perms = new Set(["sheet:read", "sheet:write", "sheet:manage"]);
  dashboards = [];
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  unstubLayout();
});

async function open(schema: 1 | 2, doc: WorkbookDoc) {
  server = schema === 2 ? new FakeObjectsServer(migrated(doc)) : new FakeSheetsServer();
  if (schema === 1) server.workbook = { ...server.workbook, doc };
  renderWorkbook(server);
  const base = globalThis.fetch;
  vi.stubGlobal("fetch", async (input: string, init?: RequestInit) => (String(input) === `${WB_URL}/dashboards` ? new Response(JSON.stringify({ items: dashboards }), { status: 200, headers: { "content-type": "application/json" } }) : base(input, init)));
  await waitFor(() => expect(screen.getByRole("tablist")).toBeInTheDocument());
  await pass(300);
}
/** What the server holds, in the words of schema 1. */
const saved = () => asDataTabs(server.workbook.doc).tabs!;
const tabNames = () => within(screen.getByRole("tablist")).getAllByRole("tab").map(t => t.textContent);
const go = async (u: User, name: string) => {
  await u.click(screen.getByRole("tab", { name: new RegExp(name) }));
  await pass(300);
};
const undo = async (u: User) => {
  await u.click(screen.getByRole("button", { name: "Undo" }));
  await pass(1700);
};
/** Going to a tab is a step of its own in the document's history, at both schemas. */
const back = async (u: User, steps: number) => {
  for (let i = 0; i < steps; i++) await undo(u);
};
const redo = async (u: User) => {
  await u.click(screen.getByRole("button", { name: "Redo" }));
  await pass(1700);
};
async function hide(u: User, column: string) {
  await openColumnsPanel(u);
  await u.click(await screen.findByRole("button", { name: `Options for ${column}` }));
  await u.click(screen.getByRole("button", { name: "Hide column" }));
  await pass(1700);
}
async function rename(u: User, from: string, to: string) {
  await u.dblClick(screen.getByRole("tab", { name: new RegExp(from) }));
  const box = await screen.findByRole("textbox", { name: "Tab name" });
  await u.clear(box);
  await u.type(box, `${to}{Enter}`);
  await pass(1700);
}
async function remove(u: User, name: string) {
  await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: new RegExp(name) }) });
  await u.click(await screen.findByRole("menuitem", { name: "Delete" }));
  return screen.findByRole("alertdialog");
}
const hidden = (key: string) => (saved().find(t => t.key === key)?.columns ?? []).filter(c => c.hidden === true).map(c => c.id);
/** The names a table goes by: its tab's, and its own at schema 2. */
const bothNames = (key: string) => {
  const host = server.workbook.doc.tabs!.find(t => t.key === key || t.objects?.some(o => o.id === key))!;
  return [host.name, host.objects?.[0]?.name ?? host.name];
};

describe.each([1, 2] as const)("undo on a workbook of schema %i", schema => {
  it("a data tab's changes can be undone after another tab was open, newest first over both tabs", async () => {
    const u = user();
    await open(schema, workbook([ORDERS, CUSTOMERS], "t1"));
    await hide(u, "status");
    await waitFor(() => expect(hidden("t1")).toEqual(["status"]));
    await go(u, "Customers");
    await go(u, "Orders");
    await back(u, 2);
    expect(hidden("t1")).toEqual(["status"]);
    await undo(u);
    await waitFor(() => expect(hidden("t1")).toEqual([]));
    await redo(u);
    await waitFor(() => expect(hidden("t1")).toEqual(["status"]));
  });

  it("one Undo after a rename gives the tab and its table the old name, also from another tab", async () => {
    const u = user();
    await open(schema, workbook([ORDERS, CUSTOMERS], "t1"));
    await rename(u, "Orders", "Sales");
    await waitFor(() => expect(bothNames("t1")).toEqual(["Sales", "Sales"]));
    await undo(u);
    await waitFor(() => expect(bothNames("t1")).toEqual(["Orders", "Orders"]));
    await redo(u);
    await waitFor(() => expect(bothNames("t1")).toEqual(["Sales", "Sales"]));
    await go(u, "Customers");
    await back(u, 2);
    await waitFor(() => expect(bothNames("t1")).toEqual(["Orders", "Orders"]));
  });

  it("undo goes back in the order things were done: a hidden column, then the rename before it", async () => {
    const u = user();
    await open(schema, workbook([ORDERS, CUSTOMERS], "t1"));
    await rename(u, "Orders", "Sales");
    await hide(u, "status");
    await waitFor(() => expect(hidden("t1")).toEqual(["status"]));
    await undo(u);
    await waitFor(() => expect(hidden("t1")).toEqual([]));
    expect(bothNames("t1")).toEqual(["Sales", "Sales"]);
    await undo(u);
    await waitFor(() => expect(bothNames("t1")).toEqual(["Orders", "Orders"]));
    // Redo in the order they were done.
    await redo(u);
    await waitFor(() => expect(bothNames("t1")).toEqual(["Sales", "Sales"]));
    expect(hidden("t1")).toEqual([]);
    await redo(u);
    await waitFor(() => expect(hidden("t1")).toEqual(["status"]));
    expect(bothNames("t1")).toEqual(["Sales", "Sales"]);
  });
});

describe.each([1, 2] as const)("deleting a data tab that others read, schema %i", schema => {
  const tabs = [ORDERS, CUSTOMERS, { key: "p1", name: "By status", kind: "pivot" as const, viz: viz({ tab: "t1" }) }, { key: "c1", name: "Status chart", kind: "chart" as const, viz: viz({ pivot: "p1" }) }, { key: "c2", name: "Order chart", kind: "chart" as const, viz: viz({ tab: "t1" }) }];
  const readers = () => JSON.stringify(server.workbook.doc).match(/"(p1|c1|c2)"/g)?.length ?? 0;

  it("names the pivot, the chart on it and the chart on the table, and the dashboards; takes all out in one save, and one Undo brings all back", async () => {
    dashboards = [{ dashboard_id: "d1", name: "Board", tab_keys: ["c1"] }, { dashboard_id: "d2", name: "Wall", tab_keys: ["c1", "c2"] }];
    const u = user();
    await open(schema, workbook(tabs, "t2"));
    const before = readers();
    const dialog = await remove(u, "Orders");
    expect(dialog).toHaveTextContent("Also delete By status, Status chart and Order chart?");
    await waitFor(() => expect(dialog).toHaveTextContent("Status chart is on 2 dashboards"));
    expect(dialog).toHaveTextContent("Order chart is on 1 dashboard");
    await u.click(within(dialog).getByRole("button", { name: /^Delete (4 tabs|tab and 3 more)$/ }));
    await pass(1700);
    await waitFor(() => expect(server.puts).toHaveLength(1));
    expect(readers()).toBe(0);
    expect(tabNames().some(n => n!.includes("Orders"))).toBe(false);
    expect(screen.queryByText(/not saved/i)).not.toBeInTheDocument();
    await undo(u);
    await waitFor(() => expect(readers()).toBe(before));
    expect(saved().map(t => t.name)).toEqual(["Orders", "Customers", "By status", "Status chart", "Order chart"]);
  });

  it("the open tab deleted: one Undo brings it and its readers back, not an older change of the tab one lands on", async () => {
    const u = user();
    await open(schema, workbook(tabs, "t2"));
    await hide(u, "paid");
    await go(u, "Orders");
    const dialog = await remove(u, "Orders");
    await act(async () => within(dialog).getByRole("button", { name: /^Delete / }).click());
    await pass(1700);
    await waitFor(() => expect(readers()).toBe(0));
    expect(hidden("t2")).toEqual(["paid"]);
    await undo(u);
    await waitFor(() => expect(readers()).toBeGreaterThan(0));
    expect(hidden("t2")).toEqual(["paid"]);
  });
});
