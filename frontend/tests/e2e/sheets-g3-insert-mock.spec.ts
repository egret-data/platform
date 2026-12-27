import { expect, test, type Page } from "@playwright/test";
import { FakeObjectsServer, migrated, sheetDoc, table } from "../../src/components/sheets/grid/__tests__/fakeObjectsServer";
import { baseDoc, WB_URL, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";
import type { WorkbookDoc } from "../../src/api/generated/model";

/**
 * Plan G3 F7, F6 and F9 on the workbook page, over a mock API: insert a connected table at a cell, let it fill its sheet and back,
 * sort and filter it from its headers. Opt-in: EGRET_E2E_SHEETS_G3_MOCK=1 with Vite on EGRET_E2E_BASE_URL. Screenshots go to
 * EGRET_E2E_SHOTS.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_G3_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const BASE = process.env.EGRET_E2E_BASE_URL ?? "http://localhost:5173";

/** A sheet column nobody resized. */
const COL = 120;

const shot = async (page: Page, name: string) => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/g3-f7-${name}.png` });
};

async function workbook(page: Page, doc: WorkbookDoc): Promise<FakeObjectsServer> {
  const server = new FakeObjectsServer(doc);
  let held = false;
  const me = { user: { id: "u1", name: "Ada" }, you: true, this_client: true };
  const state = () => ({ status: held ? "held" : "free", holder: held ? me : null, remaining_ms: null, idle_ms: null, handover: null, requests: [], can: { edit: true, take_over: false, comment: false }, rev: server.rev, version: 3, layout_rev: 0, doc_rev: 1, refresh_point_at: null, refresh_min_ms: 1000 });
  const permissions = ["sheet:read", "sheet:write", "sheet:manage", "workspace:read"];
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets"], permissions }]);
    if (path.endsWith("/databases")) return json([{ id: "db1", name: "Warehouse" }]);
    if (path === `${WB_URL}/stream`) return json({ error: "busy", code: "rate_limited" }, 429);
    if (path === `${WB_URL}/edit/start`) {
      held = true;
      return json({ lease_id: "lease-1", renew_every_ms: 15_000, state: state() });
    }
    if (path.startsWith(`${WB_URL}/edit`)) return json(state());
    const reply = server.handle(req.method(), path, req.postData() ? req.postDataJSON() : undefined, new Headers(await req.allHeaders()));
    return route.fulfill({ status: reply.status, contentType: "application/json", headers: reply.headers, body: reply.body === undefined ? undefined : JSON.stringify(reply.body) });
  });
  await page.goto(`${BASE}/explore/${WS}/sheets/${WORKBOOK}`);
  await expect(page.locator("canvas[data-testid='data-grid-canvas']").first()).toBeVisible({ timeout: 30_000 });
  return server;
}

const box = (page: Page, id = "o1") => page.locator(`[data-object-id="${id}"]`);
const inner = (page: Page, id = "o1") => box(page, id).locator(".dvn-scroller");
const firstColumn = (page: Page, id = "o1") => box(page, id).locator('canvas [role="gridcell"][aria-colindex="1"]').allTextContents();
const inTable = (page: Page) => page.evaluate(() => document.activeElement?.closest("[data-object-id]")?.getAttribute("data-object-id") ?? null);
const jump = async (page: Page, to: string) => {
  await page.getByRole("textbox", { name: "Name box" }).fill(to);
  await page.keyboard.press("Enter");
};
async function insertDialog(page: Page, item = "Connected table…") {
  await page.getByRole("menuitem", { name: "Insert", exact: true }).click();
  await page.getByRole("menuitem", { name: item }).click();
  const dialog = page.getByRole("dialog", { name: "Insert a connected table" });
  await dialog.getByRole("combobox", { name: "Database" }).click();
  await page.getByRole("option", { name: "Warehouse" }).click();
  await dialog.getByRole("textbox", { name: "Catalog" }).fill("iceberg");
  await dialog.getByRole("textbox", { name: "Schema" }).fill("sales");
  await dialog.getByRole("textbox", { name: "Table", exact: true }).fill("orders");
  return dialog;
}
/** The header of a table's column, by its place. */
const header = async (page: Page, col: number, id = "o1") => {
  const b = (await box(page, id).boundingBox())!;
  return { x: b.x + col * COL + 40, y: b.y + 21 + 10 };
};
const menuFor = async (page: Page, col: number, id = "o1") => {
  const at = await header(page, col, id);
  await page.mouse.click(at.x, at.y, { button: "right" });
  return page.getByRole("menu", { name: /^Column / });
};

test.describe("Sheets G3: insert, fill, sort and filter a connected table (mock API)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_G3_MOCK=1");

  test("a table goes in at the selected cell and is entered; arrows move in it; one undo from inside takes it out", async ({ page }) => {
    const server = await workbook(page, sheetDoc());
    await jump(page, "C5");
    const gridTop = async () => (await page.locator('[data-name="sheet-tab-grid"]').boundingBox())!.y;
    const top = await gridTop();
    const dialog = await insertDialog(page);
    await shot(page, "dialog");
    await dialog.getByRole("button", { name: "Insert", exact: true }).click();
    await expect(dialog).toBeHidden();
    await expect(box(page)).toBeVisible();
    await expect.poll(() => inTable(page)).toBe("o1");
    await expect(box(page).locator('[role="gridcell"][aria-selected="true"]')).toHaveAttribute("aria-colindex", "1");
    // "You are editing" came above it; the bar that says the table is read-only is as high as the one for a cell.
    const editing = await page.evaluate(() => [...document.querySelectorAll("button")].find((b) => b.textContent === "Done editing")?.parentElement?.getBoundingClientRect().height ?? 0);
    expect(Math.abs((await gridTop()) - top - editing)).toBeLessThan(6);
    const at = (await box(page).boundingBox())!;
    const grid = (await page.locator('[data-name="sheet-tab-grid"]').boundingBox())!;
    // C5: two columns and four rows in; five columns wide, as the server said, caption, header and 15 rows high.
    expect([at.x - grid.x, at.y - grid.y, at.width, at.height]).toEqual([46 + 2 * COL, 24 + 4 * 21, 5 * COL, 17 * 21]);
    await page.keyboard.press("ArrowRight");
    await page.keyboard.press("ArrowDown");
    await expect(box(page).locator('[role="gridcell"][aria-selected="true"]')).toHaveAttribute("aria-colindex", "2");
    await page.keyboard.type("x");
    expect(server.objectOps).toHaveLength(1);
    await shot(page, "inserted");
    // The caption's own menu takes the focus: the table stays on its cells.
    await box(page).getByRole("button", { name: "Actions for orders" }).focus();
    expect((await box(page).boundingBox())!.y - grid.y).toBe(24 + 4 * 21);
    await page.keyboard.press("Shift+Tab");
    await box(page).locator("canvas").first().focus();
    await page.keyboard.press("ControlOrMeta+z");
    await expect(box(page)).toBeHidden();
    expect(server.objects).toEqual([]);
  });

  test("a place that is taken: the server's sentence in the dialog, the form as it was, and a free place works", async ({ page }) => {
    const server = await workbook(page, sheetDoc([table()]));
    await jump(page, "A3");
    const dialog = await insertDialog(page);
    await dialog.getByRole("button", { name: "Insert", exact: true }).click();
    await expect(dialog.getByRole("alert")).toContainText('That would overlap the table "Orders"');
    await expect(dialog.getByRole("textbox", { name: "Catalog" })).toHaveValue("iceberg");
    await shot(page, "refused");
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await jump(page, "A20");
    const again = await insertDialog(page);
    await again.getByRole("button", { name: "Insert", exact: true }).click();
    await expect(again).toBeHidden();
    await expect.poll(() => inTable(page)).toBe("o2");
    expect(server.objects.map((o) => o.anchor)).toEqual([{ r: 2, c: 1 }, { r: 19, c: 0 }]);
  });

  test("a table scrolled down, sorted from its header: it starts at the first row, the other table stays where it was, and the wheel still works", async ({ page }) => {
    const server = await workbook(page, sheetDoc([table({ size: { rows: 5, cols: 3 } }), table({ id: "o2", name: "Items", anchor: { r: 11, c: 1 } })]));
    await expect.poll(() => firstColumn(page)).toContain("11");
    for (const id of ["o1", "o2"]) await inner(page, id).evaluate((e) => e.scrollTo(0, 2100));
    await expect.poll(() => firstColumn(page, "o2")).toContain("1001");
    const menu = await menuFor(page, 0);
    // Under the header it belongs to, not off by the place of the table's layer.
    const head = await header(page, 0);
    const opened = (await menu.boundingBox())!;
    expect(Math.abs(opened.x - (head.x - 40))).toBeLessThan(8);
    expect(Math.abs(opened.y - (head.y + 11))).toBeLessThan(8);
    await shot(page, "header-menu");
    await menu.getByRole("menuitem", { name: "Sort Z → A" }).click();
    await expect.poll(() => firstColumn(page)).toContain("9991");
    expect(await inner(page).evaluate((e) => e.scrollTop)).toBe(0);
    expect(await inner(page, "o2").evaluate((e) => e.scrollTop)).toBe(2100);
    expect(server.objectOps).toHaveLength(1);
    await expect.poll(() => inTable(page)).toBe("o1");
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Shift+F10");
    await expect(page.getByRole("menu", { name: "Column order_id" })).toBeVisible();
  });

  test("a filter shows as a chip; more than fit are behind +N; the chip takes it off", async ({ page }) => {
    const filters = [{ column: "day", op: "gt" as const, values: ["2026-01-01"] }, { column: "paid", op: "eq" as const, values: ["true"] }];
    const server = await workbook(page, sheetDoc([table({ size: { rows: 5, cols: 4 }, filters })]));
    const menu = await menuFor(page, 1);
    await menu.getByRole("menuitem", { name: "Filter…" }).click();
    await page.getByRole("textbox", { name: "Filter value" }).fill("open");
    await page.keyboard.press("Enter");
    await expect(box(page).getByRole("button", { name: "All 3 filters" })).toBeVisible();
    await shot(page, "chips");
    await box(page).getByRole("button", { name: "All 3 filters" }).click();
    const list = page.getByRole("dialog");
    await expect(list.getByRole("listitem")).toHaveCount(3);
    await list.getByRole("button", { name: "Remove filter on status" }).click();
    await expect.poll(() => (server.objects[0] as { filters?: unknown[] }).filters?.length).toBe(2);
    await page.keyboard.press("Escape");
    await box(page).getByRole("button", { name: "Remove filter on day" }).click();
    await expect.poll(() => (server.objects[0] as { filters?: unknown[] }).filters).toEqual([filters[1]]);
  });

  test("a migrated data tab looks as it did, becomes a table over the cells, and fills its sheet again", async ({ page }) => {
    const server = await workbook(page, migrated(baseDoc()));
    await expect(page.getByRole("button", { name: /1,000 rows|Go to row/ }).or(page.getByText("1,000 rows")).first()).toBeVisible();
    await expect(page.getByText("Data as of")).toBeVisible();
    await shot(page, "filled");
    await page.getByRole("menuitem", { name: "Data", exact: true }).click();
    await page.getByRole("menuitem", { name: "Show as a table in the sheet" }).click();
    await expect(box(page, "t1")).toBeVisible();
    await expect.poll(() => inTable(page)).toBe("t1");
    expect((await box(page, "t1").boundingBox())!.width).toBe(5 * COL);
    await shot(page, "unfilled");
    await box(page, "t1").getByRole("button", { name: "Actions for Orders" }).click();
    await page.getByRole("menuitem", { name: "Fill the sheet" }).click();
    await expect(box(page, "t1")).toBeHidden();
    await expect(page.getByText("Data as of")).toBeVisible();
    // The focus is in the grid: the next key is the data's.
    await expect.poll(() => page.evaluate(() => document.activeElement?.closest("canvas") !== null)).toBe(true);
    expect(server.puts).toHaveLength(0);
  });

  test("with moving, resizing and the keys of a table: a new table has handles and its neighbours, its header menu gives the keys back, and one that fills the sheet has none", async ({ page }) => {
    const server = await workbook(page, sheetDoc());
    await jump(page, "C5");
    const dialog = await insertDialog(page);
    await dialog.getByRole("button", { name: "Insert", exact: true }).click();
    await expect.poll(() => inTable(page)).toBe("o1");
    const handles = page.locator("[data-grip]");
    await expect(handles).toHaveCount(3);
    const address = () => page.getByRole("textbox", { name: "Name box" }).inputValue();
    // Up from its first row is the cell above the table, and down from there is the table again.
    await page.keyboard.press("ArrowUp");
    await expect.poll(() => inTable(page)).toBeNull();
    await expect.poll(address).toBe("C4");
    await page.keyboard.press("ArrowDown");
    await expect.poll(() => inTable(page)).toBe("o1");
    // The header's menu by keyboard, and back: the arrows are the table's again.
    await page.keyboard.press("Shift+F10");
    const menu = page.getByRole("menu", { name: "Column order_id" });
    await expect(menu).toBeVisible();
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Escape");
    await expect(menu).toBeHidden();
    await expect.poll(() => inTable(page)).toBe("o1");
    await page.keyboard.press("ArrowRight");
    await expect(box(page).locator('[role="gridcell"][aria-selected="true"]')).toHaveAttribute("aria-colindex", "2");
    await box(page).locator('[data-name="table-caption"]').click({ button: "right", position: { x: 40, y: 10 } });
    await page.getByRole("menuitem", { name: "Fill the sheet" }).click();
    await expect(box(page)).toBeHidden();
    await expect(handles).toHaveCount(0);
    await page.getByRole("menuitem", { name: "Data", exact: true }).click();
    await expect(page.getByRole("menuitem", { name: /^Move or resize table…/ })).toHaveAttribute("aria-disabled", "true");
    await page.getByRole("menuitem", { name: "Show as a table in the sheet" }).click();
    await expect.poll(() => inTable(page)).toBe("o1");
    await expect(handles).toHaveCount(3);
    expect(server.objectOps.map((o) => o.op.op)).toEqual(["object_insert", "object_update", "object_update"]);
  });

  for (const [name, width, dark] of [["dark", 1280, true], ["390", 390, false]] as const) {
    test(`${name}: insert, menu and chips`, async ({ page }) => {
      if (dark) await page.emulateMedia({ colorScheme: "dark" });
      await page.addInitScript((d) => d && localStorage.setItem("egret-theme", "dark"), dark);
      await page.setViewportSize({ width, height: 800 });
      await workbook(page, sheetDoc([table({ anchor: { r: 1, c: 0 }, size: { rows: 5, cols: 3 }, filters: [{ column: "status", op: "eq", values: ["open"] }] })]));
      await expect.poll(() => firstColumn(page)).toContain("11");
      const menu = await menuFor(page, 0);
      await expect(menu).toBeVisible();
      const at = (await menu.boundingBox())!;
      expect(at.x).toBeGreaterThanOrEqual(0);
      expect(at.x + at.width).toBeLessThanOrEqual(width);
      await shot(page, `menu-${name}`);
      await page.keyboard.press("Escape");
      const dialog = await insertDialog(page);
      const insert = dialog.getByRole("button", { name: "Insert", exact: true });
      await insert.scrollIntoViewIfNeeded();
      await shot(page, `dialog-${name}`);
      const b = (await insert.boundingBox())!;
      expect(b.x + b.width).toBeLessThanOrEqual(width);
    });
  }
});
