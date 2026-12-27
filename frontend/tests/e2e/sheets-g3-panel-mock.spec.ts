import { expect, test, type Page } from "@playwright/test";
import { FakeObjectsServer, table } from "../../src/components/sheets/grid/__tests__/fakeObjectsServer";
import { address, box, firstColumn, focusIn, openWorkbook, sheet } from "./sheetsG3Mock";

/**
 * Plan G3 F11 and F12 on the workbook page, over a mock API: the side pane of a connected table with the workbook's refresh, the status
 * bar and the name box while a table is selected. Opt-in: EGRET_E2E_SHEETS_G3_MOCK=1. Screenshots go to EGRET_E2E_SHOTS.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_G3_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const shot = async (page: Page, name: string) => {
  if (!SHOTS) return;
  await page.evaluate(() => document.fonts.ready);
  await page.mouse.move(2, 2);
  await page.screenshot({ path: `${SHOTS}/g3-f11-${name}.png` });
};

const ORDERS = table({ size: { rows: 6, cols: 5 }, filters: [{ column: "status", op: "eq", values: ["status-1"] }] });
/** Far below the first screen. */
const FAR = table({ id: "o2", name: "Items", anchor: { r: 60, c: 1 }, size: { rows: 5, cols: 3 } });

function scheduled(): FakeObjectsServer {
  const server = new FakeObjectsServer();
  server.describes = true;
  server.refreshPolicy = {
    ...server.refreshPolicy, mode: "scheduled", schedule: { cadence: "daily", minute: 0, hour: 8, weekday: null, timezone: "Asia/Bangkok" }, point_at: "2026-12-26T01:00:00Z", next_run_at: "2026-12-27T01:00:00Z",
    status: { state: "failed", at: "2026-12-26T01:00:30Z", via: "schedule", tabs: [{ key: "o2", code: "source_error", message: "The source did not answer in time." }] },
  };
  return server;
}
const pane = (page: Page) => page.getByRole("complementary", { name: "Table options" });
async function openPane(page: Page) {
  await page.getByRole("menuitem", { name: "Data", exact: true }).click();
  await page.getByRole("menuitem", { name: /^Table options…/ }).click();
  await expect(pane(page)).toBeVisible();
}
const inside = async (page: Page, id = "o1") => {
  const at = (await box(page, id).boundingBox())!;
  await page.mouse.click(at.x + 60, at.y + 21 * 2 + 10);
  await expect.poll(() => focusIn(page)).toBe(id);
};

test.describe("Sheets G3: a table's side pane, status bar and name box (mock API)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_G3_MOCK=1");
  test.use({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 });

  for (const [name, width, height, dark] of [["light", 1440, 900, false], ["dark", 1440, 900, true], ["390", 390, 844, false]] as const) {
    test(`${name}: the pane fits, scrolls by itself and leaves the page as wide as it was`, async ({ page }) => {
      await page.addInitScript((d) => localStorage.setItem("egret-theme", d ? "dark" : "light"), dark);
      await page.setViewportSize({ width, height });
      await openWorkbook(page, scheduled(), [ORDERS, FAR]);
      await inside(page);
      await openPane(page);
      const at = (await pane(page).boundingBox())!;
      expect(at.x).toBeGreaterThanOrEqual(0);
      expect(at.x + at.width).toBeLessThanOrEqual(width);
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
      await shot(page, `pane-${name}`);
      const last = pane(page).getByRole("button", { name: "Refresh settings…" });
      await last.scrollIntoViewIfNeeded();
      await expect(last).toBeInViewport({ ratio: 1 });
      await expect(pane(page).getByText("Items: The source did not answer in time.")).toBeVisible();
      await expect(pane(page).getByText("2026-12-27 08:00 (Asia/Bangkok)")).toBeVisible();
      expect(await pane(page).evaluate((el) => [...el.querySelectorAll<HTMLElement>("*")].filter((e) => e.scrollWidth > e.clientWidth + 1 && getComputedStyle(e).overflowX === "visible" && e.clientWidth > 0 && getComputedStyle(e).display !== "inline").map((e) => e.outerHTML.slice(0, 80)))).toEqual([]);
      await shot(page, `pane-refresh-${name}`);
    });
  }

  test("Refresh now: the button turns while it runs, then the table and the sheet show the new time", async ({ page }) => {
    const server = scheduled();
    await openWorkbook(page, server, [ORDERS]);
    await inside(page);
    await openPane(page);
    await page.waitForTimeout(500);
    server.openedTabs = [];
    await pane(page).getByRole("button", { name: "Refresh now" }).click();
    await expect(pane(page).getByRole("status")).toHaveText("Data refreshed.");
    await expect(page.getByText("Data as of 2026-12-26 02:30 UTC")).toBeVisible();
    await expect.poll(() => server.openedTabs.slice().sort()).toEqual(["o1", "s1"]);
    // The table is still what is selected, and Escape in the pane closes it.
    await page.keyboard.press("Escape");
    await expect(pane(page)).toBeHidden();
  });

  test("a cell far away named in the box is on screen, not scrolled past", async ({ page }) => {
    await openWorkbook(page, new FakeObjectsServer(), [ORDERS]);
    await page.getByRole("textbox", { name: "Name box" }).click();
    await page.keyboard.type("B61");
    await page.keyboard.press("Enter");
    await expect.poll(() => sheet(page).evaluate((e) => e.scrollTop)).toBeGreaterThan(0);
    await page.waitForTimeout(300);
    const [top, height] = await sheet(page).evaluate((e) => [e.scrollTop, e.clientHeight - 24]);
    expect(60 * 21).toBeGreaterThanOrEqual(top!);
    expect(61 * 21).toBeLessThanOrEqual(top! + height!);
  });

  test("the name box reaches a table that is far away, lists tables apart, and the status bar is about the table", async ({ page }) => {
    const server = new FakeObjectsServer();
    await openWorkbook(page, server, [ORDERS, FAR]);
    await expect(box(page, "o2")).toHaveCount(0);
    const name = page.getByRole("textbox", { name: "Name box" });
    await name.click();
    await page.keyboard.type("items");
    await page.keyboard.press("Enter");
    await expect.poll(() => focusIn(page)).toBe("o2");
    await expect(box(page, "o2")).toBeInViewport({ ratio: 0.9 });
    expect(await address(page)).toBe("Items");
    await expect.poll(() => firstColumn(page, "o2")).toContain("11");
    await page.keyboard.press("Shift+ArrowDown");
    await page.keyboard.press("Shift+ArrowDown");
    const bar = page.locator('[data-name="sheet-status-bar"]');
    await expect(bar).toContainText("1,000 rows");
    await expect(bar).toContainText("Sum98765432109876543210.55");
    await shot(page, "status-bar");
    // Back to a cell from a table far down, and down again.
    await name.fill("A1");
    await page.keyboard.press("Enter");
    await expect.poll(() => sheet(page).evaluate((e) => e.scrollTop)).toBe(0);
    await name.fill("items");
    await page.keyboard.press("Enter");
    await expect(box(page, "o2")).toBeInViewport({ ratio: 1 });
    await page.getByRole("button", { name: "Go to table or tab" }).click();
    await expect(page.getByRole("group", { name: "Tables" }).getByRole("menuitem")).toHaveText(["Orders", "Items"]);
    await shot(page, "name-box-list");
    await page.getByRole("menuitem", { name: "Orders" }).click();
    await expect.poll(() => focusIn(page)).toBe("o1");
    await expect(box(page)).toBeInViewport({ ratio: 1 });
    // Go to row, from the keyboard and back to it.
    await page.keyboard.press("ControlOrMeta+g");
    await page.getByRole("textbox", { name: "Row number" }).fill("500");
    await page.keyboard.press("Enter");
    await expect.poll(() => focusIn(page)).toBe("o1");
    await expect.poll(async () => (await box(page).locator('canvas [role="gridcell"][aria-selected="true"]').count()) > 0).toBe(true);
    await expect(page.locator('[data-name="table-cell-live"]').first()).toContainText("row 500");
  });
});
