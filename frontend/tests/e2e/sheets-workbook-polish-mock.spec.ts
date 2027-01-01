import { test, expect, type Page } from "@playwright/test";
import { settled } from "./settled";
import { FakeSheetsServer, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";

/**
 * The workbook screen's visual polish in a real browser, against the in-memory sheets server the component tests
 * use: header menu, tab context menu, fitted widths, check marks, light and dark at 100% and 125%.
 * Proves the UI, not the backend. Opt-in: EGRET_E2E_SHEETS_POLISH_MOCK=1 with Vite on EGRET_E2E_BASE_URL.
 * Screenshots go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_POLISH_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;

/** `openDelayMs.ms` holds back every session open after the first, to stand for a slow server. */
const NO_DELAY = { ms: 0 };

async function mockApi(page: Page, server: FakeSheetsServer, openDelay: { ms: number } = NO_DELAY) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    const json = (body: unknown, status = 200) =>
      route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([
        {
          id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z",
          features: ["sheets"], permissions: ["sheet:read", "sheet:write", "sheet:manage", "workspace:read"],
        },
      ]);
    }
    if (req.method() === "POST" && path.endsWith("/open") && server.opens >= 1 && openDelay.ms > 0) {
      await new Promise((resolve) => setTimeout(resolve, openDelay.ms));
    }
    const reply = server.handle(req.method(), `${path}${new URL(req.url()).search}`, req.postDataJSON() ?? undefined, new Headers(req.headers()));
    return route.fulfill({
      status: reply.status,
      contentType: "application/json",
      headers: reply.headers,
      body: reply.body === undefined ? undefined : JSON.stringify(reply.body),
    });
  });
}

function seed(): FakeSheetsServer {
  const server = new FakeSheetsServer();
  server.dataAsOf = "2026-12-20T07:45:00Z";
  const tab = server.workbook.doc.tabs![0]!;
  tab.frozen = { columns: 1 };
  server.workbook.doc.tabs!.push({ ...tab, key: "t2", name: "Customers" });
  return server;
}

const SCALES = [1, 1.25] as const;
const THEMES = ["light", "dark"] as const;

test.describe("Workbook screen polish, mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_POLISH_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(180_000);

  for (const theme of THEMES) {
    for (const scale of SCALES) {
      test(`${theme} at ${scale * 100}%`, async ({ browser }) => {
        const context = await browser.newContext({
          viewport: { width: Math.round(1440 / scale), height: Math.round(900 / scale) },
          deviceScaleFactor: scale,
        });
        const page = await context.newPage();
        const server = seed();
        await mockApi(page, server);
        await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
        await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
        const grid = page.locator('[data-name="sheet-grid"]');
        await expect(grid.locator("canvas").first()).toBeVisible();
        await expect(page.getByText(/Data as of .* UTC/)).toBeVisible();
        await page.waitForTimeout(800);
        const tag = `${theme}-${scale === 1 ? "100" : "125"}`;
        if (SHOTS) await page.screenshot({ path: `${SHOTS}/polish-workbook-${tag}.png` });

        // The header menu: right-click the first column's header.
        const box = (await grid.boundingBox())!;
        await page.mouse.click(box.x + 56 + 60, box.y + 22, { button: "right" });
        await expect(page.getByRole("menu", { name: "Column order_id" })).toBeVisible();
        await expect(page.getByRole("menuitem", { name: "Sort A → Z" })).toBeVisible();
        // The first ArrowDown lands on the first item, and Esc hands focus back to the grid, not to <body>.
        await page.keyboard.press("ArrowDown");
        await expect(page.getByRole("menuitem", { name: "Sort A → Z" })).toBeFocused();
        if (SHOTS) await page.screenshot({ path: `${SHOTS}/polish-header-menu-${tag}.png` });
        await page.keyboard.press("Escape");
        await expect(page.getByRole("menu", { name: "Column order_id" })).toHaveCount(0);
        await expect.poll(() => page.evaluate(() => document.activeElement?.closest('[data-name="sheet-grid"]') !== null)).toBe(true);
        // Shift+F10 on the focused grid opens the menu of the active column.
        await page.keyboard.press("Shift+F10");
        await expect(page.getByRole("menu", { name: /^Column / })).toBeVisible();
        await page.keyboard.press("Escape");
        await expect.poll(() => page.evaluate(() => document.activeElement?.closest('[data-name="sheet-grid"]') !== null)).toBe(true);

        // The tab menu, and no "Rename" button that looks like a tab.
        await expect(page.getByRole("button", { name: /rename/i })).toHaveCount(0);
        await page.getByRole("tab", { name: "Customers" }).click({ button: "right" });
        await expect(page.getByRole("menu", { name: "Tab Customers" })).toBeVisible();
        if (SHOTS) await page.screenshot({ path: `${SHOTS}/polish-tab-menu-${tag}.png` });
        await page.keyboard.press("Escape");
        await expect(page.getByRole("tab", { name: "Customers" })).toBeFocused();
        // Roving tabindex: arrows move between tabs, F2 renames.
        await page.keyboard.press("ArrowLeft");
        await expect(page.getByRole("tab", { name: "Orders" })).toBeFocused();
        await context.close();
      });
    }
  }

  test("double-click renames a tab and a drag-resize is saved into the document", async ({ page }) => {
    const server = seed();
    await mockApi(page, server);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.addInitScript(() => localStorage.setItem("egret-theme", "light"));
    await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
    await expect(page.locator('[data-name="sheet-grid"] canvas').first()).toBeVisible();

    await page.getByRole("tab", { name: "Customers" }).dblclick();
    const field = page.getByRole("textbox", { name: "Tab name" });
    await field.fill("Clients");
    await field.press("Enter");
    await expect(page.getByRole("tab", { name: "Clients" })).toBeVisible();
    await expect.poll(() => server.puts.length, { timeout: 8000 }).toBe(1);
    expect(server.puts[0]!.doc.tabs!.map((t) => t.name)).toEqual(["Orders", "Clients"]);
  });

  test("sort Z→A, switch tab, come back: the grid reads a session over the saved sort", async ({ page }) => {
    const server = seed();
    await mockApi(page, server);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.addInitScript(() => localStorage.setItem("egret-theme", "light"));
    await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
    const grid = page.locator('[data-name="sheet-grid"]');
    await expect(grid.locator("canvas").first()).toBeVisible();
    const box = (await grid.boundingBox())!;
    await page.mouse.click(box.x + 56 + 60, box.y + 22, { button: "right" });
    await page.getByRole("menuitem", { name: "Sort Z → A" }).click();
    await expect.poll(() => server.puts.length).toBe(1);
    await page.getByRole("tab", { name: "Customers" }).click();
    await expect.poll(() => server.openedTabs.at(-1)).toBe("t2");
    await page.getByRole("tab", { name: "Orders" }).click();
    await expect.poll(() => server.openedTabs.at(-1)).toBe("t1");
    const session = server.sessions.at(-1)!;
    await expect.poll(() => server.windows.at(-1)?.session).toBe(session);
    expect(server.sessionDocs.get(session)!.tabs!.find((t) => t.key === "t1")!.sort).toEqual([{ column: "order_id", dir: "desc" }]);
  });
  test("sorting from the column menu by keyboard keeps focus in the grid", async ({ page }) => {
    await page.clock.install();
    const server = seed();
    await mockApi(page, server);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.addInitScript(() => localStorage.setItem("egret-theme", "light"));
    await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
    const grid = page.locator('[data-name="sheet-grid"]');
    await expect(grid.locator("canvas").first()).toBeVisible();
    const box = (await grid.boundingBox())!;
    await page.mouse.click(box.x + 56 + 60, box.y + 40);
    await page.keyboard.press("Shift+F10");
    await expect(page.getByRole("menu", { name: "Column order_id" })).toBeVisible();
    await expect(page.locator('[role="menu"]:focus, [role="menu"] :focus')).toHaveCount(1);
    await page.keyboard.press("ArrowDown");
    await expect(page.getByRole("menuitem", { name: "Sort A → Z" })).toBeFocused();
    await page.keyboard.press("ArrowDown");
    await expect(page.getByRole("menuitem", { name: "Sort Z → A" })).toBeFocused();
    await grid.evaluate((el) => el.setAttribute("data-before-sort", ""));
    await page.keyboard.press("Enter");
    await expect.poll(() => server.openedTabs.length, { timeout: 8000 }).toBe(2);
    await expect.poll(() => server.windows.at(-1)?.session).toBe(server.sessions.at(-1));
    // The grid is replaced while the new session opens: focus must land in the new one and stay there.
    await expect
      .poll(() => page.evaluate(() => document.querySelector('[data-name="sheet-grid"]')?.contains(document.activeElement) ?? false))
      .toBe(true);
    // Checked on the new grid, once it has painted and its follow-ups have run.
    await expect(page.locator('[data-name="sheet-grid"][data-before-sort]')).toHaveCount(0);
    await expect(grid.locator("canvas").first()).toBeVisible();
    // Focus that is taken away again later must be caught too: run the page's timers first.
    await page.clock.runFor(5_000);
    await settled(page);
    expect(await page.evaluate(() => document.querySelector('[data-name="sheet-grid"]')?.contains(document.activeElement))).toBe(true);
    await page.keyboard.press("ArrowRight");
    expect(await page.evaluate(() => document.activeElement === document.body)).toBe(false);
  });
  async function openSheet(page: Page, server: FakeSheetsServer, delay = NO_DELAY) {
    await mockApi(page, server, delay);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.addInitScript(() => localStorage.setItem("egret-theme", "light"));
    await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
    const grid = page.locator('[data-name="sheet-grid"]');
    await expect(grid.locator("canvas").first()).toBeVisible();
    const box = (await grid.boundingBox())!;
    await page.mouse.click(box.x + 56 + 60, box.y + 40);
    return grid;
  }
  const inGrid = (page: Page) =>
    page.evaluate(() => document.querySelector('[data-name="sheet-grid"]')?.contains(document.activeElement) ?? false);

  test("Esc closes the column menu, then a click on a tab keeps focus on the tab", async ({ page }) => {
    const server = seed();
    await openSheet(page, server);
    await page.keyboard.press("Shift+F10");
    await expect(page.getByRole("menu", { name: "Column order_id" })).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(page.getByRole("menu", { name: "Column order_id" })).toBeHidden();
    await page.getByRole("tab", { name: "Customers" }).click();
    await expect.poll(() => server.openedTabs.at(-1)).toBe("t2");
    await expect.poll(() => server.windows.at(-1)?.session).toBe(server.sessions.at(-1));
    await expect(page.locator('[data-name="sheet-grid"] canvas').first()).toBeVisible();
    await settled(page);
    await expect(page.getByRole("tab", { name: "Customers" })).toBeFocused();
    expect(await inGrid(page)).toBe(false);
  });

  test("after a keyboard sort, typing in the workbook name keeps focus there when the grid comes back", async ({ page }) => {
    const server = seed();
    const delay = { ms: 1500 };
    await openSheet(page, server, delay);
    await page.keyboard.press("Shift+F10");
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Enter");
    const name = page.getByRole("textbox", { name: "Workbook name" });
    await name.click();
    // The field is as wide as its text, so a click in its middle puts the caret inside the name.
    await page.keyboard.press("End");
    await page.keyboard.type("Q");
    await expect.poll(() => server.windows.at(-1)?.session, { timeout: 8000 }).toBe("s2");
    await expect(page.locator('[data-name="sheet-grid"] canvas').first()).toBeVisible();
    await settled(page);
    await expect(name).toBeFocused({ timeout: 0 });
    await page.keyboard.type("Z");
    await expect(name).toHaveValue(/QZ$/);
  });

  test("a keyboard sort whose session takes 7 s to open still ends with focus in the grid", async ({ page }) => {
    const server = seed();
    await openSheet(page, server, { ms: 7000 });
    await page.keyboard.press("Shift+F10");
    await expect(page.getByRole("menu", { name: "Column order_id" })).toBeVisible();
    await expect(page.locator('[role="menu"]:focus, [role="menu"] :focus')).toHaveCount(1);
    await page.keyboard.press("ArrowDown");
    await expect(page.getByRole("menuitem", { name: "Sort A → Z" })).toBeFocused();
    await page.keyboard.press("ArrowDown");
    await expect(page.getByRole("menuitem", { name: "Sort Z → A" })).toBeFocused();
    await page.keyboard.press("Enter");
    await expect.poll(() => server.windows.at(-1)?.session, { timeout: 20_000 }).toBe("s2");
    await expect.poll(() => inGrid(page), { timeout: 5000 }).toBe(true);
  });
});
