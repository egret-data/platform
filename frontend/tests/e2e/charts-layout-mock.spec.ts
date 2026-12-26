import { test, expect, type Locator } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { open } from "./chartsLayoutMock";

/**
 * #1350: layout faults of charts, dashboards and the sidebar, measured in a real browser on an
 * in-memory mock of the API. jsdom has no layout, so none of these can fail there.
 * Opt-in: EGRET_E2E_CHART_LAYOUT_MOCK=1 with Vite on EGRET_E2E_BASE_URL. Screenshots go to
 * EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_CHART_LAYOUT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/charts-layout-shots";
const THEMES = ["light", "dark"] as const;
const WIDTHS = [390, 768, 1280];

const box = async (l: Locator) => {
  const b = await l.boundingBox();
  if (!b) throw new Error("not painted");
  return { ...b, right: b.x + b.width, bottom: b.y + b.height };
};

test.describe("#1350 chart and dashboard layout, mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_CHART_LAYOUT_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(120_000);
  mkdirSync(SHOTS, { recursive: true });

  for (const theme of THEMES) for (const width of WIDTHS) {
    test(`date range filter: both date boxes sit inside the popover, ${width}px ${theme}`, async ({ page }) => {
      await open(page, "dashboards/d1", theme, width);
      await page.getByRole("button", { name: "Order date", exact: true }).click({ timeout: 60_000 });
      const popover = page.locator("[data-radix-popper-content-wrapper]");
      await expect(popover).toBeVisible();
      await page.waitForTimeout(300);
      await page.screenshot({ path: `${SHOTS}/date-filter-${width}-${theme}.png` });
      const pop = await box(popover);
      for (const name of ["Order date min", "Order date max"]) {
        const b = await box(page.getByRole("button", { name, exact: true }));
        expect(b.x, `${name} left`).toBeGreaterThanOrEqual(pop.x);
        expect(b.right, `${name} right`).toBeLessThanOrEqual(pop.right);
        const text = page.getByRole("button", { name, exact: true }).locator("span");
        expect(await text.evaluate((e) => e.scrollWidth - e.clientWidth), `${name} text is cut`).toBeLessThanOrEqual(0);
      }
      expect(pop.right).toBeLessThanOrEqual(width);
    });
  }
});
