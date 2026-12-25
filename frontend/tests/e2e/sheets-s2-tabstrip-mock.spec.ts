import { test, expect, type Page } from "@playwright/test";
import type { SheetTab } from "../../src/api/generated/model";
import { FakeSheetsServer, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";

/**
 * S2 F4: the tab strip for data and sheet tabs in a real browser, against the in-memory sheets server: kind icons,
 * the + menu, name checks, drag reorder and the tab shortcuts. Proves the UI, not the backend.
 * Opt-in: EGRET_E2E_SHEETS_TABSTRIP_MOCK=1 with Vite on EGRET_E2E_BASE_URL. Screenshots go to EGRET_E2E_SHOTS,
 * never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_TABSTRIP_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;

async function mockApi(page: Page, server: FakeSheetsServer) {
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
    const reply = server.handle(req.method(), `${path}${new URL(req.url()).search}`, req.postDataJSON() ?? undefined, new Headers(req.headers()));
    return route.fulfill({
      status: reply.status,
      contentType: "application/json",
      headers: reply.headers,
      body: reply.body === undefined ? undefined : JSON.stringify(reply.body),
    });
  });
}

/** Orders and Customers (data tabs) and Plan (a sheet tab, spec §7.2). */
function seed(): FakeSheetsServer {
  const server = new FakeSheetsServer();
  server.dataAsOf = "2026-12-20T07:45:00Z";
  const tab = server.workbook.doc.tabs![0]!;
  server.workbook.doc.tabs!.push({ ...tab, key: "t2", name: "Customers" });
  server.workbook.doc.tabs!.push({ key: "t3", name: "Plan", kind: "sheet" } satisfies SheetTab);
  return server;
}

async function openScreen(page: Page, server: FakeSheetsServer, theme: "light" | "dark" = "light") {
  await mockApi(page, server);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
  await expect(page.locator('[data-name="sheet-grid"] canvas').first()).toBeVisible();
}

test.describe("Tab strip for two kinds, mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_TABSTRIP_MOCK=1 (mock API, Vite dev server)");

  for (const theme of ["light", "dark"] as const) {
    test(`kind icons and the + menu, ${theme}`, async ({ page }) => {
      await openScreen(page, seed(), theme);
      await expect(page.getByRole("tab", { name: "Orders" })).toHaveAccessibleDescription("Data tab");
      await expect(page.getByRole("tab", { name: "Plan" })).toHaveAccessibleDescription("Sheet tab");
      await page.getByRole("button", { name: "Add sheet" }).click();
      await expect(page.getByRole("menuitem", { name: "New sheet tab" })).toBeVisible();
      await expect(page.getByRole("menuitem", { name: "New data tab…" })).toBeVisible();
      await page.waitForTimeout(300);
      if (SHOTS) {
        await page.screenshot({ path: `${SHOTS}/tabstrip-plus-menu-${theme}.png`, clip: { x: 0, y: 0, width: 1440, height: 420 } });
      }
    });
  }

  test("New sheet tab adds Sheet1, selects it and saves it with kind sheet and no content", async ({ page }) => {
    const server = seed();
    await openScreen(page, server);
    await page.getByRole("button", { name: "Add sheet" }).click();
    await page.getByRole("menuitem", { name: "New sheet tab" }).click();
    await expect(page.getByRole("tab", { name: "Sheet1" })).toHaveAttribute("aria-selected", "true");
    await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible();
    await expect.poll(() => server.puts.length, { timeout: 8000 }).toBe(1);
    const added = server.puts[0]!.doc.tabs!.find((t) => t.name === "Sheet1") as unknown as Record<string, unknown>;
    expect(added).toEqual({ key: expect.any(String), name: "Sheet1", kind: "sheet" });
  });

  test("a new sheet tab takes a typed formula: A1 =1+2, Enter sends a set op to the tab's cells endpoint", async ({ page }) => {
    const server = seed();
    await openScreen(page, server);
    await page.getByRole("button", { name: "Add sheet" }).click();
    await page.getByRole("menuitem", { name: "New sheet tab" }).click();
    // The sheet tab is opened once its first save has landed.
    await expect.poll(() => server.puts.length, { timeout: 8000 }).toBe(1);
    const grid = page.locator('[data-name="sheet-tab-grid"]');
    await expect(grid.locator("canvas").first()).toBeVisible();
    await page.waitForTimeout(300);
    const box = (await grid.boundingBox())!;
    const key = server.puts[0]!.doc.active_tab!;
    // A1: right of the 46px row gutter and under the 24px column header.
    await page.mouse.click(box.x + 46 + 40, box.y + 24 + 10);
    // Enter opens the cell editor; the formula editor takes focus before the text goes in.
    // Typing starts the editor; no delay between keys: the keys after the first must not be lost while the editor takes focus.
    await page.keyboard.type("=1+2");
    await page.keyboard.press("Enter");
    await expect.poll(() => server.sheetOps.length, { timeout: 8000 }).toBe(1);
    expect(server.sheetOps[0]!.tab).toBe(key);
    expect(server.sheetOps[0]!.body).toEqual({ session: expect.any(String), ops: [{ op: "set", r: 0, c: 0, input: "=1+2" }] });
  });

  test("a duplicate name in another case is refused in plain words", async ({ page }) => {
    const server = seed();
    await openScreen(page, server);
    await page.getByRole("tab", { name: "Plan" }).dblclick();
    const field = page.getByRole("textbox", { name: "Tab name" });
    await field.fill("customers");
    await field.press("Enter");
    await expect(page.getByRole("alert")).toHaveText("Another tab is already called “Customers”. Choose a different name.");
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/tabstrip-rename-error-light.png`, clip: { x: 0, y: 0, width: 1440, height: 300 } });
    await field.press("Escape");
    await expect(page.getByRole("tab", { name: "Plan" })).toBeFocused();
    // The double-click selected Plan, which is saved; no name changed.
    await page.waitForTimeout(1800);
    for (const put of server.puts) expect(put.doc.tabs!.map((t) => t.name)).toEqual(["Orders", "Customers", "Plan"]);
  });

  test("dragging Orders onto Plan moves it there and saves the order", async ({ page }) => {
    const server = seed();
    await openScreen(page, server);
    await page.getByRole("tab", { name: "Orders" }).dragTo(page.getByRole("tab", { name: "Plan" }));
    await expect(page.getByRole("tab")).toHaveText(["Customers", "Plan", "Orders"].map((n) => new RegExp(n)));
    await expect.poll(() => server.puts.length, { timeout: 8000 }).toBe(1);
    expect(server.puts[0]!.doc.tabs!.map((t) => t.name)).toEqual(["Customers", "Plan", "Orders"]);
  });

  test("Alt+Down and Ctrl+Shift+PgDn switch tabs and keep focus on the strip", async ({ page }) => {
    await openScreen(page, seed());
    await page.getByRole("tab", { name: "Orders" }).focus();
    await page.keyboard.press("Alt+ArrowDown");
    await expect(page.getByRole("tab", { name: "Customers" })).toHaveAttribute("aria-selected", "true");
    await expect(page.getByRole("tab", { name: "Customers" })).toBeFocused();
    await page.keyboard.press("Control+Shift+PageDown");
    await expect(page.getByRole("tab", { name: "Plan" })).toHaveAttribute("aria-selected", "true");
    await expect(page.getByRole("tab", { name: "Plan" })).toBeFocused();
    await page.keyboard.press("Alt+ArrowUp");
    await expect(page.getByRole("tab", { name: "Customers" })).toBeFocused();
  });
  test("from the grid: Alt+Down and Ctrl+Shift+PgDn switch data and sheet tabs; the cell editor keeps its keys", async ({ page }) => {
    await openScreen(page, seed());
    const dataGrid = page.locator('[data-name="sheet-grid"] canvas[tabindex="0"]');
    const box = (await dataGrid.boundingBox())!;
    await page.mouse.click(box.x + 120, box.y + 40);
    await expect(dataGrid).toBeFocused();
    await page.keyboard.press("Alt+ArrowDown");
    await expect(page.getByRole("tab", { name: "Customers" })).toHaveAttribute("aria-selected", "true");
    await expect(page.locator('[data-name="sheet-grid"] canvas[tabindex="0"]')).toBeFocused();
    await page.keyboard.press("Control+Shift+PageDown");
    await expect(page.getByRole("tab", { name: "Plan" })).toHaveAttribute("aria-selected", "true");
    const sheetGrid = page.locator('[data-name="sheet-tab-grid"] canvas[tabindex="0"]');
    await expect(sheetGrid).toBeFocused();
    // At the last tab the next-tab key does nothing.
    await page.keyboard.press("Control+Shift+PageDown");
    await expect(page.getByRole("tab", { name: "Plan" })).toHaveAttribute("aria-selected", "true");

    // In the cell editor Alt+Down is the editor's, not a tab switch.
    const sbox = (await sheetGrid.boundingBox())!;
    await page.mouse.click(sbox.x + 46 + 40, sbox.y + 24 + 10);
    await page.keyboard.type("=1", { delay: 80 });
    await page.waitForTimeout(150);
    await page.keyboard.press("Alt+ArrowDown");
    await page.keyboard.press("Control+Shift+PageUp");
    await expect(page.getByRole("tab", { name: "Plan" })).toHaveAttribute("aria-selected", "true");
    await page.keyboard.press("Escape");
    await expect(sheetGrid).toBeFocused();

    await page.keyboard.press("Alt+ArrowUp");
    await expect(page.getByRole("tab", { name: "Customers" })).toHaveAttribute("aria-selected", "true");
    // The data tab's grid comes back once its rows are read; focus lands on it then.
    await expect(page.locator('[data-name="sheet-grid"] canvas[tabindex="0"]')).toBeFocused();
    await page.keyboard.press("Control+Shift+PageUp");
    await expect(page.getByRole("tab", { name: "Orders" })).toHaveAttribute("aria-selected", "true");
  });

  test("at the workspace's max_tabs the + menu and Duplicate are off and say why", async ({ page }) => {
    const server = seed();
    server.settingsOverride = { status: 200, body: { max_tabs: 3, window_max_rows: 500, copy_max_cells: 100000 } };
    await openScreen(page, server);
    await page.getByRole("button", { name: "Add sheet" }).click();
    const why = "This workbook already has the most tabs allowed (3).";
    for (const name of ["New sheet tab", "New data tab…"]) {
      const item = page.getByRole("menuitem", { name });
      await expect(item).toHaveAttribute("aria-disabled", "true");
      await expect(item).toHaveAccessibleDescription(why);
    }
    await page.waitForTimeout(300);
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/tabstrip-max-tabs-light.png`, clip: { x: 0, y: 0, width: 1440, height: 420 } });
    await page.keyboard.press("Escape");
    await page.getByRole("tab", { name: "Orders" }).click({ button: "right" });
    await expect(page.getByRole("menuitem", { name: "Duplicate" })).toHaveAccessibleDescription(why);
  });

  test("Duplicate on a sheet tab saves a copy with the same content ref and a new key", async ({ page }) => {
    const server = seed();
    (server.workbook.doc.tabs![2] as unknown as Record<string, unknown>).content = "c-plan";
    await openScreen(page, server);
    await page.getByRole("tab", { name: "Plan" }).click({ button: "right" });
    await page.waitForTimeout(300);
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/tabstrip-sheet-duplicate-light.png`, clip: { x: 0, y: 0, width: 1440, height: 420 } });
    await page.getByRole("menuitem", { name: "Duplicate" }).click();
    await expect(page.getByRole("tab", { name: "Plan (2)" })).toHaveAttribute("aria-selected", "true");
    await expect.poll(() => server.puts.length, { timeout: 8000 }).toBe(1);
    const saved = server.puts[0]!.doc.tabs! as unknown as Record<string, unknown>[];
    expect(saved[3]).toEqual({ key: expect.any(String), name: "Plan (2)", kind: "sheet", content: "c-plan" });
    expect(saved[3]!.key).not.toBe("t3");
  });

  test("a new data tab's typed name is checked as a rename is", async ({ page }) => {
    await openScreen(page, seed());
    await page.getByRole("button", { name: "Add sheet" }).click();
    await page.getByRole("menuitem", { name: "New data tab…" }).click();
    const dialog = page.getByRole("dialog", { name: "New data tab" });
    const field = dialog.getByRole("textbox", { name: "Tab name" });
    await field.fill("Q1:Q2");
    await expect(dialog.getByRole("alert")).toHaveText("A tab name can't contain any of these characters: [ ] : * ? / \\");
    await expect(field).toHaveAttribute("aria-invalid", "true");
    await expect(dialog.getByRole("button", { name: "Add tab" })).toBeDisabled();
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/tabstrip-new-data-tab-name-error-light.png` });
  });

  test("a refused rename left by clicking away keeps the old name and says why", async ({ page }) => {
    const server = seed();
    await openScreen(page, server);
    await page.getByRole("tab", { name: "Plan" }).dblclick();
    await page.getByRole("textbox", { name: "Tab name" }).fill("a/b");
    await page.getByRole("textbox", { name: "Workbook name" }).click();
    await expect(page.getByRole("tab", { name: "Plan" })).toBeVisible();
    await expect(page.getByText("“a/b” was not saved: A tab name can't contain any of these characters")).toBeVisible();
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/tabstrip-rename-blur-refused-light.png`, clip: { x: 0, y: 0, width: 1440, height: 300 } });
  });
});
