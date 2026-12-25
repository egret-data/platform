import { test, expect, type Page } from "@playwright/test";
import { FakeSheetsServer, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";

/**
 * A sheet tab whose read keeps answering 409 `version_conflict`: after the quiet retries the pane shows one plain
 * sentence and "Try again", and the button opens the tab once the server stops answering 409.
 * Proves the UI, not the backend. Opt-in: EGRET_E2E_SHEETS_READ409_MOCK=1 with Vite on EGRET_E2E_BASE_URL; screenshots to EGRET_E2E_SHOTS.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_READ409_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;

async function mockApi(page: Page, server: FakeSheetsServer, state: { conflict: boolean }) {
  await page.route(u => u.pathname.startsWith("/api/"), async route => {
    const req = route.request();
    const url = new URL(req.url());
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (url.pathname === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (url.pathname === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (url.pathname === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets"], permissions: ["sheet:read", "sheet:write", "sheet:manage", "workspace:read"] }]);
    }
    if (state.conflict && req.method() === "POST" && url.pathname.endsWith("/tabs/t3/open")) {
      return json({ error: "version conflict: the workbook changed since it was read", code: "version_conflict", details: { current_version: 9 } }, 409);
    }
    const reply = server.handle(req.method(), `${url.pathname}${url.search}`, req.postDataJSON() ?? undefined, new Headers(req.headers()));
    return route.fulfill({ status: reply.status, contentType: "application/json", headers: reply.headers, body: reply.body === undefined ? undefined : JSON.stringify(reply.body) });
  });
}

const CASES = [
  { theme: "light", width: 1280, height: 800 },
  { theme: "dark", width: 1280, height: 800 },
  { theme: "light", width: 390, height: 800 },
] as const;

test.describe("A read that keeps meeting 409 (mock API)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_READ409_MOCK=1");
  test.setTimeout(60_000);

  for (const c of CASES) {
    test(`Try again banner, ${c.theme} at ${c.width}`, async ({ browser }) => {
      const context = await browser.newContext({ viewport: { width: c.width, height: c.height } });
      const page = await context.newPage();
      const server = new FakeSheetsServer();
      server.workbook.doc.tabs!.push({ key: "t3", name: "Plan", kind: "sheet" });
      const state = { conflict: true };
      await mockApi(page, server, state);
      await page.addInitScript(t => localStorage.setItem("egret-theme", t), c.theme);
      await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
      await expect(page.locator('[data-name="sheet-grid"] canvas').first()).toBeVisible();
      await page.getByRole("tab", { name: "Plan" }).click();
      const alert = page.getByRole("alert").filter({ hasText: "The workbook changed while it was being read" });
      await expect(alert).toBeVisible({ timeout: 15_000 });
      const button = alert.getByRole("button", { name: "Try again" });
      await expect(button).toBeVisible();
      if (SHOTS) await page.screenshot({ path: `${SHOTS}/read409-${c.theme}-${c.width}.png` });
      // The sentence and the button stay inside the viewport.
      const box = (await alert.boundingBox())!;
      expect(box.x + box.width).toBeLessThanOrEqual(c.width + 1);
      const bb = (await button.boundingBox())!;
      expect(bb.x + bb.width).toBeLessThanOrEqual(c.width + 1);
      state.conflict = false;
      await button.click();
      await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible();
      await expect(alert).toHaveCount(0);
      await context.close();
    });
  }
});
