import { test, expect, type Page } from "@playwright/test";
import { FakeSheetsServer, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";

/**
 * The notices the server sends when a tab opens (above the grid, wide and at 390 px, light and dark), and Edit formula
 * from the keyboard. Opt-in: EGRET_E2E_SHEETS_NOTICES_MOCK=1 with Vite on EGRET_E2E_BASE_URL; EGRET_E2E_SHOTS saves shots.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_NOTICES_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const WARNINGS = [
  { code: "point_expired", message: "Data from 08:15, 24 Dec is no longer kept. Showing the latest data." },
  { code: "stale_refs", message: "2 settings refer to columns that are no longer in sales.orders." },
  { code: "point_expired", message: "Data from 08:15, 24 Dec is no longer kept. Showing the latest data." },
];

async function open(page: Page, { warnings = WARNINGS as unknown[], width = 1440, theme = "light" } = {}) {
  const server = new FakeSheetsServer();
  server.workbook.doc.tabs![0]!.calculated = [{ id: "c_a", name: "Half", formula: "=[@order_id]/2" }];
  server.columns = [{ id: "c_a", title: "Half", type: "n", key: false, masked: false, calc: true, formula: "=[@order_id]/2", error: null }, ...server.columns];
  server.workbook.doc.tabs!.push({ key: "t3", name: "Plan", kind: "sheet" });
  await page.route(u => u.pathname.startsWith("/api/"), async route => {
    const req = route.request();
    const url = new URL(req.url());
    const json = (body: unknown) => route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(body) });
    if (url.pathname === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (url.pathname === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (url.pathname === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets"], permissions: ["sheet:read", "sheet:write", "sheet:manage", "workspace:read"] }]);
    }
    const reply = server.handle(req.method(), `${url.pathname}${url.search}`, req.postDataJSON() ?? undefined, new Headers(req.headers()));
    const body = url.pathname.endsWith("/open") && reply.status === 200 ? { ...(reply.body as object), warnings } : reply.body;
    return route.fulfill({ status: reply.status, contentType: "application/json", headers: reply.headers, body: body === undefined ? undefined : JSON.stringify(body) });
  });
  await page.setViewportSize({ width, height: 844 });
  await page.addInitScript(t => localStorage.setItem("egret-theme", t), theme);
  await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
  await expect(page.locator('[data-name="sheet-grid"] canvas').first()).toBeVisible();
  await page.waitForTimeout(500);
}
const strip = (page: Page) => page.locator('[data-name="open-notices"]');

test.describe("notices when a tab opens (mock)", () => {
  test.skip(!ENABLED, "set EGRET_E2E_SHEETS_NOTICES_MOCK=1");

  for (const theme of ["light", "dark"]) {
    for (const width of [1440, 390]) {
      test(`${theme}, ${width} px: each sentence once, inside the page, over the grid; Dismiss gives the room back`, async ({ page }) => {
        await open(page, { width, theme });
        await expect(strip(page).getByRole("listitem")).toHaveText([WARNINGS[0]!.message, WARNINGS[1]!.message]);
        const grid = page.locator('[data-name="sheet-grid"]');
        const s = (await strip(page).boundingBox())!;
        const g = (await grid.boundingBox())!;
        expect(s.y + s.height).toBeLessThanOrEqual(g.y + 1);
        expect(s.x + s.width).toBeLessThanOrEqual(width);
        expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0);
        if (SHOTS) await page.screenshot({ path: `${SHOTS}/notices-${theme}-${width}.png` });
        await strip(page).getByRole("button", { name: "Dismiss" }).click();
        await expect(strip(page)).toBeEmpty();
        await expect.poll(async () => (await grid.boundingBox())!.y).toBeLessThan(g.y);
        // A sheet tab says it too.
        await page.getByRole("tab", { name: "Plan" }).click();
        await expect(strip(page).getByRole("listitem")).toHaveCount(2);
      });
    }
  }

  test("Edit formula from the keyboard: typing goes to the formula box", async ({ page }) => {
    await open(page, { warnings: [] });
    await expect(strip(page)).toBeEmpty();
    const box = (await page.locator('[data-name="sheet-grid"]').boundingBox())!;
    await page.mouse.click(box.x + 56 + 40, box.y + 60);
    await page.keyboard.press("Shift+F10");
    await expect(page.getByRole("menu")).toBeVisible();
    await page.getByRole("menuitem", { name: "Edit formula" }).focus();
    await page.keyboard.press("Enter");
    const formula = page.locator('[data-name="formula-bar"] textarea');
    await page.waitForTimeout(500);
    await expect(formula).toBeFocused();
    await page.keyboard.press("End");
    await page.keyboard.type("+1");
    await expect(formula).toHaveValue("=[@order_id]/2+1");
  });
});
