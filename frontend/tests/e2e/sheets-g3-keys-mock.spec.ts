import { expect, test, type Page } from "@playwright/test";
import { FakeSheetsServer } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";
import type { SheetObject } from "../../src/api/generated/model";
import { address, box, clickCell, firstColumn, focusIn, openWorkbook, ops, SOURCE } from "./sheetsG3Mock";

/**
 * Plan G3 F5: one path of the keyboard through the sheet's cells and a table over them, on the workbook page over a mock API.
 * Opt-in: EGRET_E2E_SHEETS_G3_MOCK=1 with Vite on EGRET_E2E_BASE_URL. Screenshots go to EGRET_E2E_SHOTS.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_G3_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const shot = async (page: Page, name: string) => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/g3-f5-${name}.png` });
};
/** At C4: caption row 3, header row 4, data rows 5 to 10, columns 2 to 4 (0-based). */
const ORDERS: SheetObject = { type: "table", id: "o1", name: "Orders", anchor: { r: 3, c: 2 }, size: { rows: 6, cols: 3 }, source: SOURCE };

async function open(page: Page, more: Partial<FakeSheetsServer> = {}) {
  const server = Object.assign(new FakeSheetsServer(), more);
  server.columns = server.columns.slice(0, 3);
  await openWorkbook(page, server, [ORDERS]);
  return server;
}
const live = (page: Page) => page.locator('[data-name="table-cell-live"]');
const at = (page: Page, text: string | RegExp) => expect(live(page)).toContainText(text);
const press = async (page: Page, keys: string, times = 1) => {
  for (let i = 0; i < times; i++) await page.keyboard.press(keys);
};

test.describe("Sheets G3 keys (mock API)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_G3_MOCK=1");

  test("walks into and out of the table on all four sides", async ({ page }) => {
    const server = await open(page);
    // from above, and back up
    await clickCell(page, 2, 3);
    await press(page, "ArrowDown");
    expect(await focusIn(page)).toBe("o1");
    await at(page, /status, row 1,/);
    await shot(page, "entered");
    await press(page, "ArrowUp");
    expect([await focusIn(page), await address(page)]).toEqual([null, "D3"]);
    // from the left, through its three columns, out on the right
    await clickCell(page, 7, 1);
    await press(page, "ArrowRight");
    await at(page, /order_id, row 3,/);
    await press(page, "ArrowRight", 3);
    expect([await focusIn(page), await address(page)]).toEqual([null, "F8"]);
    // back in from the right, out on the left
    await press(page, "ArrowLeft");
    await at(page, /paid, row 3/);
    await press(page, "ArrowLeft", 3);
    expect([await focusIn(page), await address(page)]).toEqual([null, "B8"]);
    // from below at the last row on screen; down again scrolls the table, not the sheet
    await clickCell(page, 11, 2);
    await press(page, "ArrowUp");
    await at(page, /order_id, row 6,/);
    await press(page, "ArrowDown", 3);
    await at(page, /order_id, row 9,/);
    await expect.poll(() => firstColumn(page)).toContain("81");
    await press(page, "Escape");
    expect([await focusIn(page), await address(page)]).toEqual([null, "C12"]);
    await page.keyboard.type("total");
    await press(page, "Enter");
    await expect.poll(() => ops(server)).toEqual([{ op: "set", r: 11, c: 2, input: "total" }]);
  });

  test("undo from inside the table takes back the sheet's last edit; typing there writes nothing and says why", async ({ page }) => {
    const server = await open(page, { sheetOpsInverse: [{ op: "set", r: 2, c: 2, input: "" }] });
    await clickCell(page, 2, 2);
    await page.keyboard.type("abc");
    await press(page, "Enter");
    await expect.poll(() => ops(server)).toHaveLength(1);
    expect(await focusIn(page)).toBe("o1");
    await page.keyboard.type("oops");
    await press(page, "Delete");
    await expect(page.locator('[data-name="pivot-notice"]')).toHaveText("Table cells are read-only.");
    await shot(page, "read-only");
    expect(ops(server)).toHaveLength(1);
    await press(page, "ControlOrMeta+z");
    await expect.poll(() => ops(server)).toEqual([{ op: "set", r: 2, c: 2, input: "abc" }, { op: "set", r: 2, c: 2, input: "" }]);
    expect(await focusIn(page)).toBe("o1");
  });

  test("Enter past the last row on screen scrolls by one row; Ctrl+Down and Ctrl+Up go to the source's ends among 12,000,000 rows", async ({ page }) => {
    const server = await open(page, { total: 12_000_000 });
    await clickCell(page, 2, 2);
    await press(page, "ArrowDown");
    await press(page, "Enter", 8);
    await at(page, /row 9,/);
    await expect.poll(() => firstColumn(page)).toContain("81");
    expect(await firstColumn(page)).not.toContain("201");
    await press(page, "ControlOrMeta+ArrowDown");
    await at(page, /row 12,000,000,/);
    await press(page, "Enter");
    await at(page, /row 12,000,000,/);
    await press(page, "ArrowUp", 2);
    await at(page, /row 11,999,998,/);
    await press(page, "ControlOrMeta+ArrowUp");
    await at(page, /row 1,/);
    expect(server.edges).toHaveLength(2);
  });

  test("a click on a header puts Orders[…] into the formula being typed, and the typing goes on", async ({ page }) => {
    const server = await open(page);
    await clickCell(page, 0, 0);
    await page.keyboard.type("=SUM(");
    const editor = page.locator('[data-name="cell-editor"] textarea');
    await expect(editor).toHaveValue("=SUM(");
    // The first key takes the edit control, and its bar pushes the sheet down.
    await expect(page.locator('[data-name="edit-bar"]')).toBeVisible();
    const b = (await box(page).boundingBox())!;
    await page.mouse.click(b.x + 40, b.y + 60);
    await expect(editor).toHaveValue("=SUM(");
    await page.mouse.click(b.x + b.width / 2, b.y + 31);
    await expect(editor).toHaveValue("=SUM(Orders[status]");
    await page.mouse.click(b.x + 40, b.y + 31);
    await expect(editor).toHaveValue("=SUM(Orders[order_id]");
    await expect(editor).toBeFocused();
    await shot(page, "point");
    await page.keyboard.type(")");
    await press(page, "Enter");
    await expect.poll(() => ops(server)).toEqual([{ op: "set", r: 0, c: 0, input: "=SUM(Orders[order_id])" }]);
  });

  test("a drag across the table stops at its edge; copies take the table's cells, or the cells around it", async ({ page, context, browserName }) => {
    test.skip(browserName !== "chromium", "reads the clipboard");
    await context.grantPermissions(["clipboard-read", "clipboard-write"]);
    await open(page);
    const s = (await page.locator('[data-name="sheet-tab-grid"] .dvn-scroller').first().boundingBox())!;
    await clickCell(page, 0, 1);
    await page.mouse.move(s.x + 196, s.y + 34);
    await page.mouse.down();
    await page.mouse.move(s.x + 196, s.y + 120, { steps: 5 });
    await page.mouse.move(s.x + 700, s.y + 130, { steps: 10 });
    await page.mouse.up();
    // the table is at C4: the corner is cut to the larger part
    expect(await address(page)).toMatch(/^B1:[A-Z]+3$/);
    const read = () => page.evaluate(() => navigator.clipboard.readText());
    await press(page, "Control+a");
    await press(page, "ControlOrMeta+c");
    await expect(page.locator('[data-name="sheet-clipboard-notice"]')).toContainText('Table "Orders" was not copied. Select inside it to copy its rows.');
    await shot(page, "mixed-copy");
    await clickCell(page, 2, 2);
    await press(page, "ArrowDown");
    await press(page, "Shift+ArrowDown");
    await press(page, "ControlOrMeta+c");
    await expect.poll(async () => (await read()).trim().split(/\r?\n/)).toHaveLength(2);
  });
});
