import { test, expect, type Browser, type Page } from "@playwright/test";
import type { Cell } from "../../src/api/generated/model";
import { COLUMNS, FakeSheetsServer, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";

/**
 * S1 F6: the sheets screens at the 1440×900 bar, against the in-memory sheets server the component tests use.
 * Layout checks run always (when enabled); screenshots for the docs are written only when EGRET_E2E_SHOTS is set,
 * never into the repo. Opt-in: EGRET_E2E_SHEETS_F6_MOCK=1 with Vite on EGRET_E2E_BASE_URL.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_F6_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;

/** The body font of the visual bar, written out here so the check does not reuse the app's own measuring code. */
const BODY_FONT = '13px system-ui, -apple-system, "Segoe UI", Roboto, Helvetica, Arial, sans-serif';

const COMMENTS = [
  "furiously regular deposits",
  "carefully final packages haggle blithely",
  "ironic",
  "slyly express requests sleep quickly among",
  "pending accounts",
] as const;

async function mockApi(page: Page, server: FakeSheetsServer) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname;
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
    // The list carries created_by_name now. /members answers 403 as it does without workspace:manage_members, so a
    // regression shows up as a failed request in the shots.
    if (path === `/api/ws/${WS}/members`) return json({ detail: "forbidden" }, 403);
    if (path === `/api/v1/ws/${WS}/sheets` && req.method() === "GET") {
      const trashed = url.searchParams.get("trash") === "true";
      return json({
        items: trashed ? [] : [
          { id: WORKBOOK, name: "Revenue 2026", created_by: "u1", created_by_name: "Alice Nguyen", created_at: "2026-12-01T09:00:00Z", updated_at: "2026-12-22T01:30:00Z", version: 7 },
          { id: "wb2", name: "Customer churn by region", created_by: "u2", created_by_name: "Bob Tran", created_at: "2026-11-14T09:00:00Z", updated_at: "2026-12-19T15:20:00Z", version: 3 },
          { id: "wb3", name: "Line items 100M (spike)", created_by: "u1", created_by_name: "Alice Nguyen", created_at: "2026-12-21T02:00:00Z", updated_at: "2026-12-21T02:10:00Z", version: 1 },
        ],
      });
    }
    const reply = server.handle(req.method(), `${path}${url.search}`, req.postDataJSON() ?? undefined, new Headers(req.headers()));
    return route.fulfill({
      status: reply.status,
      contentType: "application/json",
      headers: reply.headers,
      body: reply.body === undefined ? undefined : JSON.stringify(reply.body),
    });
  });
}

/** Two tabs, a "Data as of" time, the first column frozen, and an `l_comment`-style free-text column. */
function seed(): FakeSheetsServer {
  const server = new FakeSheetsServer();
  server.total = 1_000_000;
  server.dataAsOf = "2026-12-20T07:45:00Z";
  server.columns = [...COLUMNS, { id: "l_comment", title: "l_comment", type: "s", key: false, masked: true }];
  const base = server.cellAt.bind(server);
  server.cellAt = (row: number, col: number): Cell =>
    col === COLUMNS.length ? { t: "s", v: COMMENTS[row % COMMENTS.length]! } : base(row, col);
  const tab = server.workbook.doc.tabs![0]!;
  tab.frozen = { columns: 1 };
  server.workbook.doc.tabs!.push({ ...tab, key: "t2", name: "Customers" });
  return server;
}

const SCALES = [1, 1.25] as const;
const THEMES = ["light", "dark"] as const;

async function open(browser: Browser, theme: (typeof THEMES)[number], scale: number, server: FakeSheetsServer) {
  // 1440×900 CSS pixels at 100%; at 125% the same screen has 1152×720 CSS pixels.
  const context = await browser.newContext({
    viewport: { width: Math.round(1440 / scale), height: Math.round(900 / scale) },
    deviceScaleFactor: scale,
  });
  const page = await context.newPage();
  await mockApi(page, server);
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  return { context, page };
}

async function openWorkbook(page: Page) {
  await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
  const grid = page.locator('[data-name="sheet-grid"]');
  await expect(grid.locator("canvas").first()).toBeVisible();
  await expect(page.getByText(/Data as of .* UTC/)).toBeVisible();
  await expect(page.locator('[data-name="sheet-status-bar"]')).toContainText("1,000,000");
  await page.waitForTimeout(600);
  return grid;
}

test.describe("Sheets F6 polish, mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_F6_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(180_000);

  for (const theme of THEMES) {
    for (const scale of SCALES) {
      const tag = `${theme}-${scale === 1 ? "100" : "125"}`;

      test(`${tag}: list, workbook, column menu, version history, access message`, async ({ browser }) => {
        const server = seed();
        const { context, page } = await open(browser, theme, scale, server);

        const memberCalls: string[] = [];
        page.on("request", (r) => { if (new URL(r.url()).pathname.endsWith("/members")) memberCalls.push(r.url()); });
        await page.goto(`/explore/${WS}/sheets`);
        await expect(page.getByText("Customer churn by region")).toBeVisible();
        await expect(page.getByRole("row", { name: /Customer churn by region/ })).toContainText("Bob Tran");
        await expect(page.getByRole("row", { name: /Revenue 2026/ })).toContainText("You");
        expect(memberCalls).toEqual([]);
        await page.waitForTimeout(300);
        if (SHOTS) await page.screenshot({ path: `${SHOTS}/list-${tag}.png` });

        // The new-workbook dialog opens over the list.
        await page.getByRole("button", { name: "+ Workbook" }).click();
        await expect(page.getByRole("dialog")).toBeVisible();
        await page.waitForTimeout(300);
        if (SHOTS) await page.screenshot({ path: `${SHOTS}/new-workbook-${tag}.png` });
        await page.keyboard.press("Escape");
        await expect(page.getByRole("dialog")).toHaveCount(0);

        const grid = await openWorkbook(page);
        // The whole workbook fits the screen: the status bar sits above the footer and nothing scrolls, neither the
        // document nor the app's <main>.
        const bar = (await page.locator('[data-name="sheet-status-bar"]').boundingBox())!;
        const main = (await page.locator("main").boundingBox())!;
        expect(bar.y + bar.height).toBeLessThanOrEqual(main.y + main.height);
        expect(await page.evaluate(() => document.scrollingElement!.scrollHeight - window.innerHeight)).toBeLessThanOrEqual(0);
        expect(await page.locator("main").evaluate((m) => m.scrollHeight - m.clientHeight)).toBeLessThanOrEqual(0);
        if (SHOTS) await page.screenshot({ path: `${SHOTS}/workbook-${tag}.png` });

        // A ten-row range in the numeric column: the status bar sums it.
        const box = (await grid.boundingBox())!;
        await page.mouse.click(box.x + 56 + 60, box.y + 60);
        await page.keyboard.down("Shift");
        await page.mouse.click(box.x + 56 + 60, box.y + 60 + 21 * 9);
        await page.keyboard.up("Shift");
        await expect(page.locator('[data-name="sheet-status-bar"]')).toContainText("Sum");
        await page.waitForTimeout(200);
        if (SHOTS) await page.screenshot({ path: `${SHOTS}/status-summary-${tag}.png` });

        // Go to row by keyboard, and focus is back in the grid afterwards.
        await page.keyboard.press("Control+g");
        await page.getByRole("textbox", { name: "Row number" }).fill("500000");
        await page.keyboard.press("Enter");
        await expect(page.getByRole("dialog")).toHaveCount(0);
        await expect.poll(() => page.evaluate(() => document.activeElement?.closest('[data-name="sheet-grid"]') !== null)).toBe(true);

        // Column menu from the first column's header.
        await page.mouse.click(box.x + 56 + 60, box.y + 22, { button: "right" });
        await expect(page.getByRole("menu", { name: "Column order_id" })).toBeVisible();
        await page.waitForTimeout(200);
        if (SHOTS) await page.screenshot({ path: `${SHOTS}/column-menu-${tag}.png` });
        await page.keyboard.press("Escape");

        // Version history.
        await page.getByRole("menuitem", { name: "File" }).click();
        await page.getByRole("menuitem", { name: "Version history" }).click();
        await expect(page.getByText("Ada Lovelace").first()).toBeVisible();
        await page.waitForTimeout(200);
        if (SHOTS) await page.screenshot({ path: `${SHOTS}/version-history-${tag}.png` });
        // The grid reflows beside the panel instead of running under it: its frame ends where the panel starts, and
        // scrolling right brings the last column fully into view.
        const panel = (await page.getByRole("complementary", { name: "Version history" }).boundingBox())!;
        const reflowed = (await grid.boundingBox())!;
        expect(reflowed.x + reflowed.width).toBeLessThanOrEqual(panel.x + 1);
        const scroller = grid.locator(".dvn-scroller").first();
        await scroller.evaluate((el) => { el.scrollLeft = el.scrollWidth; });
        await page.waitForTimeout(300);
        if (SHOTS) await page.screenshot({ path: `${SHOTS}/version-history-scrolled-${tag}.png` });
        await scroller.evaluate((el) => { el.scrollLeft = 0; });

        // Access message: the tab's source answers 403 source_forbidden.
        server.onOpen = () => ({ status: 403, body: { error: "no", code: "source_forbidden", object: "sales.orders" } });
        await page.reload();
        await expect(page.getByText(/You do not have access to/)).toBeVisible();
        await page.waitForTimeout(200);
        if (SHOTS) await page.screenshot({ path: `${SHOTS}/access-message-${tag}.png` });
        await context.close();
      });
    }
  }

  test("Ctrl+C on a million-row column says the copy limit at once and the tab stays responsive; a small range copies", async ({ browser }) => {
    const server = seed();
    const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, permissions: ["clipboard-read", "clipboard-write"] });
    const page = await context.newPage();
    await mockApi(page, server);
    const grid = await openWorkbook(page);
    const box = (await grid.boundingBox())!;

    // The second column from row 1 to the last row: one column × 1,000,000 rows.
    await page.mouse.click(box.x + 56 + 140 + 60, box.y + 60);
    await page.keyboard.press("Control+Shift+ArrowDown");
    const started = Date.now();
    await page.keyboard.press("Control+c");
    await expect(page.getByText("This selection has 1,000,000 cells. Copy takes up to 100,000: select fewer cells.")).toBeVisible({ timeout: 2_000 });
    // The main thread answers straight away: no million-cell read is running.
    expect(await page.evaluate(() => 1 + 1)).toBe(2);
    expect(Date.now() - started).toBeLessThan(2_000);

    // Rows 3–4 of the first column (a click on another cell than the active one): a new selection clears the
    // message, which moves the grid up, and the copy is TSV.
    await page.mouse.click(box.x + 56 + 60, box.y + 60 + 21 * 4);
    await expect(page.getByText(/Copy takes up to/)).toHaveCount(0);
    const moved = (await grid.boundingBox())!;
    await page.mouse.click(moved.x + 56 + 60, moved.y + 60 + 21 * 2);
    await page.keyboard.press("Shift+ArrowDown");
    await expect(page.locator('[data-name="sheet-status-bar"]')).toContainText(/Count\s*2/);
    await page.keyboard.press("Control+c");
    const expected = [2, 3].map((row) => (server.cellAt(row, 0) as { v: string }).v).join("\r\n");
    await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(expected);
    await context.close();
  });

  for (const theme of THEMES) {
    test(`${theme}: a long free-text column is fitted to the widest of several rows, measured on a separate canvas`, async ({ browser }) => {
      const server = seed();
      // Put l_comment first and freeze it, so the freeze line marks its right edge.
      const comment = server.columns[server.columns.length - 1]!;
      server.columns = [comment, ...server.columns.slice(0, -1)];
      const base = server.cellAt;
      server.cellAt = (row: number, col: number): Cell => (col === 0 ? base(row, COLUMNS.length) : base(row, col - 1));
      const { context, page } = await open(browser, theme, 1, server);
      const grid = await openWorkbook(page);

      // A canvas of our own inside the grid's frame: same inherited CSS as the grid's canvas (dark mode's page-wide
      // letter-spacing reaches canvas text), none of the app's measuring code.
      const widest = await grid.evaluate(
        (frame, [texts, font]) => {
          const canvas = document.createElement("canvas");
          frame.appendChild(canvas);
          const ctx = canvas.getContext("2d")!;
          ctx.font = font;
          const width = Math.max(...texts.map((t) => ctx.measureText(t).width));
          canvas.remove();
          return width;
        },
        [[...COMMENTS], BODY_FONT] as const,
      );
      const gridBox = (await grid.boundingBox())!;
      const divider = (await page.locator('[data-name="frozen-divider"]').boundingBox())!;
      const gutter = 56;
      const width = divider.x + 1 - gridBox.x - gutter;
      expect(width).toBeGreaterThanOrEqual(130);
      // Wide enough for the widest of the sampled rows (row 3, not the first), with the cell padding.
      expect(width).toBeGreaterThanOrEqual(Math.ceil(widest) + 2 * 8);
      await context.close();
    });
  }
});
