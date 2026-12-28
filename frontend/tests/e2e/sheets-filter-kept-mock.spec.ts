import { expect, test, type Page } from "@playwright/test";
import { FakeObjectsServer, migrated, sheetDoc, table } from "../../src/components/sheets/grid/__tests__/fakeObjectsServer";
import { baseDoc, FakeSheetsServer, WB_URL, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";
import type { FilterSpec, SheetTab } from "../../src/api/generated/model";

/**
 * A filter typed right after a sort is not lost, in a real browser over a mock API that takes its time: on a data tab, on a sheet that one
 * table fills, and on a table over cells. The page is slowed down as well: focus that is given back late then lands in the middle of what
 * the person types. Opt-in: EGRET_E2E_SHEETS_FILTER_MOCK=1 with Vite on EGRET_E2E_BASE_URL.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_FILTER_MOCK === "1";
/** What a warehouse needs to open a sorted view, or less. */
const OPEN_MS = 700;

/** Opens the workbook. From then on a change of it is answered only once `answer` is called: a slow network, and the person is quicker. */
async function workbook(page: Page, server: FakeSheetsServer) {
  let answer = () => {};
  const answered = new Promise<void>(resolve => (answer = resolve));
  await page.route(u => u.pathname.startsWith("/api/"), async route => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets"], permissions: ["sheet:read", "sheet:write", "sheet:manage", "workspace:read"] }]);
    if (path === `${WB_URL}/stream`) return json({ error: "busy", code: "rate_limited" }, 429);
    if (path.startsWith(`${WB_URL}/edit`)) return json({ error: "no", code: "not_implemented" }, 501);
    if (req.method() === "PUT" || path.endsWith("/cells")) await answered;
    const reply = server.handle(req.method(), path, req.postData() ? req.postDataJSON() : undefined, new Headers(await req.allHeaders()));
    if (path.endsWith("/open")) await new Promise(resolve => setTimeout(resolve, OPEN_MS));
    return route.fulfill({ status: reply.status, contentType: "application/json", headers: reply.headers, body: reply.body === undefined ? undefined : JSON.stringify(reply.body) });
  });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
  return answer;
}

/** Where the header of the first column is, and what the document says of its filters. */
interface Case { server: () => FakeSheetsServer; grid: string; at: { x: number; y: number }; filters: (server: FakeSheetsServer) => FilterSpec[] | null | undefined }
const dataTab: Case = {
  server: () => new FakeSheetsServer(),
  grid: '[data-name="sheet-grid"]',
  at: { x: 56 + 60, y: 22 },
  filters: s => s.workbook.doc.tabs![0]!.filters,
};
const objectFilters = (s: FakeSheetsServer) => (s.workbook.doc.tabs as SheetTab[]).flatMap(t => t.objects ?? []).flatMap(o => (o.type === "table" ? [o.filters] : []))[0];
const CASES: Record<string, Case> = {
  "a data tab": dataTab,
  "a sheet that a table fills": { ...dataTab, server: () => new FakeObjectsServer(migrated(baseDoc())), filters: objectFilters },
  "a table over cells": { server: () => new FakeObjectsServer(sheetDoc([table()])), grid: '[data-object-id="o1"]', at: { x: 40, y: 31 }, filters: objectFilters },
};

for (const [name, { server: make, grid, at, filters }] of Object.entries(CASES)) {
  test(`${name}: sort, then filter at once`, async ({ page }) => {
    test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_FILTER_MOCK=1");
    const server = make();
    const answer = await workbook(page, server);
    await expect(page.locator(`${grid} canvas`).first()).toBeVisible({ timeout: 30_000 });
    await expect(page.locator(`${grid} canvas [role="gridcell"]`).filter({ hasText: /\d/ }).first()).toBeAttached();
    await (await page.context().newCDPSession(page)).send("Emulation.setCPUThrottlingRate", { rate: 6 });
    const header = async () => {
      const box = (await page.locator(grid).boundingBox())!;
      await page.mouse.click(box.x + at.x, box.y + at.y, { button: "right" });
    };
    await header();
    await page.getByRole("menuitem", { name: "Sort Z → A" }).click();
    await header();
    await page.getByRole("menuitem", { name: "Filter…" }).click();
    await page.getByRole("combobox", { name: "Filter operator" }).click();
    await page.getByRole("option", { name: "is greater than", exact: true }).click();
    await expect(page.getByRole("listbox")).toHaveCount(0);
    await page.getByRole("textbox", { name: "Filter value" }).fill("90");
    // Now the sort is saved, and the rows are read anew under the dialog.
    const opened = page.waitForResponse(r => r.url().endsWith("/open"));
    answer();
    await opened;
    await page.waitForTimeout(300);
    await page.keyboard.press("Enter");
    await expect.poll(() => filters(server)).toEqual([{ column: expect.any(String), op: "gt", values: ["90"] }]);
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await expect(page.getByRole("menu")).toHaveCount(0);
  });
}

test("a table over cells, on a page whose timers run late: Enter applies the filter, it does not open the operators again", async ({ page }) => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_FILTER_MOCK=1");
  const { server: make, grid, at, filters } = CASES["a table over cells"]!;
  const server = make();
  (await workbook(page, server))();
  await expect(page.locator(`${grid} canvas [role="gridcell"]`).filter({ hasText: /\d/ }).first()).toBeAttached({ timeout: 30_000 });
  // While a table draws new rows, keys and presses are heard before a timer of 0 ms. Here every such timer waits long enough to see it.
  await page.evaluate(() => {
    const own = window.setTimeout.bind(window);
    window.setTimeout = ((fn: TimerHandler, ms?: number, ...args: unknown[]) => own(fn, (ms ?? 0) === 0 ? 400 : ms, ...args)) as typeof window.setTimeout;
  });
  const box = (await page.locator(grid).boundingBox())!;
  await page.mouse.click(box.x + at.x, box.y + at.y, { button: "right" });
  await page.getByRole("menuitem", { name: "Filter…" }).click();
  await page.getByRole("combobox", { name: "Filter operator" }).click();
  await page.getByRole("option", { name: "is greater than", exact: true }).click();
  await expect(page.getByRole("listbox")).toHaveCount(0);
  await page.getByRole("textbox", { name: "Filter value" }).fill("90");
  await page.waitForTimeout(500);
  await page.keyboard.press("Enter");
  await expect.poll(() => filters(server), { timeout: 5000 }).toEqual([{ column: "order_id", op: "gt", values: ["90"] }]);
  await expect(page.getByRole("dialog")).toHaveCount(0);
});
