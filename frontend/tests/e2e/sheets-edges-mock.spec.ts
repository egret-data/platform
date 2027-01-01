import { test, expect, type Page } from "@playwright/test";
import { settled } from "./settled";
import { AUTOSAVE_DEBOUNCE_MS } from "../../src/components/sheets/doc/useWorkbookEditor";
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
async function openSheet(page: Page, zoom = 100, query = ""): Promise<Op[]> {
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
  await page.goto(`${HARNESS}?full=1${query}`);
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
  // A document save waits out a debounce: the tests fire it with `page.clock.runFor` instead of sleeping.
  await page.clock.install();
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
/** Past any pending autosave and its request, by the page's own clock. */
async function pastAutosave(page: Page) {
  await settled(page);
  await page.clock.runFor(AUTOSAVE_DEBOUNCE_MS + 500);
  await settled(page);
}

const nameBox = (page: Page) => page.getByRole("textbox", { name: "Name box" });
const inGrid = (page: Page) => page.evaluate(() => document.querySelector('[data-name="sheet-tab-grid"]')!.contains(document.activeElement));

/**
 * "Nothing was written": write D5 on purpose. Ops leave through one queue in order, so anything written before it
 * would be posted ahead of it and the list could never equal this one.
 */
async function onlyOurWrite(page: Page, posted: Op[], before: Record<string, unknown>[] = []) {
  await page.keyboard.press("Escape");
  await goTo(page, "D5");
  await page.keyboard.type("7");
  await page.keyboard.press("Enter");
  await expect.poll(() => posted).toMatchObject([...before, { op: "set", r: 4, c: 3, input: "7" }]);
  expect(posted).toHaveLength(before.length + 1);
}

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
    await onlyOurWrite(page, posted);
  });

  test("Enter held in the formula bar writes nothing", async ({ page }) => {
    const posted = await openSheet(page);
    await goTo(page, "B2");
    const bar = page.getByRole("textbox", { name: "Formula bar" });
    await bar.click();
    for (let i = 0; i < 9; i++) await page.keyboard.down("Enter");
    await page.keyboard.up("Enter");
    await settled(page);
    await expect(bar).toHaveValue(/^[^\n]*$/);
    await onlyOurWrite(page, posted);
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
    await pastAutosave(page);
    await expect(formula).toHaveValue("=[@order_id]/2");
    expect(saves).toEqual([]);
    // The same box does save a changed formula, once: the silence above was the product's choice.
    await formula.fill("=[@order_id]/3");
    await formula.press("Enter");
    await pastAutosave(page);
    expect(saves).toHaveLength(1);
  });

  /** Where the right edge of column `col` is, inside Glide's grab zone, in the header row. */
  async function edge(page: Page, col: number, zoom: number) {
    const box = (await page.locator('[data-name="sheet-tab-grid"]').boundingBox())!;
    return { x: box.x + (GUTTER + WIDTHS.slice(0, col + 1).reduce((a, b) => a + b, 0)) * zoom - 2, y: box.y + (HEADER / 2) * zoom };
  }
  const drag = async (page: Page, at: { x: number; y: number }, dx: number) => {
    await page.mouse.move(at.x, at.y);
    await page.mouse.down();
    await page.mouse.move(at.x + dx / 2, at.y, { steps: 4 });
    await page.mouse.move(at.x + dx, at.y, { steps: 4 });
    await page.mouse.up();
  };

  for (const percent of [50, 100, 200]) {
    test(`at ${percent} % a dragged column edge saves the width under the pointer, over Glide's own pixel limits`, async ({ page }) => {
      const zoom = percent / 100;
      const posted = await openSheet(page, percent);
      // Column B from 120 to 400: at 200 % that is 800 px on screen.
      await drag(page, await edge(page, 1, zoom), 280 * zoom);
      await expect.poll(() => posted.length).toBe(1);
      const saved = (posted[0] as unknown as { cols: Record<string, number> }).cols["1"]!;
      expect(Math.abs(saved - 400)).toBeLessThanOrEqual(3 / zoom);
      // And back to 60, which is 30 px on screen at 50 %.
      const at = await edge(page, 1, zoom);
      await drag(page, { x: at.x + (saved - 120) * zoom, y: at.y }, (60 - saved) * zoom);
      await expect.poll(() => posted.length).toBe(2);
      expect(Math.abs((posted[1] as unknown as { cols: Record<string, number> }).cols["1"]! - 60)).toBeLessThanOrEqual(3 / zoom);
    });
  }

  test("a press on a column edge saves nothing; a double-click saves the width that fits, once", async ({ page }) => {
    const posted = await openSheet(page);
    const at = await edge(page, 0, 1);
    await page.mouse.move(at.x, at.y);
    await page.mouse.down();
    await page.mouse.up();
    // Not a check: long enough that the grid does not read this press and the next as one double-click.
    await page.waitForTimeout(700);
    await page.mouse.dblclick(at.x, at.y);
    await expect.poll(() => posted.length).toBeGreaterThan(0);
    // One resize and no more, from the press or the double-click.
    await onlyOurWrite(page, posted, [{ op: "resize" }]);
    // "TP. Hồ Chí Minh" at 13 px and the padding.
    const width = (posted[0] as unknown as { cols: Record<string, number> }).cols["0"]!;
    expect(width).toBeGreaterThan(105);
    expect(width).toBeLessThan(135);
  });

  test("a viewer dragging or double-clicking a column edge sends no request", async ({ page }) => {
    const posted = await openSheet(page, 100, "&readonly=1");
    const at = await edge(page, 0, 1);
    await drag(page, at, 80);
    await page.mouse.dblclick(at.x + 80, at.y);
    // A viewer cannot write a sentinel: a press on a cell shows the grid has handled the pointer since.
    const grid = (await page.locator('[data-name="sheet-tab-grid"]').boundingBox())!;
    await page.mouse.click(grid.x + GUTTER + 200, grid.y + HEADER + 100);
    await expect(nameBox(page)).toHaveValue(/^B\d+$/);
    await settled(page);
    expect(posted).toEqual([]);
  });

  test("a data tab: a press on a column edge saves nothing; a drag and a double-click each save once", async ({ page }) => {
    const server = new FakeSheetsServer();
    server.workbook.doc.tabs![0]!.columns = [{ id: "order_id", width: 600 }, { id: "status", width: 200 }];
    await openData(page, server);
    const saved: { id: string; width?: number | null }[][] = [];
    page.on("request", r => {
      if (r.method() === "PUT") saved.push((r.postDataJSON() as { doc: { tabs: { columns: { id: string; width?: number }[] }[] } }).doc.tabs[0]!.columns);
    });
    const width = (id: string) => saved.at(-1)?.find(c => c.id === id)?.width;
    const box = (await page.locator('[data-name="sheet-grid"]').boundingBox())!;
    const wide = { x: box.x + 56 + 600 - 2, y: box.y + 22 };
    const status = { x: wide.x + 200, y: wide.y };
    // Wider than Glide's 500 px limit: a press leaves it alone.
    for (const at of [wide, status]) {
      await page.mouse.move(at.x, at.y);
      await page.mouse.down();
      await page.mouse.up();
      // Past the autosave, and far enough that the next press is not a double-click.
      await pastAutosave(page);
    }
    expect(saved).toEqual([]);
    await drag(page, status, 60);
    // Right after it, so Glide takes the two for a double-click: the second drag's own width is the one kept. Only
    // once the new width is drawn, or the press misses the edge.
    await settled(page);
    await drag(page, { x: status.x + 60, y: status.y }, 40);
    await expect.poll(() => width("status")).toBeGreaterThan(294);
    await pastAutosave(page);
    expect(width("status")).toBeLessThan(304);
    expect(width("order_id")).toBe(600);
    await page.mouse.dblclick(status.x + 100, status.y);
    await expect.poll(() => width("status")).toBeLessThan(140);
    expect(width("status")).toBeGreaterThanOrEqual(80);
  });

  test("size box: Enter with nothing typed goes back to the grid and writes nothing, also after a refused size", async ({ page }) => {
    const posted = await openSheet(page);
    await goTo(page, "B2");
    const size = page.getByRole("combobox", { name: "Font size" });
    await size.focus();
    await page.keyboard.press("Enter");
    await expect.poll(() => inGrid(page)).toBe(true);
    await size.focus();
    await page.keyboard.type("99");
    await page.keyboard.press("Enter");
    await expect(size).toBeFocused();
    await page.keyboard.press("Enter");
    await expect.poll(() => inGrid(page)).toBe(true);
    await onlyOurWrite(page, posted);
  });

  test("size box: Enter and Space on + and - keep the focus there; a click gives it to the grid", async ({ page }) => {
    const posted = await openSheet(page);
    await goTo(page, "B2");
    const plus = page.getByRole("button", { name: "Increase font size" });
    const minus = page.getByRole("button", { name: "Decrease font size" });
    await plus.focus();
    await page.keyboard.press("Enter");
    await page.keyboard.press("Space");
    await expect.poll(() => posted.length).toBe(2);
    await settled(page);
    await expect(plus).toBeFocused({ timeout: 0 });
    await minus.focus();
    await page.keyboard.press("Space");
    await expect.poll(() => posted.length).toBe(3);
    await settled(page);
    await expect(minus).toBeFocused({ timeout: 0 });
    await plus.click();
    await expect.poll(() => inGrid(page)).toBe(true);
  });

  test("size box: the arrows leave it at either end of the text", async ({ page }) => {
    await openSheet(page);
    await goTo(page, "B2");
    const size = page.getByRole("combobox", { name: "Font size" });
    await page.getByRole("button", { name: "Decrease font size" }).focus();
    await page.keyboard.press("ArrowRight");
    await expect(size).toBeFocused();
    // The text is selected on arrival: the first arrow puts the caret at its end, the next moves on.
    await page.keyboard.press("ArrowRight");
    await expect(size).toBeFocused();
    await page.keyboard.press("ArrowRight");
    await expect(page.getByRole("button", { name: "Increase font size" })).toBeFocused();
    await page.keyboard.press("ArrowLeft");
    await expect(size).toBeFocused();
    await page.keyboard.press("ArrowLeft");
    await expect(size).toBeFocused();
    await page.keyboard.press("ArrowLeft");
    await expect(page.getByRole("button", { name: "Decrease font size" })).toBeFocused();
  });
});
