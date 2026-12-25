import { test, expect, type Page } from "@playwright/test";
import { FakeSheetsServer, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";

/**
 * Keys and pointer presses on the Sheets grid and toolbar that only a real browser shows: what a key's own default
 * types into an editor that has just opened, what Glide reports for a column edge, and where focus ends up.
 * Opt-in: EGRET_E2E_SHEETS_EDGES_MOCK=1 with Vite on EGRET_E2E_BASE_URL.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_EDGES_MOCK === "1";
const HARNESS = "/tests/e2e/harness/sheet-tab.html";
const GUTTER = 46;
const HEADER = 24;
const WIDTHS = [140, 120, 120, 120, 120, 120, 120, 120];

type Op = Record<string, unknown> & { op: string };

/** The harness page (one sheet tab under the real menu bar and toolbar) at a zoom; returns the ops it posts. */
async function openSheet(page: Page, zoom = 100): Promise<Op[]> {
  const posted: Op[] = [];
  let rev = 1;
  await page.route(u => u.pathname.startsWith("/api/"), async route => {
    const req = route.request();
    if (req.method() !== "POST" || !new URL(req.url()).pathname.endsWith("/cells")) return route.fulfill({ status: 404, contentType: "application/json", body: "{}" });
    posted.push(...(req.postDataJSON() as { ops: Op[] }).ops);
    rev += 1;
    return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ rev, version: rev, changed: [], styles: [], inverse: [], rows: 40, cols: 8, reload: false }) });
  });
  await page.addInitScript(z => localStorage.setItem("egret.sheets.zoom", String(z)), zoom);
  await page.setViewportSize({ width: 1600, height: 760 });
  await page.goto(`${HARNESS}?full=1`);
  await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible();
  await page.waitForTimeout(300);
  return posted;
}

/** The workbook screen on its data tab, over the in-memory server the component tests use. */
async function openData(page: Page, server: FakeSheetsServer) {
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
    return route.fulfill({ status: reply.status, contentType: "application/json", headers: reply.headers, body: reply.body === undefined ? undefined : JSON.stringify(reply.body) });
  });
  await page.setViewportSize({ width: 1600, height: 900 });
  await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
  await expect(page.locator('[data-name="sheet-grid"] canvas').first()).toBeVisible();
  await expect(page.locator('[data-name="sheet-status-bar"]')).toContainText("1,000");
  await page.waitForTimeout(500);
}

async function goTo(page: Page, address: string) {
  const box = page.getByRole("textbox", { name: "Name box" });
  await box.fill(address);
  await box.press("Enter");
  await expect.poll(() => page.evaluate(() => document.querySelector('[data-name="sheet-tab-grid"]')!.contains(document.activeElement))).toBe(true);
}
const nameBox = (page: Page) => page.getByRole("textbox", { name: "Name box" });
const inGrid = (page: Page) => page.evaluate(() => document.querySelector('[data-name="sheet-tab-grid"]')!.contains(document.activeElement));

test.describe("keys and presses in a real browser (mock)", () => {
  test.skip(!ENABLED, "set EGRET_E2E_SHEETS_EDGES_MOCK=1");

  test("Enter opens a cell with its own text: Enter again and a held Enter write nothing", async ({ page }) => {
    const posted = await openSheet(page);
    await goTo(page, "B2");
    await page.keyboard.press("Enter");
    const editor = page.getByRole("textbox", { name: "Formula", exact: true });
    await expect(editor).toBeFocused();
    await expect(editor).toHaveValue("1250.5");
    await page.keyboard.press("Enter");
    await expect(nameBox(page)).toHaveValue("B3");
    // Held: the key repeats, opening and leaving one cell after the other.
    for (let i = 0; i < 12; i++) await page.keyboard.down("Enter");
    await page.keyboard.up("Enter");
    await page.waitForTimeout(400);
    expect(posted).toEqual([]);
  });

  test("Enter held in the formula bar writes nothing", async ({ page }) => {
    const posted = await openSheet(page);
    await goTo(page, "B2");
    const bar = page.getByRole("textbox", { name: "Formula bar" });
    await bar.click();
    for (let i = 0; i < 9; i++) await page.keyboard.down("Enter");
    await page.keyboard.up("Enter");
    await page.waitForTimeout(400);
    await expect(bar).toHaveValue(/^[^\n]*$/);
    expect(posted).toEqual([]);
  });

  test("a data tab: Enter held on a cell and in a calculated column's formula box saves nothing", async ({ page }) => {
    const server = new FakeSheetsServer();
    server.workbook.doc.tabs![0]!.calculated = [{ id: "c_a", name: "Half", formula: "=[@order_id]/2" }];
    server.columns = [{ id: "c_a", title: "Half", type: "n", key: false, masked: false, calc: true, formula: "=[@order_id]/2", error: null }, ...server.columns];
    await openData(page, server);
    const saves: string[] = [];
    page.on("request", r => {
      if (r.method() === "PUT") saves.push(r.url());
    });
    const box = (await page.locator('[data-name="sheet-grid"]').boundingBox())!;
    await page.mouse.click(box.x + 56 + 40, box.y + 60);
    for (let i = 0; i < 5; i++) await page.keyboard.down("Enter");
    await page.keyboard.up("Enter");
    // The calculated column's formula box: Enter there saves only a changed formula, and adds no line.
    const formula = page.locator('[data-name="formula-bar"] textarea');
    await formula.click();
    await expect(formula).toHaveValue("=[@order_id]/2");
    for (let i = 0; i < 4; i++) await page.keyboard.down("Enter");
    await page.keyboard.up("Enter");
    await page.waitForTimeout(1500);
    await expect(formula).toHaveValue("=[@order_id]/2");
    expect(saves).toEqual([]);
  });
});
