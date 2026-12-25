import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";

/**
 * R5 toolbar parity: the font box, the font size box, zoom and the one-row overflow on the e2e harness page
 * (tests/e2e/harness/sheet-tab.html) with `/api` mocked here; writes are recorded from the `/cells` route.
 * Opt-in: EGRET_E2E_SHEETS_TOOLBAR_MOCK=1 with Vite on EGRET_E2E_BASE_URL. With EGRET_E2E_SHOTS set, the last test
 * saves the whole toolbar in light and dark at 1440, 1024 and 390 px there.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_TOOLBAR_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const HARNESS = "/tests/e2e/harness/sheet-tab.html";
// The harness grid at 100 %: gutter 46, header 24, rows 21, column A 140 and the rest 120.
const GUTTER = 46;
const HEADER = 24;
const ROW = 21;
const COL_A = 140;

type Op = Record<string, unknown> & { op: string };

async function open(page: Page, { width = 1240, query = "", theme = "light" }: { width?: number; query?: string; theme?: "light" | "dark" } = {}) {
  const posted: Op[] = [];
  let rev = 1;
  await page.route(u => u.pathname.startsWith("/api/"), async route => {
    const req = route.request();
    if (req.method() !== "POST" || !new URL(req.url()).pathname.endsWith("/cells")) {
      return route.fulfill({ status: 404, contentType: "application/json", body: "{}" });
    }
    posted.push(...(req.postDataJSON() as { ops: Op[] }).ops);
    rev += 1;
    return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ rev, version: rev, changed: [], styles: [], inverse: [], rows: 40, cols: 8, reload: false }) });
  });
  await page.setViewportSize({ width, height: 760 });
  await page.goto(`${HARNESS}?theme=${theme}${query}`);
  await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible();
  await page.waitForTimeout(300);
  return posted;
}

const toolbar = (page: Page) => page.getByRole("toolbar", { name: "Formatting" });
const gridHasFocus = (page: Page) => page.evaluate(() => document.querySelector('[data-name="sheet-tab-grid"]')!.contains(document.activeElement));

/** Clicks the middle of a cell (row and col from 0) at a zoom (1 is 100 %). */
async function clickCell(page: Page, row: number, col: number, zoom = 1) {
  const box = (await page.locator('[data-name="sheet-tab-grid"]').boundingBox())!;
  const x = (GUTTER + (col === 0 ? COL_A / 2 : COL_A + (col - 1) * 120 + 60)) * zoom;
  const y = (HEADER + row * ROW + ROW / 2) * zoom;
  await page.mouse.click(box.x + x, box.y + y);
}

test.describe("toolbar parity (mock)", () => {
  test.skip(!ENABLED, "set EGRET_E2E_SHEETS_TOOLBAR_MOCK=1");

  test("the font box shows Default, lists each font in its own face, and a pick formats the cell and refocuses the grid", async ({ page }) => {
    const posted = await open(page);
    await clickCell(page, 1, 0);
    const font = toolbar(page).getByRole("button", { name: "Font", exact: true });
    await expect(font).toHaveText(/Default/);
    await font.click();
    const georgia = page.getByRole("menuitemcheckbox", { name: "Georgia" });
    expect(await georgia.locator("span[style*=font-family]").evaluate(el => getComputedStyle(el).fontFamily)).toContain("Georgia");
    await expect(page.getByRole("menuitemcheckbox", { name: "Default" })).toHaveAttribute("aria-checked", "true");
    await georgia.click();
    await expect.poll(() => posted).toEqual([{ op: "format", range: { r0: 1, c0: 0, r1: 1, c1: 0 }, style: { font: "Georgia" } }]);
    await expect.poll(() => gridHasFocus(page)).toBe(true);
  });

  test("the size box: 14 and Enter formats, 99 is refused, Escape reverts, the steppers move by one", async ({ page }) => {
    const posted = await open(page);
    await clickCell(page, 2, 1);
    const size = toolbar(page).getByRole("combobox", { name: "Font size" });
    await expect(size).toHaveValue("10");
    await size.fill("14");
    await size.press("Enter");
    await expect.poll(() => posted).toEqual([{ op: "format", range: { r0: 2, c0: 1, r1: 2, c1: 1 }, style: { size: 14 } }]);
    await expect.poll(() => gridHasFocus(page)).toBe(true);

    posted.length = 0;
    await size.fill("99");
    await size.press("Enter");
    await expect(size).toBeFocused();
    await size.fill("20");
    await size.press("Escape");
    await expect.poll(() => gridHasFocus(page)).toBe(true);
    expect(posted).toEqual([]);

    await toolbar(page).getByRole("button", { name: "Increase font size" }).click();
    await expect.poll(() => posted.length).toBe(1);
    expect(posted[0]!.style).toEqual({ size: expect.any(Number) as number });
  });

  test("the size box opens its list and a size from it formats the cell", async ({ page }) => {
    const posted = await open(page);
    await clickCell(page, 1, 1);
    const size = toolbar(page).getByRole("combobox", { name: "Font size" });
    await size.click();
    await page.getByRole("option", { name: "18" }).click();
    await expect.poll(() => posted).toEqual([{ op: "format", range: { r0: 1, c0: 1, r1: 1, c1: 1 }, style: { size: 18 } }]);
  });

  test("zoom: 200 % scales the grid, a click lands on the cell under it, and the zoom stays after a reload", async ({ page }) => {
    const posted = await open(page);
    const zoom = toolbar(page).getByRole("button", { name: "Zoom" });
    await expect(zoom).toHaveText(/100%/);
    await zoom.click();
    await page.getByRole("menuitemcheckbox", { name: "200%" }).click();
    await expect(zoom).toHaveText(/200%/);
    expect(await page.evaluate(() => localStorage.getItem("egret.sheets.zoom"))).toBe("200");
    expect(posted).toEqual([]);

    await clickCell(page, 2, 1, 2);
    await expect(page.getByRole("textbox", { name: "Name box" })).toHaveValue("B3");
    await toolbar(page).getByRole("button", { name: "Bold" }).click();
    await expect.poll(() => posted).toEqual([{ op: "format", range: { r0: 2, c0: 1, r1: 2, c1: 1 }, style: { b: true } }]);

    await page.reload();
    await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible();
    await expect(toolbar(page).getByRole("button", { name: "Zoom" })).toHaveText(/200%/);
  });

  test("zoom is under View too, and a viewer can use it", async ({ page }) => {
    await open(page, { query: "&readonly=1" });
    await page.getByRole("menuitem", { name: "View" }).click();
    await page.getByRole("menuitem", { name: "Zoom" }).click();
    await page.getByRole("menuitemcheckbox", { name: "75%" }).click();
    await expect(toolbar(page).getByRole("button", { name: "Zoom" })).toHaveText(/75%/);
    await expect(toolbar(page).getByRole("button", { name: "Bold" })).toHaveAttribute("aria-disabled", "true");
  });

  test("one row: wide shows every group without More; narrow moves the rest into More and the arrows reach it", async ({ page }) => {
    await open(page, { width: 1440, query: "&full=1" });
    const bar = toolbar(page);
    await expect(bar.getByRole("button", { name: "More", exact: true })).toHaveCount(0);
    await expect(bar.getByRole("button", { name: "Insert chart" })).toBeVisible();
    const one = (await bar.boundingBox())!;
    expect(one.height).toBeLessThan(44);

    await page.setViewportSize({ width: 390, height: 760 });
    const more = bar.getByRole("button", { name: "More", exact: true });
    await expect(more).toBeVisible();
    expect((await bar.boundingBox())!.height).toBeLessThan(44);
    await bar.getByRole("button", { name: "Undo" }).focus();
    await page.keyboard.press("End");
    await expect(more).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(page.getByRole("button", { name: "Borders" })).toBeVisible();
  });

  test("screenshots of the whole toolbar, light and dark, at 1440, 1024 and 390 px", async ({ page }) => {
    test.skip(!SHOTS, "set EGRET_E2E_SHOTS");
    mkdirSync(SHOTS!, { recursive: true });
    for (const theme of ["light", "dark"] as const) {
      for (const width of [1440, 1024, 390]) {
        await page.unrouteAll();
        await open(page, { width, theme, query: "&full=1" });
        await clickCell(page, 1, 0);
        const shell = page.locator("#root > div").first();
        await shell.screenshot({ path: `${SHOTS}/toolbar-${theme}-${width}.png` });
      }
    }
    // The More menu open at 390 px, and the grid at 200 %.
    await page.unrouteAll();
    await open(page, { width: 390, query: "&full=1" });
    await toolbar(page).getByRole("button", { name: "More", exact: true }).click();
    await page.waitForTimeout(200);
    await page.screenshot({ path: `${SHOTS}/toolbar-light-390-more.png` });
    await page.unrouteAll();
    await open(page, { width: 1240, query: "&full=1" });
    await toolbar(page).getByRole("button", { name: "Zoom" }).click();
    await page.getByRole("menuitemcheckbox", { name: "200%" }).click();
    await page.waitForTimeout(300);
    await clickCell(page, 2, 1, 2);
    await page.screenshot({ path: `${SHOTS}/zoom-200-light.png` });
  });
});
