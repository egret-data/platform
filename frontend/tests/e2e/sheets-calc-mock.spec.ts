import { test, expect, type Page } from "@playwright/test";
import type { Cell } from "../../src/components/sheets/grid/source/CellSource";
import { FakeSheetsServer, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";

/**
 * Calculated columns on a data tab in a real browser, against the in-memory sheets server the component tests use:
 * a click on a calculated column's header puts its formula in the formula bar, an error cell says why on hover, and the
 * formula endpoints (answer 503 when Sheets is off) leave a plain note. Proves the UI, not the backend.
 * Opt-in: EGRET_E2E_SHEETS_CALC_MOCK=1 with Vite on EGRET_E2E_BASE_URL. Screenshots go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_CALC_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;

const FORMULA = "=[@order_id]/[@status]";

/** The calculated column is first, so a click at the first header lands on it. Row 1 divides by zero. */
class CalcServer extends FakeSheetsServer {
  override cellAt(row: number, col: number): Cell {
    if (col === 0) return row === 1 ? { t: "e", v: "#DIV/0!", m: "Division by zero" } : { t: "n", v: String(row + 1) };
    return super.cellAt(row, col - 1);
  }
}

function seed(): CalcServer {
  const server = new CalcServer();
  server.dataAsOf = "2026-12-20T07:45:00Z";
  server.columns = [
    { id: "c_ratio", title: "Ratio", type: "n", key: false, masked: false, calc: true, formula: FORMULA, error: null },
    ...server.columns,
  ];
  server.workbook.doc.tabs![0]!.calculated = [{ id: "c_ratio", name: "Ratio", formula: FORMULA }];
  server.workbook.doc.tabs![0]!.order = ["c_ratio", "order_id", "status", "paid", "day", "created"];
  return server;
}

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
    // Sheets off for formula help: the contract answers 503.
    if (url.pathname.endsWith("/sheets/functions") || url.pathname.endsWith("/formula/check")) {
      return json({ error: "Sheets is not enabled", code: "sheets_disabled" }, 503);
    }
    const reply = server.handle(req.method(), `${url.pathname}${url.search}`, req.postDataJSON() ?? undefined, new Headers(req.headers()));
    return route.fulfill({ status: reply.status, contentType: "application/json", headers: reply.headers, body: reply.body === undefined ? undefined : JSON.stringify(reply.body) });
  });
}

for (const theme of ["light", "dark"] as const) {
  test.describe(`Calculated columns, mock API, ${theme}`, () => {
    test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_CALC_MOCK=1 (mock API, Vite dev server)");
    test.setTimeout(120_000);

    test("a header click shows the formula, an error cell explains itself, a saved formula reaches the document", async ({ page }) => {
      const server = seed();
      await mockApi(page, server);
      await page.setViewportSize({ width: 1440, height: 900 });
      await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
      await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
      const grid = page.locator('[data-name="sheet-grid"]');
      await expect(grid.locator("canvas").first()).toBeVisible();
      await expect(page.getByText("Select a calculated column to see and edit its formula.")).toBeVisible();
      await page.waitForTimeout(800);
      const box = (await grid.boundingBox())!;

      // Header click: the first column is the calculated one.
      await page.mouse.click(box.x + 56 + 60, box.y + 22);
      const bar = page.getByRole("textbox", { name: "Formula" });
      await expect(bar).toHaveValue(FORMULA);
      await expect(page.getByText(/Formula help is not available yet/)).toBeVisible();

      // Hover the error cell (row 2): its tooltip names the reason and the row.
      const tip = page.locator('[data-name="error-cell-tip"]');
      let found = false;
      for (let y = box.y + 40; y < box.y + 140 && !found; y += 6) {
        await page.mouse.move(box.x + 56 + 60, y);
        found = await tip.isVisible();
      }
      expect(found).toBe(true);
      await expect(tip).toHaveText("Division by zero in row 2");
      if (SHOTS) await page.screenshot({ path: `${SHOTS}/calc-${theme}-error-tip.png` });

      // Edit and save in the bar: the document carries the new formula.
      await bar.click();
      await page.keyboard.press("End");
      await page.keyboard.type("+1");
      await page.keyboard.press("Enter");
      await expect.poll(() => server.puts.length, { timeout: 8000 }).toBe(1);
      expect(server.puts[0]!.doc.tabs![0]!.calculated![0]!.formula).toBe(`${FORMULA}+1`);
      if (SHOTS) await page.screenshot({ path: `${SHOTS}/calc-${theme}-formula-bar.png` });

      // The saved formula is read in a new session: until it is open a placeholder stands where the grid was, and a click there does nothing.
      await expect.poll(() => server.opens).toBe(2);
      await expect(grid.locator('canvas [role="gridcell"]').filter({ hasText: /\d/ }).first()).toBeAttached();

      // The column menu offers the calculated-column actions.
      await page.mouse.click(box.x + 56 + 60, box.y + 22, { button: "right" });
      await expect(page.getByRole("menuitem", { name: "Edit formula" })).toBeVisible();
      await expect(page.getByRole("menuitem", { name: "Add calculated column" })).toBeVisible();
      if (SHOTS) await page.screenshot({ path: `${SHOTS}/calc-${theme}-column-menu.png` });
    });
  });
}
