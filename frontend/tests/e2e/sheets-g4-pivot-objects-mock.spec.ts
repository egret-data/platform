import { expect, test, type Page } from "@playwright/test";
import { FakeObjectsServer, pivot, table, type PivotObject } from "../../src/components/sheets/grid/__tests__/fakeObjectsServer";
import { address, openWorkbook } from "./sheetsG3Mock";

/**
 * Plan G4 T10 on the workbook page, over a mock API: a pivot is inserted, edited in the side panel, formatted by its parts, opened to the
 * rows behind a value, and deleted with its table; the same on a phone, where the editor is a sheet at the bottom. Opt-in: EGRET_E2E_SHEETS_G4_MOCK=1.
 * Screenshots go to EGRET_E2E_SHOTS.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_G4_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const shot = async (page: Page, name: string) => {
  if (!SHOTS) return;
  await page.evaluate(() => document.fonts.ready);
  await page.waitForTimeout(250);
  await page.screenshot({ path: `${SHOTS}/g4-t10-${name}.png` });
};

const ORDERS = table({ anchor: { r: 0, c: 1 }, size: { rows: 5, cols: 3 } });
const PIVOT = pivot({ name: "Orders by status", anchor: { r: 9, c: 1 } });
const cells = (page: Page) => page.locator('[data-name="sheet-tab-grid"]');
/** The middle of a cell; every column is 120 wide here. */
const at = async (page: Page, r: number, c: number) => {
  const b = (await cells(page).locator(".dvn-scroller").first().boundingBox())!;
  return { x: b.x + 46 + c * 120 + 60, y: b.y + 24 + r * 21 + 10 };
};
const press = async (page: Page, r: number, c: number, clickCount = 1) => {
  const p = await at(page, r, c);
  await page.mouse.click(p.x, p.y, { clickCount });
};
const shown = (page: Page, r: number, c: number) => cells(page).locator(`canvas [role="row"][aria-rowindex="${r + 2}"] [role="gridcell"][aria-colindex="${c + 1}"]`).textContent();
const editor = (page: Page) => page.getByRole("complementary", { name: "Pivot table" });
const insert = async (page: Page) => {
  await page.getByRole("menuitem", { name: "Insert", exact: true }).click();
  await page.getByRole("menuitem", { name: "Pivot table" }).click();
  return page.getByRole("dialog", { name: "Insert a pivot table" });
};
const inView = async (page: Page) => expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
const pivots = (s: FakeObjectsServer) => s.objects.filter((o): o is PivotObject => o.type === "pivot");
const theme = (page: Page, dark: boolean) => page.addInitScript((d) => localStorage.setItem("egret-theme", d ? "dark" : "light"), dark);

test.describe("Sheets G4: pivots on sheets (mock API)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_G4_MOCK=1");
  test.use({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 });

  for (const dark of [false, true]) {
    const name = dark ? "dark" : "light";
    test(`${name}: inserted on a new sheet, fields added in the panel, a part made bold, its rows opened`, async ({ page }) => {
      await theme(page, dark);
      const server = new FakeObjectsServer();
      await openWorkbook(page, server, [ORDERS]);
      const box = await insert(page);
      await expect(box.getByRole("radio", { name: "New sheet" })).toBeChecked();
      await shot(page, `insert-${name}`);
      await box.getByRole("button", { name: "Insert" }).click();
      await expect(page.getByRole("tab", { name: /Pivot 1/ })).toHaveAttribute("aria-selected", "true");
      await expect(editor(page)).toBeVisible();
      await expect(cells(page)).toContainText("Add a field to Rows and one to Values to see the pivot.");
      await shot(page, `empty-${name}`);
      await editor(page).getByRole("button", { name: "Field menu for status" }).click();
      await page.getByRole("menuitem", { name: "Add to Rows" }).click();
      await editor(page).getByRole("button", { name: "Add Count of rows" }).click();
      await expect.poll(() => shown(page, 1, 0)).toBe("done");
      expect(server.objectOps.filter((o) => o.op.op === "object_update").length).toBeLessThanOrEqual(2);
      await press(page, 1, 1);
      await expect(editor(page)).toBeVisible();
      const bold = page.getByRole("button", { name: "Bold" });
      await expect(bold).toHaveAttribute("title", /Applies to all Count of rows values in this pivot/);
      await bold.click();
      await expect.poll(() => pivots(server)[0]!.styles).toEqual([{ part: "values", metric: "count:*", style: { b: true } }]);
      await expect(bold).toHaveAttribute("aria-pressed", "true");
      await shot(page, `editor-${name}`);
      await press(page, 1, 1, 2);
      await expect(page.getByRole("tab", { name: /Orders – done/ })).toHaveAttribute("aria-selected", "true");
      expect(server.drills).toEqual([{ tab: "o2", body: { session: expect.any(String), at: { r: 1, c: 1 }, rev: expect.any(Number) } }]);
      await expect(page.getByText(/status.*=.*done|status is done/i).first()).toBeVisible();
      await expect(page.locator('canvas [role="gridcell"]', { hasText: "status-1" }).first()).toBeAttached();
      await shot(page, `drilled-${name}`);
    });

    test(`${name}: a place that is taken is said in the form; a table goes with the pivot that reads it`, async ({ page }) => {
      await theme(page, dark);
      const server = new FakeObjectsServer();
      await openWorkbook(page, server, [ORDERS, PIVOT]);
      await expect.poll(() => shown(page, 10, 1)).toBe("done");
      await press(page, 9, 1);
      const box = await insert(page);
      await box.getByRole("radio", { name: "Selected cell (B10)" }).click();
      await box.getByRole("button", { name: "Insert" }).click();
      await expect(box.getByRole("alert")).toContainText("That would overlap");
      await expect(box.getByRole("radio", { name: "Selected cell (B10)" })).toBeChecked();
      await shot(page, `taken-${name}`);
      await box.getByRole("button", { name: "Cancel" }).click();
      await page.getByRole("button", { name: "Actions for Orders" }).click();
      await shot(page, `table-menu-${name}`);
      await page.getByRole("menuitem", { name: "Delete table…" }).click();
      const ask = page.getByRole("alertdialog");
      await expect(ask).toContainText("Also delete Orders by status?");
      await shot(page, `delete-${name}`);
      await ask.getByRole("button", { name: "Delete table and pivot" }).click();
      await expect.poll(() => server.objects).toEqual([]);
      await expect(editor(page)).toBeHidden();
      await page.keyboard.press("ControlOrMeta+z");
      await expect.poll(() => server.objects.map((o) => o.id).sort()).toEqual(["o1", "p1"]);
    });
  }

  test("a right click on the caption of a table wider than the screen opens its menu where the pointer is", async ({ page }) => {
    await page.setViewportSize({ width: 900, height: 800 });
    await openWorkbook(page, new FakeObjectsServer(), [table({ anchor: { r: 0, c: 1 }, size: { rows: 5, cols: 12 } })]);
    const caption = (await page.locator('[data-name="table-caption"]').boundingBox())!;
    await page.mouse.click(caption.x + 40, caption.y + 8, { button: "right" });
    await expect(page.getByRole("menuitem", { name: "Delete table…" })).toBeInViewport({ ratio: 1 });
    const menu = (await page.getByRole("menu").boundingBox())!;
    expect(Math.abs(menu.x - caption.x - 40)).toBeLessThan(12);
    expect(menu.y).toBeGreaterThan(caption.y);
    await page.keyboard.press("Escape");
    await expect(page.getByRole("menu")).toBeHidden();
  });

  test("the editor follows the selection, and a click in it does not lose the pivot", async ({ page }) => {
    const server = new FakeObjectsServer();
    await openWorkbook(page, server, [ORDERS, PIVOT]);
    await expect.poll(() => shown(page, 10, 1)).toBe("done");
    await press(page, 12, 2);
    await expect(editor(page)).toBeVisible();
    const chip = editor(page).getByRole("button", { name: /^Remove .* from Rows$/ });
    await chip.click();
    // It has no rows now, so it shows nothing and is one cell: the selection is outside it, and it is still the one being edited.
    await expect.poll(() => shown(page, 10, 1)).toBe("");
    await expect(editor(page)).toBeVisible();
    await page.getByRole("button", { name: "Undo" }).click();
    await expect.poll(() => shown(page, 10, 1)).toBe("done");
    await press(page, 12, 5);
    await expect(editor(page)).toBeHidden();
    expect(await address(page)).toBe("F13");
  });

  for (const dark of [false, true]) {
    test(`390 px, ${dark ? "dark" : "light"}: a writer: read, scrolled and opened by touch; the editor is a sheet at the bottom and a pivot can be inserted`, async ({ browser }) => {
      const context = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, hasTouch: true, isMobile: true, baseURL: process.env.EGRET_E2E_BASE_URL });
      const page = await context.newPage();
      await theme(page, dark);
      const name = dark ? "390-dark" : "390";
      const server = new FakeObjectsServer();
      await openWorkbook(page, server, [ORDERS, PIVOT]);
      await expect.poll(() => shown(page, 10, 1)).toBe("done");
      const p = await at(page, 10, 2);
      const scroller = cells(page).locator(".dvn-scroller").first();
      await scroller.evaluate((e) => e.scrollTo({ left: 120 }));
      await page.waitForTimeout(300);
      await inView(page);
      await shot(page, `${name}-read`);
      // Two taps open the rows. The first one brings the editor up over the lower half of the screen, so the cell is
      // scrolled clear of it: otherwise the second tap lands on the editor whenever it is drawn in time.
      const clear = 5 * 21;
      await scroller.evaluate((e, top) => e.scrollTo({ left: 120, top }), clear);
      await expect.poll(() => scroller.evaluate((e) => e.scrollTop)).toBe(clear);
      await page.waitForTimeout(300);
      await page.touchscreen.tap(p.x - 120, p.y - clear);
      await page.touchscreen.tap(p.x - 120, p.y - clear);
      await expect.poll(() => server.drills.length).toBe(1);
      await expect(page.getByRole("tab", { name: /Orders – done/ })).toHaveAttribute("aria-selected", "true");
      await expect(page.locator('canvas [role="gridcell"]', { hasText: "status-1" }).first()).toBeAttached();
      await inView(page);
      await shot(page, `${name}-drilled`);
      await page.getByRole("tab", { name: /Plan/ }).tap();
      await expect.poll(() => shown(page, 10, 1)).toBe("done");
      await scroller.evaluate((e) => e.scrollTo({ left: 120, top: 0 }));
      await page.waitForTimeout(300);
      await page.touchscreen.tap(p.x - 120, p.y);
      await expect(editor(page)).toBeVisible();
      const panel = (await editor(page).boundingBox())!;
      expect([panel.x, panel.width, panel.y + panel.height]).toEqual([0, 390, 844]);
      await inView(page);
      await shot(page, `${name}-editor`);
      await editor(page).getByRole("button", { name: "Close panel" }).tap();
      await expect(editor(page)).toBeHidden();
      await page.getByRole("menuitem", { name: "Insert", exact: true }).tap();
      await page.getByRole("menuitem", { name: "Pivot table" }).tap();
      await expect(page.getByRole("dialog", { name: "Insert a pivot table" })).toBeInViewport({ ratio: 1 });
      await shot(page, `${name}-insert`);
      await context.close();
    });
  }
});
