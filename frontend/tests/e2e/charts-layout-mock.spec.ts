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

    test(`gauge and big number: each range is one row under its header, ${width}px ${theme}`, async ({ page }) => {
      for (const kind of ["gauge", "scalar"]) {
        await open(page, `charts/${kind}`, theme, width);
        await page.getByRole("tab", { name: "Display" }).click({ timeout: 60_000 });
        const field = (name: string) => page.getByRole("textbox", { name, exact: true });
        await expect(field("range 2 name")).toBeVisible();
        await page.screenshot({ path: `${SHOTS}/ranges-${kind}-${width}-${theme}.png` });
        for (const n of [1, 2]) {
          const [min, max, name] = [await box(field(`range ${n} min`)), await box(field(`range ${n} max`)), await box(field(`range ${n} name`))];
          expect(Math.abs(min.y - max.y), `${kind} range ${n}: min and max on one line`).toBeLessThan(2);
          expect(Math.abs(min.y - name.y), `${kind} range ${n}: min and label on one line`).toBeLessThan(2);
          for (const [head, under] of [["Min", min], ["Max", max], ["Label", name]] as const) {
            const h = await box(page.getByTestId("range-head").getByText(head, { exact: true }));
            expect(Math.abs(h.x - under.x), `${kind}: "${head}" starts over its field`).toBeLessThanOrEqual(2);
          }
        }
      }
    });
  }

  for (const theme of THEMES) for (const width of [900, 768]) {
    test(`collapsed sidebar: every icon has its own 32px row, ${width}px ${theme}`, async ({ page }) => {
      await open(page, "dashboards/d1", theme, width);
      const links = page.getByTestId("app-sidebar").getByRole("link");
      await expect(links.first()).toBeVisible({ timeout: 60_000 });
      await page.screenshot({ path: `${SHOTS}/rail-${width}-${theme}.png` });
      const boxes = await links.evaluateAll((els) => els.map((e) => { const r = e.getBoundingClientRect(); return { y: r.y, h: r.height, w: r.width }; }));
      expect(boxes.length).toBeGreaterThan(3);
      for (const b of boxes) {
        expect(b.h).toBeGreaterThanOrEqual(32);
        expect(b.w).toBeGreaterThanOrEqual(32);
      }
      for (let i = 1; i < boxes.length; i++) expect(boxes[i].y - boxes[i - 1].y).toBeGreaterThanOrEqual(32);
      // The current page is marked by its surface, as in the wide sidebar.
      const bg = (l: Locator) => l.evaluate((e) => getComputedStyle(e).backgroundColor);
      expect(await bg(links.and(page.locator("[aria-current=page]")))).not.toBe(await bg(links.first()));
    });
  }

  for (const theme of THEMES) for (const width of [390, 1280]) {
    test(`scatter: the Y-axis title is drawn inside the card, clear of its labels, ${width}px ${theme}`, async ({ page }) => {
      await open(page, "dashboards/d1", theme, width);
      const svg = page.locator("[data-chart-card] svg, [data-card-id] svg, svg").filter({ has: page.locator("text", { hasText: "avg_balance" }) }).last();
      await expect(svg).toBeVisible({ timeout: 60_000 });
      await svg.scrollIntoViewIfNeeded();
      await page.screenshot({ path: `${SHOTS}/scatter-${width}-${theme}.png` });
      const title = await box(svg.locator("text", { hasText: /^customers$/ }));
      const frame = await box(svg);
      expect(title.x).toBeGreaterThanOrEqual(frame.x);
      for (const t of await svg.locator("text", { hasText: /^[3-8]0$/ }).all()) {
        expect(title.right, "title ends before the tick labels").toBeLessThanOrEqual((await box(t)).x);
      }
    });
  }

  for (const theme of THEMES) {
    test(`narrow row chart: three names with one long start read differently, ${theme}`, async ({ page }) => {
      await open(page, "dashboards/d1", theme, 1100, ["East", "West", "South"].map((n) => `Northern Region Wholesale Accounts ${n}`));
      const labels = page.locator("svg text", { hasText: /^N.*….*(East|West|South)$/ });
      await expect(labels).toHaveCount(3, { timeout: 60_000 });
      await page.waitForTimeout(1000);
      await page.screenshot({ path: `${SHOTS}/row-same-start-${theme}.png` });
      expect(new Set(await labels.allTextContents()).size).toBe(3);
    });
  }

  for (const theme of THEMES) for (const width of [1100, 1280]) {
    test(`narrow row chart: bars stay readable and the title clears the labels, ${width}px ${theme}`, async ({ page }) => {
      await open(page, "dashboards/d1", theme, width);
      const svg = page.locator("svg").filter({ has: page.locator("text", { hasText: /^clerk$/ }) }).last();
      await expect(svg).toBeVisible({ timeout: 60_000 });
      await page.waitForTimeout(1500);
      await page.screenshot({ path: `${SHOTS}/row-${width}-${theme}.png` });
      const title = await box(svg.locator("text", { hasText: /^clerk$/ }));
      const labels = await svg.locator("text", { hasText: /^Cler/ }).all();
      expect(labels.length).toBe(10);
      for (const l of labels) expect(title.right, "title ends before the labels").toBeLessThanOrEqual((await box(l)).x);
      // Bars grow in: wait for the final width.
      const barSel = "path[fill='#F9D45C'], path[fill='#f9d45c'], path[fill='rgb(249,212,92)']";
      await expect(svg.locator(barSel)).toHaveCount(10);
      await page.waitForTimeout(1500);
      for (const b of await svg.locator(barSel).all()) expect((await box(b)).width).toBeGreaterThanOrEqual(12);
      // A shortened label is still named in full by the tooltip.
      const first = await box(svg.locator(barSel).first());
      await page.mouse.move(first.x + first.width / 2, first.y + first.height / 2);
      await expect(page.locator("body")).toContainText(/Clerk#000000\d{3}/);
      await page.screenshot({ path: `${SHOTS}/row-tooltip-${width}-${theme}.png` });
    });
  }
});
