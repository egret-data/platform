import { expect, test } from "@playwright/test";

/**
 * Plan G7b F1: alternating colours, the cell's own fill and the rules' fills as pixels, and the text on them, drawn with the sheet's
 * painter (tests/e2e/harness/cond-paint.html). Opt-in: EGRET_E2E_SHEETS_G7B_MOCK=1 with Vite on EGRET_E2E_BASE_URL.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_G7B_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;

test.describe("Sheets G7b paint order (pixels)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_G7B_MOCK=1");
  for (const theme of ["light", "dark"] as const) {
    test(theme, async ({ page }) => {
      await page.goto(`/tests/e2e/harness/cond-paint.html?theme=${theme}`);
      const canvas = page.locator("#paint[data-painted]");
      await expect(canvas).toBeVisible();
      const bg = theme === "dark" ? "#0a0a0a" : "#ffffff";
      /** The fill near the cell's top right corner, and the pixel of the cell that differs most from it (the middle of a letter). */
      const read = (row: number, col: number, h = 30) => canvas.evaluate((e, [r, c, height]) => {
        const { data, width } = (e as HTMLCanvasElement).getContext("2d")!.getImageData(c! * 100 + 2, r! * 30 + 2, 96, height! - 4);
        const at = (i: number) => [data[i]!, data[i + 1]!, data[i + 2]!];
        const fill = at((width - 1) * 4);
        let far = fill;
        const d = (p: number[]) => p.reduce((n, v, i) => n + Math.abs(v - fill[i]!), 0);
        for (let i = 0; i < data.length; i += 4) if (d(at(i)) > d(far)) far = at(i);
        const hex = (p: number[]) => `#${p.map((v) => v.toString(16).padStart(2, "0")).join("")}`;
        return { fill: hex(fill), contrast: (window as unknown as { contrastRatio: (a: string, b: string) => number }).contrastRatio(hex(far), hex(fill)) };
      }, [row, col, h]);
      const cases: [string, number, number, string][] = [
        ["header of the alternating range", 0, 0, "#334155"],
        ["first row", 1, 0, "#dbeafe"],
        ["second row", 2, 0, "#93c5fd"],
        ["own fill over the alternating one", 2, 1, "#00ff00"],
        ["a rule over the alternating one", 2, 2, "#fde2e1"],
        ["a rule over the own fill", 3, 1, "#1d4ed8"],
        ["outside the range", 1, 3, bg],
      ];
      for (const [name, r, c, fill] of cases) {
        const seen = await read(r, c);
        expect(seen.fill, name).toBe(fill);
        expect(seen.contrast, name).toBeGreaterThanOrEqual(4.5);
      }
      // the merged area is one colour, its top-left cell's, although a rule matched the cell under its corner
      expect((await read(4, 0)).fill).toBe("#7f1d1d");
      expect((await read(5, 1)).fill).toBe("#7f1d1d");
      if (SHOTS) await canvas.screenshot({ path: `${SHOTS}/g7b-f1-${theme}.png` });
    });
  }
});
