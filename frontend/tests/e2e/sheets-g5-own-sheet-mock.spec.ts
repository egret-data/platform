import { expect, test, type Page } from "@playwright/test";
import { FakeObjectsServer } from "../../src/components/sheets/grid/__tests__/fakeObjectsServer";
import { WB_URL, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";
import type { SheetObject, SheetTab } from "../../src/api/generated/model";
import { SOURCE, mock } from "./sheetsG3Mock";

/**
 * A chart on a sheet of its own and back, and what is said before one on a dashboard goes (plan G5 T8), over a mock API with the real
 * grid and chart renderer. Opt-in: EGRET_E2E_SHEETS_G5_MOCK=1 with Vite on EGRET_E2E_BASE_URL.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_G5_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const spec = { metrics: ["sum:amount"], dimensions: ["region"], columns: [], filters: [], orderby: [], row_limit: 10000, rollup_groups: [], temporal_units: {} };
const viz = { source: { tab: "o1" }, viz_type: "bar", filters: [], params: { version: 2, spec, settings: { "cartesian.yMetrics": ["sum:amount"], "cartesian.xAxis": "region" } } };
const chart = { type: "chart", id: "c1", name: "Revenue by region", anchor: { r: 2, c: 3 }, px: { w: 480, h: 300 }, viz } as unknown as SheetObject;
const table = { type: "table", id: "o1", name: "Orders", anchor: { r: 1, c: 0 }, size: { rows: 6, cols: 3 }, source: SOURCE } as SheetObject;
const ANSWER = { columns: [{ name: "region", type: "varchar" }, { name: "sum:amount", type: "double" }], rows: [["North", 6300], ["South", 5900], ["East", 6100]], truncated: false, warnings: [], masked_fields: [], data_as_of: "2026-12-27T00:00:00Z" };
const sheet = (key: string, name: string, objects: SheetObject[] = []): SheetTab => ({ key, name, kind: "sheet", objects });
const own = (home: string) => sheet("t9", "Revenue by region", [{ ...chart, anchor: { r: 0, c: 0 }, fill_sheet: true, home: { tab: home, anchor: { r: 2, c: 3 } } } as SheetObject]);

async function open(page: Page, tabs: SheetTab[], { theme = "light", active = "s1", search = "" }: { theme?: "light" | "dark"; active?: string; search?: string } = {}) {
  await page.addInitScript(t => localStorage.setItem("egret-theme", t), theme);
  await page.emulateMedia({ colorScheme: theme });
  const server = new FakeObjectsServer();
  server.workbook = { ...server.workbook, doc: { schema: 2, active_tab: active, tabs } };
  await mock(page, server, path => {
    if (path === `${WB_URL}/dashboards`) return { status: 200, body: { items: [{ dashboard_id: "d1", name: "Sales weekly", tab_keys: ["c1"] }, { dashboard_id: "d2", name: "Board pack", tab_keys: ["c1"] }] } };
    return path.endsWith("/viz/run") ? { status: 200, body: ANSWER } : null;
  });
  await page.goto(`/explore/${WS}/sheets/${WORKBOOK}${search}`);
  return server;
}
const drawing = (page: Page) => page.locator('[data-object-id="c1"]').getByRole("img", { name: /chart of/i }).first();
const menu = (page: Page) => page.getByRole("button", { name: "Actions for Revenue by region" }).click();
const shot = async (page: Page, name: string, of = '[data-name="workbook-grid-area"]') => {
  if (!SHOTS) return;
  await page.waitForTimeout(900);
  const b = (await page.locator(of).boundingBox())!;
  await page.screenshot({ path: `${SHOTS}/t8-${name}.png`, clip: { x: Math.max(0, b.x - 4), y: Math.max(0, b.y - 40), width: b.width + 8, height: b.height + 80 } });
};

test.describe("Sheets G5: a chart's own sheet", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_G5_MOCK=1");
  test.use({ viewport: { width: 1280, height: 800 }, deviceScaleFactor: 2 });

  for (const theme of ["light", "dark"] as const) {
    test(`${theme}: to its own sheet, over the whole area and with the window, and back to its cell and size`, async ({ page }) => {
      const server = await open(page, [sheet("s1", "Plan", [table, chart])], { theme });
      await expect(drawing(page)).toBeVisible({ timeout: 30_000 });
      // Measured from the sheet: a line over it ("You are editing") moves both.
      const place = async () => {
        const [b, of] = [(await page.locator('[data-object-id="c1"]').boundingBox())!, (await page.locator('[data-name="sheet-tab-grid"] .dvn-scroller').first().boundingBox())!];
        return { ...b, x: b.x - of.x, y: b.y - of.y };
      };
      const before = await place();
      await menu(page);
      await shot(page, `menu-${theme}`);
      await page.getByRole("menuitem", { name: "Move to own sheet" }).click();
      const pane = page.locator('[data-name="chart-sheet"]');
      await expect(pane).toBeVisible();
      await expect(drawing(page)).toBeVisible();
      await expect(pane.locator('[data-name="chart-object"]')).toBeFocused();
      const area = (await page.getByTestId("workbook-grid").boundingBox())!;
      const filled = async () => (await pane.locator('[data-name="chart-object"]').boundingBox())!;
      expect(Math.abs((await filled()).width - area.width)).toBeLessThan(3);
      expect(Math.abs((await filled()).height - area.height)).toBeLessThan(3);
      await shot(page, `own-${theme}`);
      // At 1000 px the app's sidebar gets narrower too, a moment later, so the area is what to compare with, not a number of pixels.
      const margin = async () => (await page.getByTestId("workbook-grid").boundingBox())!.width - (await drawing(page).boundingBox())!.width;
      const [inner, around] = [(await drawing(page).boundingBox())!.width, await margin()];
      await page.setViewportSize({ width: 1000, height: 700 });
      await expect.poll(async () => (await drawing(page).boundingBox())!.width).toBeLessThan(inner - 100);
      await expect.poll(async () => Math.abs((await margin()) - around)).toBeLessThan(3);
      await page.setViewportSize({ width: 1280, height: 800 });
      await menu(page);
      await shot(page, `own-menu-${theme}`);
      await page.getByRole("menuitem", { name: "Move back to Plan" }).click();
      await expect(page.locator('[data-name="sheet-tab-grid"]')).toBeVisible();
      await expect(drawing(page)).toBeVisible();
      await expect.poll(place).toEqual(before);
      expect(server.puts).toHaveLength(2);
      expect(server.workbook.doc.tabs).toHaveLength(1);
    });

    test(`${theme}: without a home a sheet is chosen; a chart on dashboards is asked about by their names`, async ({ page }) => {
      const full = Array.from({ length: 50 }, (_, i) => ({ ...chart, id: `f${i}`, name: `Chart ${i}` }) as SheetObject);
      await open(page, [sheet("s2", "Notes", [table]), sheet("s3", "Archive", full), own("gone")], { theme, active: "t9" });
      await expect(drawing(page)).toBeVisible({ timeout: 30_000 });
      await menu(page);
      await page.getByRole("menuitem", { name: "Move back to a sheet…" }).click();
      const dialog = page.getByRole("dialog", { name: "Move Revenue by region to a sheet" });
      await expect(dialog.getByRole("radio", { name: "Archive" })).toBeDisabled();
      await shot(page, `choose-${theme}`, '[role="dialog"]');
      await dialog.getByRole("button", { name: "Cancel" }).click();
      await menu(page);
      await page.getByRole("menuitem", { name: "Delete" }).click();
      const ask = page.getByRole("alertdialog");
      await expect(ask).toContainText("Revenue by region is on 2 dashboards: Sales weekly and Board pack");
      await shot(page, `delete-${theme}`, '[role="alertdialog"]');
      await ask.getByRole("button", { name: "Cancel" }).click();
      // The page answers to the pointer again, and the chart is still there.
      await menu(page);
      await page.getByRole("menuitem", { name: "Delete" }).click();
      await ask.getByRole("button", { name: "Delete chart" }).click();
      await expect(page.getByRole("tab")).toHaveCount(2);
      await page.getByRole("tab", { name: "Notes" }).click();
      await expect(page.locator('[data-name="sheet-tab-grid"]')).toBeVisible();
    });
  }

  test("a link opens the sheet of the chart, scrolled to it, with it selected", async ({ page }) => {
    await open(page, [sheet("s1", "Plan", [table]), sheet("s2", "Far", [{ ...chart, anchor: { r: 70, c: 12 } } as SheetObject])], { search: "?object=c1" });
    const object = page.locator('[data-object-id="c1"] [data-name="chart-object"]');
    await expect(object).toHaveAttribute("data-selected", "true", { timeout: 30_000 });
    await expect(object).toBeInViewport({ ratio: 0.9 });
    expect(new URL(page.url()).search).toBe("");
  });

  test.describe("390 px", () => {
    test.use({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });
    for (const theme of ["light", "dark"] as const)
      test(`${theme}: the chart's own sheet fits the screen`, async ({ page }) => {
        await open(page, [sheet("s1", "Plan", [table]), own("s1")], { theme, active: "t9" });
        await expect(drawing(page)).toBeVisible({ timeout: 30_000 });
        const b = (await page.locator('[data-name="chart-sheet"]').boundingBox())!;
        expect(b.x).toBeGreaterThanOrEqual(0);
        expect(b.x + b.width).toBeLessThanOrEqual(390);
        await shot(page, `own-390-${theme}`);
      });
  });
});
