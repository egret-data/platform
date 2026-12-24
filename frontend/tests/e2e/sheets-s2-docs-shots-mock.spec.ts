import { test, expect, type Page } from "@playwright/test";
import type { SheetTab } from "../../src/api/generated/model";
import { FUNCTIONS } from "../../src/components/sheets/formula/fixtures";
import { FakeSheetsServer, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";

/**
 * S2 docs screenshots that no other spec takes: the formula editor with autocomplete, the calculated-column dialog, the
 * Broken formulas "Not saved" row, a sheet tab with its formula bar and Format menu, and the conflict banner with Reload.
 * Opt-in: EGRET_E2E_SHEETS_S2_SHOTS_MOCK=1 with Vite on EGRET_E2E_BASE_URL; PNGs go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_S2_SHOTS_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;

async function mockApi(page: Page, server: FakeSheetsServer) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (url.pathname === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (url.pathname === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (url.pathname === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets"], permissions: ["sheet:read", "sheet:write", "sheet:manage", "workspace:read"] }]);
    }
    if (url.pathname.endsWith("/sheets/functions")) return json({ items: FUNCTIONS });
    if (url.pathname.endsWith("/formula/check")) return json({ ok: true, kind: "row", type: "n", refs: [], error: null });
    const reply = server.handle(req.method(), `${url.pathname}${url.search}`, req.postDataJSON() ?? undefined, new Headers(req.headers()));
    return route.fulfill({ status: reply.status, contentType: "application/json", headers: reply.headers, body: reply.body === undefined ? undefined : JSON.stringify(reply.body) });
  });
}

function seed(): FakeSheetsServer {
  const server = new FakeSheetsServer();
  server.dataAsOf = "2026-12-20T07:45:00Z";
  server.workbook.doc.tabs!.push({ key: "t3", name: "Plan", kind: "sheet" } satisfies SheetTab);
  return server;
}

async function openScreen(page: Page, server: FakeSheetsServer, theme: "light" | "dark") {
  await mockApi(page, server);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
  await expect(page.locator('[data-name="sheet-grid"] canvas').first()).toBeVisible();
  await page.waitForTimeout(600);
}

for (const theme of ["light", "dark"] as const) {
  test.describe(`S2 docs screenshots, ${theme}`, () => {
    test.skip(!ENABLED || !SHOTS, "opt-in: EGRET_E2E_SHEETS_S2_SHOTS_MOCK=1 and EGRET_E2E_SHOTS");
    test.setTimeout(120_000);

    test("calculated column dialog, formula autocomplete and the Not saved row", async ({ page }) => {
      const server = seed();
      // Two calculated columns already on the tab; a save the server refuses is mapped to the second.
      server.workbook.doc.tabs![0]!.calculated = [
        { id: "c_a", name: "Half", formula: "=[@order_id]/2" },
        { id: "c_b", name: "Rounded", formula: "=ROUNDD([@order_id], 1)" },
      ];
      const calc = (id: string, title: string, formula: string) => ({ id, title, type: "n" as const, key: false, masked: false, calc: true, formula, error: null });
      server.columns = [...server.columns, calc("c_a", "Half", "=[@order_id]/2"), calc("c_b", "Rounded", "=ROUNDD([@order_id], 1)")];
      await openScreen(page, server, theme);
      await page.getByRole("menuitem", { name: "Data" }).click();
      await page.getByRole("menuitem", { name: "Columns…" }).click();
      await page.getByRole("button", { name: "Add calculated column" }).click();
      const dialog = page.getByRole("dialog", { name: "Add calculated column" });
      await dialog.getByRole("textbox", { name: "Column name" }).fill("Net");
      await dialog.getByRole("textbox", { name: "Formula" }).click();
      await page.keyboard.type("SU");
      await expect(page.getByRole("option").first()).toBeVisible();
      await page.screenshot({ path: `${SHOTS}/calc-dialog-autocomplete-${theme}.png` });
      await page.keyboard.press("Home");
      await page.keyboard.press("Shift+End");
      await page.keyboard.press("Backspace");
      await page.keyboard.type("=ROUND([@order_id]/2, ");
      await page.waitForTimeout(500);
      await page.screenshot({ path: `${SHOTS}/formula-editor-signature-${theme}.png` });
      // The server refuses the save: the row says why.
      server.putOverride = () => ({
        status: 400,
        body: { error: "The formula calls a function that does not exist.", code: "invalid_input", details: { field: "tabs[0].calculated[1].formula" } },
      });
      await page.keyboard.press("Home");
      await page.keyboard.press("Shift+End");
      await page.keyboard.press("Backspace");
      await page.keyboard.type("=ROUND([@order_id]/2, 1)");
      await dialog.getByRole("button", { name: "Add column" }).click();
      const region = page.getByRole("region", { name: "Broken formulas" });
      await expect(region).toContainText("Not saved: The formula calls a function that does not exist.", { timeout: 8000 });
      await page.getByRole("complementary", { name: "Columns" }).getByRole("button", { name: "Close panel" }).click(); // close the panel so it does not cover the row
      await expect(page.getByRole("button", { name: "Add calculated column" })).toHaveCount(0);
      // Crop below the title bar: it says "Not saved: reconnecting" after a refused save, which is a transient state, not part of the feature.
      await page.screenshot({ path: `${SHOTS}/broken-formulas-not-saved-${theme}.png`, clip: { x: 224, y: 170, width: 1216, height: 400 } });
    });

    test("sheet tab with the formula bar and the Format menu", async ({ page }) => {
      const server = seed();
      await openScreen(page, server, theme);
      await page.getByRole("tab", { name: "Plan" }).click();
      await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible();
      await page.waitForTimeout(600);
      const bar = page.getByRole("textbox", { name: "Formula bar" });
      await bar.click();
      await page.keyboard.type("=SUM(1,2)");
      await page.keyboard.press("Enter");
      await page.getByRole("menuitem", { name: "Format" }).click();
      await page.getByRole("menuitem", { name: "Text", exact: true }).hover();
      await expect(page.getByRole("menuitemcheckbox", { name: /Bold/ })).toBeVisible();
      await page.screenshot({ path: `${SHOTS}/sheet-tab-grid-format-menu-${theme}.png` });
    });

    test("conflict banner with Reload", async ({ page }) => {
      const server = seed();
      await openScreen(page, server, theme);
      server.putOverride = () => ({ status: 409, body: { error: "The workbook changed", code: "version_conflict", details: { current_version: 9 } } });
      const name = page.getByRole("textbox", { name: "Workbook name" });
      await name.click();
      await page.keyboard.press("End");
      await page.keyboard.type(" v2");
      await expect(page.getByRole("button", { name: "Reload" }).first()).toBeVisible({ timeout: 10_000 });
      await page.screenshot({ path: `${SHOTS}/conflict-banner-reload-${theme}.png`, clip: { x: 0, y: 0, width: 1440, height: 420 } });
    });
  });
}
