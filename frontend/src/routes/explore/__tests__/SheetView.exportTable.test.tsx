import { screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { WB_URL } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { FakeObjectsServer, sheetDoc, table } from "@/components/sheets/grid/__tests__/fakeObjectsServer";
import { pass, renderWorkbook, stubLayout, unstubLayout, user } from "./objectsHarness";

/** A connected table over a sheet's cells is not in the sheet's file: it is exported by itself, from File and from its own menu. */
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

  it("without the right to export there is no such item", async () => {
    h.perms = new Set(["sheet:read", "sheet:write"]);
    const u = user();
    await open(ORDERS);
    await u.click(screen.getByRole("menuitem", { name: "File" }));
    await screen.findByRole("menuitem", { name: "Version history" });
    expect(screen.queryByRole("menuitem", { name: /^Export table/ })).toBeNull();
  });
});
