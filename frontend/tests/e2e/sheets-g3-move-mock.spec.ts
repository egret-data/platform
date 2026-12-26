import { expect, test, type Page } from "@playwright/test";
import { FakeSheetsServer } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";
import type { SheetObject } from "../../src/api/generated/model";
import { box, focusIn, openWorkbook, ops, sheet, SOURCE } from "./sheetsG3Mock";

/**
 * Plan G3 F8: a table dragged to other cells and resized, on the workbook page over a mock API that takes each change without telling
 * the new place. Opt-in: EGRET_E2E_SHEETS_G3_MOCK=1 with Vite on EGRET_E2E_BASE_URL. Screenshots go to EGRET_E2E_SHOTS.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_G3_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const shot = async (page: Page, name: string) => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/g3-f8-${name}.png` });
};
const ORDERS: SheetObject = { type: "table", id: "o1", name: "Orders", anchor: { r: 3, c: 1 }, size: { rows: 6, cols: 3 }, source: SOURCE };
/** Columns A 40, C 200 and E 300 wide, the others 120. */
const WIDTHS = { "0": 40, "2": 200, "4": 300 };

async function open(page: Page, theme: "light" | "dark" = "light") {
  const server = new FakeSheetsServer();
  server.columns = server.columns.slice(0, 3);
  server.sheetSnapshot = { rows: 1000, cols: 40, cells: [], styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: WIDTHS, row_heights: { "15": 63 }, frozen: { rows: 0, columns: 0 }, truncated: false, merges: [] };
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await openWorkbook(page, server, [ORDERS]);
  return server;
}
const ghost = (page: Page) => page.locator('[data-name="object-ghost"]');
/** Presses in the caption, clear of its menu, and answers where. */
async function grab(page: Page) {
  const b = (await box(page).boundingBox())!;
  const at = { x: b.x + 60, y: b.y + 10 };
  await page.mouse.move(at.x, at.y);
  await page.mouse.down();
  return at;
}

test.describe("Sheets G3 move and resize (mock API)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_G3_MOCK=1");

  for (const theme of ["light", "dark"] as const) {
    test(`${theme}: a drag with the sheet scrolled and columns of different widths lands on the cell under the outline`, async ({ page }) => {
      const server = await open(page, theme);
      await sheet(page).evaluate((e) => e.scrollTo(30, 42));
      await expect.poll(async () => (await box(page).boundingBox())!.y - (await sheet(page).boundingBox())!.y).toBe(24 + 63 - 42);
      const at = await grab(page);
      // B is 120 wide and C 200: 120 + 200 to the right is column D
      await page.mouse.move(at.x + 150, at.y + 30, { steps: 4 });
      await page.mouse.move(at.x + 310, at.y + 4 * 21, { steps: 6 });
      await expect(ghost(page)).toContainText("D8 · 6 × 3");
      const g = (await ghost(page).boundingBox())!;
      const s = (await sheet(page).boundingBox())!;
      expect([Math.round(g.x - s.x), Math.round(g.y - s.y), Math.round(g.width)]).toEqual([46 + 40 + 120 + 200 - 30, 24 + 7 * 21 - 42, 120 + 300 + 120]);
      await shot(page, `${theme}-drag`);
      expect(ops(server)).toEqual([]);
      await page.mouse.up();
      await expect.poll(() => ops(server)).toEqual([{ op: "object_move", id: "o1", anchor: { r: 7, c: 3 } }]);
    });
  }

  test("held at the bottom edge the sheet scrolls along under the table, and it lands where the outline is", async ({ page }) => {
    const server = await open(page);
    const at = await grab(page);
    const s = (await sheet(page).boundingBox())!;
    await page.mouse.move(at.x, s.y + s.height - 6, { steps: 8 });
    await expect.poll(() => sheet(page).evaluate((e) => e.scrollTop), { timeout: 20_000 }).toBeGreaterThan(1500);
    await page.mouse.move(at.x, s.y + s.height / 2, { steps: 4 });
    const text = (await ghost(page).textContent())!;
    await page.mouse.up();
    await expect.poll(() => ops(server)).toHaveLength(1);
    const [op] = ops(server) as [{ op: string; anchor: { r: number; c: number } }];
    expect(op.anchor.r).toBeGreaterThan(60);
    expect(text).toContain(`B${op.anchor.r + 1} ·`);
  });

  test("the corner resizes, Escape gives up, and a click on the caption moves nothing", async ({ page }) => {
    const server = await open(page);
    const b = (await box(page).boundingBox())!;
    await page.mouse.move(b.x + b.width, b.y + b.height);
    await page.mouse.down();
    await page.mouse.move(b.x + b.width + 290, b.y + b.height + 60, { steps: 6 });
    await expect(ghost(page)).toContainText("B4 · 9 × 4");
    await shot(page, "resize");
    await page.keyboard.press("Escape");
    await expect(ghost(page)).toHaveCount(0);
    expect(await focusIn(page)).toBe("o1");
    await page.mouse.up();
    await grab(page);
    await page.mouse.up();
    await page.waitForTimeout(300);
    expect(ops(server)).toEqual([]);
    await page.mouse.move(b.x + b.width, b.y + 80);
    await page.mouse.down();
    await page.mouse.move(b.x + b.width - 130, b.y + 80, { steps: 5 });
    await page.mouse.up();
    await expect.poll(() => ops(server)).toEqual([{ op: "object_resize", id: "o1", size: { rows: 6, cols: 2 } }]);
  });

  test("keyboard only: Data > Move or resize table…, a cell and a size, and back in the table", async ({ page }) => {
    const server = await open(page);
    await page.getByRole("menuitem", { name: "File", exact: true }).focus();
    for (let i = 0; i < 5; i++) await page.keyboard.press("ArrowRight");
    await expect(page.getByRole("menuitem", { name: "Data", exact: true })).toBeFocused();
    await page.keyboard.press("ArrowDown");
    await expect(page.getByRole("menu", { name: "Data" })).toBeVisible();
    await page.keyboard.type("move");
    await expect(page.getByRole("menuitem", { name: "Move or resize table…" })).toBeFocused();
    await page.keyboard.press("Enter");
    const dialog = page.getByRole("dialog", { name: "Move or resize Orders" });
    await expect(dialog.getByRole("textbox", { name: "First cell" })).toBeFocused();
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.type("C12");
    await page.keyboard.press("Tab");
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.type("10");
    await shot(page, "dialog");
    await page.keyboard.press("Enter");
    await expect(dialog).toBeHidden();
    expect(ops(server)).toEqual([{ op: "object_move", id: "o1", anchor: { r: 11, c: 2 } }, { op: "object_resize", id: "o1", size: { rows: 10, cols: 3 } }]);
    await expect.poll(() => focusIn(page)).toBe("o1");
  });

  test("390 px: the workbook is for reading, so the table has no grips and the menu says why", async ({ page }) => {
    await open(page);
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(page.locator("[data-grip]")).toHaveCount(0);
    await page.getByRole("menuitem", { name: "Data", exact: true }).click();
    await expect(page.getByRole("menuitem", { name: "Move or resize table…" })).toHaveAccessibleDescription("Open this workbook on a wider screen to do this");
  });
});
