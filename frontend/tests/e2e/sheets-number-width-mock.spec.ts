import { expect, test, type Page } from "@playwright/test";
import { COLUMNS, FakeSheetsServer } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";
import type { SheetObject } from "../../src/api/generated/model";
import { SOURCE, clickCell, openWorkbook, ops, sheet } from "./sheetsG3Mock";

/**
 * A number wider than its column is ###, never the digits that fit; one without a format drops decimals first: read from what is drawn on the canvas, over a mock API.
 * Opt-in: EGRET_E2E_SHEETS_NUMBER_WIDTH_MOCK=1 with Vite on EGRET_E2E_BASE_URL.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_NUMBER_WIDTH_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const TABLE = { type: "table", id: "o1", name: "Orders", anchor: { r: 12, c: 1 }, size: { rows: 6, cols: 3 }, source: SOURCE } as SheetObject;
const LONG = "426,518,223,901.75";
const THIRD = "411522.630333333";
const cell = (r: number, c: number, t: "n" | "d" | "s", i: string, f: string, s = 0) => ({ r, c, i, v: { t, v: i }, f, s });
const CELLS = [
  cell(0, 0, "s", "Region", "Region"), cell(0, 1, "s", "Total", "Total"), cell(0, 2, "s", "Day", "Day"),
  cell(1, 0, "s", "North", "North"), cell(1, 1, "n", "426518223901.75", LONG), cell(1, 2, "d", "2026-12-27", "Sunday, 27 December 2026"),
  cell(2, 0, "s", "South", "South"), cell(2, 1, "n", "1250", "1,250.00"), cell(2, 2, "d", "2026-12-28", "28/12/2026"),
  cell(3, 0, "s", "A region with a long name", "A region with a long name"), cell(3, 1, "n", "88000000000", "88,000,000,000.00", 1),
  cell(4, 1, "n", "411522.6303333333", THIRD),
];

/** The text drawn at each place of the canvas in its last pass. */
async function start(page: Page, zoom: number, theme: "light" | "dark" = "light") {
  await page.addInitScript(([z, t]) => {
    localStorage.setItem("egret-theme", t as string);
    localStorage.setItem("egret.sheets.zoom", String(z));
    const drawn: string[] = [];
    (window as unknown as { drawn: string[] }).drawn = drawn;
    const real = CanvasRenderingContext2D.prototype.fillText;
    CanvasRenderingContext2D.prototype.fillText = function (this: CanvasRenderingContext2D, ...args: Parameters<typeof real>) {
      drawn.push(args[0]);
      return real.apply(this, args);
    };
  }, [zoom, theme] as const);
  await page.emulateMedia({ colorScheme: theme });
  await page.setViewportSize({ width: 1440, height: 900 });
  const server = new FakeSheetsServer();
  server.columns = COLUMNS.slice(0, 3);
  server.sheetSnapshot = { rows: 100, cols: 26, col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, truncated: false, merges: [], cells: CELLS, styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }, { id: 1, num_fmt: null, b: true, i: false, u: false, h: null, size: 14 }] };
  await openWorkbook(page, server, [TABLE]);
  return server;
}
/** What the next pass draws of the texts asked for. */
async function drawn(page: Page, texts: string[]) {
  await page.evaluate(() => void ((window as unknown as { drawn: string[] }).drawn.length = 0));
  await clickCell(page, 8, 6);
  await page.waitForTimeout(250);
  const all = await page.evaluate(() => [...(window as unknown as { drawn: string[] }).drawn]);
  return texts.filter((t) => all.includes(t));
}
/** What is drawn of the number without a format: once each, whatever the pass. */
const third = (page: Page) => page.evaluate(() => [...new Set((window as unknown as { drawn: string[] }).drawn.filter((t) => t.startsWith("411522")))]);
const NUMBERS = [LONG, "88,000,000,000.00", "Sunday, 27 December 2026", "1,250.00", "28/12/2026", "###", "A region with a long name"];

test.describe("a number wider than its column", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_NUMBER_WIDTH_MOCK=1");
  test.use({ deviceScaleFactor: 2, permissions: ["clipboard-read", "clipboard-write"] });

  for (const [zoom, theme] of [[100, "light"], [75, "light"], [150, "light"], [100, "dark"]] as const)
    test(`${zoom}% ${theme}: ### stands for it, the formula bar and a copy have all of it, and a wider column brings it back`, async ({ page }) => {
      test.setTimeout(180_000);
      const server = await start(page, zoom, theme);
      const z = zoom / 100;
      const gutter = Math.round(46 * z);
      const click = async (row: number, col: number) => {
        const b = (await sheet(page).boundingBox())!;
        await page.mouse.click(b.x + gutter + (col * 120 + 30) * z, b.y + (24 + row * 21 + 10) * z);
      };
      expect(await drawn(page, NUMBERS)).toEqual(["1,250.00", "28/12/2026", "###", "A region with a long name"]);
      // Rounded to what fits: 411522.63 and some of its threes, never all of them and never the first digits of a longer text.
      const short = await third(page);
      expect(short).toHaveLength(1);
      expect(short[0]).toMatch(/^411522\.630?3{0,7}$/);
      if (SHOTS) await sheet(page).screenshot({ path: `${SHOTS}/number-width-${zoom}-${theme}.png` });
      await click(4, 1);
      await expect(page.locator('[data-name="formula-bar"]').or(page.getByRole("textbox", { name: "Formula bar" })).first()).toContainText("411522.6303333333");
      await page.keyboard.press("ControlOrMeta+c");
      await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toMatch(/411522\.630333333/);
      await page.keyboard.press("Escape");
      await click(1, 1);
      await expect(page.getByRole("textbox", { name: "Formula bar" }).or(page.locator('[data-name="formula-bar"]')).first()).toContainText("426518223901.75");
      await page.keyboard.press("ControlOrMeta+c");
      await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toMatch(/426,?518,?223,?901\.75/);
      await page.keyboard.press("Escape");
      // A double click on the edge of the header fits the column to its widest number, in that number's own font.
      const b = (await sheet(page).boundingBox())!;
      const edge = b.x + gutter + 240 * z - 2;
      await page.mouse.dblclick(edge, b.y + 12 * z);
      await expect.poll(() => ops(server).filter((o) => o.op === "resize")).toHaveLength(1);
      // A pass from before the new width may still be drawn after the request.
      await expect(async () => {
        expect(await drawn(page, NUMBERS)).toEqual([LONG, "88,000,000,000.00", "1,250.00", "28/12/2026", "###", "A region with a long name"]);
        expect(await third(page)).toEqual([THIRD]);
      }).toPass({ timeout: 15_000 });
      if (SHOTS) await sheet(page).screenshot({ path: `${SHOTS}/number-width-fit-${zoom}-${theme}.png` });
    });
});
