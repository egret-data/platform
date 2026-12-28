import { test, expect, type Page } from "@playwright/test";
import { loginLocalAdmin } from "./helpers";

/**
 * F5 against a real stack: a Trino-backed sheet over a seeded 1M-row table. Go to row 500,000 lands on the exact
 * row; after a sort, Ctrl+Down lands on the last row and the row count matches a direct /count.
 * Opt-in: EGRET_E2E_SHEETS_REAL=1 with EGRET_E2E_SHEETS_WS and EGRET_E2E_SHEETS_WORKBOOK naming a workbook whose
 * first tab reads the 1M-row table, plus the usual EGRET_E2E_BASE_URL and EGRET_E2E_PASSWORD.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_REAL === "1";
const WS = process.env.EGRET_E2E_SHEETS_WS ?? "";
const WORKBOOK = process.env.EGRET_E2E_SHEETS_WORKBOOK ?? "";
const TOTAL = Number(process.env.EGRET_E2E_SHEETS_ROWS ?? "1000000");
const GUTTER = 56;
const HEADER = 44;
const ROW = 21;

/** The grid's accessible cell for a data column (Glide counts the row-number gutter as column 0). */
const cell = (page: Page, col: number, row: number) => page.locator(`#glide-cell-${col + 1}-${row}`);

async function open(page: Page) {
  await loginLocalAdmin(page);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
  const grid = page.locator('[data-name="sheet-grid"]');
  await expect(grid.locator("canvas").first()).toBeVisible({ timeout: 60_000 });
  await expect(page.getByText(`${TOTAL.toLocaleString("en-US")} rows`)).toBeVisible({ timeout: 120_000 });
  return { grid, box: (await grid.boundingBox())! };
}

test.describe("Sheets status bar, go to row, Ctrl+Arrow (real stack)", () => {
  test.skip(!ENABLED || !WS || !WORKBOOK, "opt-in: EGRET_E2E_SHEETS_REAL=1, EGRET_E2E_SHEETS_WS, EGRET_E2E_SHEETS_WORKBOOK");
  test.setTimeout(300_000);

  test("go to row 500,000 lands on exactly that row", async ({ page }) => {
    await open(page);
    const windows: { offset: number; limit: number }[] = [];
    page.on("request", (r) => {
      if (r.method() === "POST" && r.url().endsWith("/window")) windows.push(r.postDataJSON());
    });
    await page.getByRole("button", { name: "Go to row" }).click();
    await page.getByRole("textbox", { name: "Row number" }).fill("500000");
    await page.keyboard.press("Enter");
    const target = cell(page, 0, 499_999);
    await expect(target).toHaveAttribute("aria-selected", "true", { timeout: 120_000 });
    await expect(page.locator('tr[aria-rowindex="500001"]')).toHaveCount(1);
    expect(windows.some((w) => w.offset <= 499_999 && w.offset + w.limit > 499_999)).toBe(true);
  });

  test("after a sort, Ctrl+Down from within 32,000 rows of the end lands on the last row, and the count matches /count", async ({ page }) => {
    const { box } = await open(page);
    await page.mouse.click(box.x + GUTTER + 60, box.y + HEADER / 2, { button: "right" });
    await page.getByRole("menuitem", { name: "Sort Z → A" }).click();
    // "You are editing" comes with the sort and moves the grid down.
    await expect(page.locator('[data-name="edit-bar"]')).toContainText("You are editing");
    const now = (await page.locator('[data-name="sheet-grid"]').boundingBox())!;
    await page.mouse.click(now.x + GUTTER + 40, now.y + HEADER + ROW + 10);
    // One press looks at 32,000 rows at most (`edge.rs`), so it starts near the end.
    await page.getByRole("button", { name: "Go to row" }).click();
    await page.getByRole("textbox", { name: "Row number" }).fill(String(TOTAL - 10_000));
    await page.keyboard.press("Enter");
    await expect(cell(page, 0, TOTAL - 10_001)).toHaveAttribute("aria-selected", "true", { timeout: 60_000 });
    const edge = page.waitForResponse((r) => r.url().endsWith("/edge") && r.status() === 200, { timeout: 120_000 });
    await page.keyboard.press("Control+ArrowDown");
    const { row } = (await (await edge).json()) as { row: number };

    const csrf = (await page.context().cookies()).find((c) => c.name.endsWith("egret_csrf"))?.value ?? "";
    const at = `/api/v1/ws/${WS}/sheets/${WORKBOOK}`;
    const sheet = (await (await page.request.get(at)).json()).doc.tabs[0];
    // A filled sheet holds its table under the key the data tab had.
    const res = await page.request.post(`${at}/tabs/${sheet.objects?.[0]?.id ?? sheet.key}/count`, { data: {}, headers: { "X-Egret-CSRF": csrf } });
    const count = (await res.json()).total as number;

    expect(row).toBe(count - 1);
    await expect(cell(page, 0, count - 1)).toHaveAttribute("aria-selected", "true", { timeout: 60_000 });
    await expect(page.getByText(`${count.toLocaleString("en-US")} rows`)).toBeVisible();
  });
});
