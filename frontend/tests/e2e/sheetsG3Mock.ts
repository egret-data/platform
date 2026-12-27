import { expect, type Page } from "@playwright/test";
import { FakeSheetsServer, WB_URL, WORKBOOK, WS, type Reply } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";
import type { CellOp, SheetObject } from "../../src/api/generated/model";

/** A workbook with connected tables on one sheet, over a mock API (plan G3): what the specs of the keys and of moving a table share. */
export async function mock(page: Page, server: FakeSheetsServer, first?: (path: string, method: string) => Reply | null) {
  let held = false;
  const me = { user: { id: "u1", name: "Ada" }, you: true, this_client: true };
  const state = () => ({ status: held ? "held" : "free", holder: held ? me : null, remaining_ms: null, idle_ms: null, handover: null, requests: [], can: { edit: true, take_over: false, comment: false }, rev: 3, version: 3, layout_rev: 0, doc_rev: 1, refresh_point_at: null, refresh_min_ms: 1000 });
  const perms = ["sheet:read", "sheet:write", "sheet:manage", "workspace:read"];
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets"], permissions: perms }]);
    if (path === `${WB_URL}/stream`) return json({ error: "busy", code: "rate_limited" }, 429);
    if (path === `${WB_URL}/edit/start`) {
      held = true;
      return json({ lease_id: "lease-1", renew_every_ms: 15_000, state: state() });
    }
    if (path.startsWith(`${WB_URL}/edit`)) return json(state());
    const own = first?.(path, req.method()) ?? null;
    const reply = own ?? server.handle(req.method(), path, req.postData() ? req.postDataJSON() : undefined, new Headers(await req.allHeaders()));
    return route.fulfill({ status: reply.status, contentType: "application/json", headers: reply.headers, body: reply.body === undefined ? undefined : JSON.stringify(reply.body) });
  });
}


export const SOURCE = { type: "table" as const, database_id: "db1", catalog: "iceberg", schema: "sales", table: "orders" };
export const box = (page: Page, id = "o1") => page.locator(`[data-object-id="${id}"]`);
export const sheet = (page: Page) => page.locator('[data-name="sheet-tab-grid"] .dvn-scroller').first();
export const firstColumn = (page: Page, id = "o1") => box(page, id).locator('canvas [role="gridcell"][aria-colindex="1"]').allTextContents();
export const ops = (server: FakeSheetsServer) => server.sheetOps.flatMap((o) => (o.body as { ops: CellOp[] }).ops);
/** Which table has the keyboard, or null for the sheet. */
export const focusIn = (page: Page) => page.evaluate(() => document.activeElement?.closest("[data-object-id]")?.getAttribute("data-object-id") ?? null);
export const address = (page: Page) => page.getByRole("textbox", { name: "Name box" }).inputValue();

export async function openWorkbook(page: Page, server: FakeSheetsServer, objects: SheetObject[], first?: (path: string, method: string) => Reply | null) {
  server.workbook = { ...server.workbook, doc: { schema: 2, active_tab: "s1", tabs: [{ key: "s1", name: "Plan", kind: "sheet", objects }] } };
  await mock(page, server, first);
  await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
  await expect(box(page, objects[0]!.id)).toBeVisible({ timeout: 30_000 });
  await expect.poll(() => firstColumn(page, objects[0]!.id)).toContain("11");
}
/** Clicks a cell of the sheet; every column is 120 wide unless the sheet says otherwise. */
export async function clickCell(page: Page, row: number, col: number, x = 46 + col * 120 + 30) {
  const b = (await sheet(page).boundingBox())!;
  await page.mouse.click(b.x + x, b.y + 24 + row * 21 + 10);
}
