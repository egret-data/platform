import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";

/**
 * G7a: the canvas overlay (`drawCell.afterGrid`) really paints in a browser. The harness page
 * (tests/e2e/harness/sheet-paint.html) shows a merge (red text), a bordered range (magenta) and a struck-through
 * cell (green); the spec reads pixels back from the grid canvas. A unit test that calls `drawCell` directly cannot see
 * `DataEditor` drop `afterGrid`; this one can.
 * Opt-in: EGRET_E2E_SHEETS_G7A_PAINT_MOCK=1 with Vite on EGRET_E2E_BASE_URL; screenshots go to EGRET_E2E_SHOTS (default /tmp).
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_G7A_PAINT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/sheets-g7a-shots";
const HARNESS = "/tests/e2e/harness/sheet-paint.html";
const GUTTER = 46;
const HEADER = 24;
const ROW = 21;
const COL = 100;

type Rgb = [number, number, number];
const near = (p: Rgb, want: Rgb, tol = 60) => p.every((v, i) => Math.abs(v - want[i]!) <= tol);

async function pixels(page: Page, x: number, y: number, w: number, h: number): Promise<Rgb[][]> {
  return page.evaluate(
    ([x0, y0, w0, h0]) => {
      const canvas = document.querySelector<HTMLCanvasElement>('[data-name="sheet-tab-grid"] canvas')!;
      const data = canvas.getContext("2d")!.getImageData(x0!, y0!, w0!, h0!).data;
      const rows: number[][][] = [];
      for (let j = 0; j < h0!; j++) {
        const row: number[][] = [];
        for (let i = 0; i < w0!; i++) row.push([data[(j * w0! + i) * 4]!, data[(j * w0! + i) * 4 + 1]!, data[(j * w0! + i) * 4 + 2]!]);
        rows.push(row);
      }
      return rows;
    },
    [x, y, w, h],
  ) as Promise<Rgb[][]>;
}

test.describe("sheet canvas overlay paints through DataEditor (mock)", () => {
  test.skip(!ENABLED, "set EGRET_E2E_SHEETS_G7A_PAINT_MOCK=1");

  test("borders, merged text and strikethrough are drawn", async ({ page }) => {
    await page.setViewportSize({ width: 1240, height: 560 });
    await page.goto(HARNESS);
    const grid = page.locator('[data-name="sheet-tab-grid"]');
    await expect(grid.locator("canvas").first()).toBeVisible();
    await page.waitForTimeout(500);
    mkdirSync(SHOTS, { recursive: true });
    await grid.screenshot({ path: `${SHOTS}/g7a-paint.png` });

    // Merged A1:B2 (cell A1 draws nothing itself): red text pixels exist inside the merged area.
    const merged = (await pixels(page, GUTTER + 2, HEADER + 2, 2 * COL - 4, 2 * ROW - 4)).flat();
    expect(merged.filter(p => near(p, [255, 0, 0], 70)).length, "merged text").toBeGreaterThan(20);

    // Bordered D4:E5: the medium magenta line sits on the top edge of D4 (row 3), the left edge of D4, the bottom edge of E5.
    const magenta = (p: Rgb) => near(p, [255, 0, 255], 70);
    const top = await pixels(page, GUTTER + 3 * COL + 20, HEADER + 3 * ROW - 3, 40, 6);
    expect(top.some(row => row.every(magenta)), "top border row").toBe(true);
    const left = await pixels(page, GUTTER + 3 * COL - 3, HEADER + 3 * ROW + 6, 6, 8);
    expect(left[0]!.some(magenta) && left.every(row => row.some(magenta)), "left border column").toBe(true);
    const bottom = await pixels(page, GUTTER + 4 * COL + 20, HEADER + 5 * ROW - 3, 40, 6);
    expect(bottom.some(row => row.every(magenta)), "bottom border row").toBe(true);
    const right = await pixels(page, GUTTER + 5 * COL - 3, HEADER + 4 * ROW + 6, 6, 8);
    expect(right.every(row => row.some(magenta)), "right border column").toBe(true);

    // Struck G7: one pixel row is green across the whole text; glyphs alone never fill a row.
    const cell = await pixels(page, GUTTER + 6 * COL + 1, HEADER + 6 * ROW + 1, COL - 2, ROW - 2);
    const green = (p: Rgb) => near(p, [0, 160, 0], 80);
    const columns = cell[0]!.map((_, i) => cell.some(row => green(row[i]!)));
    const first = columns.indexOf(true);
    const last = columns.lastIndexOf(true);
    expect(first, "struck text drawn").toBeGreaterThanOrEqual(0);
    const extent = last - first + 1;
    const best = Math.max(...cell.map(row => row.slice(first, last + 1).filter(green).length));
    expect(best / extent, "strike line spans the text").toBeGreaterThan(0.95);
  });
});
