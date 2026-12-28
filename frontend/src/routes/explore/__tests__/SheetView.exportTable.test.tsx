import { screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { WB_URL } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { FakeObjectsServer, sheetDoc, table } from "@/components/sheets/grid/__tests__/fakeObjectsServer";
import { pass, renderWorkbook, stubLayout, unstubLayout, user } from "./objectsHarness";

/** What the file of a sheet has of its connected tables is said before the click, and a table is exported by itself from File and from its own menu. */
const h = vi.hoisted(() => ({ perms: new Set<string>() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) => p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some(x => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));

let server: FakeObjectsServer;
beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  sessionStorage.clear();
  localStorage.clear();
  stubLayout();
  h.perms = new Set(["sheet:read", "sheet:export"]);
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  unstubLayout();
});

const ORDERS = table({ size: { rows: 4, cols: 5 } });
const ITEMS = table({ id: "o2", name: "Items", anchor: { r: 12, c: 1 }, size: { rows: 4, cols: 5 } });
const XLSX = "Its tables' rows up to the 1,000,000-row export limit, on their own sheets when long";
const CSV = "Tables in place; a long one may have only its first rows";
const box = (id: string) => document.querySelector<HTMLElement>(`[data-object-id="${id}"]`)!;
const exports = () => server.requests.filter(r => r.method === "POST" && r.path.endsWith("/export"));
async function open(...tables: (typeof ORDERS)[]) {
  server = new FakeObjectsServer(sheetDoc(tables));
  renderWorkbook(server);
  await waitFor(() => expect(box("o1").querySelector("canvas")).not.toBeNull());
  await pass(200);
}

describe("workbook screen: export of a table on a sheet", () => {
  it("a reader exports the only table of the sheet from File, with the rows on screen", async () => {
    const u = user();
    await open(ORDERS);
    await u.click(screen.getByRole("menuitem", { name: "File" }));
    await u.click(await screen.findByRole("menuitem", { name: "Export table “Orders” as CSV" }));
    await waitFor(() => expect(exports()).toHaveLength(1));
    expect(exports()[0]!.path).toBe(`${WB_URL}/tabs/o1/export`);
    expect(exports()[0]!.body).toMatchObject({ format: "csv", scope: "tab", selection: null });
    expect((exports()[0]!.body as { session: string }).session).toMatch(/\S/);
  });

  it("of two tables it takes the selected one, and asks for one when none is", async () => {
    const u = user();
    await open(ORDERS, ITEMS);
    await u.click(screen.getByRole("menuitem", { name: "File" }));
    const item = await screen.findByRole("menuitem", { name: "Export table as Excel (.xlsx)" });
    expect(item).toHaveAttribute("aria-disabled", "true");
    expect(item).toHaveAccessibleDescription("Select a table first");
    await u.keyboard("{Escape}");
    await u.pointer({ keys: "[MouseLeft]", target: box("o2").querySelector("[data-name='table-object']")! });
    await pass(100);
    await u.click(screen.getByRole("menuitem", { name: "File" }));
    await u.click(await screen.findByRole("menuitem", { name: "Export table “Items” as Excel (.xlsx)" }));
    await waitFor(() => expect(exports()).toHaveLength(1));
    expect(exports()[0]!.path).toBe(`${WB_URL}/tabs/o2/export`);
  });

  it("the table's own menu has it for an editor; nobody sees it without the right to export", async () => {
    h.perms = new Set(["sheet:read", "sheet:write", "sheet:export"]);
    const u = user();
    await open(ORDERS);
    await u.click(screen.getByRole("button", { name: "Actions for Orders" }));
    await u.click(await screen.findByRole("menuitem", { name: "Download as Excel (.xlsx)" }));
    await waitFor(() => expect(exports()).toHaveLength(1));
    expect(exports()[0]!.path).toBe(`${WB_URL}/tabs/o1/export`);
  });

  it("a reader downloads a table from its own menu, with its own session", async () => {
    const u = user();
    await open(ORDERS, ITEMS);
    await u.click(screen.getByRole("button", { name: "Actions for Items" }));
    expect((await screen.findAllByRole("menuitem")).map(i => i.textContent)).toEqual(["Download as CSV", "Download as Excel (.xlsx)"]);
    await u.click(screen.getByRole("menuitem", { name: "Download as CSV" }));
    await waitFor(() => expect(exports()).toHaveLength(1));
    expect(exports()[0]!.path).toBe(`${WB_URL}/tabs/o2/export`);
    const own = (exports()[0]!.body as { session: string }).session;
    await u.click(screen.getByRole("button", { name: "Actions for Orders" }));
    await u.click(await screen.findByRole("menuitem", { name: "Download as CSV" }));
    await waitFor(() => expect(exports()).toHaveLength(2));
    expect((exports()[1]!.body as { session: string }).session).not.toBe(own);
  });

  it("File says what each format holds of the sheet's tables", async () => {
    const u = user();
    await open(ORDERS);
    await u.click(screen.getByRole("menuitem", { name: "File" }));
    expect(await screen.findByRole("menuitem", { name: "Export tab as Excel (.xlsx)" })).toHaveAccessibleDescription(XLSX);
    expect(screen.getByRole("menuitem", { name: "Export tab as CSV" })).toHaveAccessibleDescription(CSV);
    for (const name of ["Export selection as CSV", "Export selection as Excel (.xlsx)", "Export table “Orders” as CSV", "Export table “Orders” as Excel (.xlsx)"]) expect(screen.getByRole("menuitem", { name })).not.toHaveAccessibleDescription();
  });

  it("the Excel hint names the workspace's export row limit", async () => {
    const u = user();
    server = new FakeObjectsServer(sheetDoc([ORDERS]));
    server.settingsOverride = { status: 200, body: { max_tabs: 20, window_max_rows: 500, copy_max_cells: 100000, max_sheet_rows: 100000, export_max_rows: 5000, import_max_mb: 100 } };
    renderWorkbook(server);
    await waitFor(() => expect(box("o1").querySelector("canvas")).not.toBeNull());
    await pass(200);
    await u.click(screen.getByRole("menuitem", { name: "File" }));
    expect(await screen.findByRole("menuitem", { name: "Export tab as Excel (.xlsx)" })).toHaveAccessibleDescription("Its tables' rows up to the 5,000-row export limit, on their own sheets when long");
    expect(screen.getByRole("menuitem", { name: "Export tab as CSV" })).toHaveAccessibleDescription(CSV);
    await u.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Plan" }) });
    expect(await screen.findByRole("menuitem", { name: "Download as Excel (.xlsx)" })).toHaveAccessibleDescription("Its tables' rows up to the 5,000-row export limit, on their own sheets when long");
  });

  it("so does the menu of the sheet's tab", async () => {
    const u = user();
    await open(ORDERS);
    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Plan" }) });
    expect(await screen.findByRole("menuitem", { name: "Download as Excel (.xlsx)" })).toHaveAccessibleDescription(XLSX);
    expect(screen.getByRole("menuitem", { name: "Download as CSV" })).toHaveAccessibleDescription(CSV);
  });

  it.each([["without tables", []], ["that a table fills", [table({ fill_sheet: true })]]])("a sheet %s says nothing of tables", async (_what, objects) => {
    const u = user();
    server = new FakeObjectsServer(sheetDoc(objects));
    renderWorkbook(server);
    await screen.findByRole("tab", { name: "Plan" });
    await pass(200);
    await u.click(screen.getByRole("menuitem", { name: "File" }));
    expect(await screen.findByRole("menuitem", { name: "Export tab as CSV" })).not.toHaveAccessibleDescription();
    await u.keyboard("{Escape}");
    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Plan" }) });
    expect(await screen.findByRole("menuitem", { name: "Download as CSV" })).not.toHaveAccessibleDescription();
  });

  it("without the right to export there is no such item", async () => {
    h.perms = new Set(["sheet:read", "sheet:write"]);
    const u = user();
    await open(ORDERS);
    await u.click(screen.getByRole("menuitem", { name: "File" }));
    await screen.findByRole("menuitem", { name: "Version history" });
    expect(screen.queryByRole("menuitem", { name: /^Export table/ })).toBeNull();
  });
});
