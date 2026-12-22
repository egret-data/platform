import { test, expect, type Page } from "@playwright/test";
import { FakeSheetsServer, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";

/**
 * F5 in a real browser over the in-memory sheets server: go to row lands on the exact row of a 1M-row tab,
 * Ctrl+Down asks /edge and lands on its answer, a whole-column and a range selection are summarised by
 * /summary. Proves the UI wiring and scrolling, not the backend (see sheets-status-real.spec.ts).
 * Opt-in: EGRET_E2E_SHEETS_STATUS_MOCK=1 with Vite on EGRET_E2E_BASE_URL.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_STATUS_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const GUTTER = 56;
const HEADER = 44;
const ROW = 21;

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

async function open(page: Page) {
  const server = new FakeSheetsServer();
  server.total = 1_000_000;
  await mockApi(page, server);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.addInitScript(() => localStorage.setItem("egret-theme", "light"));
  await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
  const grid = page.locator('[data-name="sheet-grid"]');
  await expect(grid.locator("canvas").first()).toBeVisible();
  await expect(page.getByText("1,000,000 rows")).toBeVisible();
  return { server, grid, box: (await grid.boundingBox())! };
}

/** The grid's accessible cell for a data column (Glide counts the row-number gutter as column 0). */
const cell = (page: Page, col: number, row: number) => page.locator(`#glide-cell-${col + 1}-${row}`);

/** `page.mouse.click` has no modifiers option: hold Shift on the keyboard around the click. */
async function shiftClick(page: Page, x: number, y: number) {
  await page.keyboard.down("Shift");
  await page.mouse.click(x, y);
  await page.keyboard.up("Shift");
}

test.describe("Sheets status bar, go to row, Ctrl+Arrow (mock API)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_STATUS_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(120_000);

  test("go to row 500,000 lands on exactly that row", async ({ page }) => {
    const { server } = await open(page);
    await page.getByRole("button", { name: "Go to row" }).click();
    await page.getByRole("textbox", { name: "Row number" }).fill("500,000");
    await page.keyboard.press("Enter");

    const target = cell(page, 0, 499_999);
    await expect(target).toHaveAttribute("aria-selected", "true");
    await expect(target).toHaveText(server.cellAt(499_999, 0).v as string);
    expect(server.windows.some((w) => w.offset <= 499_999 && w.offset + w.limit > 499_999)).toBe(true);
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/f5-go-to-row.png` });
  });

  test("Ctrl+Down asks /edge and lands on its answer; Ctrl+Up comes back", async ({ page }) => {
    const { server, box } = await open(page);
    await page.mouse.click(box.x + GUTTER + 40, box.y + HEADER + ROW * 2 + 10);
    await expect(cell(page, 0, 2)).toHaveAttribute("aria-selected", "true");

    await page.keyboard.press("Control+ArrowDown");
    await expect(cell(page, 0, 999_999)).toHaveAttribute("aria-selected", "true");
    expect(server.edges.at(-1)).toMatchObject({ column: "order_id", from_row: 2, dir: "down" });

    await page.keyboard.press("Control+ArrowUp");
    await expect(cell(page, 0, 0)).toHaveAttribute("aria-selected", "true");
    expect(server.edges.at(-1)).toMatchObject({ from_row: 999_999, dir: "up" });
  });

  test("a whole column is summarised with rows all, a range with {from,to}", async ({ page }) => {
    const { server, box } = await open(page);
    const summary = page.getByRole("group", { name: "Selection summary" });

    await page.mouse.click(box.x + GUTTER + 20, box.y + HEADER / 2);
    await expect(summary).toContainText("Count1,000,000");
    await expect(summary).toContainText("Sum98765432109876543210.55");
    expect(server.summaries.at(-1)?.rows).toBe("all");
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/f5-summary-column.png` });

    await page.mouse.click(box.x + GUTTER + 40, box.y + HEADER + 10);
    await shiftClick(page, box.x + GUTTER + 40, box.y + HEADER + ROW * 9 + 10);
    await expect(summary).toContainText("Count10");
    expect(server.summaries.at(-1)?.rows).toEqual({ from: 0, to: 10 });
  });

});
