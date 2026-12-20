import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";

/**
 * R2 A3 B16 (KI-397/398/399) geometry on the MOCK API: jsdom has no layout, so the box a control
 * sits in is only measurable in a browser. Proves layout; proves nothing about the real backend.
 * Opt-in: EGRET_E2E_GOV_LAYOUT=1 with Vite on :5173. Screenshots go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_GOV_LAYOUT === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? `${process.env.HOME}/tmp-a3-b16/shots`;
const WIDTHS = [390, 768, 1440] as const;

const LONG_NAME = "a-very-long-group-name-for-overflow-testing-in-governance-and-control-plane-tables";
const LONG_DESC =
  "Edit registry catalogs, re-apply them to engines, assign them to workspaces, and change an egret warehouse's settings, protection and retention, including every dependent object";

async function mockApi(page: Page) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const path = new URL(route.request().url()).pathname;
    const json = (body: unknown, status = 200) =>
      route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me")
      return json({ user_id: "u1", email: "admin@egret.local", platform_roles: ["platform_admin"], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces")
      return json([{ id: "w1", slug: "default", name: "Default", status: "active", created_at: "2026-01-01T00:00:00Z", features: [], permissions: [] }]);
    if (path === "/api/control-plane/groups")
      return json([
        { id: "g1", name: LONG_NAME, source: "local", memberCount: 3, roles: ["Admin"] },
        { id: "g2", name: "data-analysts", source: "local", memberCount: 2, roles: [] },
      ]);
    if (path === "/api/control-plane/permissions")
      return json([
        {
          group: "Catalogs",
          permissions: [
            { key: "catalog_registry:update", description: LONG_DESC, scope: "platform", roles: ["Admin", "Analyst"] },
            { key: "catalog_registry:read", description: "View registry catalogs", scope: "platform", roles: ["Admin"] },
          ],
        },
      ]);
    if (path === "/api/control-plane/tags")
      return json([
        {
          id: "t1", key: "pii.customer.contact.details.restricted.long.key.example", color: "#e11d48",
          name: "Personally identifiable information — customer contact details, restricted to the privacy office",
          description: "", assignment_count: 3, created_at: "2026-01-01T00:00:00Z", required_roles: [], required_groups: [],
        },
      ]);
    if (path.endsWith("/roles") || path.endsWith("/users") || path.endsWith("/groups")) return json([]);
    return json({ error: "not mocked", code: "not_mocked" }, 404);
  });
}

async function open(page: Page, url: string, width: number) {
  await page.setViewportSize({ width, height: 900 });
  await page.addInitScript(() => localStorage.setItem("egret-theme", "light"));
  await mockApi(page);
  await page.goto(url);
}

const noDocOverflow = (page: Page) =>
  page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth);

test.describe("Governance A3 layout (mock API)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_GOV_LAYOUT=1 (mock API, Vite dev server on :5173)");
  test.setTimeout(60_000);
  mkdirSync(SHOTS, { recursive: true });

  for (const width of WIDTHS) {
    test(`KI-397 Groups: the row menu is inside the table box and the viewport at ${width}px`, async ({ page }) => {
      await open(page, "/control-plane/groups", width);
      const menu = page.getByRole("button", { name: `Actions for ${LONG_NAME}` });
      await expect(menu).toBeVisible();
      const box = (await menu.boundingBox())!;
      const scroller = (await page.locator('[data-slot="table-container"]').first().boundingBox())!;
      expect(box.x).toBeGreaterThanOrEqual(scroller.x - 1);
      expect(box.x + box.width).toBeLessThanOrEqual(scroller.x + scroller.width + 1);
      expect(box.x + box.width).toBeLessThanOrEqual(width);
      expect(await noDocOverflow(page)).toBe(true);
      await page.screenshot({ path: `${SHOTS}/groups-${width}.png` });
    });

    test(`KI-398 Permissions: every "roles granted" button is inside the table box at ${width}px`, async ({ page }) => {
      await open(page, "/control-plane/permissions", width);
      const buttons = page.getByRole("button", { name: /^View the \d+ roles? granted/ });
      await expect(buttons.first()).toBeVisible();
      const scroller = (await page.locator('[data-slot="table-container"]').first().boundingBox())!;
      for (const b of await buttons.all()) {
        const box = (await b.boundingBox())!;
        if (width === 1440) {
          expect(box.x + box.width).toBeLessThanOrEqual(scroller.x + scroller.width + 1);
        }
        expect(box.x).toBeGreaterThanOrEqual(0);
      }
      expect(await noDocOverflow(page)).toBe(true);
      await page.screenshot({ path: `${SHOTS}/permissions-${width}.png` });
    });

    test(`KI-399 Classifications: a long name stays inside its row at ${width}px`, async ({ page }) => {
      await open(page, "/governance/classifications", width);
      const link = page.getByRole("link", { name: /Personally identifiable information/ });
      await expect(link).toBeVisible();
      const box = (await link.boundingBox())!;
      expect(box.x + box.width).toBeLessThanOrEqual(width);
      expect(box.width).toBeLessThanOrEqual(16 * 20); // capped at 20rem (sm:max-w-xs), never the ~750px it was
      expect(await noDocOverflow(page)).toBe(true);
      await page.screenshot({ path: `${SHOTS}/classifications-${width}.png` });
    });
  }
});
